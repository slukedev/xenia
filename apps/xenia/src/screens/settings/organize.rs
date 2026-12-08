//! Organize: Together or By Account, the categories accounts sort into, and which category
//! each account is in.

use std::rc::Rc;

use nsh_core::prelude::*;
use xenia_core::{Category, CategorySuggestion, OrganizeMode, SuggestedCategory};

use super::pages::account_avatar;
use super::{SettingsNav, SettingsRoute};
use crate::engine::app_store;
use crate::screens::accounts::copy;
use crate::theme::{Role, TextRole, Typeset, cased, person_color, tone};
use crate::ui::{
    AvatarSize, ButtonVariant, Footer, Icon, MenuEntry, SegmentStyle, button, confirm, content_row, group, icon_points,
    list_row, menu, row, segmented, select, settings_page, swatch_picker, symbol_picker, text_field,
};

/// The symbols a category can wear, as the core names them.
const CATEGORY_SYMBOLS: [(&str, &str); 12] = [
    ("square.grid.2x2.fill", "Grid"),
    ("briefcase.fill", "Work"),
    ("house.fill", "Home"),
    ("person.2.fill", "People"),
    ("heart.fill", "Heart"),
    ("star.fill", "Star"),
    ("building.2.fill", "Office"),
    ("graduationcap.fill", "School"),
    ("gamecontroller.fill", "Games"),
    ("globe", "Globe"),
    ("leaf.fill", "Leaf"),
    ("book.fill", "Book"),
];

fn suggestion_name(kind: CategorySuggestion) -> &'static str {
    match kind {
        CategorySuggestion::Work => "Work",
        CategorySuggestion::Personal => "Personal",
    }
}

fn suggestion_symbol(kind: CategorySuggestion) -> &'static str {
    match kind {
        CategorySuggestion::Work => "briefcase.fill",
        CategorySuggestion::Personal => "house.fill",
    }
}

fn category_mark(category: &Category) -> AnyElement {
    let index = category.color as usize;
    let glyph = Icon::from_symbol(if category.symbol.is_empty() { "square.grid.2x2.fill" } else { &category.symbol });
    view()
        .size(px(28.0))
        .rounded(px(7.0))
        .bg(move || person_color(index))
        .items_center()
        .justify_center()
        .text_color(tone(Role::PrimaryForeground))
        .child(icon_points(glyph, 16.0, true))
        .accessibility_elements_hidden(true)
        .into_element()
}

pub fn organize_groups(nav: SettingsNav) -> Vec<AnyElement> {
    let store = app_store();
    let suggestions: Signal<Vec<SuggestedCategory>> = signal(Vec::new());
    {
        let reply = store.suggested_categories();
        spawn(async move {
            if let Ok(list) = reply.await {
                suggestions.set(list);
            }
        });
    }
    let mode_footer: Footer = Rc::new(move || {
        match store.organize().mode {
            OrganizeMode::Together => "Every account in one list.",
            OrganizeMode::ByAccount if crate::theme::platform().is_mobile() => {
                "Each account on its own page. Swipe between them."
            }
            OrganizeMode::ByAccount => "With more than one account, each gets its own page.",
        }
        .into()
    });
    vec![
        group(
            None,
            Some(mode_footer),
            vec![content_row(segmented(
                SegmentStyle::Segmented,
                "Organize",
                vec![("together".into(), "Together".into()), ("by-account".into(), cased("By Account").into())],
                move || {
                    if store.organize().mode == OrganizeMode::Together {
                        "together".into()
                    } else {
                        "by-account".into()
                    }
                },
                move |value: SharedString| {
                    store.set_organize_mode(if value.as_ref() == "together" {
                        OrganizeMode::Together
                    } else {
                        OrganizeMode::ByAccount
                    })
                },
            ))],
        )
        .into_element(),
        dynamic(move || {
            let categories = store.organize().categories;
            let mut rows: Vec<AnyElement> = categories
                .iter()
                .map(|category| {
                    let id = category.id.clone();
                    let name: SharedString = category.name.clone().into();
                    list_row(move || name.clone())
                        .leading(category_mark(category))
                        .chevron()
                        .on_press(move || nav.push(SettingsRoute::Category(Some(id.clone()))))
                        .surface(Role::Card)
                        .into_element()
                })
                .collect();
            let offered = suggestions.get();
            let add_new = move || nav.push(SettingsRoute::Category(None));
            if offered.is_empty() || !categories.is_empty() {
                rows.push(
                    row("Add Category…")
                        .leading(crate::ui::row_icon(Icon::Plus, Role::Primary))
                        .on_press(add_new)
                        .surface(Role::Card)
                        .into_element(),
                );
            } else {
                let mut entries: Vec<MenuEntry> = offered
                    .iter()
                    .map(|s| {
                        let suggestion = *s;
                        MenuEntry::item(None, suggestion_name(suggestion.kind), move || {
                            store.add_category(
                                suggestion_name(suggestion.kind).to_owned(),
                                suggestion.color,
                                suggestion_symbol(suggestion.kind).to_owned(),
                            )
                        })
                    })
                    .collect();
                entries.push(MenuEntry::Separator);
                entries.push(MenuEntry::item(Some(Icon::Plus), "New Category…", add_new));
                rows.push(content_row(menu(
                    button().label(SharedString::from("Add Category")).icon(Icon::Plus).variant(ButtonVariant::Plain),
                    entries,
                )));
            }
            group(Some(cased("Categories").into()), None, rows)
        })
        .into_element(),
        dynamic(move || {
            let categories = store.organize().categories;
            if categories.is_empty() {
                return view().into_element();
            }
            let mut items: Vec<(SharedString, SharedString)> = vec![("".into(), "None".into())];
            items.extend(categories.iter().map(|c| (c.id.clone().into(), c.name.clone().into())));
            let rows = store
                .accounts()
                .iter()
                .map(|account| {
                    let id = account.id.clone();
                    let current = account.category_id.clone().unwrap_or_default();
                    let title: SharedString = account.title.clone().into();
                    view()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .px_4()
                        .py_2()
                        .child(account_avatar(account, AvatarSize::Points(28.0)))
                        .child(text(title.clone()).typeset(TextRole::Body).flex_1().number_of_lines(1))
                        .child(select(
                            title,
                            items.clone(),
                            move || Some(current.clone().into()),
                            move |value| {
                                let chosen = value.filter(|v| !v.is_empty()).map(|v| v.to_string());
                                store.set_account_category(id.clone(), chosen);
                            },
                        ))
                        .into_element()
                })
                .collect();
            group(Some(cased("Accounts").into()), None, rows).into_element()
        })
        .into_element(),
    ]
}

/// A category's name, color and symbol; Delete. `None` makes a new one.
pub fn category_editor(id: Option<String>, nav: SettingsNav) -> impl IntoElement {
    let store = app_store();
    let existing =
        id.as_ref().and_then(|id| untracked(|| store.organize()).categories.into_iter().find(|c| c.id == *id));
    let name = signal(existing.as_ref().map(|c| c.name.clone()).unwrap_or_default());
    let color = signal(existing.as_ref().map(|c| c.color as usize).unwrap_or(4));
    let symbol = signal(existing.as_ref().map(|c| c.symbol.clone()).unwrap_or_else(|| "square.grid.2x2.fill".into()));
    let is_new = existing.is_none();
    let save = {
        let existing = existing.clone();
        Rc::new(move || {
            let typed = untracked(|| name.get()).trim().to_owned();
            if typed.is_empty() {
                return;
            }
            let (c, s) = untracked(|| (color.get() as u32, symbol.get()));
            match &existing {
                Some(category) => {
                    store.update_category(Category { name: typed, color: c, symbol: s, ..category.clone() })
                }
                None => {
                    store.add_category(typed, c, s);
                    nav.pop();
                }
            }
        })
    };
    let symbols: Vec<(Icon, SharedString)> =
        CATEGORY_SYMBOLS.iter().map(|(n, label)| (Icon::from_symbol(n), SharedString::from(*label))).collect();
    let on_symbol = {
        let save = save.clone();
        move |glyph: Icon| {
            if let Some((n, _)) = CATEGORY_SYMBOLS.iter().find(|(n, _)| Icon::from_symbol(n) == glyph) {
                symbol.set((*n).to_owned());
                if !is_new {
                    save();
                }
            }
        }
    };
    let on_color = {
        let save = save.clone();
        move |index: usize| {
            color.set(index);
            if !is_new {
                save();
            }
        }
    };
    let submit = save.clone();
    let mut groups = vec![
        group(
            None,
            None,
            vec![
                content_row(text_field(cased("Category Name")).placeholder(cased("Category Name")).bind(
                    move || name.get(),
                    move |typed| name.set(typed),
                    move |_| submit(),
                )),
                content_row(
                    view()
                        .gap_2()
                        .child(text("Color").typeset(TextRole::Subhead).text_color(tone(Role::MutedForeground)))
                        .child(swatch_picker(&copy::COLOR_NAMES, move || color.get(), on_color)),
                ),
                content_row(
                    view()
                        .gap_2()
                        .child(text("Symbol").typeset(TextRole::Subhead).text_color(tone(Role::MutedForeground)))
                        .child(symbol_picker(
                            symbols,
                            move || Icon::from_symbol(&symbol.get()),
                            move || color.get(),
                            on_symbol,
                        )),
                ),
            ],
        )
        .into_element(),
    ];
    let save_button = save.clone();
    groups.push(
        content_row(
            button()
                .label(SharedString::from(if is_new { "Add Category" } else { "Save" }))
                .variant(ButtonVariant::Primary)
                .disabled(move || name.with(|n| n.trim().is_empty()))
                .on_press(move || save_button())
                .w_full(),
        )
        .into_element(),
    );
    if let Some(category) = existing {
        let title = format!("Delete “{}”?", category.name);
        groups.push(
            group(
                None,
                None,
                vec![
                    row("Delete Category…")
                        .destructive()
                        .on_press(move || {
                            let title = title.clone();
                            let id = category.id.clone();
                            spawn(async move {
                                if confirm(title, "Its accounts stay; they’re just in no category.", "Delete").await {
                                    store.remove_category(id);
                                    nav.pop();
                                }
                            });
                        })
                        .surface(Role::Card)
                        .into_element(),
                ],
            )
            .into_element(),
        );
    }
    settings_page(groups)
}
