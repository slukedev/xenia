//! Where the other screens mount, one function each, so the shell's layouts name them in one
//! place.
//!
//! - `welcome`: `screens::accounts::welcome_screen()`
//! - `conversation`: `screens::conversation::conversation_screen` in the detail column, which
//!   draws its own title bar and details; `conversation_body` in the phone stack, under the
//!   stack's header (which carries Back)
//! - `details`: `screens::conversation::conversation_details`
//! - `settings`: `screens::settings::settings_screen()`, in its own window on the desktops and a
//!   page over the app on phones
//! - `verification`: `screens::security::verification_sheet(request)`, which presents itself
//!
//! New Message has no screen of its own: it opens search, whose People results start a chat.

use nsh_core::prelude::*;
use xenia_core::ConversationRef;

use crate::engine::VerificationRequest;
use crate::screens::{accounts, conversation as chat, security, settings as prefs};

/// No accounts on this device: the first-run welcome.
pub fn welcome() -> AnyElement {
    accounts::welcome_screen().into_element()
}

/// The open conversation with its own title bar (the detail column).
pub fn conversation(conversation: ConversationRef) -> AnyElement {
    view().flex_1().test_id("conversation").child(chat::conversation_screen(conversation)).into_element()
}

/// The open conversation under a header the stack draws (phones).
pub fn conversation_body(conversation: ConversationRef) -> AnyElement {
    view().flex_1().test_id("conversation").child(chat::conversation_body(conversation)).into_element()
}

/// The open conversation's details, pushed (phones).
pub fn details(conversation: ConversationRef) -> AnyElement {
    chat::conversation_details(conversation).into_element()
}

/// Settings, inside the surface each dialect gives them.
pub fn settings() -> AnyElement {
    view().flex_1().test_id("settings").child(prefs::settings_screen()).into_element()
}

/// Someone asked this device to verify.
pub fn verification(request: VerificationRequest) -> AnyElement {
    security::verification_sheet(request).into_element()
}
