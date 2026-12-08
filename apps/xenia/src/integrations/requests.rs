//! What the platform asks of the screens: a pressed banner, a link, the tray. The shell answers
//! them where its navigation lives ([`on_request`]).

use nsh_core::element::desktop::current_window;
use nsh_core::prelude::*;
use xenia_core::ConversationRef;

/// Something the screens should show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Bring the main window forward, nothing else.
    Show,
    /// Open this conversation; `event_id` is the message a link pointed at.
    Open { conversation: ConversationRef, event_id: Option<String> },
    /// New Message.
    NewMessage,
    /// Add Account, for a link that needs an XMPP account.
    AddAccount,
    /// Create Account for XMPP on `server`, with the invitation link that makes it.
    CreateAccount { server: String, invitation: Option<String> },
}

#[derive(Default)]
struct Pending(Option<Request>);

/// Hands `request` to the shell, and opens the main window for it.
pub(crate) fn send(request: Request) {
    super::window::show_main();
    global::<Pending>().set(Pending(Some(request)));
}

/// Runs `f` with each request, those that came before it first, for as long as the current
/// owner lives. Call it while rendering inside the main window: it brings that window forward
/// before `f` runs.
pub fn on_request(f: impl Fn(Request) + 'static) {
    let window = is_desktop().then(current_window);
    let pending = global::<Pending>();
    effect(move || {
        let Some(request) = pending.with(|p| p.0.clone()) else { return };
        untracked(|| {
            pending.set(Pending(None));
            if let Some(window) = &window {
                window.show();
                window.focus();
            }
            f(request);
        });
    });
}
