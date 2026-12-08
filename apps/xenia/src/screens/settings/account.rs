//! One account's page: where it stands, its profile, how it looks in Xenia, its contact code,
//! security, details and removing it. Only what its network can do is shown.

use std::{rc::Rc, time::Duration};

use nsh_core::prelude::*;
use xenia_core::{AccountAppearance, AccountId, AccountInfo, AccountState, BackupStatus, ConnectionState, Network};

use super::pages::account_avatar;
use super::{SettingsNav, SettingsRoute};
use crate::engine::{AppStore, app_store};
use crate::screens::accounts::{AccountRoute, copy, display_server};
use crate::theme::{Role, TextRole, Typeset, cased, tone};
use crate::ui::{
    AvatarSize, Footer, Icon, confirm, content_row, control_row, group, hero, list_row, row, row_icon, select,
    settings_page, status_line, swatch_picker, symbol_picker, text_field, value_row,
};

/// What the account's name and look become a moment after typing stops.
const SAVE_AFTER: Duration = Duration::from_millis(600);

/// The symbols an account can wear, as the core names them.
pub const ACCOUNT_SYMBOLS: [(&str, &str); 16] = [
    ("bubble.left.and.bubble.right.fill", "Chats"),
    ("bubble.left.fill", "Chat"),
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
    ("hammer.fill", "Tools"),
    ("music.note", "Music"),
    ("airplane", "Travel"),
];

/// The symbol an account shows: its own, or its network's.
pub fn account_symbol(account: &AccountInfo) -> &str {
    if !account.symbol.is_empty() {
        return &account.symbol;
    }
    match account.network {
        Network::Matrix => "bubble.left.and.bubble.right.fill",
        Network::Xmpp => "bubble.left.fill",
    }
}

/// The line under the account's name: what needs the person first.
fn hero_line(account: &AccountInfo, backup: Option<BackupStatus>, verified: Option<bool>) -> (String, bool) {
    if let AccountState::SignedOut { reason } = account.state {
        return (copy::sign_out_reason(reason).to_owned(), true);
    }
    match account.connection {
        ConnectionState::Offline => return ("Offline".to_owned(), true),
        ConnectionState::Error => return ("Can’t reach your server".to_owned(), true),
        ConnectionState::Connecting => return ("Connecting…".to_owned(), false),
        ConnectionState::Connected => {}
    }
    if verified == Some(false) && backup != Some(BackupStatus::Off) {
        return (format!("Verify this {} to read older messages", copy::device_kind()), true);
    }
    match backup {
        Some(BackupStatus::Off) => ("Turn on chat backup to keep older messages".to_owned(), true),
        Some(BackupStatus::NeedsKey) => ("Enter your recovery key to read older messages".to_owned(), true),
        _ => ("Connected".to_owned(), false),
    }
}

pub fn account_page(id: AccountId, nav: SettingsNav) -> impl IntoElement {
    let store = app_store();
    let Some(first) = untracked(|| store.account(&id)) else {
        return settings_page(Vec::new()).into_element();
    };
    let account = {
        let id = id.clone();
        let first = first.clone();
        Rc::new(move || store.account(&id).unwrap_or_else(|| first.clone()))
    };
    let caps = first.capabilities;
    let network = first.network;
    let mut groups: Vec<AnyElement> = Vec::new();

    // Where it stands.
    let line = {
        let account = account.clone();
        let id = id.clone();
        Rc::new(move || {
            let info = account();
            let encryption = store.encryption(&id);
            hero_line(&info, encryption.map(|e| e.backup), encryption.map(|e| e.is_device_verified))
        })
    };
    {
        let account = account.clone();
        let line = line.clone();
        let art = if caps.profile_photo {
            super::extra::profile_photo(account.clone(), 72.0)
        } else {
            dynamic({
                let account = account.clone();
                move || account_avatar(&account(), AvatarSize::Points(72.0))
            })
            .into_element()
        };
        groups.push(hero(art, move || account().title.into(), Some(Rc::new(move || line().0.into()))));
    }

    // Signed out: sign in again.
    {
        let account = account.clone();
        let id = id.clone();
        groups.push(
            when(
                {
                    let account = account.clone();
                    move || matches!(account().state, AccountState::SignedOut { .. })
                },
                move || {
                    let id = id.clone();
                    group(
                        None,
                        None,
                        vec![
                            row("Sign In Again")
                                .leading(row_icon(Icon::Key, Role::Warning))
                                .chevron()
                                .on_press(move || nav.push(SettingsRoute::Flow(AccountRoute::SignInAgain(id.clone()))))
                                .surface(Role::Card)
                                .into_element(),
                        ],
                    )
                },
            )
            .into_element(),
        );
    }

    // Profile: the name others see.
    if caps.display_name {
        groups.push(profile_group(store, id.clone(), first.display_name.clone().unwrap_or_default()).into_element());
    }

    // In Xenia: how it looks here.
    groups.push(look_group(store, id.clone(), account.clone()).into_element());

    // Share Contact: only XMPP accounts have a contact link in this core.
    if first.network == Network::Xmpp {
        let id = id.clone();
        groups.push(
            group(
                None,
                None,
                vec![
                    row("Share Contact")
                        .leading(row_icon(Icon::QrCode, Role::Primary))
                        .chevron()
                        .on_press(move || nav.push(SettingsRoute::Flow(AccountRoute::ContactCode(id.clone()))))
                        .surface(Role::Card)
                        .into_element(),
                ],
            )
            .into_element(),
        );
    }

    // Security.
    let mut security = Vec::new();
    if caps.sessions || caps.verification {
        let open = id.clone();
        let status = id.clone();
        security.push(
            row("Devices")
                .leading(row_icon(Icon::Shield, Role::Primary))
                .trailing(
                    text(move || {
                        match store.encryption(&status).map(|e| e.is_device_verified) {
                            Some(true) => "Verified",
                            Some(false) => "Not Verified",
                            None => "",
                        }
                        .to_owned()
                    })
                    .typeset(TextRole::Body)
                    .text_color(tone(Role::MutedForeground)),
                )
                .chevron()
                .on_press(move || nav.push(SettingsRoute::Devices(open.clone())))
                .surface(Role::Card)
                .into_element(),
        );
    }
    if caps.key_backup {
        let open = id.clone();
        let status = id.clone();
        security.push(
            row("Chat Backup")
                .leading(row_icon(Icon::Key, Role::Success))
                .trailing(
                    text(move || copy::backup_value(store.encryption(&status).map(|e| e.backup)).to_owned())
                        .typeset(TextRole::Body)
                        .text_color(tone(Role::MutedForeground)),
                )
                .chevron()
                .on_press(move || nav.push(SettingsRoute::ChatBackup(open.clone())))
                .surface(Role::Card)
                .into_element(),
        );
    }
    if !security.is_empty() {
        groups.push(group(Some(cased("Security").into()), None, security).into_element());
    }

    // Keywords and blocked people: what the server keeps, so only while signed in.
    let signed_in = {
        let account = account.clone();
        move || account().state == AccountState::SignedIn
    };
    if caps.notification_keywords {
        let id = id.clone();
        groups.push(when(signed_in.clone(), move || super::extra::keywords_group(id.clone())).into_element());
    }
    if caps.blocking {
        let id = id.clone();
        let phone = crate::theme::platform().is_mobile();
        groups.push(
            when(signed_in, move || {
                if phone { super::extra::blocked_row(id.clone(), nav) } else { super::extra::blocked_group(id.clone()) }
            })
            .into_element(),
        );
    }

    // About.
    let mut about = vec![value_row(cased("Network"), move || copy::network_name(network).into())];
    if let Some(server) = first.server.clone() {
        about.push(value_row(cased("Server"), move || display_server(&server).into()));
    }
    if let Some(device) = first.device_id.clone() {
        about.push(value_row(cased("Device ID"), move || device.clone().into()));
    }
    groups.push(group(Some(cased("About").into()), None, about).into_element());

    // Remove.
    groups.push(remove_group(store, id, account, nav).into_element());
    settings_page(groups).into_element()
}

fn profile_group(store: AppStore, id: AccountId, current: String) -> impl IntoElement {
    let name = signal(current);
    let saving = signal(false);
    let failed: Signal<Option<SharedString>> = signal(None);
    let save = move |typed: String| {
        let typed = typed.trim().to_owned();
        if typed.is_empty() {
            return;
        }
        saving.set(true);
        failed.set(None);
        let reply = store.set_display_name(id.clone(), typed);
        spawn(async move {
            let answer = reply.await;
            saving.set(false);
            if let Err(error) = answer {
                failed.set(Some(copy::error(&error).into()));
            }
        });
    };
    group(
        Some("Profile".into()),
        None,
        vec![content_row(
            text_field(cased("Name"))
                .placeholder(cased("Name"))
                .disabled(move || saving.get())
                .error(move || failed.get())
                .bind(move || name.get(), move |typed| name.set(typed), save),
        )],
    )
}

fn look_group(store: AppStore, id: AccountId, account: Rc<dyn Fn() -> AccountInfo>) -> impl IntoElement {
    let first = untracked(|| account());
    let name = signal(first.name.clone());
    let pending: Stored<Option<Spawned<()>>> = stored(None);
    // The name typed but not yet saved: leaving the page saves it at once.
    let unsaved: Stored<Option<String>> = stored(None);
    let apply = {
        let id = id.clone();
        let account = account.clone();
        Rc::new(move |change: &dyn Fn(&mut AccountAppearance)| {
            let now = untracked(|| account());
            let mut appearance =
                AccountAppearance { name: now.name.clone(), color: now.color, symbol: now.symbol.clone() };
            change(&mut appearance);
            store.update_account(id.clone(), appearance);
        })
    };
    let rename = {
        let apply = apply.clone();
        move |typed: String| {
            name.set(typed.clone());
            if let Some(task) = pending.replace(None) {
                task.cancel();
            }
            let apply = apply.clone();
            unsaved.replace(Some(typed.clone()));
            pending.replace(Some(spawn(async move {
                timer(SAVE_AFTER).await;
                unsaved.replace(None);
                apply(&|a: &mut AccountAppearance| a.name = typed.trim().to_owned());
            })));
        }
    };
    {
        let apply = apply.clone();
        cleanup(move || {
            if let Some(typed) = unsaved.try_with(Option::take).flatten() {
                apply(&|a: &mut AccountAppearance| a.name = typed.trim().to_owned());
            }
        });
    }
    let color = {
        let account = account.clone();
        move || account().color as usize
    };
    let recolor = {
        let apply = apply.clone();
        move |index: usize| apply(&|a: &mut AccountAppearance| a.color = index as u32)
    };
    let symbol = {
        let account = account.clone();
        move || Icon::from_symbol(account_symbol(&account()))
    };
    let resymbol = {
        let apply = apply.clone();
        move |glyph: Icon| {
            if let Some((name, _)) = ACCOUNT_SYMBOLS.iter().find(|(name, _)| Icon::from_symbol(name) == glyph) {
                let name = (*name).to_owned();
                apply(&move |a: &mut AccountAppearance| a.symbol = name.clone());
            }
        }
    };
    let symbols: Vec<(Icon, SharedString)> =
        ACCOUNT_SYMBOLS.iter().map(|(name, label)| (Icon::from_symbol(name), SharedString::from(*label))).collect();
    let placeholder = first.display_name.clone().or(first.address.clone()).unwrap_or_default();
    let footer: Footer = Rc::new(|| "Only you see these.".into());
    let mut rows = vec![
        content_row(text_field(cased("Description")).placeholder(placeholder).bind(
            move || name.get(),
            rename.clone(),
            rename,
        )),
        content_row(
            view()
                .gap_2()
                .child(text("Color").typeset(TextRole::Subhead).text_color(tone(Role::MutedForeground)))
                .child(swatch_picker(&copy::COLOR_NAMES, color.clone(), recolor)),
        ),
        content_row(
            view()
                .gap_2()
                .child(text("Symbol").typeset(TextRole::Subhead).text_color(tone(Role::MutedForeground)))
                .child(symbol_picker(symbols, symbol, color, resymbol)),
        ),
    ];
    let categories = untracked(|| store.organize().categories);
    if !categories.is_empty() {
        let mut items: Vec<(SharedString, SharedString)> = vec![("".into(), "None".into())];
        items.extend(categories.iter().map(|c| (SharedString::from(c.id.clone()), SharedString::from(c.name.clone()))));
        let current = account.clone();
        rows.push(control_row(
            cased("Category"),
            select(
                cased("Category"),
                items,
                move || Some(current().category_id.unwrap_or_default().into()),
                move |value| {
                    let chosen = value.filter(|v| !v.is_empty()).map(|v| v.to_string());
                    store.set_account_category(id.clone(), chosen);
                },
            ),
        ));
    }
    group(Some(cased("In Xenia").into()), Some(footer), rows)
}

fn remove_group(
    store: AppStore,
    id: AccountId,
    account: Rc<dyn Fn() -> AccountInfo>,
    nav: SettingsNav,
) -> impl IntoElement {
    let working = signal(false);
    let failed: Signal<Option<SharedString>> = signal(None);
    let remove = move || {
        if untracked(|| working.get()) {
            return;
        }
        let info = untracked(|| account());
        let several = untracked(|| store.accounts().len() > 1);
        let backup = untracked(|| store.encryption(&id)).map(|e| e.backup);
        let mut message = copy::remove_message(several);
        if let Some(warning) = copy::remove_warning(backup) {
            message = format!("{warning} {message}");
        }
        let title = format!("Remove “{}”?", info.title);
        let id = id.clone();
        spawn(async move {
            if !confirm(title, message, "Remove").await {
                return;
            }
            working.set(true);
            failed.set(None);
            let answer = store.remove_account(id).await;
            working.set(false);
            match answer {
                Ok(()) => nav.pop(),
                Err(error) => failed.set(Some(copy::error(&error).into())),
            }
        });
    };
    view()
        .gap_2()
        .child(group(
            None,
            None,
            vec![
                list_row(move || cased(if working.get() { "Removing…" } else { "Remove Account…" }).into())
                    .destructive()
                    .on_press(remove)
                    .surface(Role::Card)
                    .test_id("remove-account")
                    .into_element(),
            ],
        ))
        .child(when(
            move || failed.get().is_some(),
            move || {
                view().px_4().child(status_line(Icon::WarningCircle, Role::Destructive, move || {
                    failed.get().unwrap_or_default()
                }))
            },
        ))
}
