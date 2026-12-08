//! Wide windows: the dialect's columns. A sidebar of sources (Mac, GNOME and iPad sidebars,
//! Windows' navigation pane, Android's rail), the list, and the open conversation.

use nsh_core::keymap::Keystroke;
use nsh_core::prelude::*;
use xenia_core::OrganizeMode;

use super::{Nav, mounts, sidebar};
use crate::engine::AppStore;
use crate::screens::lists::{self, compose_button, connection_subtitle, filter_chips, filter_menu, list_title};
use crate::screens::search::chrome_search;
use crate::theme::{MotionDuration, Platform, Role, TextRole, Typeset, cased, platform, tone};
use crate::ui::{Icon, SuggestLook, icon_button, toolbar, toolbar_cluster, window_title_bar_on, window_title_bar_with};

/// Where the pane collapses to icons on Windows.
const PANE_COLLAPSES_BELOW: f32 = 1000.0;
/// Where the Mac, GNOME and iPad sidebar steps aside, so the conversation keeps its width.
const SIDEBAR_HIDES_BELOW: f32 = 1000.0;

/// Whether the sidebar shows: as chosen while the window has room for it; below
/// [`SIDEBAR_HIDES_BELOW`] only once Show Sidebar asks for it there.
#[derive(Clone, Copy)]
struct Sidebar {
    nav: Nav,
    roomy: Memo<bool>,
    asked: Signal<bool>,
}

impl Sidebar {
    fn new(nav: Nav) -> Self {
        let roomy = computed(move || window().width.0 >= SIDEBAR_HIDES_BELOW);
        let asked = signal(false);
        effect(move || {
            if roomy.get() {
                asked.set(false);
            }
        });
        Sidebar { nav, roomy, asked }
    }

    fn visible(&self) -> bool {
        self.nav.sidebar_shown.get() && (self.roomy.get() || self.asked.get())
    }

    fn show(&self) {
        if !self.roomy.get_untracked() {
            self.asked.set(true);
        }
        self.nav.set_sidebar(true);
    }
}

pub fn columns(store: AppStore, nav: Nav) -> impl IntoElement {
    let p = untracked(platform);
    let sidebar = Sidebar::new(nav);
    let row = view()
        .flex_1()
        .flex_row()
        .min_h(px(0.0))
        .child(sidebar_column(store, nav, p, sidebar))
        .child(list_column(store, nav, p, sidebar))
        .child(detail_column(nav));
    if p == Platform::Windows {
        // Windows: the app's title row spans the window over the pane, the list and the
        // conversation; the pane button folds the pane to icons.
        // Its search box sits in the middle of that row, as an AutoSuggestBox does.
        let toggle = icon_button(Icon::List, "Navigation")
            .on_press(move || nav.set_pane_collapsed(!nav.pane_collapsed.get_untracked()));
        view()
            .flex_1()
            .bg(tone(Role::Background))
            .child(window_title_bar_with(
                Role::Background,
                || "Xenia".into(),
                || None,
                vec![toggle.into_element()],
                chrome_search(SuggestLook::TitleBar),
                Vec::new(),
            ))
            .child(row)
            .into_element()
    } else {
        row.into_element()
    }
}

fn sidebar_column(store: AppStore, nav: Nav, p: Platform, sidebar: Sidebar) -> impl IntoElement {
    let collapsed = move || match p {
        Platform::Android => true,
        // The pane folds to icons on narrow windows, and while the inspector takes the room.
        Platform::Windows => nav.pane_collapsed.get() || window().width.0 < PANE_COLLAPSES_BELOW || nav.details.get(),
        _ => false,
    };
    // By Account's pages take the sidebar's place, as on the Mac; the Windows pane and the
    // Android rail stay.
    let paging = computed(move || store.organize().mode == OrganizeMode::ByAccount && store.accounts().len() > 1);
    let shown = move || (sidebar.visible() && !paging.get()) || p == Platform::Windows || p == Platform::Android;
    let width = move || -> f32 {
        if collapsed() {
            if p == Platform::Android { 96.0 } else { 52.0 }
        } else {
            match p {
                Platform::MacOs => 220.0,
                Platform::Windows => 260.0,
                _ => 250.0,
            }
        }
    };
    let top = move || match p {
        // The sidebar's own material runs up under the traffic lights.
        Platform::MacOs => Some(
            window_title_bar_on(
                Role::Sidebar,
                SharedString::default,
                Vec::new(),
                vec![
                    icon_button(Icon::Sidebar, "Hide Sidebar").on_press(move || nav.set_sidebar(false)).into_element(),
                ],
            )
            .into_element(),
        ),
        // GNOME: the sidebar's header bar, its primary menu at the end.
        Platform::Gnome => Some(
            window_title_bar_on(
                Role::Sidebar,
                || "Xenia".into(),
                vec![
                    icon_button(Icon::Sidebar, "Hide Sidebar").on_press(move || nav.set_sidebar(false)).into_element(),
                ],
                vec![super::compact::primary_menu(nav)],
            )
            .into_element(),
        ),
        // Android's rail: Start chat at its top, as Material's rail carries its FAB.
        Platform::Android => {
            Some(view().items_center().pt_3().pb_2().child(super::sidebar::rail_fab(nav)).into_element())
        }
        Platform::Ios => Some(view().pt_safe_area().h(px(52.0)).into_element()),
        _ => None,
    };
    when(shown, move || {
        let collapsed_now = computed(collapsed);
        view()
            .w(move || px(width()))
            .h_full()
            .bg(tone(match p {
                Platform::Windows => Role::Background,
                _ => Role::Sidebar,
            }))
            .child(top())
            .child(scroll().flex_1().child(view().py_2().child(dynamic(move || {
                let c = collapsed_now.get();
                untracked(move || sidebar::items(store, nav, c).into_element())
            }))))
            // GNOME keeps Preferences in its primary menu.
            .child((p != Platform::Gnome).then(|| {
                dynamic(move || {
                    let c = collapsed_now.get();
                    untracked(move || sidebar::settings_item(nav, c).into_element())
                })
            }))
    })
}

fn list_column(store: AppStore, nav: Nav, p: Platform, sidebar: Sidebar) -> impl IntoElement {
    // By Account, as the Mac's account pages: the list column pages between accounts under a
    // tab bar of them.
    let by_account = computed(move || store.organize().mode == OrganizeMode::ByAccount && store.accounts().len() > 1);
    // The sidebar names the source already: the column says it only when the sidebar is away
    // (or the archive shows), as Mail's message list does.
    let title = move || -> SharedString {
        let page = nav.page.get();
        let archive = nav.archive.get();
        // The Mac's toolbar always names the list, with the connection under it.
        let named_beside = sidebar.visible() || matches!(p, Platform::Windows | Platform::Android);
        if named_beside && !archive && matches!(p, Platform::Windows | Platform::Gnome) {
            return SharedString::default();
        }
        list_title(store, &page, archive).into()
    };
    let leading = vec![
        when(
            move || {
                !sidebar.visible()
                    && !by_account.get()
                    && matches!(p, Platform::MacOs | Platform::Gnome | Platform::Ios)
            },
            move || icon_button(Icon::Sidebar, "Show Sidebar").on_press(move || sidebar.show()),
        )
        .into_element(),
        when(
            move || nav.archive.get(),
            move || icon_button(Icon::ChevronLeft, "Back").on_press(move || nav.archive.set(false)),
        )
        .into_element(),
        // GNOME's search toggle, at the header bar's start.
        if p == Platform::Gnome { super::compact::search_toggle(nav) } else { view().into_element() },
    ];
    let filter = filter_menu(move || nav.page.get()).into_element();
    let actions = match p {
        // iPad: one glass capsule.
        Platform::Ios => vec![toolbar_cluster(vec![filter, compose_button().into_element()]).into_element()],
        // Android's rail carries Start chat.
        Platform::Android => vec![filter],
        // GNOME: the primary menu moves here while the sidebar is away.
        Platform::Gnome => vec![
            toolbar("List", vec![filter, compose_button().into_element()]).into_element(),
            when(move || !sidebar.visible(), move || super::compact::primary_menu(nav)).into_element(),
        ],
        _ => vec![toolbar("List", vec![filter, compose_button().into_element()]).into_element()],
    };
    let bar = match p {
        // Each column carries its own color up to the window's top edge.
        Platform::MacOs => window_title_bar_with(
            Role::Background,
            title,
            move || connection_subtitle(store, &nav.page.get().source),
            leading,
            None,
            actions,
        )
        .into_element(),
        Platform::Gnome | Platform::Windows => {
            window_title_bar_on(Role::Background, title, leading, actions).into_element()
        }
        _ => crate::ui::page_header(title, leading, actions, false).into_element(),
    };
    // Tablets search from a field over the list; the desktops from their chrome (the Mac's
    // toolbar, Windows' title bar) or, on GNOME, the search bar under the header bar.
    let field = match p {
        Platform::Ios | Platform::Android => {
            chrome_search(SuggestLook::Field).map(|f| view().flex_row().px(px(10.0)).pb_2().child(f).into_element())
        }
        Platform::Gnome => Some(super::compact::search_bar(store, nav)),
        _ => None,
    };
    let list_width = if p == Platform::MacOs { 320.0 } else { 360.0 };
    let list_ref = element_ref();
    effect(move || {
        if nav.list_focus.get() > 0 {
            list_ref.focus();
        }
    });
    view()
        .w(px(list_width))
        .h_full()
        .bg(tone(Role::Background))
        .border_r_1()
        .border_color(tone(Role::Separator))
        .child(bar)
        .child(field)
        .child(filter_chips(move || nav.page.get()))
        .child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .element_ref(&list_ref)
                .focusable(true)
                .on_key_down(move |e: &KeyEvent| list_key(store, nav, e))
                .capture_keys(list_keys())
                .child(dynamic(move || {
                    let archive = nav.archive.get();
                    let by_account = by_account.get();
                    untracked(move || {
                        if by_account && !archive {
                            super::compact::pager(store, nav, false, move || Points(list_width)).into_element()
                        } else {
                            lists::conversation_list_with(
                                move || nav.page.get(),
                                archive,
                                false,
                                None,
                                super::compact::found_messages(nav, p),
                            )
                            .into_element()
                        }
                    })
                })),
        )
}

/// The keys the list takes while it has the focus: the arrows move the selection, Return opens.
fn list_keys() -> KeyCapture {
    let keys = ["up", "down", "enter"].into_iter().filter_map(|k| Keystroke::parse(k, os()).ok());
    KeyCapture::keys(keys)
}

fn list_key(store: AppStore, nav: Nav, e: &KeyEvent) {
    let m = e.modifiers;
    if m.shift || m.alt || m.ctrl || m.cmd {
        return;
    }
    let by = match e.key.as_ref() {
        "ArrowUp" => -1,
        "ArrowDown" => 1,
        "Enter" => {
            if let Some(open) = nav.selected.get_untracked() {
                nav.open(open, false);
            }
            return;
        }
        _ => return,
    };
    let order = if nav.archive.get_untracked() {
        lists::archive_order(store, &nav.page.get_untracked())
    } else {
        lists::order(store, &nav.page.get_untracked())
    };
    nav.move_selection(&order, by);
}

fn detail_column(nav: Nav) -> impl IntoElement {
    view().flex_1().h_full().min_w(px(super::MIN_CONVERSATION)).bg(tone(Role::Background)).child(dynamic(move || {
        match nav.selected.get() {
            // The conversation's own title bar is the column's share of the title row.
            Some(conversation) => untracked(move || {
                let arrive = motion().entering(crate::theme::enter_motion(MotionDuration::Base, 0.0, false));
                view()
                    .flex_1()
                    .bind_motion(&arrive)
                    .child(mounts::conversation(conversation, nav.details, nav.request))
                    .into_element()
            }),
            None => untracked(|| {
                view()
                    .flex_1()
                    .child(window_drag_strip())
                    .child(
                        view().flex_1().justify_center().test_id("no-conversation").child(
                            text(cased("No Conversation Selected"))
                                .typeset(TextRole::Title)
                                .text_color(tone(Role::MutedForeground))
                                .self_center(),
                        ),
                    )
                    .into_element()
            }),
        }
    }))
}

/// The detail column's share of the title row, so the window moves from there too.
fn window_drag_strip() -> AnyElement {
    match untracked(platform) {
        // The Mac's toolbar keeps its search field with no conversation open.
        Platform::MacOs => window_title_bar_on(
            Role::Background,
            SharedString::default,
            Vec::new(),
            chrome_search(SuggestLook::Toolbar).into_iter().collect(),
        )
        .into_element(),
        Platform::Gnome => {
            window_title_bar_on(Role::Background, SharedString::default, Vec::new(), Vec::new()).into_element()
        }
        _ => view().into_element(),
    }
}
