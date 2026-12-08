//! The sources, as Mail lists mailboxes: All Messages (with one account's chats and rooms under
//! it), the categories, then each account with its chats and rooms. The Mac and GNOME sidebar,
//! Windows' navigation pane, Android's rail (collapsed) and iPad's sidebar draw it.

use nsh_core::prelude::*;
use xenia_core::Scope;

use super::{Nav, Page};
use crate::engine::{AppStore, ListSource};
use crate::screens::lists::copy;
use crate::theme::{Platform, Role, platform, tone};
use crate::ui::{Icon, ItemTint, sidebar_heading, sidebar_item};

fn unread(store: AppStore, page: &Page) -> u32 {
    let counts = store.list(&page.source).list.unread;
    match page.kind {
        Some(Scope::Chats) => counts.chats,
        Some(Scope::Rooms) => counts.rooms,
        None => counts.total,
    }
}

fn item(
    store: AppStore,
    nav: Nav,
    page: Page,
    glyph: Icon,
    tint: ItemTint,
    title: String,
    collapsed: bool,
) -> AnyElement {
    counted_item(store, nav, page, glyph, tint, title, collapsed, true)
}

/// [`item`]; without `counts` the row shows no unread count, as a parent whose Chats and Rooms
/// under it count them.
#[allow(clippy::too_many_arguments)]
fn counted_item(
    store: AppStore,
    nav: Nav,
    page: Page,
    glyph: Icon,
    tint: ItemTint,
    title: String,
    collapsed: bool,
    counts: bool,
) -> AnyElement {
    let counted = page.clone();
    let chosen = page.clone();
    sidebar_item(
        glyph,
        tint,
        title,
        move || if counts { unread(store, &counted) } else { 0 },
        move || nav.page.with(|p| *p == chosen) && !nav.archive.get(),
        collapsed,
        move || nav.show(page.clone()),
    )
    .into_element()
}

/// The sidebar's items. `collapsed` shows icons alone.
pub fn items(store: AppStore, nav: Nav, collapsed: bool) -> impl IntoElement {
    let p = untracked(platform);
    let shape = computed(move || {
        let accounts = store.accounts();
        let organize = store.organize();
        (
            accounts.iter().map(|a| (a.id.clone(), a.title.clone(), a.symbol.clone(), a.color)).collect::<Vec<_>>(),
            organize
                .categories
                .iter()
                .map(|c| (c.id.clone(), c.name.clone(), c.symbol.clone(), c.color))
                .collect::<Vec<_>>(),
        )
    });
    view()
        .gap(px(if p == Platform::MacOs { 1.0 } else { 2.0 }))
        .px(px(if p == Platform::MacOs { 10.0 } else { 6.0 }))
        .role(AccessibilityRole::List)
        .label("Sources")
        .child(dynamic(move || {
            let (accounts, categories) = shape.get();
            untracked(move || {
                let mut out = Vec::new();
                let several = accounts.len() > 1;
                let leaves = !several && !collapsed && !accounts.is_empty();
                out.push(counted_item(
                    store,
                    nav,
                    Page::all(),
                    Icon::Inbox,
                    ItemTint::Accent,
                    "All Messages".into(),
                    collapsed,
                    !leaves,
                ));
                if !several
                    && !collapsed
                    && let Some((id, ..)) = accounts.first()
                {
                    for kind in [Scope::Chats, Scope::Rooms] {
                        let page = Page { source: ListSource::Account(id.clone()), kind: Some(kind) };
                        out.push(item(
                            store,
                            nav,
                            page,
                            copy::kind_icon(kind),
                            ItemTint::Accent,
                            copy::kind_name(kind).into(),
                            false,
                        ));
                    }
                }
                if !categories.is_empty() {
                    if !collapsed {
                        out.push(sidebar_heading("Categories").into_element());
                    }
                    for (id, name, symbol, color) in categories {
                        let glyph = if symbol.is_empty() { Icon::Grid } else { Icon::from_symbol(&symbol) };
                        let page = Page { source: ListSource::Category(id), kind: None };
                        out.push(item(store, nav, page, glyph, ItemTint::Person(color as usize), name, collapsed));
                    }
                }
                if several {
                    if !collapsed {
                        out.push(sidebar_heading("Accounts").into_element());
                    }
                    for (id, title, symbol, color) in accounts {
                        let page = Page { source: ListSource::Account(id.clone()), kind: None };
                        out.push(counted_item(
                            store,
                            nav,
                            page,
                            Icon::from_symbol(&symbol),
                            ItemTint::Person(color as usize),
                            title,
                            collapsed,
                            collapsed,
                        ));
                        if !collapsed {
                            for kind in [Scope::Chats, Scope::Rooms] {
                                let page = Page { source: ListSource::Account(id.clone()), kind: Some(kind) };
                                out.push(
                                    view()
                                        .pl(px(18.0))
                                        .child(item(
                                            store,
                                            nav,
                                            page,
                                            copy::kind_icon(kind),
                                            ItemTint::Person(color as usize),
                                            copy::kind_name(kind).into(),
                                            false,
                                        ))
                                        .into_element(),
                                );
                            }
                        }
                    }
                }
                out
            })
        }))
}

/// Settings at the pane's foot (Windows, Android rail) or the sidebar's (Mac, GNOME, iPad).
pub fn settings_item(nav: Nav, collapsed: bool) -> impl IntoElement {
    view().px_2().pb_2().text_color(tone(Role::SidebarForeground)).child(sidebar_item(
        Icon::Settings,
        ItemTint::Accent,
        "Settings",
        || 0,
        move || nav.settings.get(),
        collapsed,
        move || nav.settings.set(true),
    ))
}
