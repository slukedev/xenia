//! Where the other screens mount, one function each, so the shell's layouts name them in one
//! place.
//!
//! - `welcome`: `screens::accounts::welcome_screen()`
//! - `conversation`: `screens::conversation::conversation_screen_for` in the detail column, which
//!   draws its own title bar and shows its details while `Nav::details` holds;
//!   `conversation_body` in the phone stack, under the stack's one header (Back, the
//!   conversation's `conversation_header_title`, Details)
//! - `details`: `screens::conversation::conversation_details_then`, which pops the page (`back`)
//!   before Search, Threads or Mentions opens over the conversation
//! - `settings`: `screens::settings::settings_screen()`, in its own window on the desktops and a
//!   page over the app on phones
//! - `sign_in_again`: `screens::accounts::sign_in_again_flow`, where Settings would open
//! - `verification`: `screens::security::verification_sheet(request)`, which presents itself
//!
//! - `new_message`: `screens::compose::new_message_screen_opening`
//! - `add_account`: `screens::accounts::add_account_flow_at`

use nsh_core::prelude::*;
use xenia_core::{AccountId, ConversationRef};

use crate::engine::VerificationRequest;
use crate::screens::conversation::Request;
use crate::screens::{accounts, conversation as chat, security, settings as prefs};

/// No accounts on this device: the first-run welcome.
pub fn welcome() -> AnyElement {
    accounts::welcome_screen().into_element()
}

/// The open conversation with its own title bar (the detail column); `details` shows its details
/// beside it.
pub fn conversation(
    conversation: ConversationRef,
    details: Signal<bool>,
    requests: Signal<Option<Request>>,
) -> AnyElement {
    view()
        .flex_1()
        .test_id("conversation")
        .child(chat::conversation_screen_for(conversation, details, requests))
        .into_element()
}

/// The open conversation's face and name, for the phone stack's header.
pub fn conversation_title(conversation: ConversationRef) -> AnyElement {
    chat::conversation_header_title(conversation).into_element()
}

/// The open conversation under a header the stack draws (phones).
pub fn conversation_body(conversation: ConversationRef, requests: Signal<Option<Request>>) -> AnyElement {
    view().flex_1().test_id("conversation").child(chat::conversation_body_for(conversation, requests)).into_element()
}

/// The open conversation's details, pushed (phones); `back` pops them first when a quick action
/// opens over the conversation.
pub fn details(conversation: ConversationRef, back: impl Fn() + 'static) -> AnyElement {
    chat::conversation_details_then(conversation, std::rc::Rc::new(back)).into_element()
}

/// Settings, inside the surface each dialect gives them.
pub fn settings() -> AnyElement {
    view().flex_1().test_id("settings").child(prefs::settings_screen()).into_element()
}

/// Signing `account` in again; `on_done` closes it.
pub fn sign_in_again(account: AccountId, on_done: impl Fn() + 'static) -> AnyElement {
    view().flex_1().test_id("sign-in-again").child(accounts::sign_in_again_flow(account, on_done)).into_element()
}

/// Someone asked this device to verify.
pub fn verification(request: VerificationRequest) -> AnyElement {
    security::verification_sheet(request).into_element()
}

/// New Message as `opening` says; `on_done` gets the conversation to open, or `None` (cancelled).
pub fn new_message(
    opening: crate::screens::compose::Opening,
    on_done: impl Fn(Option<ConversationRef>) + 'static,
) -> AnyElement {
    crate::screens::compose::new_message_screen_opening(opening, on_done).into_element()
}

/// Adding an account from `route` (Matrix or XMPP, then its form); `on_done` closes it.
pub fn add_account(route: accounts::AccountRoute, on_done: impl Fn() + 'static) -> AnyElement {
    view().flex_1().test_id("add-account").child(accounts::add_account_flow_at(route, on_done)).into_element()
}
