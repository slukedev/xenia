//! Wide windows: the dialect's columns. A sidebar of sources (Mac, GNOME and iPad sidebars,
//! Windows' navigation pane, Android's rail), the list, and the open conversation.

use nsh_core::prelude::*;

use super::{Nav, mounts, sidebar};
use crate::engine::AppStore;
use crate::screens::lists::{self, compose_button, filter_chips, filter_menu, find_field, list_title};
use crate::theme::{MotionDuration, Platform, Role, TextRole, Typeset, platform, tone};
use crate::ui::{Icon, icon_button, toolbar, window_title_bar, window_title_bar_on};

/// Where the pane collapses to icons on Windows.
const PANE_COLLAPSES_BELOW: f32 = 1000.0;

pub fn columns(store: AppStore, nav: Nav) -> impl IntoElement {
    let p = untracked(platform);
    let row = view()
        .flex_1()
        .flex_row()
        .min_h(px(0.0))
        .child(sidebar_column(store, nav, p))
        .child(list_column(store, nav, p))
        .child(detail_column(nav));
    if p == Platform::Windows {
        // Windows: the app's title row spans the window over the pane, the list and the
        // conversation; the pane button folds the pane to icons.
        let toggle = icon_button(Icon::List, "Navigation")
            .on_press(move || nav.set_pane_collapsed(!nav.pane_collapsed.get_untracked()));
        view()
            .flex_1()
            .bg(tone(Role::Background))
            .child(window_title_bar(|| "Xenia".into(), vec![toggle.into_element()], Vec::new()))
            .child(row)
            .into_element()
    } else {
        row.into_element()
    }
}

fn sidebar_column(store: AppStore, nav: Nav, p: Platform) -> impl IntoElement {
    let collapsed = move || match p {
        Platform::Android => true,
        Platform::Windows => nav.pane_collapsed.get() || window().width.0 < PANE_COLLAPSES_BELOW,
        _ => false,
    };
    let shown = move || nav.sidebar_shown.get() || p == Platform::Windows || p == Platform::Android;
    let width = move || -> f32 {
        if collapsed() {
            if p == Platform::Android { 80.0 } else { 52.0 }
        } else {
            match p {
                Platform::MacOs => 220.0,
                Platform::Windows => 260.0,
                _ => 250.0,
            }
        }
    };
    let top = move || match p {
        // The sidebar's own material runs up under the traffic lights (GNOME: its header bar).
        Platform::MacOs | Platform::Gnome => Some(
            window_title_bar_on(
                Role::Sidebar,
                || if untracked(platform) == Platform::Gnome { "Xenia".into() } else { SharedString::default() },
                Vec::new(),
                vec![
                    icon_button(Icon::Sidebar, "Hide Sidebar").on_press(move || nav.set_sidebar(false)).into_element(),
                ],
            )
            .into_element(),
        ),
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
            .child(dynamic(move || {
                let c = collapsed_now.get();
                untracked(move || sidebar::settings_item(nav, c).into_element())
            }))
    })
}

fn list_column(store: AppStore, nav: Nav, p: Platform) -> impl IntoElement {
    let title = move || -> SharedString {
        let page = nav.page.get();
        list_title(store, &page, nav.archive.get()).into()
    };
    let leading = vec![
        when(
            move || !nav.sidebar_shown.get() && matches!(p, Platform::MacOs | Platform::Gnome | Platform::Ios),
            move || icon_button(Icon::Sidebar, "Show Sidebar").on_press(move || nav.set_sidebar(true)),
        )
        .into_element(),
        when(
            move || nav.archive.get(),
            move || icon_button(Icon::ChevronLeft, "Back").on_press(move || nav.archive.set(false)),
        )
        .into_element(),
    ];
    let actions = vec![
        toolbar("List", vec![filter_menu(move || nav.page.get()).into_element(), compose_button().into_element()])
            .into_element(),
    ];
    let bar = match p {
        // Each column carries its own color up to the window's top edge.
        Platform::MacOs | Platform::Gnome | Platform::Windows => {
            window_title_bar_on(Role::Background, title, leading, actions).into_element()
        }
        _ => crate::ui::page_header(title, leading, actions, false).into_element(),
    };
    view()
        .w(px(if p == Platform::MacOs { 320.0 } else { 360.0 }))
        .h_full()
        .bg(tone(Role::Background))
        .border_r_1()
        .border_color(tone(Role::Separator))
        .child(bar)
        .child(view().px(px(10.0)).pb_2().child(find_field()))
        .child(filter_chips(move || nav.page.get()))
        .child(dynamic(move || {
            let archive = nav.archive.get();
            untracked(move || lists::conversation_list(move || nav.page.get(), archive, false, None).into_element())
        }))
}

fn detail_column(nav: Nav) -> impl IntoElement {
    view().flex_1().h_full().min_w(px(0.0)).bg(tone(Role::Background)).child(dynamic(move || {
        match nav.selected.get() {
            // The conversation's own title bar is the column's share of the title row.
            Some(conversation) => untracked(move || {
                let arrive = motion().entering(crate::theme::enter_motion(MotionDuration::Base, 0.0, false));
                view()
                    .flex_1()
                    .bind_motion(&arrive)
                    .child(mounts::conversation(conversation, nav.details))
                    .into_element()
            }),
            None => untracked(|| {
                view()
                    .flex_1()
                    .child(window_drag_strip())
                    .child(
                        view().flex_1().justify_center().test_id("no-conversation").child(
                            text("No Conversation Selected")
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
        Platform::MacOs | Platform::Gnome => {
            window_title_bar_on(Role::Background, SharedString::default, Vec::new(), Vec::new()).into_element()
        }
        _ => view().into_element(),
    }
}
