//! Runs the Rust application directly on the machine's native backend.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
use nsh_platform_linux as platform;
#[cfg(target_os = "macos")]
use nsh_platform_macos as platform;
#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn main() -> impl std::process::Termination {
    env_logger::init();
    platform::run_app(
        platform::AppSource::Rust(platform::Root::of::<xenia_app::App>().app_id(xenia_app::platform::APP_ID)),
        platform::AppOptions {
            title: "Xenia".to_owned(),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            app_id: xenia_app::platform::APP_ID.to_owned(),
            size: (480, 640),
            ..Default::default()
        },
    )
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!(
    "This binary runs on macOS, Windows and Linux; use `nsh run --target ios` or `--target android` for phones."
);
