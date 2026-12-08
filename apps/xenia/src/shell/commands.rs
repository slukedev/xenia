//! The application menu and the keyboard: the same commands as the Mac app's menu bar (New
//! Message, Add Account, Browse Rooms, Search Everything, find in the conversation and in the
//! list, the sources by number, the open conversation's actions, Next and Previous
//! Conversation, Mark All as Read, Window > Xenia). The menu carries the shortcuts where the
//! platform shows one (macOS, Windows); elsewhere they are bound as keys.

use nsh_core::desktop::MenuRole;
use nsh_core::element::desktop::{MenuItem, set_application_menu};
use nsh_core::platform::Os;
use nsh_core::prelude::*;

use super::{Nav, Page, Route};
use crate::engine::{AppStore, ListSource};
use crate::integrations::window;
use crate::screens::accounts::AccountRoute;
use crate::screens::conversation::{Request, panels};
use crate::screens::lists::{self, actions};
use crate::theme::{Platform, platform};

/// A command, its menu label and its keystroke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    NewMessage,
    NewGroup,
    AddAccount,
    BrowseRooms,
    SearchEverything,
    /// Search in Conversation; Find in List while none is open.
    Find,
    FindInList,
    Settings,
    ToggleSidebar,
    Source(usize),
    ToggleRead,
    TogglePinned,
    ToggleArchived,
    ToggleMuted,
    ShowDetails,
    JumpToLatest,
    Tapback,
    ShowThreads,
    ShowMentions,
    Leave,
    NextConversation,
    PreviousConversation,
    MarkAllRead,
    ShowMain,
}

impl Command {
    /// The keystroke on this device.
    pub fn keystroke(self) -> Option<&'static str> {
        self.keystroke_on(matches!(os(), Os::MacOs | Os::Ios))
    }

    /// The keystroke on an Apple keyboard (`mod` is Command) or another (`mod` is Control).
    pub fn keystroke_on(self, apple: bool) -> Option<&'static str> {
        Some(match self {
            Command::NewMessage => "mod+n",
            Command::NewGroup => "shift+mod+n",
            Command::SearchEverything => "mod+k",
            Command::BrowseRooms => "shift+mod+b",
            Command::Find => "mod+f",
            Command::FindInList => "alt+mod+f",
            Command::Settings => "mod+,",
            // Control-Command-S on the Mac; F9 elsewhere, as GNOME and Windows apps fold panes.
            Command::ToggleSidebar if apple => "ctrl+mod+s",
            Command::ToggleSidebar => "f9",
            Command::Source(1) => "mod+1",
            Command::Source(2) => "mod+2",
            Command::Source(3) => "mod+3",
            Command::Source(4) => "mod+4",
            Command::Source(5) => "mod+5",
            Command::Source(6) => "mod+6",
            Command::Source(7) => "mod+7",
            Command::Source(8) => "mod+8",
            Command::Source(9) => "mod+9",
            Command::ToggleRead => "shift+mod+u",
            Command::ShowDetails => "mod+i",
            Command::JumpToLatest => "alt+mod+down",
            Command::Tapback => "mod+t",
            Command::ShowThreads => "shift+mod+t",
            Command::ShowMentions => "shift+mod+m",
            Command::NextConversation => "ctrl+tab",
            Command::PreviousConversation => "ctrl+shift+tab",
            Command::MarkAllRead => "shift+mod+k",
            Command::ShowMain if apple => "mod+0",
            _ => return None,
        })
    }
}

/// The sources in the sidebar's order, which ⌘1 to ⌘9 choose.
fn sources(store: AppStore) -> Vec<Page> {
    let mut out = vec![Page::all()];
    out.extend(
        store.organize().categories.into_iter().map(|c| Page { source: ListSource::Category(c.id), kind: None }),
    );
    if store.has_several_accounts() {
        out.extend(store.accounts().iter().map(|a| Page { source: ListSource::Account(a.id.clone()), kind: None }));
    }
    out
}

fn compact() -> bool {
    super::is_compact()
}

/// Carries `command` out.
pub fn run(store: AppStore, nav: Nav, command: Command) {
    let open = nav.selected.get_untracked().and_then(|r| store.conversation(&r));
    let has_open = open.is_some();
    let target = open.map(|summary| actions::Target::of(store, summary));
    match command {
        Command::NewMessage => nav.new_message(),
        Command::NewGroup => nav.new_group(),
        Command::AddAccount => nav.add_account(AccountRoute::Choose),
        Command::BrowseRooms => nav.browse_rooms(),
        Command::SearchEverything => {
            if compact() {
                nav.push(Route::Search);
            } else {
                nav.palette.set(true);
            }
        }
        Command::Find if has_open => nav.ask(Request::Find),
        Command::Find | Command::FindInList => {
            if compact() {
                nav.push(Route::Search);
            } else {
                nav.find.update(|n| *n += 1);
            }
        }
        Command::JumpToLatest => nav.ask(Request::JumpToLatest),
        Command::Tapback => nav.ask(Request::Tapback),
        Command::ShowThreads => {
            if let Some(r) = nav.selected.get_untracked() {
                panels::show_threads_for(&r);
            }
        }
        Command::ShowMentions => {
            if let Some(r) = nav.selected.get_untracked() {
                panels::show_mentions_for(&r);
            }
        }
        Command::ShowMain => window::show_main(),
        Command::Settings => nav.settings.set(true),
        Command::ToggleSidebar => nav.set_sidebar(!nav.sidebar_shown.get_untracked()),
        Command::Source(n) => {
            if let Some(page) = sources(store).into_iter().nth(n.saturating_sub(1)) {
                nav.show(page);
            }
        }
        Command::ToggleRead => target.iter().for_each(|t| actions::toggle_read(store, t)),
        Command::TogglePinned => target.iter().for_each(|t| actions::toggle_pinned(store, t)),
        Command::ToggleArchived => target.iter().for_each(|t| actions::toggle_archived(store, t)),
        Command::ToggleMuted => target.iter().for_each(|t| actions::toggle_muted(store, t)),
        Command::Leave => target.iter().for_each(|t| actions::confirm_leave(store, nav, t)),
        Command::ShowDetails => {
            if let Some(r) = nav.selected.get_untracked() {
                if compact() {
                    nav.push(Route::Details(r));
                } else {
                    nav.details.update(|d| *d = !*d);
                }
            }
        }
        Command::NextConversation | Command::PreviousConversation => {
            let order = lists::order(store, &nav.page.get_untracked());
            nav.step(&order, if command == Command::NextConversation { 1 } else { -1 }, compact());
        }
        Command::MarkAllRead => lists::mark_all_read(store, &nav.page.get_untracked()),
    }
}

/// The menu on macOS and Windows, and the keys everywhere they aren't in a menu.
pub fn install(store: AppStore, nav: Nav) {
    if !is_desktop() {
        return;
    }
    let p = untracked(platform);
    let native_menu = matches!(os(), Os::MacOs | Os::Windows);
    if native_menu {
        effect(move || set_application_menu(menu(store, nav, p)));
    } else {
        for command in [
            Command::NewMessage,
            Command::NewGroup,
            Command::BrowseRooms,
            Command::SearchEverything,
            Command::Find,
            Command::FindInList,
            Command::Settings,
            Command::ToggleSidebar,
            Command::ToggleRead,
            Command::ShowDetails,
            Command::Tapback,
            Command::ShowThreads,
            Command::ShowMentions,
            Command::NextConversation,
            Command::PreviousConversation,
            Command::MarkAllRead,
        ]
        .into_iter()
        .chain((1..=9).map(Command::Source))
        {
            if let Some(keys) = command.keystroke() {
                on_key(keys, move |_| run(store, nav, command));
            }
        }
    }
}

fn item(store: AppStore, nav: Nav, label: impl Into<String>, command: Command) -> MenuItem {
    let entry = MenuItem::new(label).on_select(move || run(store, nav, command));
    match command.keystroke() {
        Some(keys) => entry.shortcut(keys),
        None => entry,
    }
}

/// The menu bar, following what is open (its labels say what each command will do).
fn menu(store: AppStore, nav: Nav, p: Platform) -> Vec<MenuItem> {
    let open = nav.selected.get().and_then(|r| store.conversation(&r));
    let shown = open.as_ref().map(|s| store.shown(s));
    let has_open = open.is_some();
    let sidebar = nav.sidebar_shown.get();
    let capable = |has: fn(&xenia_core::AccountCapabilities) -> bool| {
        open.as_ref().and_then(|s| store.account(&s.account_id)).is_some_and(|a| has(&a.capabilities))
    };
    let can_search = capable(|c| c.message_search);
    let can_react = capable(|c| c.reactions);
    let can_thread = capable(|c| c.threads);
    let can_mention = capable(|c| c.mentions_list);
    let can_browse = store.accounts().iter().any(|a| a.capabilities.public_directory);
    let mut bar = Vec::new();
    let settings = item(store, nav, "Settings\u{2026}", Command::Settings);
    if p == Platform::MacOs {
        bar.push(MenuItem::submenu(
            "Xenia",
            [
                MenuItem::role(MenuRole::About),
                MenuItem::separator(),
                settings,
                MenuItem::separator(),
                MenuItem::role(MenuRole::Hide),
                MenuItem::role(MenuRole::HideOthers),
                MenuItem::role(MenuRole::ShowAll),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Quit),
            ],
        ));
        bar.push(MenuItem::submenu(
            "File",
            [
                item(store, nav, "New Message", Command::NewMessage),
                item(store, nav, "New Group", Command::NewGroup),
                MenuItem::separator(),
                item(store, nav, "Add Account\u{2026}", Command::AddAccount),
                item(store, nav, "Browse Rooms\u{2026}", Command::BrowseRooms).disabled(!can_browse),
            ],
        ));
    } else {
        bar.push(MenuItem::submenu(
            "File",
            [
                item(store, nav, "New Message", Command::NewMessage),
                item(store, nav, "New Group", Command::NewGroup),
                MenuItem::separator(),
                item(store, nav, "Add Account\u{2026}", Command::AddAccount),
                item(store, nav, "Browse Rooms\u{2026}", Command::BrowseRooms).disabled(!can_browse),
                MenuItem::separator(),
                settings,
                MenuItem::separator(),
                MenuItem::role(MenuRole::Quit),
            ],
        ));
    }
    bar.push(MenuItem::submenu(
        "Edit",
        [
            MenuItem::role(MenuRole::Undo),
            MenuItem::role(MenuRole::Redo),
            MenuItem::separator(),
            MenuItem::role(MenuRole::Cut),
            MenuItem::role(MenuRole::Copy),
            MenuItem::role(MenuRole::Paste),
            MenuItem::role(MenuRole::SelectAll),
            MenuItem::separator(),
            item(store, nav, "Search in Conversation\u{2026}", Command::Find).disabled(!can_search),
            item(store, nav, "Find in List", Command::FindInList),
            item(store, nav, "Search Everything\u{2026}", Command::SearchEverything),
        ],
    ));
    let mut view_items =
        vec![item(store, nav, if sidebar { "Hide Sidebar" } else { "Show Sidebar" }, Command::ToggleSidebar)];
    view_items.push(MenuItem::separator());
    let names = sources(store)
        .into_iter()
        .map(|page| lists::list_title(store, &page, false))
        .take(9)
        .enumerate()
        .map(|(i, name)| item(store, nav, name, Command::Source(i + 1)));
    view_items.extend(names);
    bar.push(MenuItem::submenu("View", view_items));
    let unread = shown.is_some_and(|s| s.is_unread);
    let pinned = shown.is_some_and(|s| s.is_pinned);
    let muted = shown.is_some_and(|s| s.is_muted);
    let archived = open.as_ref().is_some_and(|s| s.is_archived);
    let dm = open.as_ref().is_some_and(|s| s.is_dm);
    bar.push(MenuItem::submenu(
        "Conversation",
        [
            item(store, nav, if unread { "Mark as Read" } else { "Mark as Unread" }, Command::ToggleRead)
                .disabled(!has_open),
            item(store, nav, if pinned { "Unpin" } else { "Pin" }, Command::TogglePinned).disabled(!has_open),
            item(store, nav, if archived { "Unarchive" } else { "Archive" }, Command::ToggleArchived)
                .disabled(!has_open),
            item(store, nav, if muted { "Unmute" } else { "Mute" }, Command::ToggleMuted).disabled(!has_open),
            MenuItem::separator(),
            item(store, nav, if nav.details.get() { "Hide Details" } else { "Show Details" }, Command::ShowDetails)
                .disabled(!has_open),
            item(store, nav, "Show All Threads", Command::ShowThreads).disabled(!can_thread),
            item(store, nav, "Show Mentions", Command::ShowMentions).disabled(!can_mention),
            MenuItem::separator(),
            item(store, nav, "Tapback\u{2026}", Command::Tapback).disabled(!can_react),
            item(store, nav, "Jump to Latest", Command::JumpToLatest).disabled(!has_open),
            MenuItem::separator(),
            item(store, nav, "Next Conversation", Command::NextConversation),
            item(store, nav, "Previous Conversation", Command::PreviousConversation),
            MenuItem::separator(),
            item(store, nav, "Mark All as Read", Command::MarkAllRead),
            MenuItem::separator(),
            item(store, nav, if dm { "Delete Chat\u{2026}" } else { "Leave Room\u{2026}" }, Command::Leave)
                .disabled(!has_open),
        ],
    ));
    if p == Platform::MacOs {
        bar.push(MenuItem::submenu(
            "Window",
            [
                MenuItem::role(MenuRole::Minimize),
                MenuItem::role(MenuRole::Zoom),
                MenuItem::role(MenuRole::ToggleFullScreen),
                MenuItem::separator(),
                item(store, nav, "Xenia", Command::ShowMain),
            ],
        ));
    }
    bar
}

#[cfg(test)]
mod tests {
    use nsh_core::keymap::Keystroke;

    use super::Command;

    const ALL: [Command; 22] = [
        Command::NewMessage,
        Command::NewGroup,
        Command::AddAccount,
        Command::BrowseRooms,
        Command::SearchEverything,
        Command::Find,
        Command::FindInList,
        Command::Settings,
        Command::ToggleSidebar,
        Command::ToggleRead,
        Command::TogglePinned,
        Command::ToggleArchived,
        Command::ToggleMuted,
        Command::ShowDetails,
        Command::JumpToLatest,
        Command::Tapback,
        Command::ShowThreads,
        Command::ShowMentions,
        Command::Leave,
        Command::NextConversation,
        Command::MarkAllRead,
        Command::ShowMain,
    ];

    #[test]
    fn every_shortcut_is_a_valid_keystroke_on_every_keyboard() {
        for apple in [true, false] {
            let mut seen = Vec::new();
            let commands = ALL.into_iter().chain([Command::PreviousConversation]).chain((1..=9).map(Command::Source));
            for command in commands {
                let Some(keys) = command.keystroke_on(apple) else { continue };
                let parsed = Keystroke::parse_with(keys, apple)
                    .unwrap_or_else(|e| panic!("{command:?} on apple={apple}: {keys} does not parse: {e}"));
                assert!(!seen.contains(&parsed), "{command:?} on apple={apple}: {keys} is bound twice");
                seen.push(parsed);
            }
        }
    }
}
