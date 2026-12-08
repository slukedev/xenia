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
            size: window_size(),
            ..Default::default()
        },
    )
}

/// The window's first size. Debug builds take `XENIA_WINDOW_SIZE` (`390x844`), for screenshots
/// (`scripts/demo.sh --size`).
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn window_size() -> (i32, i32) {
    const DEFAULT: (i32, i32) = (480, 640);
    if !cfg!(debug_assertions) {
        return DEFAULT;
    }
    std::env::var("XENIA_WINDOW_SIZE")
        .ok()
        .and_then(|size| {
            let (w, h) = size.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .filter(|&(w, h)| (200..=8192).contains(&w) && (200..=8192).contains(&h))
        .unwrap_or(DEFAULT)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!(
    "This binary runs on macOS, Windows and Linux; use `nsh run --target ios` or `--target android` for phones."
);
