//! The phones' first page and each pane: accounts, notifications, privacy, appearance, about.

use std::rc::Rc;

use nsh_core::notifications::NotificationPermission;
use nsh_core::prelude::*;
use xenia_core::{AccountId, AccountInfo};

use super::{Pane, SettingsNav, SettingsRoute, extra, organize};
use crate::engine::{AppStore, AppearanceChoice, AvatarSource, app_store};
use crate::integrations::{login_item, notifications as notify};
use crate::screens::accounts::{AccountRoute, copy};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, Role, TextRole, Typeset, cased, metrics, motion_tokens, platform, tone,
};
use crate::ui::{
    AccountBadge, AvatarSize, ButtonVariant, Footer, Icon, MenuEntry, SegmentStyle, avatar, button, context_menu,
    control_row, group, list_row, row, row_icon, segmented, select, settings_page, switch, value_row,
};

/// The phones' first page: accounts, then a row per page.
pub fn home(nav: SettingsNav) -> impl IntoElement {
    let store = app_store();
    let general = move || {
        let mut rows = Vec::new();
        if store.accounts().len() > 1 || !store.organize().categories.is_empty() {
            rows.push(Pane::Organize);
        }
        rows.extend([Pane::Notifications, Pane::Privacy, Pane::Conversations, Pane::Appearance]);
        rows
    };
    let pane_row = move |pane: Pane| {
        let row = list_row(move || cased(pane.title()).into()).leading(row_icon(pane.icon(), pane.tint()));
        let row = if pane == Pane::Storage {
            row.trailing(text(extra::storage_value).typeset(TextRole::Body).text_color(tone(Role::MutedForeground)))
        } else {
            row
        };
        row.chevron().on_press(move || nav.push(SettingsRoute::Pane(pane))).surface(Role::Card).into_element()
    };
    extra::measure_storage();
    // As the Apple app: the areas, then Storage on its own, then About in place.
    let mut groups = vec![
        accounts_group(nav, false).into_element(),
        dynamic(move || group(None, None, general().into_iter().map(pane_row).collect())).into_element(),
        group(None, None, vec![pane_row(Pane::Storage)]).into_element(),
    ];
    groups.extend(about_groups(nav));
    settings_page(groups)
}

/// One pane's groups.
pub fn pane(pane: Pane, nav: SettingsNav) -> impl IntoElement {
    let content = match pane {
        Pane::General => {
            let mut all = appearance_groups();
            all.extend(conversation_groups());
            all.extend(extra::conversation_groups());
            all.extend(extra::storage_groups());
            all.extend(about_groups(nav));
            all
        }
        Pane::Accounts => vec![accounts_group(nav, true).into_element()],
        Pane::Organize => organize::organize_groups(nav),
        Pane::Notifications => notification_groups(),
        Pane::Privacy => {
            let mut all = privacy_groups();
            all.extend(extra::privacy_groups());
            all
        }
        Pane::Conversations => {
            let mut all = conversation_groups();
            all.extend(extra::conversation_groups());
            all
        }
        Pane::Storage => extra::storage_groups(),
        Pane::Appearance => appearance_groups(),
        Pane::About => about_groups(nav),
    };
    settings_page(content)
}

// MARK: Accounts

fn account_subtitle(account: &AccountInfo) -> SharedString {
    let mut address = account.address.clone().unwrap_or_default();
    if address == account.title {
        address = copy::network_name(account.network).to_owned();
    }
    match copy::account_status(account) {
        Some(status) if address.is_empty() => status.into(),
        Some(status) => format!("{address} · {status}").into(),
        None => address.into(),
    }
}

/// An account's avatar: its initials on its color, its symbol as the badge.
pub fn account_avatar(account: &AccountInfo, size: AvatarSize) -> AnyElement {
    let symbol = if account.symbol.is_empty() { None } else { Some(Icon::from_symbol(&account.symbol)) };
    avatar(account.title.clone())
        .size(size)
        .color(account.color as usize)
        .source(AvatarSource::of_account(account))
        .badge(symbol.map(|icon| AccountBadge { icon, color: account.color as usize }))
        .into_element()
}

/// The accounts, each opening its page, then Add Account. `reorder` lets them be dragged (the
/// desktops) and moved from their menus.
fn accounts_group(nav: SettingsNav, reorder: bool) -> impl IntoElement {
    let store = app_store();
    let dragging: Signal<Option<AccountId>> = signal(None);
    dynamic(move || {
        let accounts = store.accounts();
        let count = accounts.len();
        let several = count > 1;
        let mut rows: Vec<AnyElement> = accounts
            .iter()
            .enumerate()
            .map(|(index, account)| {
                let id = account.id.clone();
                let open = id.clone();
                let subtitle = account_subtitle(account);
                let title: SharedString = account.title.clone().into();
                let row = list_row(move || title.clone())
                    .subtitle(move || subtitle.clone())
                    .leading(account_avatar(account, AvatarSize::Row))
                    .chevron()
                    .on_press(move || nav.push(SettingsRoute::Account(open.clone())))
                    .surface(Role::Card)
                    .into_element();
                if reorder && several { movable(store, row, id, index, count, dragging) } else { row }
            })
            .collect();
        // Apple's settings read an action row as tinted text; elsewhere it leads with its icon.
        let apple = matches!(untracked(platform), Platform::Ios | Platform::MacOs);
        let add = list_row(|| {
            cased(if untracked(platform) == Platform::Ios { "Add Account" } else { "Add Account…" }).into()
        });
        let add = if apple { add.action() } else { add.leading(row_icon(Icon::Plus, Role::Primary)) };
        rows.push(
            add.on_press(move || nav.push(SettingsRoute::Flow(AccountRoute::Choose)))
                .surface(Role::Card)
                .test_id("add-account")
                .into_element(),
        );
        let header: Option<SharedString> = Some(if several { "Accounts" } else { "Account" }.into());
        group(header, None, rows)
    })
}

/// A row that can be dragged to a new place (desktops) and moved from its menu (everywhere).
fn movable(
    store: AppStore,
    row: AnyElement,
    id: AccountId,
    index: usize,
    count: usize,
    dragging: Signal<Option<AccountId>>,
) -> AnyElement {
    let move_to = {
        let id = id.clone();
        Rc::new(move |to: usize| {
            let mut order: Vec<AccountId> = untracked(|| store.accounts()).iter().map(|a| a.id.clone()).collect();
            if let Some(from) = order.iter().position(|a| *a == id) {
                let moved = order.remove(from);
                order.insert(to.min(order.len()), moved);
                store.reorder_accounts(order);
            }
        })
    };
    let mut menu = Vec::new();
    if index > 0 {
        let move_to = move_to.clone();
        menu.push(MenuEntry::item(Some(Icon::ArrowUp), "Move Up", move || move_to(index - 1)));
    }
    if index + 1 < count {
        let move_to = move_to.clone();
        menu.push(MenuEntry::item(Some(Icon::ArrowDown), "Move Down", move || move_to(index + 1)));
    }
    let p = untracked(platform);
    if p.is_mobile() {
        return context_menu(row, menu).into_element();
    }
    let y = animated_value(0.0);
    let step = untracked(metrics).row + 9.0;
    let lifted = {
        let id = id.clone();
        move || dragging.with(|d| d.as_ref() == Some(&id))
    };
    let start_id = id.clone();
    context_menu(
        view()
            .bind_translate_y(&y)
            .pan_values(None, Some(&y))
            .pan_activation(PanActivation {
                active_offset_y: Some(px(6.0)),
                fail_offset_x: Some(px(24.0)),
                ..PanActivation::default()
            })
            .on_pan_start(move |_: &PanEvent| dragging.set(Some(start_id.clone())))
            .on_pan_end(move |e: &PanEvent| {
                dragging.set(None);
                let at = e.value_y.unwrap_or(e.translation.y.0);
                let steps = (at / step).round() as i64;
                let m = untracked(motion_tokens);
                y.timing(0.0, m.ms(MotionDuration::Base), m.easing(Ease::Move));
                if steps != 0 && !e.cancelled {
                    let to = (index as i64 + steps).clamp(0, count as i64 - 1) as usize;
                    move_to(to);
                }
            })
            .relative()
            .rounded(crate::theme::corner(crate::theme::RadiusRole::Row))
            .moves_all(MotionDuration::Base, Ease::Move)
            .style_when(lifted, |s| s.shadow_lg().scale(1.02).bg(tone(Role::Popover)))
            .child(row),
        menu,
    )
    .into_element()
}

// MARK: Notifications

fn permission_value(permission: Option<NotificationPermission>) -> &'static str {
    match permission {
        Some(NotificationPermission::Granted) => "On",
        Some(NotificationPermission::Denied) => "Off",
        Some(NotificationPermission::Unavailable) => "Off",
        Some(NotificationPermission::Default) => "Not Asked",
        None => "",
    }
}

fn notification_groups() -> Vec<AnyElement> {
    let store = app_store();
    let permission: Signal<Option<NotificationPermission>> = signal(None);
    let asking = signal(false);
    // The answer outlives the row that asked: it hides once the permission changes.
    let owner = Owner::current();
    {
        let answer = notification_permission();
        spawn(async move {
            permission.set(Some(answer.await));
        });
    }
    let rooms: Footer = Rc::new(move || {
        if store.preferences().rooms_notify_for_all {
            "Chats and rooms notify for every message.".into()
        } else {
            "Public rooms notify only for mentions.".into()
        }
    });
    vec![
        group(
            None,
            None,
            vec![
                value_row(cased("Notifications"), move || permission_value(permission.get()).into()),
                when(
                    move || permission.get() == Some(NotificationPermission::Default),
                    move || {
                        crate::ui::content_row(
                            button()
                                .label(SharedString::from("Turn On Notifications…"))
                                .variant(ButtonVariant::Secondary)
                                .loading(asking)
                                .on_press(move || {
                                    asking.set(true);
                                    let answer = request_notification_permission();
                                    drop(crate::engine::spawn_in(owner, async move {
                                        let now = answer.await;
                                        asking.set(false);
                                        {
                                            permission.set(Some(now));
                                        }
                                    }));
                                }),
                        )
                    },
                )
                .into_element(),
            ],
        )
        .into_element(),
        login_item_group(),
        when(move || permission.get() == Some(NotificationPermission::Granted), extra::push_problem_group)
            .into_element(),
        when(
            move || permission.get() == Some(NotificationPermission::Granted),
            || {
                let previews: Footer = Rc::new(|| {
                    if notify::preferences().show_previews {
                        "Show the sender and message.".into()
                    } else {
                        "Show “New Message” only.".into()
                    }
                });
                group(
                    None,
                    Some(previews),
                    vec![
                        control_row(
                            cased("Show Previews"),
                            switch(|| notify::preferences().show_previews, "Show Previews", notify::set_show_previews),
                        ),
                        control_row(
                            cased("Sounds"),
                            switch(|| notify::preferences().sounds, "Sounds", notify::set_sounds),
                        ),
                    ],
                )
            },
        )
        .into_element(),
        group(
            None,
            Some(rooms),
            vec![control_row(
                cased("Rooms Notify For"),
                select(
                    cased("Rooms Notify For"),
                    vec![
                        ("all".into(), cased("All Messages").into()),
                        ("mentions".into(), cased("Mentions Only").into()),
                    ],
                    move || Some(if store.preferences().rooms_notify_for_all { "all" } else { "mentions" }.into()),
                    move |value| store.set_rooms_notify_preference(value.as_deref() == Some("all")),
                ),
            )],
        )
        .into_element(),
    ]
}

/// Open at Login, on the desktops that have it: the system's answer, read each time the page
/// shows.
fn login_item_group() -> AnyElement {
    if untracked(platform).is_mobile() || !login_item::is_available() {
        return view().into_element();
    }
    let on = signal(false);
    let failed: Signal<Option<SharedString>> = signal(None);
    spawn(async move {
        on.set(login_item::is_enabled().await);
    });
    let footer: Footer = Rc::new(move || {
        failed.get().unwrap_or_else(|| "Xenia notifies you only while it’s open, even with no windows.".into())
    });
    group(
        None,
        Some(footer),
        vec![control_row(
            cased("Open at Login"),
            switch(
                move || on.get(),
                "Open at Login",
                move |next| {
                    on.set(next);
                    spawn(async move {
                        match login_item::set_enabled(next).await {
                            Ok(()) => failed.set(None),
                            Err(error) => failed.set(Some(error.to_string().into())),
                        }
                        on.set(login_item::is_enabled().await);
                    });
                },
            ),
        )],
    )
    .into_element()
}

// MARK: Privacy and conversations

fn privacy_groups() -> Vec<AnyElement> {
    let store = app_store();
    let receipts: Footer = Rc::new(move || {
        if store.preferences().send_read_receipts {
            "People see when you’ve read their messages.".into()
        } else {
            "People don’t see when you’ve read their messages. Your own devices still stay in sync.".into()
        }
    });
    vec![
        group(
            None,
            Some(receipts),
            vec![control_row(
                cased("Read Receipts"),
                switch(
                    move || store.preferences().send_read_receipts,
                    "Read Receipts",
                    move |on| store.set_read_receipts_preference(on),
                ),
            )],
        )
        .into_element(),
    ]
}

fn conversation_groups() -> Vec<AnyElement> {
    let store = app_store();
    vec![
        group(
            (!untracked(platform).is_mobile()).then(|| "Conversations".into()),
            // The switch says it all: no footer restating it.
            None,
            vec![control_row(
                cased("Joins and Leaves"),
                switch(
                    move || store.preferences().show_membership_changes,
                    "Joins and Leaves",
                    move |on| store.set_membership_preference(on),
                ),
            )],
        )
        .into_element(),
    ]
}

// MARK: Appearance

fn appearance_groups() -> Vec<AnyElement> {
    let store = app_store();
    let choice = move || match store.preferences().appearance {
        AppearanceChoice::System => SharedString::from("system"),
        AppearanceChoice::Light => "light".into(),
        AppearanceChoice::Dark => "dark".into(),
    };
    let set = move |value: Option<SharedString>| {
        store.set_appearance_preference(match value.as_deref() {
            Some("light") => AppearanceChoice::Light,
            Some("dark") => AppearanceChoice::Dark,
            _ => AppearanceChoice::System,
        })
    };
    let options: Vec<(SharedString, SharedString)> =
        vec![("system".into(), "Automatic".into()), ("light".into(), "Light".into()), ("dark".into(), "Dark".into())];
    // Each platform's own form: a full-width segmented control on iOS, a trailing one sized to
    // its labels on the Mac, a trailing menu (ComboBox, combo row, dropdown) elsewhere.
    let appearance = match untracked(platform) {
        Platform::Ios => crate::ui::content_row(segmented(
            SegmentStyle::Segmented,
            "Appearance",
            options,
            choice,
            move |value: SharedString| set(Some(value)),
        ))
        .into_element(),
        // Sized to its labels: "Automatic" whole.
        Platform::MacOs => control_row(
            cased("Appearance"),
            view().w(px(260.0)).child(segmented(
                SegmentStyle::Segmented,
                "Appearance",
                options,
                choice,
                move |value: SharedString| set(Some(value)),
            )),
        ),
        _ => control_row(cased("Appearance"), select(cased("Appearance"), options, move || Some(choice()), set)),
    };
    let contrast = control_row(
        cased("Increase Contrast"),
        switch(
            move || store.preferences().increase_contrast,
            "Increase Contrast",
            move |on| store.set_contrast_preference(on),
        ),
    );
    vec![group(None, None, vec![appearance, contrast]).into_element()]
}

// MARK: About

fn about_groups(nav: SettingsNav) -> Vec<AnyElement> {
    vec![
        group(
            Some("About".into()),
            None,
            vec![
                value_row(cased("Version"), || env!("CARGO_PKG_VERSION").into()),
                row("Licenses")
                    .chevron()
                    .on_press(move || nav.push(SettingsRoute::Licenses))
                    .surface(Role::Card)
                    .into_element(),
            ],
        )
        .into_element(),
    ]
}

/// The licenses of what Xenia ships with: Phosphor Icons, MIT.
pub fn licenses() -> impl IntoElement {
    settings_page(vec![
        group(
            Some("Phosphor Icons".into()),
            None,
            vec![
                value_row(cased("License"), || "MIT".into()),
                crate::ui::content_row(
                    text(include_str!("../../ui/icons/PHOSPHOR-LICENSE"))
                        .typeset(TextRole::Footnote)
                        .text_color(tone(Role::MutedForeground))
                        .selectable(true),
                ),
            ],
        )
        .into_element(),
    ])
}
