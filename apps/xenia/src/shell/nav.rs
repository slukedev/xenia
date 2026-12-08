//! What is open: the source the list shows, the conversation, the pages pushed on phones and
//! the surfaces over the window. It lives outside the layouts, so a window resized across the
//! compact width keeps it.

use nsh_core::prelude::*;
use xenia_core::{AccountId, ConversationRef, ConversationSummary, Scope};

use crate::engine::{AppStore, ListSource};
use crate::screens::accounts::AccountRoute;
use crate::screens::compose::Opening;
use crate::screens::conversation::Request;

/// A page pushed over the list in the compact stack.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Route {
    Conversation(ConversationRef),
    Details(ConversationRef),
    Archive(ListSource),
    Search,
}

impl Route {
    pub fn key(&self) -> String {
        match self {
            Route::Conversation(r) => format!("c:{}|{}", r.account_id, r.id),
            Route::Details(r) => format!("d:{}|{}", r.account_id, r.id),
            Route::Archive(s) => format!("a:{s:?}"),
            Route::Search => "search".into(),
        }
    }
}

/// The source a list shows and, on an account's Chats or Rooms, that kind.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Page {
    pub source: ListSource,
    /// Only chats or only rooms: the page is that kind, not a filter.
    pub kind: Option<Scope>,
}

impl Page {
    pub fn all() -> Self {
        Page { source: ListSource::Together, kind: None }
    }
}

/// The shell's navigation, provided as context by the shell.
#[derive(Clone, Copy)]
pub struct Nav {
    store: AppStore,
    owner: Owner,
    /// What the list shows (the sidebar's selection, the account page, the category button).
    pub page: Signal<Page>,
    /// The conversation open in the detail column, or pushed on phones.
    pub selected: Signal<Option<ConversationRef>>,
    /// Pages over the list in the compact stack, bottom to top.
    pub routes: Signal<Vec<Route>>,
    /// The command palette (desktops, `mod+k`).
    pub palette: Signal<bool>,
    /// GNOME's search bar under the header bar.
    pub searching: Signal<bool>,
    /// Settings: their own window on the desktops, a page over the app on phones and tablets.
    pub settings: Signal<bool>,
    /// The archive shown in the regular layout's list column.
    pub archive: Signal<bool>,
    /// Details of the open conversation beside it (wide windows); the conversation reads and
    /// sets this one signal.
    pub details: Signal<bool>,
    /// Signing this account in again.
    pub signing_in: Signal<Option<AccountId>>,
    /// New Message (or New Group) over the app.
    pub composing: Signal<Option<Opening>>,
    /// Adding an account over the app.
    pub adding_account: Signal<bool>,
    /// The page Add Account opens on.
    pub account_route: Signal<AccountRoute>,
    /// Asks before leaving this conversation.
    pub leaving: Signal<Option<ConversationSummary>>,
    /// The search field in the window's chrome takes the keyboard (Search).
    pub find: Signal<u64>,
    /// The Windows pane shows icons only.
    pub pane_collapsed: Signal<bool>,
    /// The sidebar shows (Mac, GNOME, iPad).
    pub sidebar_shown: Signal<bool>,
    /// What the menu or a search result asks of the open conversation.
    pub request: Signal<Option<Request>>,
    /// Browse Rooms, from this account's server when it names one.
    pub browsing: Signal<Option<Option<AccountId>>>,
    /// Asks the desktop list for the keyboard, so its arrows walk it after a click on a row.
    pub list_focus: Signal<u64>,
}

impl Nav {
    pub fn new(store: AppStore) -> Self {
        Nav {
            store,
            owner: Owner::current(),
            page: signal(Page::all()),
            selected: signal(None),
            routes: signal(Vec::new()),
            palette: signal(false),
            searching: signal(false),
            settings: signal(false),
            archive: signal(false),
            details: signal(false),
            signing_in: signal(None),
            composing: signal(None),
            adding_account: signal(false),
            account_route: signal(AccountRoute::Choose),
            leaving: signal(None),
            find: signal(0),
            pane_collapsed: signal(false),
            sidebar_shown: signal(true),
            request: signal(None),
            browsing: signal(None),
            list_focus: signal(0),
        }
    }

    /// Opens `conversation` at the message `event_id` (a search result, a link to a message),
    /// loading the timeline around it when it isn't loaded.
    pub fn open_message(&self, conversation: ConversationRef, event_id: Option<String>, compact: bool) {
        // Asked first, so a conversation opening for it starts around the message.
        if let Some(event_id) = event_id {
            self.request.set(Some(Request::Show { conversation: conversation.clone(), event_id }));
        }
        self.open(conversation, compact);
    }

    /// Search, where the platform keeps it: the page pushed over the list (compact), GNOME's
    /// search bar, or the field in the window's chrome (the Mac's toolbar, Windows' title bar).
    pub fn search(&self, compact: bool) {
        let gnome = untracked(crate::theme::platform) == crate::theme::Platform::Gnome;
        if gnome {
            if !self.searching.get_untracked() {
                resize_columns();
            }
            self.searching.set(true);
        } else if compact {
            self.push(Route::Search);
            return;
        }
        self.find.update(|n| *n += 1);
    }

    /// Closes GNOME's search bar, and the filter it set with it.
    pub fn end_search(&self) {
        resize_columns();
        self.searching.set(false);
        self.store.set_list_text("");
    }

    /// Asks the open conversation for `request` (Search in Conversation, Jump to Latest).
    pub fn ask(&self, request: Request) {
        if self.selected.get_untracked().is_some() {
            self.request.set(Some(request));
        }
    }

    /// Browse Rooms, from the account the list shows when it shows one.
    pub fn browse_rooms(&self) {
        let from = match self.page.get_untracked().source {
            ListSource::Account(id) => Some(id),
            _ => None,
        };
        self.browsing.set(Some(from));
    }

    /// Opens `conversation`: the detail column shows it, or the stack pushes it over the list
    /// (replacing one open already, so back returns to the list).
    pub fn open(&self, conversation: ConversationRef, compact: bool) {
        self.selected.set(Some(conversation.clone()));
        self.store.set_open_conversation(Some(conversation.clone()));
        if compact {
            self.routes.update(|r| {
                r.retain(|route| matches!(route, Route::Archive(_)));
                r.push(Route::Conversation(conversation));
            });
        }
    }

    /// Back from the conversation to the list.
    pub fn close_conversation(&self) {
        self.selected.set(None);
        self.details.set(false);
        self.store.set_open_conversation(None);
    }

    /// Pages above `index` were popped natively (a swipe, the back button).
    pub fn popped_to(&self, index: usize) {
        let kept = self.routes.with_untracked(|r| r.iter().take(index).cloned().collect::<Vec<_>>());
        if !kept.iter().any(|r| matches!(r, Route::Conversation(_))) && self.selected.get_untracked().is_some() {
            self.close_conversation();
        }
        self.routes.set(kept);
    }

    /// Add Account, opening on `route` (Matrix or XMPP first, or a form a link asked for).
    pub fn add_account(&self, route: AccountRoute) {
        self.account_route.set(route);
        self.adding_account.set(true);
    }

    /// New Message, from the account the list shows when it shows one.
    pub fn new_message(&self) {
        self.compose(false);
    }

    /// New Group: one person still makes a group.
    pub fn new_group(&self) {
        self.compose(true);
    }

    fn compose(&self, as_group: bool) {
        let from = match self.page.get_untracked().source {
            ListSource::Account(id) => Some(id),
            _ => None,
        };
        self.composing.set(Some(Opening { as_group, from, ..Opening::default() }));
    }

    /// New Message ended: opens what it started or found, or nothing when it was cancelled.
    pub fn composed(&self, conversation: Option<ConversationRef>) {
        self.composing.set(None);
        if let Some(conversation) = conversation {
            self.open(conversation, super::is_compact());
        }
    }

    /// Shows or hides the sidebar, the columns sliding to their new widths.
    pub fn set_sidebar(&self, shown: bool) {
        resize_columns();
        self.sidebar_shown.set(shown);
    }

    /// Folds Windows' navigation pane to icons, or opens it.
    pub fn set_pane_collapsed(&self, collapsed: bool) {
        resize_columns();
        self.pane_collapsed.set(collapsed);
    }

    pub fn push(&self, route: Route) {
        self.routes.update(|r| {
            if !r.contains(&route) {
                r.push(route);
            }
        });
    }

    pub fn pop(&self) {
        let len = self.routes.with_untracked(Vec::len);
        self.popped_to(len.saturating_sub(1));
    }

    /// Runs `work` for as long as the shell lives, not the row or menu that started it.
    pub fn spawn(&self, work: impl std::future::Future<Output = ()> + 'static) {
        self.owner.run(|| drop(spawn(work)));
    }

    /// Shows `page` in the list.
    pub fn show(&self, page: Page) {
        self.archive.set(false);
        self.page.set(page);
    }

    /// Every screen showing `conversation` goes back to before it (it was left or removed).
    pub fn forget(&self, conversation: &ConversationRef) {
        if self.selected.get_untracked().as_ref() == Some(conversation) {
            self.close_conversation();
        }
        self.routes.update(|r| {
            r.retain(|route| !matches!(route, Route::Conversation(c) | Route::Details(c) if c == conversation));
        });
    }

    /// The conversation `step` places from the open one in `order` (Ctrl Tab), wrapping.
    pub fn step(&self, order: &[ConversationRef], step: isize, compact: bool) {
        if order.is_empty() {
            return;
        }
        let current = self.selected.get_untracked();
        let at = current.and_then(|c| order.iter().position(|r| *r == c));
        let next = match at {
            Some(i) => (i as isize + step).rem_euclid(order.len() as isize) as usize,
            None if step < 0 => order.len() - 1,
            None => 0,
        };
        if let Some(target) = order.get(next) {
            self.open(target.clone(), compact);
        }
    }
}

impl Nav {
    /// The arrow keys in a list: the row above or below opens, stopping at the ends.
    pub fn move_selection(&self, order: &[ConversationRef], by: isize) {
        let at = self.selected.get_untracked().and_then(|c| order.iter().position(|r| *r == c));
        let next = match at {
            Some(i) => (i as isize + by).clamp(0, order.len() as isize - 1) as usize,
            None if by < 0 => order.len().saturating_sub(1),
            None => 0,
        };
        if at != Some(next)
            && let Some(target) = order.get(next)
        {
            self.open(target.clone(), false);
        }
    }
}

/// The next commit's layout animates: column widths, the search bar's room (instant with
/// reduced motion).
fn resize_columns() {
    if untracked(reduce_motion) {
        return;
    }
    let ms = untracked(crate::theme::motion_tokens).ms(crate::theme::MotionDuration::Base);
    use nsh_core::{LayoutAnimation, LayoutCurve, LayoutTransition};
    animate_layout(LayoutAnimation::all(LayoutTransition::new(LayoutCurve::EaseInEaseOut, ms)));
}

/// The navigation the shell provided.
pub fn nav() -> Nav {
    use_context::<Nav>().unwrap_or_else(|| panic!("the shell provides Nav before the lists"))
}
