//! New Message, as Messages has it: who it's to, and the first message. One person opens or
//! starts their chat; two or more make a group, with an optional name. Presented as each
//! platform presents a compose window: iOS's large sheet, Android's full-screen dialog, a sheet
//! attached under the Mac's title bar, Windows' content dialog and an Adwaita dialog on GNOME.
//! The rules are in `model` (the SwiftUI app's `NewMessageModel`), the core calls in `services`.

pub mod copy;
pub mod model;
pub mod services;
mod view;

#[cfg(test)]
mod tests;

use std::rc::Rc;

use nsh_core::prelude::*;
use xenia_core::{AccountId, AccountInfo, ConversationRef};

pub use model::{Compose, Recipient, Target};
pub use services::{ComposeServices, Pending, Services, StoreServices};

use crate::engine::app_store;

/// How New Message opens.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Opening {
    /// New Group: one person still makes a group, and the name shows from the start.
    pub as_group: bool,
    /// The account to send from, when the person was looking at one.
    pub from: Option<AccountId>,
    /// Addresses already in the To line (a "message them" link, the screenshot hook).
    pub to: Vec<String>,
    /// A group name already typed.
    pub group_name: String,
    /// Words already typed in the To line, after the people.
    pub query: String,
}

/// New Message over the app's store. `on_done` gets the conversation to open, or `None` when it
/// was cancelled (Cancel, Escape, back, the close button).
pub fn new_message_screen(on_done: impl Fn(Option<ConversationRef>) + 'static) -> impl IntoElement {
    new_message_screen_opening(Opening::default(), on_done)
}

/// [`new_message_screen`] opened as `opening` says.
pub fn new_message_screen_opening(
    opening: Opening,
    on_done: impl Fn(Option<ConversationRef>) + 'static,
) -> impl IntoElement {
    let store = app_store();
    let as_group = opening.as_group;
    let accounts = move || model::eligible(&store.accounts(), as_group);
    // Sorting every conversation is work for another thread; the sheet shows at once and the
    // people fill in when it's done.
    let known = signal(Vec::<Recipient>::new());
    let (directory, all) = untracked(|| (store.directory(), store.accounts()));
    spawn(async move {
        let found = background(async move { model::known_people(&directory.0.newest_first(), &all) }).await;
        known.set(found.unwrap_or_default());
    });
    new_message_with(Rc::new(StoreServices(store)), accounts, known, opening, on_done)
}

/// New Message over `services`, for `accounts` (read in a binding: accounts signed in or out
/// while it is open update it) and the people already chatted with, most recent first (a
/// signal: they may arrive after the sheet shows).
pub fn new_message_with(
    services: Services,
    accounts: impl Fn() -> Vec<AccountInfo> + 'static,
    known: Signal<Vec<Recipient>>,
    opening: Opening,
    on_done: impl Fn(Option<ConversationRef>) + 'static,
) -> impl IntoElement {
    view::screen(services, Rc::new(accounts), known, opening, Rc::new(on_done))
}

/// Debug builds: `XENIA_NEW_MESSAGE` set opens New Message over the app at launch, for
/// screenshots. A comma-separated list: addresses fill the To line, `name=...` is the group's
/// name and `typed=...` words still being typed (`1` opens it empty). Mount it in the root's
/// window content, beside the shell.
pub fn launch_preview() -> impl IntoElement {
    let requested = cfg!(debug_assertions).then(|| std::env::var("XENIA_NEW_MESSAGE").ok()).flatten();
    let Some(value) = requested else { return view().into_element() };
    let mut opening = Opening::default();
    for part in value.split(',').map(str::trim).filter(|v| !v.is_empty() && *v != "1") {
        if let Some(name) = part.strip_prefix("name=") {
            opening.group_name = name.to_owned();
        } else if let Some(words) = part.strip_prefix("typed=") {
            opening.query = words.to_owned();
        } else {
            opening.to.push(part.to_owned());
        }
    }
    // Once the window is up and the accounts have loaded, as a person would open it.
    let open = signal(false);
    spawn(async move {
        timer(std::time::Duration::from_millis(1_500)).await;
        open.set(true);
    });
    when(move || open.get(), move || new_message_screen_opening(opening.clone(), move |_| open.set(false)))
        .into_element()
}
