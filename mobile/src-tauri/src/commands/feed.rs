//! Unread counts and the DM list.

use tauri::{AppHandle, State};

use super::entry_of;
use crate::{
    error::Result,
    inbox::{self, Inbox},
    store::Store,
    webview,
};

#[tauri::command]
pub fn unread_counts(inbox: State<'_, Inbox>) -> std::collections::HashMap<String, u32> {
    inbox.unread()
}

/// Every server's conversations. Only Shiver's own pages can call this, so no server learns who the
/// user talks to on the others.
#[tauri::command]
pub fn list_dms(store: State<'_, Store>, inbox: State<'_, Inbox>) -> Vec<inbox::DmEntry> {
    inbox::collect_dms(&store.registry().servers, &inbox.dms(), &inbox.dm_times())
}

/// "Mark all as read" from a server's rail menu: the badge, and Sharkord's own state if its page is
/// on screen.
#[tauri::command]
pub fn mark_server_read(app: AppHandle, store: State<'_, Store>, id: String) -> Result<()> {
    let entry = entry_of(&store, &id)?;

    webview::mark_all_read_in_page(&app, &entry);
    inbox::mark_read(&app, &id);

    Ok(())
}
