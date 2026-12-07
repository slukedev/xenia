//! The Windows notification area icon. Messengers on Windows live there (Teams, Signal), so
//! closing the window keeps Xenia running for its banners, and the icon brings it back. The Mac
//! keeps running in the Dock instead, as the Apple app does, and GNOME has no tray by default,
//! so neither gets one.
//!
//! Its menu is the Apple app's Dock menu: New Message, then the pinned conversations.

use nsh_core::desktop::MenuRole;
use nsh_core::element::Os;
use nsh_core::element::desktop::{MenuItem, set_tray, tray};
use nsh_core::prelude::*;
use xenia_core::ConversationRef;

use super::requests::{self, Request};
use crate::engine::{AppStore, Phase};

/// The most pinned conversations the menu lists, as the Dock menu does.
const MENU_PINS: usize = 8;

/// What the icon shows, compared so the icon is set again only when it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayState {
    pub unread: u32,
    pub can_message: bool,
    pub pins: Vec<(ConversationRef, String)>,
}

impl TrayState {
    pub fn tooltip(&self) -> String {
        match self.unread {
            0 => "Xenia".to_owned(),
            1 => "Xenia: 1 unread".to_owned(),
            n => format!("Xenia: {n} unread"),
        }
    }
}

fn state(store: AppStore) -> Option<TrayState> {
    if store.phase() != Phase::Ready {
        return None;
    }
    let lists = store.lists();
    let together = &lists.together.list;
    Some(TrayState {
        unread: together.unread.total,
        can_message: store.signed_in_accounts().iter().any(|a| a.capabilities.direct_chats),
        pins: together
            .pins
            .iter()
            .filter(|p| !p.is_invite)
            .take(MENU_PINS)
            .map(|p| (ConversationRef { account_id: p.account_id.clone(), id: p.id.clone() }, p.name.clone()))
            .collect(),
    })
}

pub(crate) fn start(store: AppStore) {
    if os() != Os::Windows {
        return;
    }
    let shown = stored(None::<TrayState>);
    effect(move || {
        let now = state(store).unwrap_or(TrayState { unread: 0, can_message: false, pins: Vec::new() });
        if shown.with(|s| s.as_ref() == Some(&now)) {
            return;
        }
        shown.replace(Some(now.clone()));
        let mut menu = vec![MenuItem::new("Open Xenia").on_select(|| requests::send(Request::Show))];
        if now.can_message {
            menu.push(MenuItem::new("New Message").on_select(|| requests::send(Request::NewMessage)));
        }
        if !now.pins.is_empty() {
            menu.push(MenuItem::separator());
        }
        for (conversation, name) in now.pins.iter().cloned() {
            menu.push(MenuItem::new(name).on_select(move || {
                requests::send(Request::Open { conversation: conversation.clone(), event_id: None })
            }));
        }
        menu.extend([MenuItem::separator(), MenuItem::role(MenuRole::Quit)]);
        set_tray(tray().tooltip(now.tooltip()).menu(menu).on_click(|_| requests::send(Request::Show)));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tooltip_says_how_many_are_unread() {
        let state = |unread| TrayState { unread, can_message: true, pins: Vec::new() };
        assert_eq!(state(0).tooltip(), "Xenia");
        assert_eq!(state(1).tooltip(), "Xenia: 1 unread");
        assert_eq!(state(12).tooltip(), "Xenia: 12 unread");
    }
}
