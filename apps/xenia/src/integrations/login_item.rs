//! Open at Login: macOS's login items (`SMAppService`), Windows' Run key and Linux's XDG
//! autostart entry, through NSH. Only a packaged desktop app has one; `nsh run`, the phones and
//! an embedded view answer that it isn't available. It starts off everywhere: only the person
//! turns it on, in Settings.

use nsh_core::desktop::LaunchAtLoginError;
use nsh_core::element::Os;
use nsh_core::element::desktop::{launch_at_login, set_launch_at_login};
use nsh_core::prelude::*;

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
