//! Shiver, rebuilt in Rust from the socket to the pixels. See README.md for what it is and how it
//! differs from the app this repo ships.

pub mod app;
pub mod html;
pub mod look;
pub mod net;
pub mod pictures;
pub mod proto;
mod screen;
pub mod secrets;
pub mod state;

/// Made by `slint-build` from `ui/`.
#[allow(clippy::all, clippy::pedantic)]
mod ui {
    slint::include_modules!();
}

/// A notice from the system, for a message that arrived while another window was in front.
#[cfg(not(target_os = "android"))]
fn notify(title: &str, text: &str, server: &str) {
    // the freedesktop body is markup; elsewhere it is plain
    let text = if cfg!(target_os = "linux") {
        text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
    } else {
        text.to_string()
    };
    let mut notice = notify_rust::Notification::new();

    notice.appname("Shiver Native").summary(&format!("{title} ({server})")).body(&text);

    // a D-Bus call, which may wait
    std::thread::spawn(move || {
        if let Err(error) = notice.show() {
            log::warn!("a notification could not be shown: {error}");
        }
    });
}

/// Android has none yet: see README.md.
#[cfg(target_os = "android")]
fn notify(_title: &str, _text: &str, _server: &str) {}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(android: slint::android::AndroidApp) {
    use slint::android::android_activity::{MainEvent, PollEvent};

    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("shiver")
            .with_max_level(log::LevelFilter::Info),
    );

    let Some(dir) = android.internal_data_path() else {
        log::error!("Android gave this app nowhere to keep its settings");

        return;
    };
    let ready = slint::android::init_with_event_listener(android, |event| match event {
        PollEvent::Main(MainEvent::Resume { .. }) => app::focused(true),
        PollEvent::Main(MainEvent::Pause) => app::focused(false),
        _ => {}
    });

    if let Err(error) = ready {
        log::error!("the window could not be opened: {error}");

        return;
    }

    // without it nothing is kept, which the user is told as they sign in
    if let Err(error) = secrets::open_store() {
        log::error!("the Android Keystore store could not be opened: {error}");
    }

    if let Err(error) = app::run(&dir) {
        log::error!("{error}");
    }
}
