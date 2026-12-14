//! The unified notification and DM feed, filled from page drains and from core sockets.
//!
//! Everything in it came from a server and is bounded on the way in: field lengths, entries per
//! server, and entries overall.

use std::{
    collections::{HashMap, VecDeque},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use shiver_core::{text::clamp, LockExt};

use crate::voice::VoiceSnapshot;

/// Entries kept overall, and per server, so one noisy server cannot evict everyone else's.
const MAX_ENTRIES: usize = 300;
const MAX_PER_SERVER: usize = 100;

const MAX_AUTHOR: usize = 100;
const MAX_BODY: usize = 500;
const MAX_CHANNEL_NAME: usize = 100;
const MAX_URL: usize = 2048;
const MAX_DMS: usize = 500;

/// Two identical notifications from one server this close together, by different routes, are one
/// message seen twice (as a page hands over to a socket, or back). By the same route they are two.
const DUPLICATE_WINDOW_MS: u64 = 30 * 1000;

/// How a notification reached the feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// a server's page (the bridge's queue)
    Page,
    /// the core's own socket to the server, or the core itself
    Socket,
}

/// Milliseconds from a page, where numbers are doubles (possibly in exponent form).
fn optional_millis<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Millis {
        Int(u64),
        Float(f64),
    }

    Ok(
        Option::<Millis>::deserialize(deserializer)?.and_then(|value| match value {
            Millis::Int(millis) => Some(millis),
            Millis::Float(millis) if millis.is_finite() && millis >= 0.0 => {
                Some(millis.round() as u64)
            }
            Millis::Float(_) => None,
        }),
    )
}

/// An icon url from a page, kept only if it is https on the server that sent it.
fn safe_icon_url(url: &str, origin: Option<&str>) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;

    crate::model::is_same_origin(origin?, &parsed).then(|| clamp(url.to_string(), MAX_URL))
}

/// Where a notification leads in its server's page beyond its channel: the message itself (and the
/// thread it replies in), or a plugin's own notification by the number the page gave it. Only a
/// server whose client offers Sharkord's desktop api can be taken there; any other just opens the
/// channel. Ids that are not positive are dropped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    #[serde(default)]
    pub message_id: Option<i64>,
    #[serde(default)]
    pub thread_id: Option<i64>,
    #[serde(default)]
    pub plugin_ref: Option<u32>,
}

impl Target {
    fn checked(self) -> Self {
        let positive = |id: Option<i64>| id.filter(|id| *id > 0);

        Self {
            message_id: positive(self.message_id),
            thread_id: positive(self.thread_id),
            plugin_ref: self.plugin_ref,
        }
    }
}

/// One item in the bell feed.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notification {
    pub id: u64,
    pub entry_id: String,
    pub server_name: String,
    pub channel_id: Option<i64>,
    pub channel_name: Option<String>,
    pub author: String,
    pub body: String,
    pub icon_url: Option<String>,
    pub is_dm: bool,
    pub target: Target,
    pub at: u64,
    pub read: bool,
    /// set on Shiver's own "new version" entry, which the popup draws with a button
    #[serde(default)]
    pub update: Option<String>,
    #[serde(skip)]
    pub route: Route,
}

/// What the bell needs: the unread count, and the newest entry (it pings for one newer than the last
/// it saw). Sent with every feed change.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct FeedSummary {
    pub unread: usize,
    pub newest: Option<u64>,
}

/// A DM conversation as reported by one server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DmChannel {
    pub channel_id: i64,
    pub name: String,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default, deserialize_with = "optional_millis")]
    pub last_message_at: Option<u64>,
}

/// A conversation plus the rail entry (account) it belongs to.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DmEntry {
    pub entry_id: String,
    pub server_name: String,
    pub account_label: String,
    pub channel: DmChannel,
}

/// What a page hands back when drained. Every field is the page's claim, not a fact.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DrainResult {
    #[serde(default)]
    pub notifications: Vec<RawNotification>,
    /// absent when nothing changed
    #[serde(default)]
    pub dms: Option<Vec<DmChannel>>,
    /// mutes toggled from the channel menu
    #[serde(default)]
    pub mutes: Vec<QueuedMute>,
    /// channels read to the end since the last drain, here or on another of the user's devices
    #[serde(default)]
    pub read_channels: Vec<i64>,
    /// "Mark all as read" was chosen in the channel menu, which marked Sharkord's channels already
    #[serde(default)]
    pub mark_all_read: bool,
    /// the plugin's reconciled mute list, once per connect
    #[serde(default)]
    pub synced_mutes: Option<Vec<i64>>,
    /// the conversation Shiver asked the page to open could not be (who it was with is the core's own
    /// record, never the page's word)
    #[serde(default)]
    pub open_dm_failed: bool,
    /// links the page wants opened in the browser
    #[serde(default)]
    pub open: Vec<String>,
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub signed_out: bool,
    /// signed in: past the connect form, with its own user known
    #[serde(default)]
    pub signed_in: bool,
    /// the user chose Disconnect in the page's server menu, so this connect form is theirs, not a
    /// refused session (`session::disconnected_by_user`)
    #[serde(default)]
    pub user_disconnected: bool,
    /// the page will not recover by itself (Sharkord gave up, or no client started); see `drain::Stalls`
    #[serde(default)]
    pub stalled: bool,
    #[serde(default)]
    pub fullscreen: bool,
    #[serde(default)]
    pub voice: Option<VoiceSnapshot>,
    #[serde(default)]
    pub viewing_channel_id: Option<i64>,
    /// the page's Sharkord shortcuts, when it handed over new ones (Sharkord's desktop api)
    #[serde(default)]
    pub hotkeys: Option<Vec<crate::page_hotkeys::Binding>>,
    /// the page's client speaks another version of Sharkord's desktop api (`server-outdated`,
    /// `app-outdated`), so it is a web page to Shiver; read with `drain::Mismatch::from_page`
    #[serde(default)]
    pub mismatch: Option<String>,
    /// what the page threw since the last drain, for the log file (`logs::page_errors`)
    #[serde(default)]
    pub page_errors: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMute {
    pub channel_id: i64,
    pub muted: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawNotification {
    #[serde(default)]
    pub channel_id: Option<i64>,
    #[serde(default)]
    pub channel_name: Option<String>,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub is_dm: bool,
    #[serde(default)]
    pub target: Target,
}

#[derive(Default)]
struct FeedState {
    /// newest first
    notifications: VecDeque<Notification>,
    dms: Vec<DmEntry>,
    next_id: u64,
}

#[derive(Default)]
pub struct Feed(Mutex<FeedState>);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or(0)
}

impl FeedState {
    fn insert(&mut self, notification: Notification) {
        let entry_id = notification.entry_id.clone();

        self.notifications.push_front(notification);

        // drop the oldest of this server's entries beyond its share, then the oldest overall
        let mut seen = 0;

        self.notifications.retain(|entry| {
            if entry.entry_id != entry_id {
                return true;
            }

            seen += 1;

            seen <= MAX_PER_SERVER
        });
        self.notifications.truncate(MAX_ENTRIES);
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;

        self.next_id
    }
}

impl Feed {
    /// Adds one notification and returns it; nothing when it was muted or a duplicate.
    ///
    /// A duplicate (same server, author and body within `DUPLICATE_WINDOW_MS`, by the other route)
    /// is merged, keeping whichever copy knows its channel, since only that one can be cleared by
    /// reading the channel. A copy of one already read stays read.
    pub fn push(
        &self,
        entry_id: &str,
        server_name: &str,
        origin: Option<&str>,
        (raw, route): (RawNotification, Route),
        muted: bool,
    ) -> Option<Notification> {
        if muted {
            return None;
        }

        let author = clamp(raw.author, MAX_AUTHOR);
        let body = clamp(raw.body, MAX_BODY);
        let channel_name = raw.channel_name.map(|name| clamp(name, MAX_CHANNEL_NAME));
        let now = now_ms();
        let mut state = self.0.locked();

        // read or not: a copy of a message already read would come back unread, as a ghost
        if let Some(existing) = state.notifications.iter_mut().find(|entry| {
            entry.entry_id == entry_id
                && entry.author == author
                && entry.body == body
                && entry.route != route
                && now.saturating_sub(entry.at) < DUPLICATE_WINDOW_MS
        }) {
            if existing.channel_id.is_none() {
                existing.channel_id = raw.channel_id;
                existing.channel_name = channel_name;
            }

            if existing.target == Target::default() {
                existing.target = raw.target.checked();
            }

            return None;
        }

        let id = state.next_id();
        let notification = Notification {
            id,
            entry_id: entry_id.to_string(),
            server_name: server_name.to_string(),
            channel_id: raw.channel_id,
            channel_name,
            author,
            body,
            icon_url: raw.icon_url.and_then(|url| safe_icon_url(&url, origin)),
            is_dm: raw.is_dm,
            target: raw.target.checked(),
            at: now,
            read: false,
            update: None,
            route,
        };

        state.insert(notification.clone());

        Some(notification)
    }

    pub fn forget_updates(&self) {
        self.0
            .locked()
            .notifications
            .retain(|entry| entry.update.is_none());
    }

    /// Offers a new version, replacing any earlier offer.
    pub fn push_update(&self, version: &str) {
        let mut state = self.0.locked();

        state.notifications.retain(|entry| entry.update.is_none());

        let id = state.next_id();

        state.insert(Notification {
            id,
            entry_id: String::new(),
            server_name: "Shiver".into(),
            channel_id: None,
            channel_name: None,
            author: format!("Shiver {version}"),
            body: "A new version is available.".into(),
            icon_url: None,
            is_dm: false,
            target: Target::default(),
            at: now_ms(),
            read: false,
            update: Some(clamp(version.to_string(), MAX_AUTHOR)),
            route: Route::Socket,
        });
    }

    /// Replaces one entry's whole DM list (bounded).
    pub fn set_dms(
        &self,
        entry_id: &str,
        server_name: &str,
        account_label: &str,
        origin: Option<&str>,
        channels: Vec<DmChannel>,
    ) {
        let now = now_ms();
        let mut state = self.0.locked();
        // A page knows only the messages it has seen arrive, and the socket only those up to its
        // join, so a newer list keeps the latest time either has given for a conversation.
        let known: HashMap<i64, u64> = state
            .dms
            .iter()
            .filter(|dm| dm.entry_id == entry_id)
            .filter_map(|dm| Some((dm.channel.channel_id, dm.channel.last_message_at?)))
            .collect();

        state.dms.retain(|dm| dm.entry_id != entry_id);
        state
            .dms
            .extend(channels.into_iter().take(MAX_DMS).map(|channel| {
                DmEntry {
                    entry_id: entry_id.to_string(),
                    server_name: server_name.to_string(),
                    account_label: account_label.to_string(),
                    channel: DmChannel {
                        name: clamp(channel.name, MAX_AUTHOR),
                        icon_url: channel.icon_url.and_then(|url| safe_icon_url(&url, origin)),
                        // a page's claim: never past now, so no server can pin itself on top
                        last_message_at: channel
                            .last_message_at
                            .map(|at| at.min(now))
                            .max(known.get(&channel.channel_id).copied()),
                        ..channel
                    },
                }
            }));
    }

    /// A message just arrived in one of an entry's conversations; returns whether one was moved up.
    pub fn dm_active(&self, entry_id: &str, channel_id: i64) -> bool {
        let now = now_ms();

        self.0
            .locked()
            .dms
            .iter_mut()
            .find(|dm| dm.entry_id == entry_id && dm.channel.channel_id == channel_id)
            .map(|dm| dm.channel.last_message_at = Some(now))
            .is_some()
    }

    pub fn notifications(&self) -> Vec<Notification> {
        self.0.locked().notifications.iter().cloned().collect()
    }

    pub fn dms(&self) -> Vec<DmEntry> {
        self.0.locked().dms.clone()
    }

    pub fn unread_count(&self) -> usize {
        self.summary().unread
    }

    pub fn summary(&self) -> FeedSummary {
        let state = self.0.locked();

        FeedSummary {
            unread: state
                .notifications
                .iter()
                .filter(|entry| !entry.read)
                .count(),
            newest: state.notifications.front().map(|entry| entry.id),
        }
    }

    /// Unread per entry; entries with none are absent.
    pub fn unread_by_entry(&self) -> HashMap<String, usize> {
        let mut counts = HashMap::new();

        for entry in self
            .0
            .locked()
            .notifications
            .iter()
            .filter(|entry| !entry.read)
        {
            *counts.entry(entry.entry_id.clone()).or_default() += 1;
        }

        counts
    }

    /// Marks matching unread entries read; returns whether any changed.
    fn mark_read(&self, matches: impl Fn(&Notification) -> bool) -> bool {
        let mut changed = false;

        for entry in self
            .0
            .locked()
            .notifications
            .iter_mut()
            .filter(|entry| !entry.read && matches(entry))
        {
            entry.read = true;
            changed = true;
        }

        changed
    }

    /// One channel's notifications (those with no known channel are left alone).
    pub fn mark_channel_read(&self, entry_id: &str, channel_id: i64) -> bool {
        self.mark_read(|entry| entry.entry_id == entry_id && entry.channel_id == Some(channel_id))
    }

    /// The muted channels' notifications, which stop counting toward the badge once muted.
    pub fn mark_muted_read(&self, entry_id: &str, muted: &[i64]) -> bool {
        self.mark_read(|entry| {
            entry.entry_id == entry_id && entry.channel_id.is_some_and(|id| muted.contains(&id))
        })
    }

    pub fn mark_entry_read(&self, entry_id: &str) -> bool {
        self.mark_read(|entry| entry.entry_id == entry_id)
    }

    pub fn mark_all_read(&self) {
        self.mark_read(|_| true);
    }

    pub fn clear(&self) {
        self.0.locked().notifications.clear();
    }

    /// Drops everything belonging to one entry.
    pub fn forget_entry(&self, entry_id: &str) {
        let mut state = self.0.locked();

        state
            .notifications
            .retain(|entry| entry.entry_id != entry_id);
        state.dms.retain(|dm| dm.entry_id != entry_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(channel_id: Option<i64>, author: &str, body: &str) -> RawNotification {
        RawNotification {
            channel_id,
            channel_name: None,
            author: author.into(),
            body: body.into(),
            icon_url: None,
            is_dm: false,
            target: Target::default(),
        }
    }

    fn unread_for(feed: &Feed, entry_id: &str) -> usize {
        feed.unread_by_entry().get(entry_id).copied().unwrap_or(0)
    }

    #[test]
    fn a_message_announced_twice_is_one_entry_and_keeps_its_channel() {
        let feed = Feed::default();

        assert!(feed
            .push(
                "a",
                "s",
                None,
                (raw(None, "Smiddy", "hello"), Route::Page),
                false
            )
            .is_some());
        assert!(feed
            .push(
                "a",
                "s",
                None,
                (raw(Some(7), "Smiddy", "hello"), Route::Socket),
                false
            )
            .is_none());
        assert!(feed
            .push(
                "a",
                "s",
                None,
                (raw(Some(7), "Smiddy", "another"), Route::Page),
                false
            )
            .is_some());
        assert!(feed
            .push(
                "b",
                "s",
                None,
                (raw(Some(7), "Smiddy", "hello"), Route::Page),
                false
            )
            .is_some());

        assert!(feed.mark_channel_read("a", 7));
        assert_eq!(feed.unread_count(), 1);
    }

    #[test]
    fn a_copy_of_a_message_already_read_does_not_come_back_unread() {
        let feed = Feed::default();
        let push = |route| feed.push("a", "s", None, (raw(Some(7), "Smiddy", "hi"), route), false);

        assert!(push(Route::Page).is_some());
        feed.mark_channel_read("a", 7);

        // the socket hears the same message as the page hands over to it
        assert!(push(Route::Socket).is_none());
        assert_eq!(feed.unread_count(), 0);
    }

    #[test]
    fn a_message_repeated_by_the_same_route_is_two_entries() {
        let feed = Feed::default();

        for _ in 0..2 {
            assert!(feed
                .push(
                    "a",
                    "s",
                    None,
                    (raw(Some(7), "Smiddy", "ok"), Route::Page),
                    false
                )
                .is_some());
        }

        assert_eq!(feed.unread_count(), 2);
    }

    #[test]
    fn reading_is_scoped_to_the_channel_or_server() {
        let feed = Feed::default();

        feed.push("a", "s", None, (raw(Some(1), "x", "1"), Route::Page), false);
        feed.push("a", "s", None, (raw(Some(2), "x", "2"), Route::Page), false);
        feed.push("a", "s", None, (raw(None, "x", "3"), Route::Page), false);
        feed.push("b", "s", None, (raw(Some(1), "x", "4"), Route::Page), false);

        assert!(feed.mark_channel_read("a", 2));
        assert!(!feed.mark_channel_read("a", 2));
        assert_eq!((unread_for(&feed, "a"), unread_for(&feed, "b")), (2, 1));

        assert!(feed.mark_entry_read("a"));
        assert_eq!((unread_for(&feed, "a"), unread_for(&feed, "b")), (0, 1));

        feed.forget_entry("b");
        assert_eq!(feed.unread_count(), 0);
    }

    #[test]
    fn a_muted_channel_never_reaches_the_feed() {
        let feed = Feed::default();

        assert!(feed
            .push("a", "s", None, (raw(Some(1), "x", "y"), Route::Page), true)
            .is_none());
        assert!(feed.notifications().is_empty());
    }

    #[test]
    fn muting_a_channel_takes_its_notifications_off_the_badge() {
        let feed = Feed::default();

        feed.push(
            "a",
            "s",
            None,
            (raw(Some(1), "x", "one"), Route::Page),
            false,
        );
        feed.push(
            "a",
            "s",
            None,
            (raw(Some(2), "x", "two"), Route::Page),
            false,
        );
        feed.push(
            "b",
            "s",
            None,
            (raw(Some(1), "x", "elsewhere"), Route::Page),
            false,
        );

        assert!(feed.mark_muted_read("a", &[1, 9]));
        assert_eq!(feed.unread_by_entry().get("a"), Some(&1));
        assert_eq!(feed.unread_by_entry().get("b"), Some(&1));
        assert!(!feed.mark_muted_read("a", &[1]));
    }

    #[test]
    fn one_server_cannot_evict_another() {
        let feed = Feed::default();

        feed.push(
            "quiet",
            "s",
            None,
            (raw(None, "x", "keep me"), Route::Page),
            false,
        );

        for index in 0..1000 {
            feed.push(
                "noisy",
                "s",
                None,
                (raw(None, "x", &index.to_string()), Route::Page),
                false,
            );
        }

        assert_eq!(unread_for(&feed, "quiet"), 1);
        assert_eq!(unread_for(&feed, "noisy"), MAX_PER_SERVER);
    }

    #[test]
    fn fields_are_bounded_by_characters() {
        let feed = Feed::default();

        feed.push(
            "a",
            "s",
            None,
            (raw(None, &"é".repeat(500), &"x".repeat(5000)), Route::Page),
            false,
        );

        let entry = &feed.notifications()[0];

        assert_eq!(entry.author.chars().count(), MAX_AUTHOR + 1);
        assert_eq!(entry.body.chars().count(), MAX_BODY + 1);
    }

    #[test]
    fn icons_must_be_https_on_the_sending_server() {
        assert!(safe_icon_url("https://a.example/x.png", Some("https://a.example")).is_some());
        assert!(safe_icon_url("https://b.example/x.png", Some("https://a.example")).is_none());
        assert!(safe_icon_url("http://a.example/x.png", Some("https://a.example")).is_none());
        assert!(safe_icon_url("https://a.example/x.png", None).is_none());
    }

    #[test]
    fn timestamps_in_exponent_form_still_parse() {
        let result: DrainResult = serde_json::from_str(
            r#"{ "notifications": [{ "author": "a", "body": "b" }],
                 "dms": [{ "channelId": 3, "name": "friend", "lastMessageAt": 1.769871194e+12 }] }"#,
        )
        .unwrap();

        assert_eq!(result.notifications.len(), 1);
        assert_eq!(
            result.dms.unwrap()[0].last_message_at,
            Some(1_769_871_194_000)
        );

        let dm: DmChannel =
            serde_json::from_str(r#"{ "channelId": 3, "name": "f", "lastMessageAt": null }"#)
                .unwrap();

        assert_eq!(dm.last_message_at, None);
    }

    #[test]
    fn the_channel_menus_requests_arrive_under_the_pages_names() {
        let result: DrainResult = serde_json::from_str(
            r#"{ "mutes": [{ "channelId": 4, "muted": true }], "markAllRead": true, "readChannels": [7] }"#,
        )
        .unwrap();

        assert!(result.mark_all_read);
        assert_eq!(result.read_channels, vec![7]);
        assert_eq!(result.mutes[0].channel_id, 4);
        assert!(
            !serde_json::from_str::<DrainResult>("{}")
                .unwrap()
                .mark_all_read
        );
    }

    /// Under the bridge's names (`desktop/bridge/types.ts`): a mismatch would read as "no" and
    /// quietly bring back signing in after a Disconnect.
    #[test]
    fn the_pages_word_on_its_session_arrives_under_the_bridges_names() {
        let result: DrainResult = serde_json::from_str(
            r#"{ "ready": true, "signedOut": true, "signedIn": false, "userDisconnected": true }"#,
        )
        .unwrap();

        assert!(result.signed_out && result.user_disconnected && !result.signed_in);

        let signed_in: DrainResult = serde_json::from_str(r#"{ "signedIn": true }"#).unwrap();

        assert!(signed_in.signed_in);

        let older: DrainResult = serde_json::from_str("{}").unwrap();

        assert!(!older.user_disconnected && !older.signed_in, "absent is no");
    }

    #[test]
    fn a_conversations_time_survives_a_list_without_it_and_moves_with_new_messages() {
        let feed = Feed::default();
        let dm = |at: Option<u64>| DmChannel {
            channel_id: 3,
            name: "friend".into(),
            icon_url: None,
            last_message_at: at,
        };
        let time = |feed: &Feed| feed.dms()[0].channel.last_message_at;

        // the socket's list, from the join
        feed.set_dms("a", "Chat", "me", None, vec![dm(Some(1_000))]);
        // then the page's, which has seen nothing arrive yet
        feed.set_dms("a", "Chat", "me", None, vec![dm(None)]);

        assert_eq!(time(&feed), Some(1_000));
        assert!(feed.dm_active("a", 3));
        assert!(time(&feed) > Some(1_000));
        assert!(!feed.dm_active("a", 4));
        assert!(!feed.dm_active("b", 3));

        // a page cannot put its conversations ahead of everything with a time to come
        feed.set_dms("b", "Other", "me", None, vec![dm(Some(u64::MAX))]);

        assert!(feed.dms()[1].channel.last_message_at <= Some(now_ms()));
    }
}
