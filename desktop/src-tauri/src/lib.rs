mod badge;
mod badges;
mod commands;
mod deep_link;
mod drain;
#[cfg(feature = "e2e")]
mod e2e;
mod error;
mod feed;
mod hotkey;
mod logs;
mod model;
mod notify;
mod page_hotkeys;
mod permissions;
mod secrets;
mod session;
mod store;
mod tray;
mod update;
mod voice;
mod watch;
mod webviews;

use tauri::{Emitter, Manager};

use crate::{
    drain::Readiness,
    feed::Feed,
    session::Recovery,
    store::{RegistryStore, Store},
    voice::VoiceState,
    watch::Watcher,
    webviews::ActiveServer,
};

/// Shows why Shiver could not start (a Windows GUI app has no console for stderr), then exits.
fn report_failed_start(error: tauri::Error) -> ! {
    let message = format!("Shiver could not start: {error}");

    log::error!("{message}");

    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
        use windows_core::HSTRING;

        // SAFETY: two valid, NUL-terminated strings and no owner window
        unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(message.as_str()),
                &HSTRING::from("Shiver"),
                MB_ICONERROR,
            )
        };
    }

    std::process::exit(1);
}

fn only_shiver_chrome(
    handler: impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static,
) -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    move |invoke| {
        if webviews::is_shiver_chrome(invoke.message.webview_ref().label()) {
            return handler(invoke);
        }

        invoke
            .resolver
            .reject("Only Shiver's own pages can call Shiver");

        true
    }
}

/// A plugin set up for Rust alone. tauri-plugin-dialog's page script replaces `alert` and `confirm`
/// in every webview, server pages included, with calls no page may make, so there `alert` did
/// nothing and `confirm` answered yes at once; tauri-plugin-notification's replaces
/// `Notification`, which the bridge needs for itself. Shiver only uses either from Rust.
struct RustOnly<P>(P);

impl<R: tauri::Runtime, P: tauri::plugin::Plugin<R>> tauri::plugin::Plugin<R> for RustOnly<P> {
    fn name(&self) -> &'static str {
        self.0.name()
    }

    fn initialize(
        &mut self,
        app: &tauri::AppHandle<R>,
        config: serde_json::Value,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.0.initialize(app, config)
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // first, so a second launch hands over before anything else starts
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show(app)
        }))
        // the log file; Rust alone writes it
        .plugin(RustOnly(logs::plugin()))
        // after the single instance, which hands it a link that started a second one
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![tray::AT_LOGIN_ARG]),
        ))
        .plugin(tauri_plugin_opener::init())
        .plugin(RustOnly(tauri_plugin_dialog::init()))
        .plugin(RustOnly(tauri_plugin_notification::init()))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(only_shiver_chrome(tauri::generate_handler![
            commands::list_registry,
            commands::reset_media_permissions,
            commands::forget_password,
            update::install_update,
            update::available_update,
            update::skip_update,
            update::open_repository,
            update::check_for_update,
            logs::open_logs_folder,
            commands::check_server,
            commands::add_server,
            commands::remove_server,
            commands::reorder_servers,
            commands::set_server_folder,
            commands::rename_folder,
            commands::delete_folder,
            commands::set_folder_expanded,
            commands::select_server,
            commands::prepare_server,
            commands::voice_status,
            commands::voice_control,
            commands::show_shell,
            commands::app_version,
            commands::get_settings,
            commands::update_settings,
            commands::forget_trusted_links,
            commands::refresh_server_info,
            commands::sign_in_server,
            commands::log_out_server,
            commands::list_notifications,
            commands::list_dms,
            commands::feed_summary,
            commands::unread_counts,
            commands::set_accept_any_size,
            commands::set_notify_level,
            commands::mark_server_read,
            commands::mark_notifications_read,
            commands::clear_notifications,
            commands::set_channel_muted,
            commands::server_menu_facts,
            commands::toggle_popup,
            commands::close_popup,
            commands::dismiss_popup,
            commands::open_dm,
            commands::select_channel,
            commands::open_message,
            commands::exit_dm_split,
            commands::reorder_rail,
            commands::create_folder_with,
            commands::show_menu,
            deep_link::take_server_link,
        ]))
        .setup(|app| {
            let handle = app.handle();

            logs::start(handle);

            app.manage(store::load(handle)?);
            app.manage(ActiveServer::default());
            app.manage(sharkord_client::CheckedSessions::default());
            app.manage(shiver_core::limit::Joins::default());
            app.manage(Feed::default());
            app.manage(VoiceState::default());
            app.manage(Readiness::default());
            app.manage(Recovery::default());
            app.manage(shiver_core::jwt::Renewals::default());
            app.manage(drain::Broadcast::default());
            app.manage(drain::Mismatches::default());
            app.manage(drain::Stalls::default());
            app.manage(webviews::Openings::default());
            app.manage(update::Available::default());
            app.manage(Watcher::default());
            app.manage(watch::Missed::default());
            app.manage(watch::Plugins::default());
            app.manage(watch::Reported::default());
            app.manage(watch::ReadStates::default());
            app.manage(notify::Posted::default());
            app.manage(page_hotkeys::PageHotkeys::default());
            app.manage(deep_link::PendingLink::default());

            // folders left thin by an older Shiver, which never dissolved them
            let _ = app
                .state::<Store>()
                .update(|registry| Ok(registry.rail().prune_folders()));

            let mute_hotkey = app.state::<Store>().registry().settings.mute_hotkey.clone();

            hotkey::apply(handle, mute_hotkey.as_deref());
            hotkey::watch_front(handle);

            webviews::create_main_window(handle)?;
            tray::start(handle);
            webviews::prune_profiles(handle);
            drain::spawn(handle);
            crate::watch::sync(handle);

            update::start(handle);
            deep_link::start(handle);
            #[cfg(feature = "e2e")]
            e2e::start(handle);

            Ok(())
        })
        .on_menu_event(|app, event| {
            // a rail menu's item ids are `action:target` (`commands::show_menu`); the shell performs
            // the action. The tray's own items have no colon and are handled by the tray.
            let id = event.id().0.as_str();

            if id.contains(':') {
                let _ = app.emit_to(webviews::SHELL_WEBVIEW, "shiver://server-menu", id);
            }
        })
        .build(tauri::generate_context!())
        .unwrap_or_else(|error| report_failed_start(error))
        .run(|_app, _event| {
            // the dock icon brings back a window closed to the tray
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                tray::show(_app);
            }
        });
}
