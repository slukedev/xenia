//! The main window coming back: from the Dock on the Mac, from the tray on Windows, and for a
//! banner or link while it is closed.

use nsh_core::desktop::QuitMode;
use nsh_core::element::Os;
use nsh_core::element::desktop::{Window, on_reopen, set_quit_mode, window as app_window};
use nsh_core::prelude::*;

struct MainOpen(bool);

impl Default for MainOpen {
    fn default() -> Self {
        MainOpen(true)
    }
}

/// The main window, opening again when the system or a request asks for it. The root declares
/// it with this in place of `window().id("main")`. On Windows closing it leaves Xenia in the
/// tray, where it keeps its banners.
pub fn main_window() -> Window {
    let open = global::<MainOpen>();
    if os() == Os::Windows {
        set_quit_mode(QuitMode::Explicit);
    }
    app_window().id("main").open(move || open.with(|o| o.0)).on_open_change(move |change| {
        open.set(MainOpen(change.open));
    })
}

pub(crate) fn show_main() {
    let open = global::<MainOpen>();
    if !open.with_untracked(|o| o.0) {
        open.set(MainOpen(true));
    }
}

pub(crate) fn start() {
    if is_desktop() {
        on_reopen(show_main);
    }
}
