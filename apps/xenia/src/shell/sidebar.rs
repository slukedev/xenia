//! The sources, as Mail lists mailboxes: All Messages (with one account's chats and rooms under
//! it), the categories, then each account with its chats and rooms. The Mac and GNOME sidebar,
//! Windows' navigation pane, Android's rail (collapsed) and iPad's sidebar draw it.

use nsh_core::prelude::*;
use xenia_core::Scope;

use super::{Nav, Page};
use crate::engine::{AppStore, AvatarSource, ListSource};
use crate::screens::lists::copy;
use crate::theme::{Platform, Role, cased, platform, tone};
use crate::ui::{AvatarSize, Icon, ItemTint, RailLead, avatar, rail_item, sidebar_heading, sidebar_item};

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
pub fn items(store: AppStore, nav: Nav, collapsed: bool) -> AnyElement {
    let p = untracked(platform);
    if p == Platform::Android {
        return rail(store, nav).into_element();
    }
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
                    cased("All Messages"),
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
        .into_element()
}

/// Android's rail: All, the categories and the accounts (each by its photo or initials), a label
/// under each.
fn rail(store: AppStore, nav: Nav) -> impl IntoElement {
    let shape = computed(move || {
        let categories = store
            .organize()
            .categories
            .iter()
            .map(|c| (c.id.clone(), c.name.clone(), c.symbol.clone(), c.color))
            .collect::<Vec<_>>();
        let accounts = if store.has_several_accounts() {
            store
                .accounts()
                .iter()
                .map(|a| (a.id.clone(), a.title.clone(), a.display_name.clone(), a.avatar_url.clone()))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        (categories, accounts)
    });
    let destination = move |page: Page, lead: RailLead, label: String| {
        let counted = page.clone();
        let chosen = page.clone();
        rail_item(
            lead,
            label,
            move || unread(store, &counted),
            move || nav.page.with(|p| *p == chosen) && !nav.archive.get(),
            move || nav.show(page.clone()),
        )
        .into_element()
    };
    view().gap_1().px_1().role(AccessibilityRole::List).label("Sources").child(dynamic(move || {
        let (categories, accounts) = shape.get();
        untracked(move || {
            let mut out = vec![destination(Page::all(), RailLead::Glyph(Icon::Inbox, ItemTint::Accent), "All".into())];
            for (id, name, symbol, color) in categories {
                let glyph = if symbol.is_empty() { Icon::Grid } else { Icon::from_symbol(&symbol) };
                let page = Page { source: ListSource::Category(id), kind: None };
                out.push(destination(page, RailLead::Glyph(glyph, ItemTint::Person(color as usize)), name));
            }
            for (id, title, display_name, avatar_url) in accounts {
                let face = avatar(display_name.unwrap_or_else(|| title.clone()))
                    .size(AvatarSize::Points(24.0))
                    .source(AvatarSource::new(&id, avatar_url.as_deref()))
                    .into_element();
                let page = Page { source: ListSource::Account(id), kind: None };
                out.push(destination(page, RailLead::Face(Box::new(face)), title));
            }
            out
        })
    }))
}

/// Start chat at the top of Android's rail.
pub fn rail_fab(nav: Nav) -> AnyElement {
    crate::ui::rail_fab(Icon::Compose, "Start chat", move || nav.new_message()).into_element()
}

/// Settings at the pane's foot (Windows, Android rail) or the sidebar's (Mac, GNOME, iPad).
pub fn settings_item(nav: Nav, collapsed: bool) -> AnyElement {
    if untracked(platform) == Platform::Android {
        let item = rail_item(
            RailLead::Glyph(Icon::Settings, ItemTint::Accent),
            "Settings",
            || 0,
            move || nav.settings.get(),
            move || nav.settings.set(true),
        );
        return view().px_1().pb_2().child(item).into_element();
    }
    view()
        .px_2()
        .pb_2()
        .text_color(tone(Role::SidebarForeground))
        .child(sidebar_item(
            Icon::Settings,
            ItemTint::Accent,
            "Settings",
            || 0,
            move || nav.settings.get(),
            collapsed,
            move || nav.settings.set(true),
        ))
        .into_element()
}
