//! Waking a closed Shiver through UnifiedPush: which servers may, and the distributor.

use tauri::{AppHandle, Manager, State};
use tauri_plugin_shiver_push::PushExt;

use crate::{
    error::{Error, Result},
    inbox::Inbox,
    store::Store,
};

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushStatus {
    /// package names of installed distributors
    pub distributors: Vec<String>,
    pub chosen: Option<String>,
    pub servers: Vec<PushServer>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushServer {
    pub id: String,
    pub name: String,
    pub wanted: bool,
    /// `off`, `waiting`, `ready`, `failed`, `no-plugin` or `checking` (see `server_state`)
    pub state: &'static str,
}

/// A server's row. `plugin` is the companion plugin's version as Shiver last saw it, from its page or
/// a background join: `None` before either, `Some(None)` when the server has none, which nothing
/// could wake the phone for. Only a server known to have it can be turned on.
fn server_state(
    wanted: bool,
    plugin: Option<Option<&str>>,
    ready: bool,
    failed: bool,
) -> &'static str {
    if plugin == Some(None) {
        "no-plugin"
    } else if !wanted && plugin.is_none() {
        "checking"
    } else if !wanted {
        "off"
    } else if ready {
        "ready"
    } else if failed {
        "failed"
    } else {
        "waiting"
    }
}

/// Whether the server is known to have the companion plugin.
pub fn has_plugin(app: &AppHandle, entry_id: &str) -> bool {
    matches!(app.state::<Inbox>().plugins().get(entry_id), Some(Some(_)))
}

/// What the notifications screen shows. No endpoint is returned, only whether one exists.
#[tauri::command]
pub fn push_status(app: AppHandle, store: State<'_, Store>) -> PushStatus {
    let (distributors, chosen) = app.shiver_push().distributors().unwrap_or_default();
    let push = app.state::<crate::push::Push>();
    let registry = store.registry();
    let plugins = app.state::<Inbox>().plugins();

    let servers = registry
        .servers
        .iter()
        .map(|server| {
            let wanted = registry.settings.push_servers.contains(&server.id);

            PushServer {
                id: server.id.clone(),
                name: server.name.clone(),
                wanted,
                state: server_state(
                    wanted,
                    plugins.get(&server.id).map(Option::as_deref),
                    push.endpoint(&server.id).is_some(),
                    push.has_failed(&server.id),
                ),
            }
        })
        .collect();

    PushStatus {
        distributors,
        chosen,
        servers,
    }
}

#[tauri::command]
pub async fn set_push_server(app: AppHandle, entry_id: String, wanted: bool) -> Result<()> {
    // the endpoint would be a topic at the distributor that nothing ever posts to
    if wanted && !has_plugin(&app, &entry_id) {
        return Err(Error::Webview(
            "This server doesn't have the Shiver plugin, or Shiver hasn't checked yet, so it can't wake your phone"
                .into(),
        ));
    }

    crate::push::set_wanted(&app, &entry_id, wanted)
}

/// Chooses a distributor and registers the chosen servers with it (answers arrive as events).
#[tauri::command]
pub fn set_push_distributor(app: AppHandle, distributor: String) -> Result<()> {
    crate::push::retire_endpoints(&app)?;

    app.shiver_push()
        .set_distributor(&distributor)
        .map_err(|error| Error::Webview(error.to_string()))?;

    crate::push::register_wanted(&app);

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::server_state;

    #[test]
    fn a_server_without_the_plugin_cannot_wake_the_phone() {
        assert_eq!(server_state(false, Some(None), false, false), "no-plugin");
        assert_eq!(server_state(true, Some(None), true, false), "no-plugin");
        // not known yet: it can't be turned on until it is, but one already on shows how it is going
        assert_eq!(server_state(false, None, false, false), "checking");
        assert_eq!(
            server_state(false, Some(Some("0.3.2")), false, false),
            "off"
        );
        assert_eq!(
            server_state(true, Some(Some("0.3.2")), true, false),
            "ready"
        );
        assert_eq!(server_state(true, None, false, true), "failed");
        assert_eq!(server_state(true, None, false, false), "waiting");
    }
}
