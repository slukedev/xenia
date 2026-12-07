//! Phones and narrow windows: one stack. The list (or, in By Account mode, a page per account
//! under a tab bar), then what it opens pushed over it, with the platform's back gestures.

use nsh_base::{nav_page, nav_stack};
use nsh_core::prelude::*;
use xenia_core::{AccountId, ConversationRef, OrganizeMode};

use super::{Nav, Page, Route, mounts};
use crate::engine::{AppStore, ListSource};
use crate::screens::lists::{self, compose_button, filter_chips, filter_menu, list_title};
use crate::screens::search::search_page;
use crate::theme::{Platform, Role, platform, tone};
use crate::ui::{
    ButtonVariant, Icon, button, icon_button, page_header, page_header_titled, search_trigger, tab_bar, tab_item,
};

pub fn stack(store: AppStore, nav: Nav) -> impl IntoElement {
    // Opened while the window was wide: it stays open over the list.
    if let Some(open) = nav.selected.get_untracked()
        && !nav.routes.with_untracked(|r| r.iter().any(|route| matches!(route, Route::Conversation(_))))
    {
        nav.routes.update(|r| r.push(Route::Conversation(open)));
    }
    let p = untracked(platform);
    nav_stack().flex_1().child(list_page(store, nav, p)).child(each(
        nav.routes,
        |route: &Route| route.key(),
        move |route, index| {
            let page = match route.get_untracked() {
                Route::Conversation(c) => conversation_page(store, nav, p, c),
                Route::Details(c) => pushed(nav, p, "Details".into(), mounts::details(c), Vec::new()),
                Route::Archive(source) => pushed(
                    nav,
                    p,
                    "Archived".into(),
                    lists::conversation_list(move || Page { source: source.clone(), kind: None }, true, true, None)
                        .into_element(),
                    Vec::new(),
                ),
                Route::Search => pushed(nav, p, "Search".into(), search_page().into_element(), Vec::new()),
            };
            // Back natively (a swipe, Android's back): the routes follow. `index` counts the
            // list page under them.
            page.on_dismiss(move || nav.popped_to(index.get_untracked()))
        },
    ))
}

/// The open conversation under the stack's one header: Back, its face and name, Details. iOS
/// and Android show it in the system bar (`header_title`, `header_right`); the desktops' narrow
/// windows draw the same header themselves.
fn conversation_page(store: AppStore, nav: Nav, p: Platform, conversation: ConversationRef) -> NavPage {
    let title = {
        let c = conversation.clone();
        move || -> SharedString { store.conversation(&c).map(|c| c.name).unwrap_or_default().into() }
    };
    let details = {
        let c = conversation.clone();
        move || {
            let c = c.clone();
            icon_button(Icon::Info, "Details").on_press(move || nav.push(Route::Details(c.clone()))).into_element()
        }
    };
    let back = icon_button(back_icon(p), "Back").on_press(move || nav.pop()).into_element();
    nav_page()
        .title(title)
        .header_title(mounts::conversation_title(conversation.clone()))
        .header_right(details())
        .header(page_header_titled(mounts::conversation_title(conversation.clone()), vec![back], vec![details()]))
        .child(view().flex_1().bg(tone(Role::Background)).child(mounts::conversation_body(conversation)))
}

fn back_icon(p: Platform) -> Icon {
    if p == Platform::Ios { Icon::ChevronLeft } else { Icon::ArrowLeft }
}

/// A page pushed over the list: the system header on iOS and Android, ours elsewhere.
fn pushed(nav: Nav, p: Platform, title: SharedString, content: AnyElement, trailing: Vec<AnyElement>) -> NavPage {
    let header_title = title.clone();
    let back = icon_button(back_icon(p), "Back").on_press(move || nav.pop()).into_element();
    nav_page()
        .title(title)
        .header(page_header(move || header_title.clone(), vec![back], trailing, false))
        .child(view().flex_1().bg(tone(Role::Background)).child(content))
}

/// The list page: Together's merged list, or the account pages in By Account mode.
fn list_page(store: AppStore, nav: Nav, p: Platform) -> NavPage {
    let by_account = computed(move || store.organize().mode == OrganizeMode::ByAccount && store.accounts().len() > 1);
    let title = move || -> SharedString {
        let page = nav.page.get();
        list_title(store, &page, false).into()
    };
    let settings = move || icon_button(Icon::Settings, "Settings").on_press(move || nav.settings.set(true));
    let trailing = vec![
        filter_menu(move || nav.page.get()).into_element(),
        if p != Platform::Android { compose_button().into_element() } else { view().into_element() },
    ];
    let header = view()
        .bg(tone(Role::Background))
        .child(page_header(title, vec![settings().into_element()], trailing, true))
        .child(view().px_4().pb_2().child(search_trigger("Search", move || nav.push(Route::Search))))
        .child(filter_chips(move || nav.page.get()));
    nav_page().title(title).header_large_title(p == Platform::Ios).header(header).child(
        view()
            .flex_1()
            .bg(tone(Role::Background))
            .child(dynamic(move || {
                if by_account.get() {
                    untracked(|| pager(store, nav).into_element())
                } else {
                    untracked(|| {
                        if matches!(nav.page.get_untracked().source, ListSource::Account(_)) {
                            nav.show(Page::all());
                        }
                        lists::conversation_list(move || nav.page.get(), false, true, None).into_element()
                    })
                }
            }))
            .child((p == Platform::Android).then(|| start_chat(nav))),
    )
}

/// By Account: a page per account side by side, swiped between, under a tab bar of accounts.
fn pager(store: AppStore, nav: Nav) -> impl IntoElement {
    let accounts = computed(move || store.accounts().iter().map(|a| a.id.clone()).collect::<Vec<AccountId>>());
    let scroller = element_ref();
    let width = move || window().width;
    if !matches!(nav.page.get_untracked().source, ListSource::Account(_))
        && let Some(first) = accounts.get_untracked().first().cloned()
    {
        nav.show(Page { source: ListSource::Account(first), kind: None });
    }
    let go = move |index: usize| {
        if let Some(id) = accounts.with_untracked(|a| a.get(index).cloned()) {
            nav.show(Page { source: ListSource::Account(id), kind: None });
        }
    };
    view()
        .flex_1()
        .child(
            scroll()
                .horizontal()
                .paging(true)
                .scrollbar(false)
                .flex_1()
                .element_ref(&scroller)
                .on_scroll_end(move |offset: &Point<Points>| {
                    let w = width().0.max(1.0);
                    go((offset.x.0 / w).round().max(0.0) as usize);
                })
                .child(view().flex_row().h_full().child(dynamic(move || {
                    accounts
                        .get()
                        .into_iter()
                        .map(|id| {
                            untracked(|| {
                                let source = ListSource::Account(id);
                                view()
                                    .w(width)
                                    .h_full()
                                    .child(lists::conversation_list(
                                        move || Page { source: source.clone(), kind: None },
                                        false,
                                        true,
                                        None,
                                    ))
                                    .into_element()
                            })
                        })
                        .collect::<Vec<_>>()
                }))),
        )
        .child(dynamic(move || {
            let ids = accounts.get();
            untracked(move || {
                let tabs = ids
                    .iter()
                    .enumerate()
                    .map(|(index, id)| {
                        let account = store.account(id);
                        let (name, glyph) =
                            account.map_or((String::new(), Icon::Chat), |a| (a.title, Icon::from_symbol(&a.symbol)));
                        let chosen = id.clone();
                        let selected = move || nav.page.with(|p| p.source == ListSource::Account(chosen.clone()));
                        tab_item(glyph, name, selected, move || {
                            scroller.scroll_to(point(px(width().0 * index as f32), px(0.0)), true);
                            go(index);
                        })
                        .into_element()
                    })
                    .collect::<Vec<_>>();
                tab_bar(tabs).into_element()
            })
        }))
}

/// Android's extended FAB: Start chat.
fn start_chat(nav: Nav) -> impl IntoElement {
    view().absolute().right(px(16.0)).bottom(px(16.0)).pb_safe_area().child(
        button()
            .label("Start chat")
            .icon(Icon::Compose)
            .variant(ButtonVariant::Primary)
            .on_press(move || nav.new_message()),
    )
}
