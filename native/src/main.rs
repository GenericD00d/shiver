#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(target_os = "android"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let dir = dirs::data_dir().ok_or("this system has no folder for app data")?;

    shiver_native::app::run(&dir.join("com.shiver.native"))
}

/// Android starts at `android_main`.
#[cfg(target_os = "android")]
fn main() {}
