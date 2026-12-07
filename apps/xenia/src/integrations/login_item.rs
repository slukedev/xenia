//! Open at Login: macOS's login items (`SMAppService`), Windows' Run key and Linux's XDG
//! autostart entry, through NSH. Only a packaged desktop app has one; `nsh run`, the phones and
//! an embedded view answer that it isn't available.

use nsh_core::desktop::LaunchAtLoginError;
use nsh_core::element::Os;
use nsh_core::element::desktop::{launch_at_login, set_launch_at_login};
use nsh_core::prelude::*;
use nsh_core::storage::Storage;

const OFFERED_KEY: &str = "xenia.open-at-login.offered";

/// Why the switch couldn't change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LoginItemError {
    /// This copy of Xenia can't open at login (a development run, a phone).
    #[error("Xenia can open at login only once it’s installed.")]
    Unavailable,
    /// The system refused.
    #[error("Add Xenia to the apps that open at login in the system’s settings.")]
    Refused,
}

/// Whether the platform has the setting at all, to show the switch.
pub fn is_available() -> bool {
    matches!(os(), Os::MacOs | Os::Windows | Os::Linux)
}

/// Whether the system opens Xenia at login now. Read it each time the setting shows: the person
/// may change it in the system's settings. On the Mac it reads off while the system waits for
/// their approval in Login Items. To await in a task.
pub async fn is_enabled() -> bool {
    launch_at_login().await
}

/// Turns it on or off, as the person chose in Settings. To await in a task.
pub async fn set_enabled(on: bool) -> Result<(), LoginItemError> {
    set_launch_at_login(on).await.map_err(|error| match error {
        LaunchAtLoginError::Unavailable => LoginItemError::Unavailable,
        other => {
            log::warn!("open at login: {other}");
            LoginItemError::Refused
        }
    })
}

/// The Mac app opens at login unless turned off, since it words its banners only while it runs:
/// the first launch of an installed copy turns it on, once. After that the switch is the
/// person's. Development builds never add themselves.
pub(crate) fn start() {
    if cfg!(debug_assertions) || os() != Os::MacOs || Storage::get_item(OFFERED_KEY).is_some() {
        return;
    }
    spawn(async move {
        if launch_at_login().await {
            remember_offered();
            return;
        }
        match set_launch_at_login(true).await {
            Ok(()) => remember_offered(),
            // A development run: ask again from the installed copy.
            Err(LaunchAtLoginError::Unavailable) => {}
            Err(error) => {
                log::warn!("open at login: {error}");
                remember_offered();
            }
        }
    });
}

fn remember_offered() {
    if let Err(error) = Storage::set_item(OFFERED_KEY, "1") {
        log::warn!("a setting wasn't saved: {error}");
    }
}
