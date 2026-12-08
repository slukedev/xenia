//! Phones and narrow windows: one stack. The list (or, in By Account mode, a page per account
//! under a tab bar), then what it opens pushed over it, with the platform's back gestures.

use nsh_base::{nav_page, nav_stack};
use nsh_core::platform::Os;
use nsh_core::prelude::*;
use xenia_core::{AccountId, ConversationRef, OrganizeMode};

use super::{Nav, Page, Route, mounts};
use crate::engine::AvatarSource;
use crate::engine::{AppStore, ListSource};
use crate::screens::accounts::AccountRoute;
use crate::screens::conversation::Request;
use crate::screens::lists::{self, compose_button, filter_chips, filter_menu, list_title};
use crate::screens::search::{message_results, search_parts};
use crate::theme::{MotionDuration, Platform, Role, color, enter_motion, motion_tokens, platform, tone};
use crate::ui::{
    AvatarSize, ButtonVariant, Icon, MenuEntry, SearchKeys, avatar, button, icon_button, menu, page_header,
    page_header_titled, search_field_with, search_trigger, tab_bar, tab_item, tab_item_counted, toolbar_cluster,
    top_of_window,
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
                Route::Details(c) => {
                    pushed(nav, p, "Details".into(), mounts::details(c, move || nav.pop()), Vec::new())
                }
                Route::Archive(source) => pushed(
                    nav,
                    p,
                    "Archived".into(),
                    lists::conversation_list(move || Page { source: source.clone(), kind: None }, true, true, None)
                        .into_element(),
                    Vec::new(),
                ),
                Route::Search => search_route(nav, p),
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
    let search = move || {
        icon_button(Icon::Search, "Search in Conversation")
            .variant(if p == Platform::Ios { ButtonVariant::Glass } else { ButtonVariant::Plain })
            .on_press(move || nav.ask(Request::Find))
            .into_element()
    };
    let back = back_button(nav, p);
    let page = nav_page().title(title);
    let body = view()
        .flex_1()
        .relative()
        .bg(tone(Role::Background))
        .child(mounts::conversation_body(conversation.clone(), nav.request))
        .child((p == Platform::Ios).then(scroll_edge_top));
    // iOS: the face over the name's glass capsule, which opens Details; the back and search
    // buttons on glass. iOS draws its own bar from the items; elsewhere (previews) the same bar
    // is drawn here.
    if p == Platform::Ios {
        let page = if os() == Os::Ios {
            page.header_title(mounts::conversation_title(conversation)).header_right(search())
        } else {
            let row = view()
                .pt_safe_area()
                .flex_row()
                .items_start()
                .px_2()
                .py_1()
                .bg(tone(Role::Background))
                .child(view().w(px(52.0)).pt_1().child(back))
                .child(view().flex_1().min_w(px(0.0)).items_center().child(mounts::conversation_title(conversation)))
                .child(view().w(px(52.0)).pt_1().items_end().child(search()));
            page.header(top_of_window(Role::Background, row))
        };
        return page.child(body);
    }
    // Only one header is built: the system bar's items on phones, the drawn one on desktops.
    let page = if p.is_mobile() {
        page.header_title(mounts::conversation_title(conversation.clone()))
            .header_right(view().flex_row().child(search()).child(details()).into_element())
    } else {
        page.header(top_of_window(
            Role::Background,
            page_header_titled(mounts::conversation_title(conversation), vec![back], vec![search(), details()]),
        ))
    };
    page.child(body)
}

/// Back: a glass circle on iOS, the dialect's arrow elsewhere.
fn back_button(nav: Nav, p: Platform) -> AnyElement {
    icon_button(back_icon(p), "Back")
        .variant(if p == Platform::Ios { ButtonVariant::Glass } else { ButtonVariant::Plain })
        .on_press(move || nav.pop())
        .into_element()
}

/// iOS's scroll edge under a bar: what scrolls up under it fades out rather than meeting a hard
/// line.
fn scroll_edge_top() -> AnyElement {
    view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .h(px(18.0))
        .bg_linear_to_b()
        .gradient_from(move || color(Role::Background))
        .gradient_to(move || color(Role::Background).opacity(0.0))
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
        .into_element()
}

/// Search over the list: the field takes the header's title (no "Search" title over it), with
/// Cancel at its end on iOS and back at its start elsewhere, as a SearchView opens on Android.
fn search_route(nav: Nav, p: Platform) -> NavPage {
    let (field, results) = search_parts();
    let page = nav_page().title("Search").child(view().flex_1().bg(tone(Role::Background)).child(results));
    let field = view().flex_1().min_w(px(0.0)).test_id("search-field").child(field);
    if p.is_mobile() {
        let page = page.header_title(field.w(px(window().width.0 - 120.0)).into_element());
        if p == Platform::Ios {
            let cancel = button().label("Cancel").variant(ButtonVariant::Plain).on_press(move || nav.pop());
            return page.header_left(view().into_element()).header_right(cancel.into_element());
        }
        return page;
    }
    let back = back_button(nav, p);
    let row = view().flex_row().items_center().gap_2().px_2().min_h(px(48.0)).child(back).child(field);
    page.header(top_of_window(Role::Background, row))
}

fn back_icon(p: Platform) -> Icon {
    if p == Platform::Ios { Icon::ChevronLeft } else { Icon::ArrowLeft }
}

/// A page pushed over the list: the system header on iOS and Android, ours elsewhere.
fn pushed(nav: Nav, p: Platform, title: SharedString, content: AnyElement, trailing: Vec<AnyElement>) -> NavPage {
    let header_title = title.clone();
    let back = back_button(nav, p);
    nav_page()
        .title(title)
        .header(top_of_window(Role::Background, page_header(move || header_title.clone(), vec![back], trailing, false)))
        .child(view().flex_1().bg(tone(Role::Background)).child(content))
}

/// The list page: Together's merged list, or the account pages in By Account mode.
fn list_page(store: AppStore, nav: Nav, p: Platform) -> NavPage {
    let by_account = computed(move || store.organize().mode == OrganizeMode::ByAccount && store.accounts().len() > 1);
    let title = move || -> SharedString {
        let page = nav.page.get();
        list_title(store, &page, false).into()
    };
    // iPhone and Android lead with the account's photo, its menu holding Settings; GNOME ends
    // the bar with its primary menu; the desktops' narrow windows keep the gear.
    let leading: Vec<AnyElement> = match p {
        Platform::Ios | Platform::Android => vec![account_menu(store, nav)],
        Platform::Gnome => vec![search_toggle(nav)],
        _ => vec![icon_button(Icon::Settings, "Settings").on_press(move || nav.settings.set(true)).into_element()],
    };
    let filter = filter_menu(move || nav.page.get()).into_element();
    let trailing: Vec<AnyElement> = match p {
        Platform::Ios => vec![toolbar_cluster(vec![filter, compose_button().into_element()]).into_element()],
        Platform::Android => vec![filter],
        Platform::Gnome => vec![filter, compose_button().into_element(), primary_menu(nav)],
        _ => vec![filter, compose_button().into_element()],
    };
    // GNOME slides its search bar in under the header bar; the others open search's page.
    let search = if p == Platform::Gnome {
        search_bar(store, nav)
    } else {
        view().px_4().pb_2().child(search_trigger("Search", move || nav.push(Route::Search))).into_element()
    };
    let header = view()
        .bg(tone(Role::Background))
        .child(top_of_window(Role::Background, page_header(title, leading, trailing, true)))
        .child(search)
        .child(filter_chips(move || nav.page.get()));
    nav_page().title(title).header_large_title(p == Platform::Ios).header(header).child(
        view()
            .flex_1()
            .relative()
            .bg(tone(Role::Background))
            .child(dynamic(move || {
                if by_account.get() {
                    untracked(|| pager(store, nav, true, || window().width).into_element())
                } else {
                    untracked(|| {
                        if matches!(nav.page.get_untracked().source, ListSource::Account(_)) {
                            nav.show(Page::all());
                        }
                        lists::conversation_list_with(move || nav.page.get(), false, true, None, found_messages(nav, p))
                            .into_element()
                    })
                }
            }))
            .child((p == Platform::Ios).then(scroll_edge_top))
            .child((p == Platform::Android).then(|| start_chat(nav))),
    )
}

/// The app's own commands, for the account photo's menu and GNOME's primary menu.
fn app_entries(nav: Nav) -> Vec<MenuEntry> {
    vec![
        MenuEntry::item(Some(Icon::Settings), "Settings", move || nav.settings.set(true)),
        MenuEntry::item(Some(Icon::Plus), "Add Account", move || nav.add_account(AccountRoute::Choose)),
        MenuEntry::item(Some(Icon::Globe), "Browse Rooms", move || nav.browse_rooms()),
    ]
}

/// The account's photo at the header's start, opening the app's menu.
fn account_menu(store: AppStore, nav: Nav) -> AnyElement {
    let shown = move || match nav.page.get().source {
        ListSource::Account(id) => store.account(&id),
        _ => store.accounts().first().cloned(),
    };
    let trigger = dynamic(move || {
        let account = shown();
        untracked(move || {
            let (name, source) = account.map_or((String::new(), None), |a| {
                let source = AvatarSource::new(&a.id, a.avatar_url.as_deref());
                (a.display_name.clone().unwrap_or(a.title), source)
            });
            avatar(name).size(AvatarSize::Points(30.0)).source(source).into_element()
        })
    });
    let button =
        nsh_base::button().accessibility_label("Account").size(px(44.0)).items_center().justify_center().child(trigger);
    menu(button, app_entries(nav)).into_element()
}

/// GNOME's primary menu at the header bar's end.
pub(super) fn primary_menu(nav: Nav) -> AnyElement {
    menu(icon_button(Icon::List, "Main Menu"), app_entries(nav)).into_element()
}

/// GNOME's search toggle: opens the search bar, or closes it and its filter.
pub(super) fn search_toggle(nav: Nav) -> AnyElement {
    icon_button(Icon::Search, "Search")
        .on_press(
            move || if nav.searching.get_untracked() { nav.end_search() } else { nav.search(super::is_compact()) },
        )
        .into_element()
}

/// GNOME's search bar: it slides in under the header bar and filters the list in place as you
/// type; Escape closes it and clears the filter. It takes the keyboard as it opens and each time
/// Search asks.
pub(super) fn search_bar(store: AppStore, nav: Nav) -> AnyElement {
    when(
        move || nav.searching.get(),
        move || {
            let field = element_ref();
            let asked = nav.find.get_untracked();
            effect(move || {
                if nav.find.get() != asked {
                    field.focus();
                }
            });
            // Escape closes the bar from anywhere in the window, as GTK's search bar does.
            let always = KeyOptions { when: nsh_core::keymap::When::Always, ..KeyOptions::default() };
            on_key_with("escape", always, move |_| nav.end_search());
            let keys = SearchKeys { field: Some(field), ..SearchKeys::default() };
            let slide =
                motion().entering(enter_motion(MotionDuration::Base, -untracked(motion_tokens).distance(1), false));
            // The bar takes the keyboard as it arrives.
            let arrived = signal(false);
            let arrive = move |_: &Bounds<Points>| {
                if !arrived.get_untracked() {
                    arrived.set(true);
                    field.focus();
                }
            };
            view().bind_motion(&slide).px(px(10.0)).pb_2().test_id("search-bar").on_layout(arrive).child(
                search_field_with("Search", move || store.query().text, move |text| store.set_list_text(text), keys),
            )
        },
    )
    .into_element()
}

/// GNOME's search finds messages too: their section under the conversations it filters.
pub(super) fn found_messages(nav: Nav, p: Platform) -> Option<AnyElement> {
    (p == Platform::Gnome).then(|| {
        let store = crate::engine::app_store();
        when(move || nav.searching.get(), move || message_results(move || store.query().text)).into_element()
    })
}

/// By Account: a page per account side by side, swiped between, under a tab bar of accounts
/// with their unread counts (and Search, on phones). `compact` pushes what a row opens.
pub(super) fn pager(
    store: AppStore,
    nav: Nav,
    compact: bool,
    page_width: impl Fn() -> Points + Copy + 'static,
) -> impl IntoElement {
    let accounts = computed(move || store.accounts().iter().map(|a| a.id.clone()).collect::<Vec<AccountId>>());
    let scroller = element_ref();
    let width = page_width;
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
                                        compact,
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
                let mut tabs = ids
                    .iter()
                    .enumerate()
                    .map(|(index, id)| {
                        let account = store.account(id);
                        let (name, glyph) =
                            account.map_or((String::new(), Icon::Chat), |a| (a.title, Icon::from_symbol(&a.symbol)));
                        let chosen = id.clone();
                        let counted = ListSource::Account(id.clone());
                        let unread = move || store.list(&counted).list.unread.total;
                        let selected = move || nav.page.with(|p| p.source == ListSource::Account(chosen.clone()));
                        tab_item_counted(glyph, name, unread, selected, move || {
                            scroller.scroll_to(point(px(width().0 * index as f32), px(0.0)), true);
                            go(index);
                        })
                        .into_element()
                    })
                    .collect::<Vec<_>>();
                if compact {
                    tabs.push(
                        tab_item(Icon::Search, "Search", || false, move || nav.push(Route::Search)).into_element(),
                    );
                }
                view().test_id("account-tabs").child(tab_bar(tabs)).into_element()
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
