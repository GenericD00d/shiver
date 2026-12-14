//! The core's own socket to every server that has no page open (see `sharkord-client`).
//!
//! A page costs ~100 MB; a socket almost nothing. Sockets report messages, conversations and read
//! state; the server on screen still has its page, which alone knows fullscreen, voice and the
//! channel being viewed.
//!
//! The rail badge is the feed's unread count (what arrived while Shiver ran) plus `Missed` (what
//! arrived while it was closed, counted once per server per run against the stored floor, and
//! afterwards only ever lowered as channels are read). A channel read lowers its floor too, so what
//! arrives in it afterwards counts.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

use sharkord_client as sharkord;
use shiver_core::LockExt;
use tauri::{async_runtime::JoinHandle, AppHandle, Manager, Runtime};

use crate::{
    drain,
    drain::Readiness,
    feed::{DmChannel, Feed, RawNotification, Route, Target},
    model::ServerEntry,
    secrets::{self, Secret},
    session,
    store::{RegistryStore, Store},
    webviews,
};

/// Fresh sessions refused in a row before a server is left alone until signed in.
const MAX_REFUSALS: u32 = 3;

/// What each server held unread above its floor when Shiver connected, per entry.
#[derive(Default)]
pub struct Missed(Mutex<HashMap<String, usize>>);

impl Missed {
    pub fn counts(&self) -> HashMap<String, usize> {
        self.0.locked().clone()
    }

    pub fn total(&self) -> usize {
        self.0.locked().values().sum()
    }

    fn set(&self, entry_id: &str, count: usize) {
        let mut held = self.0.locked();

        if count == 0 {
            held.remove(entry_id);
        } else {
            held.insert(entry_id.to_string(), count);
        }
    }

    /// Lowers (never raises) an entry's count. Returns whether it changed.
    fn lower_to(&self, entry_id: &str, count: usize) -> bool {
        let mut held = self.0.locked();

        match held.get(entry_id).copied() {
            Some(existing) if count < existing => {
                if count == 0 {
                    held.remove(entry_id);
                } else {
                    held.insert(entry_id.to_string(), count);
                }

                true
            }
            _ => false,
        }
    }

    fn clear(&self, entry_id: &str) -> bool {
        self.0.locked().remove(entry_id).is_some()
    }
}

/// Each watched server's live per-channel unread, which later read events are applied to.
#[derive(Default)]
pub struct ReadStates(Mutex<HashMap<String, HashMap<i64, u32>>>);

impl ReadStates {
    fn apply<T>(&self, entry_id: &str, change: impl FnOnce(&mut HashMap<i64, u32>) -> T) -> T {
        change(self.0.locked().entry(entry_id.to_string()).or_default())
    }

    fn knows(&self, entry_id: &str) -> bool {
        self.0.locked().contains_key(entry_id)
    }
}

/// Which servers have the companion plugin: absent = not connected yet, `None` = not installed.
#[derive(Default)]
pub struct Plugins(Mutex<HashMap<String, Option<String>>>);

impl Plugins {
    pub fn all(&self) -> HashMap<String, Option<String>> {
        self.0.locked().clone()
    }
}

/// Servers that have been reported as sending too-large messages this run.
#[derive(Default)]
pub struct Reported(Mutex<HashSet<String>>);

impl Reported {
    pub fn mentioned(&self, entry_id: &str) -> bool {
        self.0.locked().contains(entry_id)
    }
}

/// The running socket tasks, with an id per task so a finishing task never removes its replacement,
/// and the entries parked because they have no usable session (until the user signs in).
#[derive(Default)]
pub struct Watcher {
    tasks: Mutex<HashMap<String, (u64, JoinHandle<()>)>>,
    parked: Mutex<HashSet<String>>,
    next_id: AtomicU64,
}

impl Watcher {
    pub fn is_watching(&self, entry_id: &str) -> bool {
        self.tasks.locked().contains_key(entry_id)
    }
}

/// Brings the live sockets in line with the rail: one per signed-in server with no page open.
/// Idempotent, so callers just say "something changed".
pub fn sync(app: &AppHandle) {
    let watcher = app.state::<Watcher>();
    let mut tasks = watcher.tasks.locked();
    let parked = watcher.parked.locked().clone();

    let wanted: Vec<ServerEntry> = app
        .state::<Store>()
        .registry()
        .servers
        .iter()
        .filter(|entry| {
            entry.identity.is_some() && !entry.disconnected && !parked.contains(&entry.id)
        })
        .filter(|entry| {
            app.get_webview(&webviews::webview_label(&entry.id))
                .is_none()
        })
        .cloned()
        .collect();

    tasks.retain(|entry_id, (_, task)| {
        let keep = wanted.iter().any(|entry| &entry.id == entry_id);

        if !keep {
            task.abort();
            app.state::<Readiness>().forget_entry(entry_id);
        }

        keep
    });

    for entry in wanted {
        if tasks.contains_key(&entry.id) {
            continue;
        }

        let id = watcher.next_id.fetch_add(1, Ordering::Relaxed);
        let handle = app.clone();
        let entry_id = entry.id.clone();

        tasks.insert(
            entry_id,
            (id, tauri::async_runtime::spawn(watch(handle, entry, id))),
        );
    }
}

/// Drops what the sockets learnt about a server that was removed or logged out of, so its missed
/// count leaves the badges.
pub fn forget(app: &AppHandle, entry_id: &str) {
    app.state::<Missed>().clear(entry_id);
    app.state::<ReadStates>().0.locked().remove(entry_id);
    app.state::<Plugins>().0.locked().remove(entry_id);
    app.state::<Reported>().0.locked().remove(entry_id);
}

/// Drops a server's socket (and any park) so the next attempt uses whatever just changed.
pub fn restart(app: &AppHandle, entry_id: &str) {
    let watcher = app.state::<Watcher>();

    if let Some((_, task)) = watcher.tasks.locked().remove(entry_id) {
        task.abort();
    }

    watcher.parked.locked().remove(entry_id);
    app.state::<Reported>().0.locked().remove(entry_id);

    sync(app);
}

/// Removes this task's own record, and parks the entry if it stopped for want of a session or
/// because the server sends more than it accepts.
fn finished(app: &AppHandle, entry_id: &str, task_id: u64, park: bool) {
    let watcher = app.state::<Watcher>();
    let mut tasks = watcher.tasks.locked();

    if tasks.get(entry_id).is_some_and(|(id, _)| *id == task_id) {
        tasks.remove(entry_id);
        app.state::<Readiness>().forget_entry(entry_id);

        if park {
            watcher.parked.locked().insert(entry_id.to_string());
        }
    }
}

/// Watches one server; renews its session from the stored password, and parks the entry (until
/// it is signed in, or its size limit changes) when there is no session, fresh sessions keep being
/// refused, or it sends more than Shiver accepts.
async fn watch(app: AppHandle, entry: ServerEntry, task_id: u64) {
    let key = entry.id.clone();

    sharkord::watch(
        &key,
        Watch {
            app,
            entry,
            task_id,
        },
    )
    .await;
}

struct Watch {
    app: AppHandle,
    entry: ServerEntry,
    task_id: u64,
}

impl sharkord::Watcher for Watch {
    async fn target(&mut self) -> Option<sharkord::Target> {
        // asked each attempt, which is what renews an expiring session; a server that cannot be
        // reached to sign in again is asked again later, as a dropped connection is
        let mut attempt = 0;
        let token = loop {
            match session::session(&self.app, &self.entry).await {
                Ok(token) => break token,
                Err(session::NoSession::Unreachable) => {
                    self.app.state::<Readiness>().disconnected(&self.entry.id);
                    tokio::time::sleep(sharkord::retry_delay(attempt, &self.entry.id)).await;
                    attempt = attempt.saturating_add(1);
                }
                Err(session::NoSession::Signed) => {
                    log::warn!(
                        "no session for {}; not watched until signed in",
                        self.entry.origin
                    );
                    finished(&self.app, &self.entry.id, self.task_id, true);

                    return None;
                }
            }
        };

        let accept_any_size = self
            .app
            .state::<Store>()
            .registry()
            .server(&self.entry.id)
            .is_some_and(|server| server.accept_any_size);

        // the socket joins the server, which Sharkord allows only a few times a minute
        let place = self
            .app
            .state::<shiver_core::limit::Joins>()
            .take(&self.entry.origin);

        tokio::time::sleep(place.wait).await;

        Some(sharkord::Target {
            origin: self.entry.origin.clone(),
            token: zeroize::Zeroizing::new(token),
            accept_any_size,
        })
    }

    fn joined(&mut self, joined: &sharkord::Joined) {
        on_joined(&self.app, &self.entry.id, joined);
    }

    fn event(&mut self, joined: &sharkord::Joined, event: sharkord::Event) {
        on_event(&self.app, &self.entry.id, joined, event);
    }

    async fn refused(&mut self, refusals: u32) -> bool {
        // dropped so `session::token` signs in afresh
        let _ = secrets::forget_off_thread(Secret::Session, &self.entry.id).await;

        if refusals >= MAX_REFUSALS {
            finished(&self.app, &self.entry.id, self.task_id, true);

            return false;
        }

        true
    }

    fn too_large(&mut self, size: usize) {
        report_too_large(&self.app, &self.entry.id, size);
        finished(&self.app, &self.entry.id, self.task_id, true);
    }

    fn disconnected(&mut self) {
        self.app.state::<Readiness>().disconnected(&self.entry.id);
    }
}

fn on_joined(app: &AppHandle, entry_id: &str, joined: &sharkord::Joined) {
    app.state::<Readiness>().set(entry_id, true);
    crate::commands::refresh_info_soon(app, entry_id);
    publish_dms(app, entry_id, joined);

    if let Some(mutes) = &joined.shared_mutes {
        adopt_mutes(app, entry_id, mutes);
    }

    // counted only on the first join of the run; a reconnect re-reads messages already in the feed
    if !app.state::<ReadStates>().knows(entry_id) {
        count_missed(app, entry_id, joined);
    }

    app.state::<Plugins>()
        .0
        .locked()
        .insert(entry_id.to_string(), joined.plugin_version.clone());
    app.state::<ReadStates>()
        .0
        .locked()
        .insert(entry_id.to_string(), joined.read_states.clone());

    drain::notify_feed_changed(app);
}

fn on_event(app: &AppHandle, entry_id: &str, joined: &sharkord::Joined, event: sharkord::Event) {
    match event {
        sharkord::Event::Posted(message) => announce(app, entry_id, joined, &message),
        sharkord::Event::ServerChanged => crate::commands::refresh_info_soon(app, entry_id),
        // a new message: already in the feed, so only tracked for later reads
        sharkord::Event::Unread { channel_id, delta } => {
            app.state::<ReadStates>().apply(entry_id, |states| {
                sharkord::apply_delta(states, channel_id, delta)
            });
        }
        // read somewhere (this machine, the phone, a browser)
        sharkord::Event::UnreadSet { channel_id, count } => {
            let states = app.state::<ReadStates>().apply(entry_id, |states| {
                sharkord::set_unread(states, channel_id, count);
                states.clone()
            });

            lower_floor(app, entry_id, |floor| {
                sharkord::settle_floor(floor, &states)
            });

            if count == 0 {
                crate::badges::channel_viewed(app, entry_id, channel_id);
            } else if recount(app, entry_id) {
                drain::notify_feed_changed(app);
            }
        }
    }
}

/// Muted channel ids for one entry, as a set.
fn muted_set<R: Runtime>(app: &AppHandle<R>, entry_id: &str) -> HashSet<i64> {
    app.state::<Store>()
        .registry()
        .muted_for(entry_id)
        .into_iter()
        .collect()
}

/// Recomputes `Missed` for an entry from its live read states, lowering it if reads brought it down.
fn recount<R: Runtime>(app: &AppHandle<R>, entry_id: &str) -> bool {
    let floor = app
        .state::<Store>()
        .registry()
        .baselines
        .get(entry_id)
        .cloned()
        .unwrap_or_default();
    let muted = muted_set(app, entry_id);
    let recomputed = app.state::<ReadStates>().apply(entry_id, |states| {
        sharkord::unread_total(states, &floor, &muted) as usize
    });

    app.state::<Missed>().lower_to(entry_id, recomputed)
}

/// A channel the user is looking at (or read elsewhere) is read: clear it and lower the badge.
/// Called on every drain of the page being read, so nothing is recounted unless it was unread.
pub fn channel_read<R: Runtime>(app: &AppHandle<R>, entry_id: &str, channel_id: i64) {
    let was_unread = app
        .state::<ReadStates>()
        .apply(entry_id, |states| states.remove(&channel_id))
        .is_some();
    let had_floor = app
        .state::<Store>()
        .registry()
        .baselines
        .get(entry_id)
        .is_some_and(|floor| floor.contains_key(&channel_id));

    // read to the end: only what arrives from now on is unread
    if had_floor {
        lower_floor(app, entry_id, |floor| floor.remove(&channel_id).is_some());
    }

    if was_unread && recount(app, entry_id) {
        drain::notify_feed_changed(app);
    }
}

/// Lowers an entry's stored floor with `settle` (`sharkord::settle_floor`'s rule: never raised),
/// tried on a copy first so an unchanged floor costs no write. Returns whether it changed.
fn lower_floor<R: Runtime>(
    app: &AppHandle<R>,
    entry_id: &str,
    settle: impl Fn(&mut HashMap<i64, u32>) -> bool,
) -> bool {
    let store = app.state::<Store>();
    let Some(mut floor) = store.registry().baselines.get(entry_id).cloned() else {
        return false;
    };

    if !settle(&mut floor) {
        return false;
    }

    store
        .update(|registry| {
            if let Some(stored) = registry.baselines.get_mut(entry_id) {
                settle(stored);
            }

            Ok(())
        })
        .is_ok()
}

/// An entry's mutes changed: a newly muted channel no longer counts toward its badge, neither its
/// unread messages nor the notifications it already raised.
pub fn mutes_changed<R: Runtime>(app: &AppHandle<R>, entry_id: &str) {
    let muted = app.state::<Store>().registry().muted_for(entry_id);
    let read = app.state::<Feed>().mark_muted_read(entry_id, &muted);

    if recount(app, entry_id) || read {
        drain::notify_feed_changed(app);
    }
}

/// The plugin's mutes replace this entry's: they are the list all the user's devices follow, and may
/// have changed on another device since this one's page last read them.
fn adopt_mutes(app: &AppHandle, entry_id: &str, mutes: &[i64]) {
    let next = shiver_core::model::normalized_mutes(mutes.iter().copied());
    let changed = app.state::<Store>().update(|registry| {
        let changed = registry.muted_for(entry_id) != next;

        if changed {
            registry.set_muted_for(entry_id, next.clone());
        }

        Ok(changed)
    });

    if changed.unwrap_or(false) {
        webviews::push_muted(app, entry_id, &next, true);
        mutes_changed(app, entry_id);
    }
}

/// "Mark all as read" from the rail menu.
pub fn mark_read(app: &AppHandle, entry_id: &str) {
    if app.state::<Missed>().clear(entry_id) {
        drain::notify_feed_changed(app);
    }
}

/// Hands a server's page its floor, so the companion plugin can share it with the user's other
/// devices.
pub fn publish_floor(app: &AppHandle, entry_id: &str) {
    let Some(floor) = app
        .state::<Store>()
        .registry()
        .baselines
        .get(entry_id)
        .cloned()
    else {
        return;
    };

    let Some(webview) = app.get_webview(&webviews::webview_label(entry_id)) else {
        return;
    };

    let floor: HashMap<String, u32> = floor
        .into_iter()
        .map(|(channel, count)| (channel.to_string(), count))
        .collect();

    if let Ok(payload) = serde_json::to_string(&floor) {
        let _ = webview.eval(format!(
            "window.__SHIVER_SET_READ_FLOOR__ && window.__SHIVER_SET_READ_FLOOR__({payload})"
        ));
    }
}

/// On the first join of a run: the missed count against the floor (`sharkord::choose_floor`, which
/// is also kept as this device's floor when it changed). With no floor at all this join becomes
/// it, and nothing is counted.
fn count_missed<R: Runtime>(app: &AppHandle<R>, entry_id: &str, joined: &sharkord::Joined) {
    let store = app.state::<Store>();
    let local = store.registry().baselines.get(entry_id).cloned();
    let (floor, changed) = sharkord::choose_floor(joined, local.as_ref());

    app.state::<Missed>().set(
        entry_id,
        sharkord::unread_total(&joined.read_states, &floor, &muted_set(app, entry_id)) as usize,
    );

    if changed {
        let _ = store.update(|registry| {
            registry.baselines.insert(entry_id.to_string(), floor);

            Ok(())
        });
    }
}

/// Hands the join's conversation list to the inbox.
fn publish_dms(app: &AppHandle, entry_id: &str, joined: &sharkord::Joined) {
    let Some((server_name, label)) = app
        .state::<Store>()
        .registry()
        .server(entry_id)
        .map(|entry| (entry.name.clone(), entry.label()))
    else {
        return;
    };

    let channels = joined
        .dms
        .iter()
        .map(|dm| DmChannel {
            channel_id: dm.channel_id,
            name: dm.user_name.clone(),
            icon_url: None,
            last_message_at: dm.last_message_at,
        })
        .collect();

    app.state::<Feed>()
        .set_dms(entry_id, &server_name, &label, None, channels);
}

/// Files one message in the feed, unless it is the user's own or a page is already reporting.
fn announce(
    app: &AppHandle,
    entry_id: &str,
    joined: &sharkord::Joined,
    message: &sharkord::NewMessage,
) {
    if app
        .get_webview(&webviews::webview_label(entry_id))
        .is_some()
    {
        return;
    }

    // the user's own messages count too: the list is ordered by the latest in each conversation
    if joined.dm_channels.contains(&message.channel_id)
        && app.state::<Feed>().dm_active(entry_id, message.channel_id)
    {
        drain::notify_feed_changed(app);
    }

    if message.is_own(joined) {
        return;
    }

    let Some((server_name, notify)) = app
        .state::<Store>()
        .registry()
        .server(entry_id)
        .map(|entry| (entry.name.clone(), entry.notify))
    else {
        return;
    };

    let is_dm = joined.dm_channels.contains(&message.channel_id);
    let raw = RawNotification {
        channel_id: Some(message.channel_id),
        channel_name: joined.channel_names.get(&message.channel_id).cloned(),
        author: message.author(joined),
        body: message.body().to_string(),
        icon_url: None,
        is_dm,
        target: Target {
            message_id: message.id,
            thread_id: message.thread_id,
            plugin_ref: None,
        },
    };

    let muted = muted_set(app, entry_id).contains(&message.channel_id)
        || !notify.allows(is_dm, message.mentions_me(joined));

    if let Some(notification) =
        app.state::<Feed>()
            .push(entry_id, &server_name, None, (raw, Route::Socket), muted)
    {
        crate::notify::announce(app, &notification);
        drain::notify_feed_changed(app);
    }
}

/// Says once per server per run that it is sending more than Shiver accepts, since that failure
/// will not fix itself.
fn report_too_large(app: &AppHandle, entry_id: &str, size: usize) {
    let Some(name) = app
        .state::<Store>()
        .registry()
        .server(entry_id)
        .map(|entry| entry.name.clone())
    else {
        return;
    };

    if !app
        .state::<Reported>()
        .0
        .locked()
        .insert(entry_id.to_string())
    {
        return;
    }

    let size = sharkord::readable_size(size);

    let _ = app.state::<Feed>().push(
        entry_id,
        &name,
        None,
        (RawNotification {
            channel_id: None,
            channel_name: None,
            author: "Shiver".into(),
            body: format!(
                "{name} sent more in one message than Shiver accepts ({size}), so it is not being watched. \
                 Allow larger messages from it in the rail's menu if you trust it."
            ),
            icon_url: None,
            is_dm: false,
            target: Target::default(),
        }, Route::Socket),
        false,
    );

    drain::notify_feed_changed(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reported bug: a read elsewhere must bring the badge down, and nothing may push it up.
    #[test]
    fn missed_is_only_ever_lowered() {
        let missed = Missed::default();

        missed.set("a", 5);
        assert!(!missed.lower_to("a", 7));
        assert!(missed.lower_to("a", 2));
        assert_eq!(missed.counts().get("a"), Some(&2));
        assert!(missed.lower_to("a", 0));
        assert!(missed.counts().is_empty());
        assert!(!missed.lower_to("never-seen", 0));
    }
}
