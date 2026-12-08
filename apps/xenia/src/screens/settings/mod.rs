//! Settings, shaped like each platform's own: grouped pages pushed in a stack on iOS and Android,
//! a window of panes on macOS (toolbar), GNOME (view switcher) and Windows (navigation list).

mod account;
mod extra;
mod organize;
mod pages;

use std::rc::Rc;

use nsh_core::element::NavPage;
use nsh_core::prelude::*;
use xenia_core::AccountId;

use super::accounts::nav::{Stack, grouped_page as page};
use super::accounts::{AccountRoute, FlowActions, account_page};
use crate::engine::app_store;
use crate::theme::{Moves, Platform, Role, Typeset, platform, tone};
use crate::ui::{Icon, PaneItem, pane_switcher};

/// A settings page.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingsRoute {
    /// The phones' first page.
    Home,
    Pane(Pane),
    Account(AccountId),
    /// A category's editor; `None` makes a new one.
    Category(Option<String>),
    ChatBackup(AccountId),
    /// The people an account blocked (phones; the desktops show them on the account's page).
    Blocked(AccountId),
    Devices(AccountId),
    Licenses,
    /// Adding an account, signing in again, a contact code.
    Flow(AccountRoute),
}

impl SettingsRoute {
    fn key(&self) -> String {
        match self {
            SettingsRoute::Flow(route) => format!("flow:{}", route.key()),
            other => format!("{other:?}"),
        }
    }
}

/// A group of settings: a desktop pane, or a page on phones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    /// The desktops' first pane: appearance, conversations, about.
    General,
    Accounts,
    Organize,
    Notifications,
    Privacy,
    /// The phones' page for how conversations read; the desktops put it in General.
    Conversations,
    Storage,
    Appearance,
    About,
}

impl Pane {
    pub fn title(self) -> &'static str {
        match self {
            Pane::General => "General",
            Pane::Accounts => "Accounts",
            Pane::Organize => "Organize",
            Pane::Notifications => "Notifications",
            Pane::Privacy => "Privacy",
            Pane::Conversations => "Conversations",
            Pane::Storage => "Storage",
            Pane::Appearance => "Appearance",
            Pane::About => "About",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Pane::General => Icon::Settings,
            Pane::Accounts => Icon::At,
            Pane::Organize => Icon::Grid,
            Pane::Notifications => Icon::Bell,
            Pane::Privacy => Icon::Shield,
            Pane::Conversations => Icon::Chats,
            Pane::Storage => Icon::Download,
            Pane::Appearance => Icon::Palette,
            Pane::About => Icon::Info,
        }
    }

    fn tint(self) -> Role {
        match self {
            Pane::General | Pane::About | Pane::Storage => Role::MutedForeground,
            Pane::Conversations => Role::Success,
            Pane::Accounts => Role::Primary,
            Pane::Organize => Role::Warning,
            Pane::Notifications => Role::Destructive,
            Pane::Privacy => Role::Primary,
            Pane::Appearance => Role::Success,
        }
    }

    fn parse(text: &str) -> Option<Pane> {
        [
            Pane::General,
            Pane::Accounts,
            Pane::Organize,
            Pane::Notifications,
            Pane::Privacy,
            Pane::Conversations,
            Pane::Storage,
        ]
        .into_iter()
        .find(|p| p.title() == text)
    }
}

/// Moving between settings pages.
#[derive(Clone, Copy)]
pub(crate) struct SettingsNav {
    stack: Stack<SettingsRoute>,
}

impl SettingsNav {
    pub fn push(&self, route: SettingsRoute) {
        self.stack.push(route);
    }

    pub fn pop(&self) {
        self.stack.pop();
    }
}

/// Settings: every page the app has, in the platform's shape. Mount it in the Settings sheet
/// (phones) or the Settings window (desktops).
pub fn settings_screen() -> impl IntoElement {
    let store = app_store();
    store.restore_preferences();
    let p = untracked(platform);
    if p.is_mobile() {
        let stack = Stack::new(SettingsRoute::Home);
        if let Some(route) = initial_route() {
            stack.push(route);
        }
        open_account_page_when_loaded(stack);
        return settings_stack(stack).into_element();
    }
    let pane = signal(Pane::General);
    let stack = Stack::new(SettingsRoute::Pane(Pane::General));
    if let Some(route) = initial_route() {
        if let SettingsRoute::Pane(chosen) = route {
            pane.set(chosen);
        }
        stack.reset(route);
    }
    if cfg!(debug_assertions)
        && std::env::var("XENIA_SETTINGS_PAGE")
            .is_ok_and(|p| matches!(p.as_str(), "Account" | "ChatBackup" | "Devices" | "Blocked"))
    {
        pane.set(Pane::Accounts);
        stack.reset(SettingsRoute::Pane(Pane::Accounts));
    }
    open_account_page_when_loaded(stack);
    let panes = move || {
        let mut list = vec![Pane::General, Pane::Accounts];
        if store.accounts().len() > 1 || !store.organize().categories.is_empty() {
            list.push(Pane::Organize);
        }
        list.extend([Pane::Notifications, Pane::Privacy]);
        list
    };
    // Below 640 points the switcher goes compact: glyphs alone on Windows, a bottom bar on GNOME.
    let width = signal(f32::MAX);
    let compact = computed(move || width.get() < COMPACT_BELOW);
    let switcher = move || {
        dynamic(move || {
            let items = panes()
                .into_iter()
                .map(|p| PaneItem { value: p.title().into(), icon: p.icon(), label: p.title().into() })
                .collect();
            pane_switcher(
                "Settings",
                items,
                move || pane.get().title().into(),
                move |chosen: SharedString| {
                    if let Some(next) = Pane::parse(&chosen) {
                        pane.set(next);
                        stack.reset(SettingsRoute::Pane(next));
                    }
                },
                compact.get(),
            )
        })
    };
    let content = view().flex_1().bg(tone(Role::GroupedBackground)).child(settings_stack(stack));
    let root = view().flex_1().bg(tone(Role::Background)).on_layout(move |b: &Bounds<Points>| {
        let w = b.size.width.0;
        if (w < COMPACT_BELOW) != (untracked(|| width.get()) < COMPACT_BELOW) {
            width.set(w);
        }
    });
    if p == Platform::Windows {
        root.flex_row()
            .child(
                view()
                    .w(move || px(if compact.get() { 56.0 } else { 260.0 }))
                    .pt_2()
                    .moves_all(crate::theme::MotionDuration::Base, crate::theme::Ease::Move)
                    .child(switcher()),
            )
            .child(view().flex_1().child(content))
            .into_element()
    } else if p == Platform::Gnome {
        root.child(when(move || !compact.get(), move || view().bg(tone(Role::Layer)).child(switcher())))
            .child(content)
            .child(when(
                move || compact.get(),
                move || {
                    view().bg(tone(Role::Layer)).border_t(px(1.0)).border_color(tone(Role::Border)).child(switcher())
                },
            ))
            .into_element()
    } else {
        root.child(view().bg(tone(Role::Layer)).child(switcher())).child(content).into_element()
    }
}

/// The width below which Settings' pane switcher goes compact.
const COMPACT_BELOW: f32 = 640.0;

/// Debug builds: `XENIA_SETTINGS_PAGE` opens a page at start (`Accounts`, `Privacy`, `Account`,
/// `ChatBackup`, `Devices`, `Licenses`...), for screenshots. Pages of an account open once the
/// first account has loaded.
fn initial_route() -> Option<SettingsRoute> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let name = std::env::var("XENIA_SETTINGS_PAGE").ok()?;
    let route = match name.as_str() {
        "Licenses" => SettingsRoute::Licenses,
        "AddAccount" => SettingsRoute::Flow(AccountRoute::Choose),
        "Matrix" => SettingsRoute::Flow(AccountRoute::Matrix),
        "Xmpp" => SettingsRoute::Flow(AccountRoute::Xmpp),
        "Create" => SettingsRoute::Flow(AccountRoute::Create { server: String::new(), invitation: None }),
        "Invitation" => SettingsRoute::Flow(AccountRoute::Invitation),
        "Category" => SettingsRoute::Category(None),
        "Appearance" => SettingsRoute::Pane(Pane::Appearance),
        "About" => SettingsRoute::Pane(Pane::About),
        other => SettingsRoute::Pane(Pane::parse(other)?),
    };
    Some(route)
}

/// Debug builds: the account page `XENIA_SETTINGS_PAGE` names, pushed when `index` (from
/// `XENIA_SETTINGS_ACCOUNT`, 0 by default) has loaded.
fn open_account_page_when_loaded(stack: Stack<SettingsRoute>) {
    if !cfg!(debug_assertions) {
        return;
    }
    let Ok(name) = std::env::var("XENIA_SETTINGS_PAGE") else { return };
    let index: usize = std::env::var("XENIA_SETTINGS_ACCOUNT").ok().and_then(|i| i.parse().ok()).unwrap_or(0);
    let make: fn(AccountId) -> SettingsRoute = match name.as_str() {
        "Account" => SettingsRoute::Account,
        "ChatBackup" => SettingsRoute::ChatBackup,
        "Devices" => SettingsRoute::Devices,
        "Blocked" => SettingsRoute::Blocked,
        "ContactCode" => |id| SettingsRoute::Flow(AccountRoute::ContactCode(id)),
        "SignInAgain" => |id| SettingsRoute::Flow(AccountRoute::SignInAgain(id)),
        _ => return,
    };
    let store = app_store();
    let done = stored(false);
    effect(move || {
        let Some(id) = store.accounts().get(index).map(|a| a.id.clone()) else { return };
        if done.replace(true) {
            return;
        }
        if matches!(name.as_str(), "ChatBackup" | "Devices" | "Blocked") {
            stack.push(SettingsRoute::Account(id.clone()));
        }
        stack.push(make(id));
    });
}

fn settings_stack(stack: Stack<SettingsRoute>) -> impl IntoElement {
    let nav = SettingsNav { stack };
    stack.view(SettingsRoute::key, move |route| {
        let depth = untracked(|| stack.depth());
        let back: Option<Rc<dyn Fn()>> = (depth > 1).then(|| Rc::new(move || stack.pop()) as Rc<dyn Fn()>);
        settings_page_for(route, nav, back)
    })
}

fn settings_page_for(route: SettingsRoute, nav: SettingsNav, back: Option<Rc<dyn Fn()>>) -> NavPage {
    let p = untracked(platform);
    let titled = |title: &'static str, body: AnyElement| page(title, back.clone(), Vec::new(), false, body);
    match route {
        SettingsRoute::Home => page("Settings", None, Vec::new(), true, pages::home(nav).into_element()),
        SettingsRoute::Pane(pane) if !p.is_mobile() && back.is_none() => {
            nsh_base::nav_page().title(crate::theme::cased(pane.title())).child(
                view()
                    .flex_1()
                    .bg(tone(Role::GroupedBackground))
                    .text_color(tone(Role::Foreground))
                    // Windows Settings heads each page with its name, 28pt semibold.
                    .child((p == Platform::Windows).then(|| {
                        text(crate::theme::cased(pane.title()))
                            .typeset(crate::theme::TextRole::Display)
                            .role(AccessibilityRole::Header)
                            .px(px(24.0))
                            .pt(px(20.0))
                    }))
                    .child(pages::pane(pane, nav)),
            )
        }
        SettingsRoute::Pane(pane) => titled(pane.title(), pages::pane(pane, nav).into_element()),
        SettingsRoute::Account(id) => {
            let store = app_store();
            let title = untracked(|| store.account(&id).map(|a| a.title)).unwrap_or_default();
            page(title, back, Vec::new(), false, account::account_page(id, nav).into_element())
        }
        SettingsRoute::Category(id) => titled(
            if id.is_some() { "Category" } else { "New Category" },
            organize::category_editor(id, nav).into_element(),
        ),
        SettingsRoute::ChatBackup(id) => titled("Chat Backup", super::security::chat_backup(id).into_element()),
        SettingsRoute::Devices(id) => titled("Devices", super::security::devices(id).into_element()),
        SettingsRoute::Licenses => titled("Licenses", pages::licenses().into_element()),
        SettingsRoute::Blocked(id) => {
            titled("Blocked", crate::ui::settings_page(vec![extra::blocked_group(id)]).into_element())
        }
        SettingsRoute::Flow(route) => {
            let push: Rc<dyn Fn(AccountRoute)> = Rc::new(move |r| nav.push(SettingsRoute::Flow(r)));
            let done: Rc<dyn Fn()> = Rc::new(move || nav.done_with_flow());
            account_page(route, FlowActions { push, back, done })
        }
    }
}

impl SettingsNav {
    /// The account flow finished: back to the page that started it.
    fn done_with_flow(&self) {
        self.stack.pop_while(|r| matches!(r, SettingsRoute::Flow(_)));
    }
}

/// Debug builds: with `XENIA_SETTINGS_PAGE` set, the app opens on Settings alone, signed in as
/// usual, for screenshots of each page (`scripts/demo.sh`).
pub fn preview_requested() -> bool {
    cfg!(debug_assertions) && std::env::var_os("XENIA_SETTINGS_PAGE").is_some()
}

/// The preview's root: the app's own engine and store, and Settings filling the window.
pub fn preview_root() -> impl IntoElement {
    crate::theme::install();
    let store = crate::engine::AppStore::new(crate::engine::Bridge::shared(crate::engine::system_options));
    crate::engine::follow_lifecycle(store);
    nsh_core::element::desktop::window().id("main").content(|| view().flex_1().child(settings_screen()))
}
