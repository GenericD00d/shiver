//! The registry saved in `servers.json`. Nothing secret lives here; credentials are in the keychain.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use shiver_core::model::{default_sound_volume, default_true};
pub use shiver_core::{
    is_same_origin,
    model::{sanitised_presets, ColorPreset, Colors, Folder, MutedChannel, MAX_SOUND_VOLUME},
    normalize_origin,
};

shiver_core::registry!(Registry, ServerEntry);

/// One rail entry. The same origin may appear more than once (several accounts on one server);
/// `id` is what identifies the entry everywhere, never the origin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerEntry {
    pub id: String,
    pub origin: String,
    pub name: String,
    #[serde(default)]
    pub icon_url: Option<String>,
    /// the username Shiver signs in with; absent when the user signs in on the server's own page
    #[serde(default)]
    pub identity: Option<String>,
    /// shown under the icon so several accounts on one server can be told apart
    #[serde(default)]
    pub account_label: Option<String>,
    #[serde(default)]
    pub folder_id: Option<String>,
    pub position: i32,
    /// raises (never removes) the websocket message size limit for a server the user trusts
    #[serde(default)]
    pub accept_any_size: bool,
    /// the generation of this entry's browser profile; replaced on log out so nothing carries over
    #[serde(default)]
    pub profile: Option<String>,
    /// the user let this server's page use the camera and microphone
    #[serde(default)]
    pub media_allowed: bool,
    /// which of its messages notify
    #[serde(default)]
    pub notify: shiver_core::model::NotifyLevel,
    /// the user chose Disconnect on the server's page: Shiver does not sign this entry in (and keeps
    /// its password) until the user signs in again, on the page or with Shiver's form
    #[serde(default)]
    pub disconnected: bool,
}

impl ServerEntry {
    /// What tells this account apart in lists: its label, else the username it signs in with.
    pub fn label(&self) -> String {
        self.account_label
            .clone()
            .or_else(|| self.identity.clone())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// background, accent, text, accent text and sidebar, flattened into the settings' own keys
    #[serde(flatten)]
    pub colors: Colors,
    /// colour sets the user saved, to switch between
    #[serde(default)]
    pub color_presets: Vec<ColorPreset>,
    /// Shiver plays the ping itself (so muted channels stay silent) instead of each page
    #[serde(default = "default_true")]
    pub notification_sounds: bool,
    /// a system notification for what reaches the feed while the window is not in front
    #[serde(default = "default_true")]
    pub desktop_notifications: bool,
    /// closing the window hides it to a tray icon, and servers stay connected
    #[serde(default)]
    pub close_to_tray: bool,
    /// the system starts Shiver at login, out of the way
    #[serde(default)]
    pub start_at_login: bool,
    /// percent; above 100 works because both Shiver and Sharkord synthesise sounds via Web Audio
    #[serde(default = "default_sound_volume")]
    pub sound_volume: u16,
    /// shrink the file card Sharkord draws under an image to its icon
    #[serde(default = "default_true")]
    pub minimise_attachments: bool,
    /// underline misspellings in a server's text boxes (off for a language the dictionary lacks)
    #[serde(default = "default_true")]
    pub spellcheck: bool,
    #[serde(default)]
    pub last_server_id: Option<String>,
    /// a global mute shortcut in Tauri accelerator form, e.g. `CommandOrControl+Shift+M`
    #[serde(default)]
    pub mute_hotkey: Option<String>,
    /// the one release the user asked not to be told about again
    #[serde(default)]
    pub skipped_update: Option<String>,
    /// how many servers keep a live page; the rest are watched over a socket
    #[serde(default = "default_pages_kept")]
    pub pages_kept: u8,
    /// sites whose links open without asking, each from one server's pages (`shiver_core::links`);
    /// replaces `trustedLinkSites` (trusted from every server), which is dropped
    #[serde(default)]
    pub trusted_links: Vec<shiver_core::links::TrustedLink>,
}

pub const DEFAULT_PAGES_KEPT: u8 = 3;
pub const MIN_PAGES_KEPT: u8 = 1;
pub const MAX_PAGES_KEPT: u8 = 20;

fn default_pages_kept() -> u8 {
    DEFAULT_PAGES_KEPT
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            colors: Colors::default(),
            color_presets: Vec::new(),
            notification_sounds: true,
            desktop_notifications: true,
            close_to_tray: false,
            start_at_login: false,
            sound_volume: default_sound_volume(),
            minimise_attachments: true,
            spellcheck: true,
            last_server_id: None,
            mute_hotkey: None,
            pages_kept: DEFAULT_PAGES_KEPT,
            skipped_update: None,
            trusted_links: Vec::new(),
        }
    }
}

impl Settings {
    /// Every field held to a valid, safe value; applied on the way in and out of the file.
    pub fn sanitised(mut self) -> Self {
        self.colors = self.colors.sanitised();
        self.color_presets = sanitised_presets(std::mem::take(&mut self.color_presets));
        self.sound_volume = self.sound_volume.min(MAX_SOUND_VOLUME);
        self.pages_kept = self.pages_kept.clamp(MIN_PAGES_KEPT, MAX_PAGES_KEPT);
        self
    }

    pub fn pages_kept(&self) -> usize {
        self.pages_kept.clamp(MIN_PAGES_KEPT, MAX_PAGES_KEPT) as usize
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Registry {
    #[serde(default)]
    pub servers: Vec<ServerEntry>,
    #[serde(default)]
    pub folders: Vec<Folder>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub muted: Vec<MutedChannel>,
    /// entry id -> per-channel unread counts when Shiver first saw that server. The badge counts
    /// only what arrives above this floor, so a server's old backlog is not "unread".
    #[serde(default)]
    pub baselines: HashMap<String, HashMap<i64, u32>>,
}

/// The registry as Shiver's own pages see it: without the floors, which only the core reads and
/// which grow with every channel of every server.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryView {
    pub servers: Vec<ServerEntry>,
    pub folders: Vec<Folder>,
    pub settings: Settings,
    pub muted: Vec<MutedChannel>,
}

impl Registry {
    pub fn view(&self) -> RegistryView {
        RegistryView {
            servers: self.servers.clone(),
            folders: self.folders.clone(),
            settings: self.settings.clone(),
            muted: self.muted.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALLOWED_KEY: &str = "";

    /// Every key in `servers.json`, nested ones included.
    fn keys(value: &serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => map.iter().for_each(|(key, value)| {
                out.push(key.clone());
                keys(value, out);
            }),
            serde_json::Value::Array(items) => items.iter().for_each(|value| keys(value, out)),
            _ => {}
        }
    }

    // AGENTS.md: tokens and passwords never in `servers.json`. A field that would hold one fails
    // here; ALLOWED_KEY is the push instance token, which signs nothing in (see its doc).
    #[test]
    fn the_registry_has_no_place_for_a_session_or_password() {
        let entry: ServerEntry = serde_json::from_value(serde_json::json!({
            "id": "a", "origin": "https://chat.example", "name": "Chat", "position": 0
        }))
        .unwrap();
        let registry = Registry {
            servers: vec![entry],
            ..Default::default()
        };
        let mut found = Vec::new();

        keys(&serde_json::to_value(&registry).unwrap(), &mut found);
        assert!(found.contains(&"origin".to_string()));
        for key in found.iter().filter(|key| key.as_str() != ALLOWED_KEY) {
            let lower = key.to_lowercase();

            assert!(
                !["token", "password", "session", "secret", "credential"]
                    .iter()
                    .any(|word| lower.contains(word)),
                "servers.json would hold {key}"
            );
        }
    }

    #[test]
    fn colours_stay_top_level_keys_of_the_settings() {
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "themeColor": "#1a1a1e",
            "accentColor": "#efeff1",
            "sidebarColor": "#121214",
            "closeToTray": true
        }))
        .unwrap();

        assert_eq!(settings.colors.sidebar_color.as_deref(), Some("#121214"));
        assert!(settings.close_to_tray);

        let saved = serde_json::to_value(&settings).unwrap();

        assert_eq!(saved["themeColor"], "#1a1a1e");
        assert_eq!(saved["accentTextColor"], serde_json::Value::Null);
        assert!(saved.get("colors").is_none());
    }
}
