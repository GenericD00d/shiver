//! The one webview, and what it is showing.
//!
//! Android gives a window a single webview, so Shiver is a switcher: the webview shows either
//! Shiver's own pages or one server's client, and opening a server is a navigation. The session
//! travels in a `#shiver-seed=` fragment the document-start script removes before page scripts run
//! (see `mobile/bridge/document-start.ts`). The bridge runs after load; anything it reads back out
//! of a page is a request, never trusted state.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use shiver_core::LockExt;
use tauri::{window::Color, AppHandle, Emitter, Manager, Url, WebviewWindow};

pub use shiver_core::limit::Openings;

use crate::{
    error::{Core, Error, Result},
    inbox,
    model::{is_same_origin, ServerEntry, Settings, MAX_SOUND_VOLUME},
    store::{RegistryStore, Store},
};

pub const MAIN_WINDOW: &str = "main";

const BRIDGE_SOURCE: &str = include_str!("../generated/bridge.js");

/// Runs at document start in every page: takes the seeded session out of the URL and applies
/// Sharkord's light/dark class before first paint. Built from `mobile/bridge/document-start.ts`.
const DOCUMENT_START: &str = include_str!("../generated/document-start.js");

/// The fragment parameter `DOCUMENT_START` reads the session from (`SEED_PARAM` in shared/web).
const SEED_PARAM: &str = "shiver-seed";

fn seed_key() -> &'static str {
    static KEY: OnceLock<String> = OnceLock::new();

    KEY.get_or_init(|| uuid::Uuid::new_v4().simple().to_string())
}

/// HMAC-SHA256 of the page's origin, keyed with the per-launch secret. `document-start.ts`
/// computes the same (`seedKeyFor` in `shared/web/seed-key.ts`); both tests share one vector.
fn seed_key_for(secret: &str, url: &Url) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");

    mac.update(url.origin().ascii_serialization().as_bytes());
    format!("{:x}", mac.finalize().into_bytes())
}

pub fn document_start() -> String {
    // serialised like every value evaluated into a page, though the key is only ever hex
    format!(
        "(function(SHIVER_SEED_KEY){{{DOCUMENT_START}\n}})({});",
        Value::from(seed_key())
    )
}

pub fn without_seed(url: &Url) -> Url {
    let mut url = url.clone();

    if url
        .fragment()
        .is_some_and(|fragment| fragment.contains(SEED_PARAM))
    {
        url.set_fragment(None);
    }

    url
}

const MAX_PAGE_STATE_BYTES: usize = 64 * 1024;

#[derive(Default)]
struct ShowingState {
    /// where Shiver's own pages are; first write wins (dev server and app URL differ)
    home: Option<String>,
    /// the entry on screen, if any
    server: Option<String>,
    loaded: bool,
    /// a page Shiver did not open is loading (a step through history), on its way home
    stray: bool,
    /// open the conversation with this user on arrival (consumed once)
    pending_dm_user: Option<String>,
    /// the conversation to open on the next server opened, if it is this entry (from the screens
    /// over a page, which reach a server through Shiver's page)
    queued_dm: Option<(String, String)>,
    /// when each server was last left
    left: HashMap<String, Instant>,
    /// when Shiver went to the background (Android's `onPause`), while it is there
    background_since: Option<Instant>,
    /// counts servers asked for, so one that waited for its turn can tell a newer choice was made
    opening: u64,
    /// counts server pages set loading, so a later check can tell it is still the same load
    loads: u64,
}

/// Where Shiver's own pages live and which server the webview is on.
#[derive(Default)]
pub struct Showing(Mutex<ShowingState>);

impl Showing {
    pub fn set_home_if_unset(&self, url: String) {
        self.0.locked().home.get_or_insert(url);
    }

    pub fn home(&self) -> Option<String> {
        self.0.locked().home.clone()
    }

    pub fn set_server(&self, entry_id: Option<String>) {
        let mut state = self.0.locked();

        if let Some(previous) = state
            .server
            .take()
            .filter(|previous| entry_id.as_ref() != Some(previous))
        {
            state.left.insert(previous, Instant::now());
        }

        state.server = entry_id;
        state.loaded = false;
        state.stray = false;
        state.loads += 1;
    }

    pub fn set_stray(&self) {
        self.0.locked().stray = true;
    }

    /// Whether Shiver's own page is what the webview shows (or is loading).
    pub fn at_home(&self) -> bool {
        let state = self.0.locked();

        state.server.is_none() && !state.stray
    }

    pub fn set_loaded(&self) {
        self.0.locked().loaded = true;
    }

    /// Which load is under way while a server page is loading: the same until another starts,
    /// even of the same server.
    pub fn loading_ticket(&self) -> Option<u64> {
        let state = self.0.locked();

        (state.server.is_some() && !state.loaded).then_some(state.loads)
    }

    pub fn server(&self) -> Option<String> {
        self.0.locked().server.clone()
    }

    /// Starts opening a server; the ticket says whether this is still the latest one asked for.
    pub fn begin_opening(&self) -> u64 {
        let mut state = self.0.locked();

        state.opening += 1;
        state.opening
    }

    pub fn still_opening(&self, ticket: u64) -> bool {
        self.0.locked().opening == ticket
    }

    /// Holds back the core's own connection to a server for the grace given to one just left (the
    /// one about to open at launch: its page will have its own).
    pub fn hold_back(&self, entry_id: &str) {
        self.0
            .locked()
            .left
            .insert(entry_id.to_string(), Instant::now());
    }

    /// Records Shiver going to the background or coming back.
    #[cfg_attr(not(mobile), allow(dead_code))]
    pub fn set_background(&self, background: bool) {
        let mut state = self.0.locked();

        state.background_since =
            background.then(|| state.background_since.unwrap_or_else(Instant::now));
    }

    pub fn in_background(&self) -> bool {
        self.0.locked().background_since.is_some()
    }

    /// The server whose own page keeps it up to date: the one in the webview, until Shiver has been
    /// in the background for `grace` (a page nobody sees posts no notifications).
    pub fn kept_by_page(&self, grace: Duration) -> Option<String> {
        let state = self.0.locked();

        if state
            .background_since
            .is_some_and(|since| since.elapsed() >= grace)
        {
            return None;
        }

        state.server.clone()
    }

    /// The servers left less than `grace` ago, with how much of it remains for each.
    pub fn just_left(&self, grace: Duration) -> HashMap<String, Duration> {
        let mut state = self.0.locked();

        state.left.retain(|_, at| at.elapsed() < grace);
        state
            .left
            .iter()
            .map(|(entry_id, at)| (entry_id.clone(), grace.saturating_sub(at.elapsed())))
            .collect()
    }

    pub fn set_pending_dm_user(&self, user: Option<String>) {
        self.0.locked().pending_dm_user = user;
    }

    pub fn take_pending_dm_user(&self) -> Option<String> {
        self.0.locked().pending_dm_user.take()
    }

    /// Opens the conversation with `user` (or none) once `entry_id` is next opened.
    pub fn queue_dm(&self, entry_id: &str, user: Option<String>) {
        self.0.locked().queued_dm = user.map(|user| (entry_id.to_string(), user));
    }

    /// The conversation queued for `entry_id`; any queued is dropped either way.
    pub fn take_queued_dm(&self, entry_id: &str) -> Option<String> {
        self.0
            .locked()
            .queued_dm
            .take()
            .filter(|(queued, _)| queued == entry_id)
            .map(|(_, user)| user)
    }

    /// Whether `entry_id`'s page is the one on screen, loaded.
    fn has_loaded(&self, entry_id: &str) -> bool {
        let state = self.0.locked();

        state.loaded && state.server.as_deref() == Some(entry_id)
    }
}

/// Marks every channel read in Sharkord's own state, when `entry`'s page is the one on screen.
pub fn mark_all_read_in_page(app: &AppHandle, entry: &ServerEntry) {
    if app.state::<Showing>().server().as_deref() != Some(entry.id.as_str()) {
        return;
    }

    let Ok(window) = main_window(app) else {
        return;
    };

    // checked again in the page: it may have moved on meanwhile
    let _ = window.eval(format!(
        "if (location.origin === {} && window.__SHIVER_MARK_ALL_READ__) window.__SHIVER_MARK_ALL_READ__();",
        json!(entry.origin)
    ));
}

/// Hands the page on screen a mute list the core's own connection read from the plugin, which is newer
/// than the one the page loaded with: the core reads the page's list back (`read_mutes`), and would
/// take the old one again.
pub fn set_muted_in_page(app: &AppHandle, entry_id: &str, muted: &[i64]) {
    let showing = app.state::<Showing>().server().as_deref() == Some(entry_id);
    let origin = app
        .state::<Store>()
        .registry()
        .server(entry_id)
        .map(|server| server.origin.clone());

    let (true, Some(origin), Ok(window)) = (showing, origin, main_window(app)) else {
        return;
    };

    // checked again in the page: it may have moved on meanwhile
    let _ = window.eval(format!(
        "if (location.origin === {} && window.__SHIVER_SET_MUTED__) window.__SHIVER_SET_MUTED__({});",
        json!(origin),
        json!(muted)
    ));
}

/// Opens the conversation with `user` in `entry`'s page, when that is the page on screen and
/// loaded; otherwise false, and nothing is done.
pub fn open_dm_in_page(app: &AppHandle, entry: &ServerEntry, user: &str) -> bool {
    if !app.state::<Showing>().has_loaded(&entry.id) {
        return false;
    }

    let Ok(window) = main_window(app) else {
        return false;
    };

    // checked again in the page: it may have moved on meanwhile
    window
        .eval(format!(
            "if (location.origin === {} && window.__SHIVER_OPEN_DM__) window.__SHIVER_OPEN_DM__({});",
            json!(entry.origin),
            json!(user)
        ))
        .is_ok()
}

/// Tells Shiver's own page something, but only while it is on screen: the one webview keeps the
/// page's listeners across navigations, so an event sent while a server's page is up would be
/// evaluated in that page. Shiver's page re-reads everything when it next loads.
pub fn emit_home(app: &AppHandle, event: &str, payload: impl Serialize + Clone) {
    // and to the screens over a server's page, which have no listeners in it
    crate::overlay::emit(app, event, &payload);

    if app.state::<Showing>().at_home() {
        let _ = app.emit(event, payload);
    }
}

pub fn main_window(app: &AppHandle) -> Result<WebviewWindow> {
    app.get_webview_window(MAIN_WINDOW)
        .ok_or_else(|| Error::Webview("The Shiver window is not open".into()))
}

/// Navigates to a server's client, seeding `token` through the URL fragment when there is one.
pub fn show_server(app: &AppHandle, entry: &ServerEntry, token: Option<&str>) -> Result<()> {
    let window = main_window(app)?;
    let mut url = Url::parse(&entry.origin)
        .map_err(|_| Core::InvalidOrigin(format!("'{}' is not a valid address", entry.origin)))?;

    if let Some(token) = token.filter(|token| !token.is_empty()) {
        let encoded: String = url::form_urlencoded::byte_serialize(token.as_bytes()).collect();

        let key = seed_key_for(seed_key(), &url);

        url.set_fragment(Some(&format!("{SEED_PARAM}={key}.{encoded}")));
    }

    app.state::<Showing>().set_server(Some(entry.id.clone()));

    Ok(window.navigate(url)?)
}

/// Returns to Shiver's page saying the server on screen could not be opened.
pub fn show_failed(app: &AppHandle) {
    if let Some(id) = app.state::<Showing>().server() {
        go_home(app, Some(&format!("failed={id}")));
    }
}

/// Sends the webview to Shiver's own page, with a fragment for it to act on.
pub fn go_home(app: &AppHandle, fragment: Option<&str>) {
    let Some(Ok(mut url)) = app.state::<Showing>().home().map(|home| Url::parse(&home)) else {
        return;
    };

    url.set_fragment(fragment);

    let app = app.clone();

    tauri::async_runtime::spawn(async move {
        if let Ok(window) = main_window(&app) {
            let _ = window.navigate(url);
        }
    });
}

/// Everything one server page is handed when the bridge is installed in it: its own entry's, and
/// nothing about the user's other servers.
pub struct PageContext<'a> {
    pub entry: &'a ServerEntry,
    pub settings: &'a Settings,
    /// channel ids muted on this entry
    pub muted: &'a [i64],
    /// this entry's own session, never another's (used by the bridge to reconnect)
    pub session: Option<&'a str>,
    /// the unread floor to share with the user's other devices through the companion plugin
    pub read_floor: Option<&'a HashMap<i64, u32>>,
    /// this entry's own push endpoint, for the plugin's relay
    pub push_endpoint: Option<&'a str>,
    /// endpoints the plugin should forget
    pub retired_push_endpoints: &'a [String],
}

/// Evaluates the bridge in a server page that has just finished loading.
pub fn install_bridge(app: &AppHandle, page: PageContext<'_>) {
    let Ok(window) = main_window(app) else {
        return;
    };

    let showing = app.state::<Showing>();

    let Some(home) = showing.home() else {
        return;
    };

    let config = json!({
        "entryId": page.entry.id,
        "origin": page.entry.origin,
        "serverName": page.entry.name,
        "theme": theme_payload(page.settings),
        "muted": page.muted,
        "soundVolume": page.settings.sound_volume.min(MAX_SOUND_VOLUME),
        "minimiseAttachments": page.settings.minimise_attachments,
        // JSON keys are strings; read back by `parse_shared_floor` in sharkord-client
        "readFloor": page.read_floor.map(|floor| {
            floor.iter().map(|(channel, count)| (channel.to_string(), *count)).collect::<HashMap<_, _>>()
        }),
        // the page has no IPC, so going back is a navigation to here
        "home": home,
        "pushEndpoint": page.push_endpoint,
        "retiredPushEndpoints": page.retired_push_endpoints,
        "openDmUser": showing.take_pending_dm_user(),
        "session": page.session,
    });

    // checked again in the page: the webview may have moved on since the load this answers
    let _ = window.eval(format!(
        "if (location.origin === {}) {{\nwindow.__SHIVER__ = {config};\n{BRIDGE_SOURCE}\n}}",
        json!(page.entry.origin)
    ));
}

/// Polled by `inbox::watch_mutes`: reads the page's mutes and queued outside links (a read on
/// departure would be torn down by the navigation before it answered).
const READ_SCRIPT: &str = "JSON.stringify({     muted: window.__SHIVER_MUTED__ ? window.__SHIVER_MUTED__() : null,     open: window.__SHIVER_OPEN__ ? window.__SHIVER_OPEN__() : null,     seen: window.__SHIVER_SEEN__ ? window.__SHIVER_SEEN__() : null,     dms: window.__SHIVER_DMS__ ? window.__SHIVER_DMS__() : null,     cleared: window.__SHIVER_CLEARED__ ? window.__SHIVER_CLEARED__() : null,     userDisconnected: window.__SHIVER_DISCONNECTED__ ? window.__SHIVER_DISCONNECTED__() : false,     signedIn: window.__SHIVER_SIGNED_IN__ ? window.__SHIVER_SIGNED_IN__() : false,     plugin: window.__SHIVER_PLUGIN_STATE__ ? window.__SHIVER_PLUGIN_STATE__() : null })";

#[derive(Default, Deserialize)]
struct PageState {
    muted: Option<Vec<i64>>,
    #[serde(default, deserialize_with = "null_as_default")]
    open: Vec<String>,
    /// `[channel id, time]` of the latest message the page's connection heard in each channel
    #[serde(default, deserialize_with = "null_as_default")]
    seen: Vec<(i64, f64)>,
    /// the page's conversations, when they changed since the last read
    #[serde(default)]
    dms: Option<Vec<inbox::PageDm>>,
    /// retired push endpoints the plugin has confirmed clearing
    #[serde(default, deserialize_with = "null_as_default")]
    cleared: Vec<String>,
    /// the user chose Disconnect in the page's server menu, so this connect form is theirs, not a
    /// refused session (`inbox::disconnected_by_user`)
    #[serde(
        default,
        rename = "userDisconnected",
        deserialize_with = "null_as_default"
    )]
    user_disconnected: bool,
    /// signed in: past the connect form, with its own user known
    #[serde(default, rename = "signedIn", deserialize_with = "null_as_default")]
    signed_in: bool,
    /// the companion plugin's version, `""` for none, or absent before the page has joined
    #[serde(default)]
    plugin: Option<String>,
}

fn null_as_default<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(
    deserializer: D,
) -> std::result::Result<T, D::Error> {
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

pub fn read_mutes(app: &AppHandle, entry_id: &str) {
    let Ok(window) = main_window(app) else {
        return;
    };

    let handle = app.clone();
    let entry_id = entry_id.to_string();

    let _ = window.eval_with_callback(READ_SCRIPT, move |raw| {
        let Some(state) = read_page_state(&raw) else {
            return;
        };

        let (app, entry_id) = (handle.clone(), entry_id.clone());

        // off the callback thread: what follows ends in an `eval`, which deadlocks from here
        std::thread::spawn(move || apply_page_state(&app, &entry_id, state));
    });
}

/// The page's answer to `READ_SCRIPT`, size-capped and parsed into typed fields; anything else is
/// refused. JSON-encoded twice: the result is a string holding the object.
fn read_page_state(raw: &str) -> Option<PageState> {
    if raw.len() > MAX_PAGE_STATE_BYTES {
        return None;
    }

    let Ok(Value::String(body)) = serde_json::from_str::<Value>(raw) else {
        return None;
    };

    serde_json::from_str(&body).ok()
}

fn apply_page_state(app: &AppHandle, entry_id: &str, state: PageState) {
    // the user's own Disconnect keeps Shiver out until they sign in again, which signing in on the
    // page counts as; staying out wins if a page claims both
    if state.user_disconnected {
        inbox::disconnected_by_user(app, entry_id);
    } else if state.signed_in {
        inbox::signed_in_on_page(app, entry_id);
    }

    // what the page says the user opened away from it; opened only if the user agrees
    let server = app
        .state::<Store>()
        .registry()
        .server(entry_id)
        .map(|server| server.name.clone());

    for url in app
        .state::<Openings>()
        .grant(entry_id, &state.open)
        .iter()
        .filter_map(|address| Url::parse(address).ok())
    {
        crate::ask_to_open(app, entry_id, server.as_deref().unwrap_or("A server"), &url);
    }

    // a claim about its own server only: at most, a page gets its own user offered push for it
    if let Some(plugin) = reported_plugin(state.plugin.as_deref()) {
        inbox::plugin_seen(app, entry_id, plugin);
    }

    if let Some(channels) = state.muted {
        inbox::replace_mutes(app, entry_id, &channels);
    }

    if let Some(dms) = state.dms {
        inbox::page_dms(app, entry_id, dms);
    }

    inbox::messages_seen(app, entry_id, &state.seen);

    if !state.cleared.is_empty() {
        let _ = app.state::<Store>().update(|registry| {
            if let Some(server) = registry.server_mut(entry_id) {
                server
                    .retired_push_endpoints
                    .retain(|endpoint| !state.cleared.contains(endpoint));
            }

            Ok(())
        });
    }
}

/// Whether the webview may navigate to `target`; records home on the very first navigation (which
/// is Shiver's own page loading, before anything else could).
pub fn is_allowed(app: &AppHandle, target: &Url, server_origin: Option<&str>) -> bool {
    let showing = app.state::<Showing>();
    let home = showing.home();
    let allowed = navigation_allowed(home.as_deref(), server_origin, target);

    if home.is_none() && server_origin.is_none() {
        showing.set_home_if_unset(target.to_string());
    }

    allowed
}

/// The open server's origin and Shiver's own pages are allowed; anything else belongs in the
/// browser. Before home is known, only Shiver's own page can be loading.
pub fn navigation_allowed(home: Option<&str>, server_origin: Option<&str>, target: &Url) -> bool {
    if server_origin.is_some_and(|origin| is_same_origin(origin, target)) {
        return true;
    }

    home.is_none_or(|home| same_place(home, target))
}

/// Same scheme, host and port as Shiver's home.
fn same_place(home: &str, target: &Url) -> bool {
    Url::parse(home).is_ok_and(|home| {
        home.scheme() == target.scheme()
            && home.host_str() == target.host_str()
            && home.port_or_known_default() == target.port_or_known_default()
    })
}

/// Called when Shiver's own page starts loading in the main frame: going back from a server is a
/// plain navigation that runs no command, so this is where the webview stops showing a server (and
/// `sync` gives that server a background socket again).
pub fn landed_home(app: &AppHandle) {
    let showing = app.state::<Showing>();

    if showing.at_home() {
        return;
    }

    showing.set_server(None);
    inbox::sync(app);
}

pub fn is_home(app: &AppHandle, target: &Url) -> bool {
    app.state::<Showing>()
        .home()
        .is_some_and(|home| same_place(&home, target))
}

/// The webview's own background (shown between documents, white by default on Android), taken
/// from the user's theme colour.
pub fn background_color(settings: &Settings) -> Color {
    let [r, g, b] = shiver_core::model::rgb(&settings.colors.theme_color).unwrap_or([0x0a; 3]);

    Color(r, g, b, 0xff)
}

fn theme_payload(settings: &Settings) -> Value {
    shiver_core::model::theme_payload(&settings.colors)
}

/// Applies the colours, sound volume and attachment cards to a loaded server page, in place.
pub fn settings_script(settings: &Settings) -> String {
    format!(
        concat!(
            "window.__SHIVER_SET_THEME__ && window.__SHIVER_SET_THEME__({});",
            "window.__SHIVER_SET_SOUND_VOLUME__ && window.__SHIVER_SET_SOUND_VOLUME__({});",
            "window.__SHIVER_SET_ATTACHMENT_CARDS__ && window.__SHIVER_SET_ATTACHMENT_CARDS__({});"
        ),
        theme_payload(settings),
        json!(settings.sound_volume.min(MAX_SOUND_VOLUME)),
        json!(settings.minimise_attachments)
    )
}

/// The plugin a page reported: `Some(None)` for none, `Some(Some(version))`, or `None` when it said
/// nothing yet or named a version too odd to keep.
fn reported_plugin(reported: Option<&str>) -> Option<Option<String>> {
    match reported? {
        "" => Some(None),
        version if sharkord_client::plausible_plugin_version(version) => {
            Some(Some(version.to_string()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(value: &str) -> Url {
        Url::parse(value).expect("a url")
    }

    #[test]
    fn the_document_start_script_seeds_and_themes_without_reaching_shiver() {
        // a clean checkout compiles against a placeholder until `bun run build:bridge` has run
        if DOCUMENT_START.starts_with("/* not built yet") {
            return;
        }

        let script = document_start();

        assert!(script.contains(seed_key()) && !DOCUMENT_START.contains(seed_key()));

        for needed in [
            SEED_PARAM,
            "SHIVER_SEED_KEY",
            "vite-ui-theme",
            "prefers-color-scheme",
            "MutationObserver",
            "__SHIVER_SESSION_SHIM__",
        ] {
            assert!(
                DOCUMENT_START.contains(needed),
                "the script should mention {needed}"
            );
        }

        for forbidden in ["__TAURI", "invoke", "fetch(", "XMLHttpRequest", "eval("] {
            assert!(
                !DOCUMENT_START.contains(forbidden),
                "the script must not contain {forbidden}"
            );
        }
    }

    #[test]
    fn a_pages_plugin_report_is_kept_only_when_plain() {
        assert_eq!(reported_plugin(None), None);
        assert_eq!(reported_plugin(Some("")), Some(None));
        assert_eq!(reported_plugin(Some("0.3.2")), Some(Some("0.3.2".into())));
        assert_eq!(reported_plugin(Some("<img src=x>")), None);
        assert_eq!(reported_plugin(Some(&"9".repeat(33))), None);
    }

    #[test]
    fn page_state_is_size_capped_and_parsed_into_typed_fields() {
        let encode = |body: &str| serde_json::to_string(body).unwrap();

        let state = read_page_state(&encode(r#"{"muted":[3],"signedIn":true}"#)).unwrap();
        assert_eq!(state.muted, Some(vec![3]));
        assert!(state.signed_in);
        // wrong types, non-JSON and an object not wrapped in a string are refused, not coerced
        assert!(read_page_state(&encode(r#"{"muted":"all"}"#)).is_none());
        assert!(read_page_state("alert(1)").is_none());
        assert!(read_page_state(r#"{"signedIn":true}"#).is_none());

        // over the cap, refused before parsing, though it would parse
        let padding = " ".repeat(MAX_PAGE_STATE_BYTES);
        assert!(read_page_state(&encode(&format!("{{{padding}}}"))).is_none());
    }

    #[test]
    fn seed_keys_are_per_origin() {
        let key = |value| seed_key_for("secret", &url(value));

        assert_eq!(
            key("https://chat.example.com/a"),
            // the same vector as shared/web/seed-key.test.ts
            "0ae7efbc5b8f6a54a87aef499c9c6d7593400a074e0257b2b0ec313b1ef0abde"
        );
        assert_eq!(
            key("https://chat.example.com:443"),
            key("https://chat.example.com")
        );
        assert_ne!(
            key("https://chat.example.com"),
            key("https://other.example.com")
        );
    }

    #[test]
    fn a_seed_never_leaves_in_a_url() {
        let seeded = url("https://sso.example.com/login#shiver-seed=secret");

        assert_eq!(
            without_seed(&seeded).as_str(),
            "https://sso.example.com/login"
        );
        assert_eq!(
            without_seed(&url("https://example.com/a#part")).as_str(),
            "https://example.com/a#part"
        );
    }

    #[test]
    fn only_a_server_still_loading_is_loading() {
        let showing = Showing::default();

        assert!(showing.loading_ticket().is_none());
        showing.set_server(Some("a".into()));
        assert!(showing.loading_ticket().is_some());
        showing.set_loaded();
        assert!(showing.loading_ticket().is_none());
        showing.set_server(Some("b".into()));
        assert!(showing.loading_ticket().is_some());

        // the same server loading again is another load
        let ticket = showing.loading_ticket();

        showing.set_server(Some("b".into()));
        assert!(showing.loading_ticket().is_some());
        assert_ne!(showing.loading_ticket(), ticket);
    }

    #[test]
    fn home_is_only_home_while_nothing_else_is_on_its_way() {
        let showing = Showing::default();

        assert!(showing.at_home());
        showing.set_stray();
        assert!(!showing.at_home());
        showing.set_server(None);
        assert!(showing.at_home());
        showing.set_server(Some("a".into()));
        assert!(!showing.at_home());
    }

    #[test]
    fn every_server_left_is_remembered_for_its_grace() {
        let showing = Showing::default();
        let grace = Duration::from_secs(30);
        let left = |grace| {
            let mut ids: Vec<String> = showing.just_left(grace).into_keys().collect();

            ids.sort();
            ids
        };

        showing.set_server(Some("a".into()));
        assert!(left(grace).is_empty());
        showing.set_server(None);
        assert_eq!(left(grace), ["a"]);
        showing.set_server(Some("b".into()));
        showing.set_server(None);
        assert_eq!(left(grace), ["a", "b"]);
        assert!(left(Duration::ZERO).is_empty());
    }

    #[test]
    fn an_unreadable_setting_still_paints_dark() {
        let mut settings = Settings::default();

        settings.colors.theme_color = "rgb(255, 0, 0)".into();

        assert_eq!(background_color(&settings), Color(0x0a, 0x0a, 0x0a, 0xff));
    }

    #[test]
    fn navigation_is_pinned_to_home_and_the_open_server() {
        let home = Some("http://localhost:1421/");
        let server = Some("https://chat.example.com");

        // before home is known, the first navigation is Shiver's own
        assert!(navigation_allowed(
            None,
            None,
            &url("http://localhost:1421/")
        ));
        assert!(navigation_allowed(
            home,
            None,
            &url("http://localhost:1421/index.html")
        ));
        assert!(navigation_allowed(
            home,
            server,
            &url("https://chat.example.com/channels/1")
        ));
        assert!(navigation_allowed(
            home,
            server,
            &url("http://localhost:1421/")
        ));

        assert!(!navigation_allowed(
            home,
            server,
            &url("https://elsewhere.example.com/")
        ));
        assert!(!navigation_allowed(
            Some("http://tauri.localhost/"),
            None,
            &url("http://localhost:1421/")
        ));
        assert!(!navigation_allowed(
            home,
            None,
            &url("http://localhost:1420/")
        ));
    }

    #[test]
    fn pending_requests_are_consumed_once_and_home_is_written_once() {
        let showing = Showing::default();

        showing.set_pending_dm_user(Some("ana".into()));
        assert_eq!(showing.take_pending_dm_user().as_deref(), Some("ana"));
        assert_eq!(showing.take_pending_dm_user(), None);

        showing.queue_dm("a", Some("ana".into()));
        assert_eq!(showing.take_queued_dm("b"), None);
        assert_eq!(showing.take_queued_dm("a"), None);
        showing.queue_dm("a", Some("ana".into()));
        assert_eq!(showing.take_queued_dm("a").as_deref(), Some("ana"));

        showing.set_home_if_unset("http://localhost:1421/".into());
        showing.set_home_if_unset("http://tauri.localhost/".into());
        assert_eq!(showing.home().as_deref(), Some("http://localhost:1421/"));
    }

    #[test]
    fn the_pages_word_on_its_session_arrives_under_the_bridges_names() {
        let state: PageState = serde_json::from_str(r#"{"muted":null}"#).unwrap();

        assert!(!state.user_disconnected && !state.signed_in);

        let state: PageState =
            serde_json::from_str(r#"{"userDisconnected":true,"signedIn":null}"#).unwrap();

        assert!(state.user_disconnected && !state.signed_in);

        let state: PageState = serde_json::from_str(r#"{"signedIn":true}"#).unwrap();

        assert!(state.signed_in);
        // and the names the read script asks the bridge for
        for hook in [
            "__SHIVER_DISCONNECTED__",
            "__SHIVER_SIGNED_IN__",
            "userDisconnected",
            "signedIn",
        ] {
            assert!(
                READ_SCRIPT.contains(hook),
                "the read script should ask for {hook}"
            );
        }
    }

    #[test]
    fn a_page_state_tolerates_missing_and_null_fields() {
        let state: PageState = serde_json::from_str(r#"{"muted":null,"open":null}"#).unwrap();

        assert!(state.muted.is_none() && state.open.is_empty());

        let state: PageState = serde_json::from_str(r#"{"muted":[3]}"#).unwrap();

        assert_eq!(state.muted, Some(vec![3]));
        assert!(state.seen.is_empty());

        // as `__SHIVER_SEEN__` answers in a real Sharkord page (checked against one)
        let state: PageState = serde_json::from_str(
            r#"{"muted":null,"open":[],"seen":[[10,1790875224931],[8,1790864397385]]}"#,
        )
        .unwrap();

        assert_eq!(
            state.seen,
            vec![(10, 1_790_875_224_931.0), (8, 1_790_864_397_385.0)]
        );
        assert!(state.dms.is_none());

        // and the conversations, as the bridge hands them over once the page has joined
        let state: PageState = serde_json::from_str(
            r#"{"muted":[],"open":[],"seen":[[8,1790875262737]],
                "dms":[{"channelId":8,"name":"Elda97","iconUrl":null},{"channelId":9,"name":"IdaSipes","iconUrl":"https://a.example.com/public/i.png"}]}"#,
        )
        .unwrap();
        let dms = state.dms.unwrap();

        assert_eq!(
            dms.iter()
                .map(|dm| (dm.channel_id, dm.name.as_str()))
                .collect::<Vec<_>>(),
            vec![(8, "Elda97"), (9, "IdaSipes")]
        );
        assert!(dms[0].icon_url.is_none() && dms[1].icon_url.is_some());
    }
}
