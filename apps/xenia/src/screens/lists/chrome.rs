//! What surrounds the rows: notices, the category buttons, the filter menu and its chips, find,
//! New Message, and what an empty list says.

use std::rc::Rc;

use nsh_core::prelude::*;
use xenia_core::{ConnectionState, ListFilter, Scope};

use super::{copy, is_plain_filter, signed_out};
use crate::engine::{AppStore, ListSource, app_store};
use crate::shell::{Page, nav};
use crate::theme::{Role, metrics, platform};
use crate::ui::{
    ButtonVariant, Icon, ItemTint, MenuEntry, SearchKeys, Size, button, category_button, empty_state, filter_chip,
    icon_button, menu, notice_banner, search_field_with,
};

/// The title a page goes by.
pub fn list_title(store: AppStore, page: &Page, archive: bool) -> String {
    if archive {
        return "Archived".into();
    }
    if let Some(kind) = page.kind {
        return copy::kind_name(kind).into();
    }
    match &page.source {
        ListSource::Together => if store.has_several_accounts() { "All Messages" } else { "Messages" }.into(),
        ListSource::Category(id) => {
            store.organize().categories.into_iter().find(|c| c.id == *id).map_or_else(|| "Category".into(), |c| c.name)
        }
        ListSource::Account(id) => store.account(id).map_or_else(|| "Account".into(), |a| a.title),
    }
}

/// The connection's notice and the accounts that need signing in again, over the rows.
pub(super) fn notices(source: impl Fn() -> ListSource + Clone + 'static) -> impl IntoElement {
    let store = app_store();
    let nav = nav();
    let connection = {
        let source = source.clone();
        computed(move || store.connection_notice(&source()).map(|(state, account)| (state, account.map(|a| a.title))))
    };
    let accounts = computed(move || signed_out(store, &source()));
    view()
        .child(dynamic(move || {
            connection.get().and_then(|(state, account)| {
                let title = copy::connection(state)?;
                let glyph = match state {
                    ConnectionState::Offline => Icon::Sync,
                    ConnectionState::Error => Icon::Warning,
                    _ => Icon::Clock,
                };
                let tint = if state == ConnectionState::Error { Role::Warning } else { Role::MutedForeground };
                Some(untracked(|| notice_banner(glyph, tint, title, account.map(SharedString::from), None)))
            })
        }))
        .child(dynamic(move || {
            accounts
                .get()
                .into_iter()
                .map(|account| {
                    untracked(|| {
                        let several = store.has_several_accounts();
                        let title = if several {
                            format!("{} is signed out", account.title)
                        } else {
                            "You\u{2019}re signed out".into()
                        };
                        let action = button()
                            .label("Sign In Again")
                            .variant(ButtonVariant::Primary)
                            .control_size(Size::Small)
                            .on_press(move || nav.signing_in.set(Some(account.id.clone())))
                            .into_element();
                        notice_banner(Icon::Warning, Role::Warning, title, None, Some(action)).into_element()
                    })
                })
                .collect::<Vec<_>>()
        }))
        .child(crate::screens::security::verify_device_notice(store))
}

/// Mail's category buttons over the merged list: All, then each category. Only in Together mode
/// with categories, on the merged list itself.
pub fn category_bar(page: Rc<dyn Fn() -> Page>) -> impl IntoElement {
    let store = app_store();
    let nav = nav();
    let categories = computed(move || store.organize().categories);
    let shown = computed(move || {
        let p = page();
        store.organize().mode == xenia_core::OrganizeMode::Together
            && !store.organize().categories.is_empty()
            && p.kind.is_none()
            && matches!(p.source, ListSource::Together | ListSource::Category(_))
    });
    let margin = untracked(metrics).margin;
    let mobile = untracked(platform).is_mobile();
    when(
        move || shown.get(),
        move || {
            let all = category_button(
                Icon::Grid,
                ItemTint::Accent,
                "All",
                move || nav.page.with(|p| p.source == ListSource::Together),
                move || nav.show(Page::all()),
            );
            scroll().horizontal().scrollbar(false).child(
                view()
                    .flex_row()
                    .gap_2()
                    .px(px(if mobile { margin } else { 10.0 }))
                    .py_2()
                    .role(AccessibilityRole::Tablist)
                    .label("Categories")
                    .child(all)
                    .child(dynamic(move || {
                        categories
                            .get()
                            .into_iter()
                            .map(|c| {
                                untracked(|| {
                                    let id = c.id.clone();
                                    let chosen = c.id.clone();
                                    category_button(
                                        if c.symbol.is_empty() { Icon::Grid } else { Icon::from_symbol(&c.symbol) },
                                        ItemTint::Person(c.color as usize),
                                        c.name.clone(),
                                        move || nav.page.with(|p| p.source == ListSource::Category(id.clone())),
                                        move || {
                                            nav.show(Page { source: ListSource::Category(chosen.clone()), kind: None })
                                        },
                                    )
                                    .into_element()
                                })
                            })
                            .collect::<Vec<_>>()
                    })),
            )
        },
    )
}

/// The filter in effect under the title, each part removable on its own.
pub fn filter_chips(page: impl Fn() -> Page + Clone + 'static) -> impl IntoElement {
    let store = app_store();
    let margin = untracked(metrics).margin;
    let mobile = untracked(platform).is_mobile();
    let chips = computed(move || {
        let query = store.query();
        let kind = if page().kind.is_some() { None } else { query.kind };
        ((query.filter != ListFilter::All).then_some(query.filter), kind)
    });
    dynamic(move || {
        let (filter, kind) = chips.get();
        untracked(move || {
            (filter.is_some() || kind.is_some()).then(|| {
                view()
                    .flex_row()
                    .gap_2()
                    .px(px(if mobile { margin } else { 10.0 }))
                    .pb_2()
                    .child(filter.map(|f| {
                        filter_chip(copy::filter_icon(f), copy::filter_name(f), move || {
                            store.set_list_filter(ListFilter::All)
                        })
                    }))
                    .child(kind.map(|k| {
                        filter_chip(copy::kind_icon(k), copy::kind_name(k), move || store.set_list_kind(None))
                    }))
            })
        })
    })
}

/// Marks everything the page shows as read (or its one kind).
pub fn mark_all_read(store: AppStore, page: &Page) {
    let accounts = store.accounts_in(&page.source).into_iter().map(|a| a.id).collect();
    store.mark_all_read(accounts, page.kind.or(store.query().kind));
}

/// The filter menu: All, Unread or Pinned; chats, rooms or both; and Mark All as Read.
pub fn filter_menu(page: impl Fn() -> Page + Clone + 'static) -> impl IntoElement {
    let store = app_store();
    let kind_page = untracked(&page).kind.is_some();
    let check = |label: &'static str, is: Rc<dyn Fn() -> bool>, set: Rc<dyn Fn()>| MenuEntry::Check {
        label: label.into(),
        checked: is,
        toggle: set,
    };
    let mut entries = Vec::new();
    for filter in [ListFilter::All, ListFilter::Unread, ListFilter::Pinned] {
        entries.push(check(
            copy::filter_name(filter),
            Rc::new(move || store.query().filter == filter),
            Rc::new(move || store.set_list_filter(filter)),
        ));
    }
    if !kind_page {
        entries.push(MenuEntry::Separator);
        for (kind, label) in [(None, "Chats and Rooms"), (Some(Scope::Chats), "Chats"), (Some(Scope::Rooms), "Rooms")] {
            entries.push(check(
                label,
                Rc::new(move || store.query().kind == kind),
                Rc::new(move || store.set_list_kind(kind)),
            ));
        }
    }
    entries.push(MenuEntry::Separator);
    let target = page.clone();
    entries.push(MenuEntry::Item {
        icon: Some(Icon::CheckCircle),
        label: "Mark All as Read".into(),
        destructive: false,
        disabled: untracked(|| store.list(&page().source).list.unread.total == 0),
        run: Rc::new(move || mark_all_read(store, &target())),
    });
    let plain = page.clone();
    menu(
        icon_button(Icon::Filter, "Filter").accessibility_label(move || {
            if is_plain_filter(store, &plain()) {
                SharedString::from("Filter")
            } else {
                SharedString::from("Filter, on")
            }
        }),
        entries,
    )
}

/// Find in the list: the core narrows every list as you type.
/// Find in List (Opt Cmd F) gives it the keyboard.
pub fn find_field() -> impl IntoElement {
    let store = app_store();
    let nav = nav();
    let field = element_ref();
    let asked = nav.find.get_untracked();
    effect(move || {
        if nav.find.get() != asked {
            field.focus();
        }
    });
    let keys = SearchKeys { field: Some(field), ..SearchKeys::default() };
    search_field_with("Search", move || store.query().text, move |text| store.set_list_text(text), keys)
}

/// New Message.
pub fn compose_button() -> impl IntoElement {
    let nav = nav();
    icon_button(Icon::Compose, "New Message").on_press(move || nav.new_message())
}

/// What an empty list says, once its first load arrived: nothing yet, nothing matching the
/// filter, nothing archived.
pub(super) fn placeholder(page: impl Fn() -> Page + 'static, archive: bool) -> impl IntoElement {
    let store = app_store();
    let nav = nav();
    let state = computed(move || {
        let p = page();
        let query = store.query();
        let filtered = query.filter != ListFilter::All || query.kind.is_some() || !query.text.trim().is_empty();
        let unread = query.filter == ListFilter::Unread && query.text.trim().is_empty();
        let all_signed_out = {
            let accounts = store.accounts_in(&p.source);
            !accounts.is_empty() && accounts.len() == signed_out(store, &p.source).len()
        };
        (filtered, unread, all_signed_out)
    });
    dynamic(move || {
        let (filtered, unread, signed_out) = state.get();
        untracked(move || {
            if archive {
                return empty_state(Icon::Archive, "No Archived Conversations", None, None).into_element();
            }
            if signed_out {
                return view().into_element();
            }
            if filtered {
                let clear = button().label("Clear Filter").variant(ButtonVariant::Secondary).on_press(move || {
                    store.set_list_filter(ListFilter::All);
                    store.set_list_kind(None);
                    store.set_list_text("");
                });
                let (glyph, title) = if unread {
                    (Icon::CheckCircle, "You\u{2019}re All Caught Up")
                } else {
                    (Icon::Filter, "No Matches")
                };
                return empty_state(glyph, title, None, Some(clear.into_element())).into_element();
            }
            let start =
                button().label("Start a Chat").variant(ButtonVariant::Primary).on_press(move || nav.new_message());
            empty_state(Icon::Chats, "No Conversations Yet", None, Some(start.into_element())).into_element()
        })
    })
}
