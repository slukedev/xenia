//! Security: chat backup and the recovery key, the account's devices and verifying them by
//! comparing emoji, and trusting the devices in an encrypted conversation (OMEMO and Matrix).

use std::{rc::Rc, time::Duration};

use nsh_core::prelude::*;
use xenia_core::{AccountId, BackupStatus, ConversationRef, Session, VerificationState};

use crate::engine::{AppStore, VerificationRequest, VerifyTarget, app_store};
use crate::screens::accounts::copy;
use crate::theme::{
    DateStyle, MotionDuration, Role, TextRole, Typeset, cased, dates, enter_motion, metrics, motion_tokens, platform,
    tone,
};
use crate::ui::{
    BadgeTone, ButtonVariant, FieldContent, Footer, Icon, IconSize, MenuEntry, Size, SkeletonShape, badge, button,
    code_well, confirm, content_row, context_menu, group, hero, hero_tile, icon, icon_button, list_row, menu, row,
    settings_page, sheet, skeleton, spinner, status_line, text_field, value_row,
};

mod encryption;
mod manage;
mod notice;

pub use encryption::{Devices, encryption_view, new_devices_title, new_devices_view, protocol_name, sent_from};
pub use manage::{Ask, ask_dialog};
pub use notice::verify_device_notice;

const COPIED_FOR: Duration = Duration::from_secs(2);
/// How long a copied secret stays on the clipboard.
const SECRET_CLIPBOARD_FOR: Duration = Duration::from_secs(60);

/// Copies `secret`, then empties the clipboard a minute later if it still holds it. The wait
/// outlives the screen: closing the page must not leave the key behind.
pub(crate) fn copy_secret(secret: String) {
    drop(set_clipboard(secret.clone()));
    Owner::detached().run(|| {
        drop(spawn(async move {
            timer(SECRET_CLIPBOARD_FOR).await;
            if clipboard_string().await == secret {
                drop(set_clipboard(String::new()));
            }
        }));
    });
}

// MARK: Chat backup

fn backup_glyph(backup: Option<BackupStatus>) -> (Icon, Role) {
    match backup {
        Some(BackupStatus::On) => (Icon::CheckCircle, Role::Success),
        Some(BackupStatus::NeedsKey) => (Icon::Key, Role::Warning),
        Some(BackupStatus::Off) => (Icon::WarningCircle, Role::Warning),
        Some(BackupStatus::Checking) | None => (Icon::Sync, Role::MutedForeground),
    }
}

/// Chat backup for a Matrix account: turn it on, unlock it with the recovery key, or replace
/// the key. A new key shows once, until the person says they saved it.
pub fn chat_backup(account: AccountId) -> impl IntoElement {
    let store = app_store();
    let fetched: Signal<Option<BackupStatus>> = signal(None);
    {
        let reply = store.encryption_status(account.clone());
        spawn(async move {
            if let Ok(status) = reply.await {
                fetched.set(Some(status.backup));
            }
        });
    }
    let backup = {
        let account = account.clone();
        move || store.encryption(&account).map(|e| e.backup).or_else(|| fetched.get())
    };
    let new_key: Signal<Option<String>> = signal(None);
    let working = signal(false);
    let failed: Signal<Option<SharedString>> = signal(None);
    let key_entry = signal(String::new());
    // The buttons are redrawn as the backup's state moves, which turning it on does; the new
    // key must still arrive.
    let owner = Owner::current();
    let run = {
        let account = account.clone();
        Rc::new(move |kind: KeyAction| {
            if untracked(|| working.get()) {
                return;
            }
            let account = account.clone();
            crate::engine::spawn_in(owner, async move {
                if matches!(kind, KeyAction::Replace)
                    && !confirm(
                        cased("Replace Your Recovery Key?"),
                        "Your old key will stop working. You’ll get a new one to save.",
                        "Replace Key",
                    )
                    .await
                {
                    return;
                }
                working.set(true);
                failed.set(None);
                let answer = match kind {
                    KeyAction::TurnOn => store.enable_backup(account).await.map(Some),
                    KeyAction::Replace => store.reset_recovery_key(account).await.map(Some),
                    KeyAction::Unlock => {
                        let key = untracked(|| key_entry.get()).trim().to_owned();
                        key_entry.set(String::new());
                        store.recover(account, key).await.map(|()| None)
                    }
                };
                working.set(false);
                match answer {
                    Ok(Some(key)) => new_key.set(Some(key)),
                    Ok(None) => {
                        if untracked(platform).is_mobile() {
                            haptic(Haptic::Notification(HapticNotification::Success));
                        }
                    }
                    Err(error) => failed.set(Some(copy::error(&error).into())),
                }
            });
        })
    };
    let hero_backup = backup.clone();
    let tile_backup = backup.clone();
    let tile_tint = backup.clone();
    let body = dynamic(move || {
        if let Some(key) = new_key.get() {
            return recovery_key_group(key, new_key).into_element();
        }
        let run = run.clone();
        match backup() {
            Some(BackupStatus::Off) => content_row(
                button()
                    .label(SharedString::from("Turn On Chat Backup"))
                    .variant(ButtonVariant::Primary)
                    .control_size(Size::Large)
                    .loading(working)
                    .on_press(move || run(KeyAction::TurnOn))
                    .w_full(),
            )
            .into_element(),
            Some(BackupStatus::NeedsKey) => {
                let unlock = run.clone();
                let unlock_2 = run.clone();
                let footer: Footer =
                    Rc::new(|| "The 48-character key you saved when you turned on chat backup.".into());
                view()
                    .gap_6()
                    .child(group(
                        None,
                        Some(footer),
                        vec![
                            content_row(
                                text_field(cased("Recovery Key"))
                                    .masked(true)
                                    .content(FieldContent::Code)
                                    .disabled(move || working.get())
                                    .bind(
                                        move || key_entry.get(),
                                        move |t| key_entry.set(t),
                                        move |_| unlock(KeyAction::Unlock),
                                    ),
                            ),
                            content_row(
                                button()
                                    .label(SharedString::from("Unlock"))
                                    .variant(ButtonVariant::Primary)
                                    .disabled(move || key_entry.with(|k| k.trim().is_empty()))
                                    .loading(working)
                                    .on_press(move || unlock_2(KeyAction::Unlock))
                                    .w_full(),
                            ),
                        ],
                    ))
                    .child(group(
                        None,
                        None,
                        vec![
                            row("Lost Your Key? Replace It…")
                                .destructive()
                                .on_press(move || run(KeyAction::Replace))
                                .surface(Role::Card)
                                .into_element(),
                        ],
                    ))
                    .into_element()
            }
            Some(BackupStatus::On) => group(
                None,
                None,
                vec![
                    row("Change Recovery Key…")
                        .on_press(move || run(KeyAction::Replace))
                        .surface(Role::Card)
                        .into_element(),
                ],
            )
            .into_element(),
            Some(BackupStatus::Checking) | None => group(
                None,
                None,
                vec![content_row(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_color(tone(Role::MutedForeground))
                        .child(text("Checking…").typeset(TextRole::Body).flex_1())
                        .child(spinner(IconSize::Inline)),
                )],
            )
            .into_element(),
        }
    });
    settings_page(vec![
        hero(
            hero_tile(move || backup_glyph(tile_backup()).0, move || backup_glyph(tile_tint()).1),
            || cased("Chat Backup").into(),
            Some(Rc::new(move || copy::backup_hero(hero_backup()).into())),
        ),
        body.into_element(),
        when(
            move || failed.get().is_some(),
            move || {
                view().px_4().child(status_line(Icon::WarningCircle, Role::Destructive, move || {
                    failed.get().unwrap_or_default()
                }))
            },
        )
        .into_element(),
    ])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyAction {
    TurnOn,
    Unlock,
    Replace,
}

/// The new recovery key, shown once: copy it, then say it's saved.
fn recovery_key_group(key: String, shown: Signal<Option<String>>) -> impl IntoElement {
    let copied = signal(false);
    let reset: Stored<Option<Spawned<()>>> = stored(None);
    let m = untracked(motion_tokens);
    let arrive = motion().entering(enter_motion(MotionDuration::Slower, m.distance(1), false));
    let footer: Footer = Rc::new(|| {
        "Keep it somewhere safe, like a password manager. You’ll need it on new devices, and it can’t be recovered."
            .into()
    });
    let copy_key = key.clone();
    view().bind_motion(&arrive).child(group(
        Some("Your Recovery Key".into()),
        Some(footer),
        vec![
            content_row(code_well(move || key.clone().into())),
            content_row(
                view()
                    .flex_row()
                    .gap_3()
                    .child(
                        button()
                            .label(move || SharedString::from(if copied.get() { "Copied" } else { "Copy" }))
                            .icon(move || if copied.get() { Icon::Check } else { Icon::Copy })
                            .variant(ButtonVariant::Secondary)
                            .on_press(move || {
                                copy_secret(copy_key.clone());
                                copied.set(true);
                                if let Some(task) = reset.replace(Some(spawn(async move {
                                    timer(COPIED_FOR).await;
                                    copied.set(false);
                                }))) {
                                    task.cancel();
                                }
                            })
                            .flex_1(),
                    )
                    .child(
                        button()
                            .label(SharedString::from("I’ve Saved My Key"))
                            .variant(ButtonVariant::Primary)
                            .on_press(move || shown.set(None))
                            .flex_1(),
                    ),
            ),
        ],
    ))
}

// MARK: Devices

fn last_seen(session: &Session) -> SharedString {
    let Some(ms) = session.last_seen_ms else { return SharedString::default() };
    let style = untracked(DateStyle::current);
    let Some(seen) = chrono::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&chrono::Local)) else {
        return SharedString::default();
    };
    let today = chrono::Local::now().date_naive();
    match (today - seen.date_naive()).num_days() {
        ..=6 => dates::day(ms, style).into(),
        7..=180 => dates::short_date(seen.date_naive(), today, style).into(),
        _ => dates::month_year(ms).into(),
    }
}

fn session_row(
    session: &Session,
    verified: bool,
    on_press: Option<Rc<dyn Fn()>>,
    actions: Option<Vec<MenuEntry>>,
) -> AnyElement {
    let name: SharedString = session.name.clone().unwrap_or_else(|| session.device_id.clone()).into();
    let detail = {
        let seen = last_seen(session);
        let id = session.device_id.clone();
        move || if seen.is_empty() { SharedString::from(id.clone()) } else { format!("{id} · {seen}").into() }
    };
    let more = actions.clone().map(|entries| menu(icon_button(Icon::More, format!("More for {name}")), entries));
    let row = list_row(move || name.clone())
        .subtitle(detail)
        .leading(crate::ui::row_icon(
            if verified { Icon::Verified } else { Icon::Key },
            if verified { Role::Success } else { Role::Warning },
        ))
        .trailing(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(badge(
                    if verified { "Verified" } else { "Not Verified" },
                    if verified { BadgeTone::Success } else { BadgeTone::Warning },
                ))
                .child(more),
        )
        .surface(Role::Card);
    let row = match on_press {
        Some(press) => row.chevron().on_press(move || press()).into_element(),
        None => row.into_element(),
    };
    match actions {
        Some(entries) => context_menu(row, entries).into_element(),
        None => row,
    }
}

/// What a device is called: its name, else its ID.
fn device_name(session: &Session) -> String {
    session.name.clone().unwrap_or_else(|| session.device_id.clone())
}

/// What the devices page has open over it.
#[derive(Debug, Clone, PartialEq)]
enum DeviceSheet {
    Verify(VerifyTarget),
    /// One device's facts and actions (phones).
    Device(String),
    Reset,
}

/// The account's devices: this one first, verifying it, then the others, each renamed, verified
/// or signed out from here.
pub fn devices(account: AccountId) -> impl IntoElement {
    let store = app_store();
    let p = untracked(platform);
    let sessions: Signal<Option<Result<Vec<Session>, SharedString>>> = signal(None);
    // Dialogs and sheets that start work here close before it answers.
    let owner = Owner::current();
    let load = {
        let account = account.clone();
        Rc::new(move || {
            let reply = store.sessions(account.clone());
            crate::engine::spawn_in(owner, async move {
                sessions.set(Some(reply.await.map_err(|e| SharedString::from(copy::error(&e)))));
            });
        })
    };
    load();
    let open_sheet: Signal<Option<DeviceSheet>> = signal(None);
    // Debug builds: `XENIA_SETTINGS_VERIFY` opens the verification sheet for screenshots.
    if cfg!(debug_assertions) && std::env::var_os("XENIA_SETTINGS_VERIFY").is_some() {
        open_sheet.set(Some(DeviceSheet::Verify(VerifyTarget::ThisDevice)));
    }
    let verified_here = {
        let account = account.clone();
        move || store.encryption(&account).map(|e| e.is_device_verified)
    };
    let backup = {
        let account = account.clone();
        move || store.encryption(&account).map(|e| e.backup)
    };
    // Rename, sign out and the recovery key share one field dialog.
    let ask: Signal<Option<manage::Ask>> = signal(None);
    let asking = signal(Asking::None);
    let working = signal(false);
    let ask_error = signal(None::<SharedString>);
    let sign_out = Rc::new(manage::SignOut {
        store,
        account: account.clone(),
        ask,
        working,
        error: ask_error,
        pending: stored(Vec::new()),
        owner,
        done: {
            let load = load.clone();
            Rc::new(move || {
                open_sheet.set(None);
                load();
            })
        },
    });
    effect(move || {
        if ask.with(Option::is_none) {
            untracked(|| asking.set(Asking::None));
        }
    });
    let rename = {
        Rc::new(move |session: Session| {
            ask_error.set(None);
            asking.set(Asking::Rename(session.device_id.clone()));
            ask.set(Some(
                manage::Ask::new("Rename Device", "Name", "Rename")
                    .message("Others may see this name.")
                    .initial(device_name(&session)),
            ));
        })
    };
    let recovery = Rc::new(move || {
        ask_error.set(None);
        asking.set(Asking::RecoveryKey);
        ask.set(Some(
            manage::Ask::new("Enter Recovery Key", "Recovery Key", "Verify")
                .message("The key you saved when you turned on chat backup.")
                .code(),
        ));
    });
    let submit: Rc<dyn Fn(String)> = {
        let account = account.clone();
        let sign_out = sign_out.clone();
        let load = load.clone();
        Rc::new(move |typed: String| match untracked(|| asking.get()) {
            Asking::None => {}
            Asking::Password => sign_out.attempt(Some(typed)),
            Asking::Rename(device) => {
                let name = typed.trim().to_owned();
                working.set(true);
                let reply = store.rename_session(account.clone(), device, name);
                let load = load.clone();
                crate::engine::spawn_in(owner, async move {
                    let answer = reply.await;
                    working.set(false);
                    match answer {
                        Ok(()) => {
                            ask.set(None);
                            load();
                        }
                        Err(e) => ask_error.set(Some(copy::error(&e).into())),
                    }
                });
            }
            Asking::RecoveryKey => {
                working.set(true);
                let reply = store.recover(account.clone(), typed.trim().to_owned());
                let load = load.clone();
                crate::engine::spawn_in(owner, async move {
                    let answer = reply.await;
                    working.set(false);
                    match answer {
                        Ok(()) => {
                            ask.set(None);
                            if untracked(platform).is_mobile() {
                                haptic(Haptic::Notification(HapticNotification::Success));
                            }
                            load();
                        }
                        Err(e) => ask_error.set(Some(copy::error(&e).into())),
                    }
                });
            }
        })
    };
    // The sign-out's own password request comes through the same dialog.
    effect(move || {
        if ask.with(|a| a.as_ref().is_some_and(|a| a.masked && !a.code)) {
            untracked(|| asking.set(Asking::Password));
        }
    });
    let subtitle: Footer = {
        let verified_here = verified_here.clone();
        Rc::new(move || {
            let others = sessions.with(|s| match s {
                Some(Ok(list)) => list.iter().filter(|s| !s.is_current).count(),
                _ => 0,
            });
            match verified_here() {
                Some(false) => format!("Verify this {} to read older messages", copy::device_kind()).into(),
                _ if others == 1 => "Signed in on 1 other device".into(),
                _ if others > 1 => format!("Signed in on {others} other devices").into(),
                _ => "Only this device".into(),
            }
        })
    };
    let reload = load.clone();
    let page_verified = verified_here.clone();
    let list_sign_out = sign_out.clone();
    let list_rename = rename.clone();
    let list_recovery = recovery.clone();
    let list = dynamic(move || match sessions.get() {
        None => group(
            None,
            None,
            (0..3)
                .map(|_| {
                    content_row(
                        view().flex_row().gap_3().items_center().child(skeleton(SkeletonShape::Circle(28.0))).child(
                            view()
                                .flex_1()
                                .gap_2()
                                .child(skeleton(SkeletonShape::Line(0.5)))
                                .child(skeleton(SkeletonShape::Line(0.3))),
                        ),
                    )
                })
                .collect(),
        )
        .into_element(),
        Some(Err(message)) => {
            let reload = reload.clone();
            view()
                .gap_3()
                .px_4()
                .child(status_line(Icon::WarningCircle, Role::Destructive, move || message.clone()))
                .child(
                    button()
                        .label(SharedString::from("Try Again"))
                        .variant(ButtonVariant::Secondary)
                        .on_press(move || reload()),
                )
                .into_element()
        }
        Some(Ok(list)) => {
            let current = list.iter().find(|s| s.is_current).cloned();
            let others: Vec<Session> = list.iter().filter(|s| !s.is_current).cloned().collect();
            let here_verified = untracked(&verified_here);
            let can_use_key = matches!(untracked(&backup), Some(BackupStatus::NeedsKey | BackupStatus::On));
            let mut this_rows = Vec::new();
            if let Some(current) = &current {
                this_rows.push(session_row(current, here_verified.unwrap_or(current.is_verified), None, None));
            }
            if here_verified == Some(false) {
                if !others.is_empty() {
                    this_rows.push(
                        row("Verify with Another Device\u{2026}")
                            .leading(icon(Icon::Chats, IconSize::Inline))
                            .on_press(move || open_sheet.set(Some(DeviceSheet::Verify(VerifyTarget::ThisDevice))))
                            .surface(Role::Card)
                            .into_element(),
                    );
                }
                if can_use_key {
                    let recovery = list_recovery.clone();
                    this_rows.push(
                        row("Verify with Recovery Key\u{2026}")
                            .leading(icon(Icon::Key, IconSize::Inline))
                            .on_press(move || recovery())
                            .surface(Role::Card)
                            .into_element(),
                    );
                }
                this_rows.push(
                    row("Can\u{2019}t Verify? Reset Encryption\u{2026}")
                        .leading(icon(Icon::Retry, IconSize::Inline))
                        .on_press(move || open_sheet.set(Some(DeviceSheet::Reset)))
                        .surface(Role::Card)
                        .into_element(),
                );
            }
            let mut other_rows: Vec<AnyElement> = others
                .iter()
                .map(|session| {
                    let device = session.device_id.clone();
                    if p.is_mobile() {
                        let press: Rc<dyn Fn()> =
                            Rc::new(move || open_sheet.set(Some(DeviceSheet::Device(device.clone()))));
                        session_row(session, session.is_verified, Some(press), None)
                    } else {
                        let entries = device_actions(
                            session,
                            here_verified == Some(true),
                            open_sheet,
                            list_rename.clone(),
                            list_sign_out.clone(),
                        );
                        session_row(session, session.is_verified, None, Some(entries))
                    }
                })
                .collect();
            if others.len() > 1 {
                let sign_out = list_sign_out.clone();
                let ids: Vec<String> = others.iter().map(|s| s.device_id.clone()).collect();
                other_rows.push(
                    row("Sign Out of Other Devices\u{2026}")
                        .destructive()
                        .on_press(move || manage::confirm_sign_out(sign_out.clone(), ids.clone(), None))
                        .surface(Role::Card)
                        .into_element(),
                );
            }
            let footer: Footer = Rc::new(|| "Sign out of any device you don\u{2019}t recognize.".into());
            view()
                .gap_6()
                .child(group(Some(format!("This {}", copy::device_kind()).into()), None, this_rows))
                .child(
                    (!other_rows.is_empty())
                        .then(|| group(Some(cased("Other Devices").into()), Some(footer), other_rows)),
                )
                .into_element()
        }
    });
    let sheet_account = account.clone();
    let open = signal(false);
    effect(move || open.set(open_sheet.with(Option::is_some)));
    effect(move || {
        if !open.get() {
            untracked(|| open_sheet.set(None));
        }
    });
    let sheet_rename = rename.clone();
    let sheet_sign_out = sign_out.clone();
    view()
        .flex_1()
        .child(settings_page(vec![
            hero(hero_tile(|| Icon::Shield, || Role::Primary), || cased("Devices").into(), Some(subtitle)),
            list.into_element(),
        ]))
        .child(sheet(open, "Devices", move || {
            let close: Rc<dyn Fn()> = {
                let load = load.clone();
                Rc::new(move || {
                    open.set(false);
                    load();
                })
            };
            match untracked(|| open_sheet.get()) {
                None => view().into_element(),
                Some(DeviceSheet::Verify(target)) => {
                    verification_view(store, sheet_account.clone(), target, close).into_element()
                }
                Some(DeviceSheet::Reset) => view()
                    .h(px((untracked(window).height.0 * 0.8).max(420.0)))
                    .child(manage::reset_encryption_view(store, sheet_account.clone(), close))
                    .into_element(),
                Some(DeviceSheet::Device(device)) => {
                    let session = sessions.with(|s| match s {
                        Some(Ok(list)) => list.iter().find(|s| s.device_id == device).cloned(),
                        _ => None,
                    });
                    match session {
                        Some(session) => device_page(
                            &session,
                            untracked(&page_verified) == Some(true),
                            open_sheet,
                            sheet_rename.clone(),
                            sheet_sign_out.clone(),
                        ),
                        None => view().into_element(),
                    }
                }
            }
        }))
        .child(manage::ask_dialog(ask, working, ask_error, submit))
}

/// Which question the field dialog is asking.
#[derive(Debug, Clone, PartialEq)]
enum Asking {
    None,
    Rename(String),
    Password,
    RecoveryKey,
}

/// Verify, Rename and Sign Out for another device, in its ••• menu and context menu.
fn device_actions(
    session: &Session,
    can_verify: bool,
    open_sheet: Signal<Option<DeviceSheet>>,
    rename: Rc<dyn Fn(Session)>,
    sign_out: Rc<manage::SignOut>,
) -> Vec<MenuEntry> {
    let mut entries = Vec::new();
    if !session.is_verified && can_verify {
        let device = session.device_id.clone();
        entries.push(MenuEntry::item(Some(Icon::Verified), "Verify\u{2026}", move || {
            open_sheet.set(Some(DeviceSheet::Verify(VerifyTarget::Session(device.clone()))))
        }));
    }
    let renamed = session.clone();
    entries.push(MenuEntry::item(Some(Icon::Edit), "Rename\u{2026}", move || rename(renamed.clone())));
    entries.push(MenuEntry::Separator);
    let (device, name) = (session.device_id.clone(), device_name(session));
    entries.push(MenuEntry::destructive(Some(Icon::SignOut), "Sign Out\u{2026}", move || {
        manage::confirm_sign_out(sign_out.clone(), vec![device.clone()], Some(name.clone()))
    }));
    entries
}

/// One device on a phone: its facts, verifying, renaming and signing it out.
fn device_page(
    session: &Session,
    can_verify: bool,
    open_sheet: Signal<Option<DeviceSheet>>,
    rename: Rc<dyn Fn(Session)>,
    sign_out: Rc<manage::SignOut>,
) -> AnyElement {
    let name = device_name(session);
    let mut facts = Vec::new();
    let seen = last_seen(session);
    if !seen.is_empty() {
        facts.push(value_row(cased("Last Active"), move || seen.clone()));
    }
    let id: SharedString = session.device_id.clone().into();
    facts.push(value_row(cased("Device ID"), move || id.clone()));
    if let Some(ip) = session.last_seen_ip.clone() {
        let ip: SharedString = ip.into();
        facts.push(value_row(cased("IP Address"), move || ip.clone()));
    }
    let mut actions = Vec::new();
    if !session.is_verified && can_verify {
        let device = session.device_id.clone();
        actions.push(
            row("Verify\u{2026}")
                .on_press(move || open_sheet.set(Some(DeviceSheet::Verify(VerifyTarget::Session(device.clone())))))
                .surface(Role::Card)
                .into_element(),
        );
    }
    let renamed = session.clone();
    actions.push(row("Rename\u{2026}").on_press(move || rename(renamed.clone())).surface(Role::Card).into_element());
    let (device, shown) = (session.device_id.clone(), name.clone());
    let verified = session.is_verified;
    view()
        .gap_6()
        .pb_4()
        .child(hero(
            hero_tile(
                move || if verified { Icon::Verified } else { Icon::Key },
                move || {
                    if verified { Role::Success } else { Role::Warning }
                },
            ),
            move || name.clone().into(),
            Some(Rc::new(move || if verified { "Verified".into() } else { "Not Verified".into() })),
        ))
        .child(group(None, None, facts))
        .child(group(None, None, actions))
        .child(group(
            None,
            None,
            vec![
                row("Sign Out of This Device\u{2026}")
                    .destructive()
                    .on_press(move || {
                        manage::confirm_sign_out(sign_out.clone(), vec![device.clone()], Some(shown.clone()))
                    })
                    .surface(Role::Card)
                    .into_element(),
            ],
        ))
        .into_element()
}

// MARK: Verification

/// Someone asked this device to verify: the sheet that compares emoji with them. It closes
/// itself when done, cancelled or dismissed.
pub fn verification_sheet(request: VerificationRequest) -> impl IntoElement {
    let store = app_store();
    let open = signal(true);
    let account = request.account_id.clone();
    sheet(open, "Verify", move || {
        if !untracked(|| open.get()) {
            return view().into_element();
        }
        verification_view(
            store,
            account.clone(),
            VerifyTarget::Incoming(request.peer.clone()),
            Rc::new(move || {
                open.set(false);
                drop(store.take_verification());
            }),
        )
        .into_element()
    })
}

/// Comparing emoji with another device: the step's words, the emoji, and its actions.
pub fn verification_view(
    store: AppStore,
    account: AccountId,
    target: VerifyTarget,
    close: Rc<dyn Fn()>,
) -> impl IntoElement {
    verifying_view(store, account, target, None, close)
}

/// Comparing emoji with someone else, through our chat: `name` is what they're called here.
pub fn person_verification_view(
    store: AppStore,
    account: AccountId,
    user_id: String,
    name: String,
    close: Rc<dyn Fn()>,
) -> impl IntoElement {
    verifying_view(store, account, VerifyTarget::Person(user_id), Some(name), close)
}

fn verifying_view(
    store: AppStore,
    account: AccountId,
    target: VerifyTarget,
    person: Option<String>,
    close: Rc<dyn Fn()>,
) -> impl IntoElement {
    let incoming = matches!(target, VerifyTarget::Incoming(_));
    let other: Option<String> = match &target {
        VerifyTarget::ThisDevice => None,
        VerifyTarget::Session(device) => Some(device.clone()),
        VerifyTarget::Incoming(peer) => Some(peer.device_name.clone().or(peer.device_id.clone()).unwrap_or_default()),
        VerifyTarget::Person(user) => Some(person.clone().unwrap_or_else(|| user.clone())),
    };
    let v = store.start_verification(account.clone(), target);
    let state = move || match v.state() {
        None if incoming => Some(VerificationState::Incoming),
        other => other,
    };
    let words = {
        let other = other.clone();
        let is_person = person.is_some();
        move || {
            let name = other.clone().unwrap_or_default();
            match state() {
                None | Some(VerificationState::Requested) if is_person => {
                    (format!("Waiting for {name}"), format!("Ask {name} to accept the request."))
                }
                Some(VerificationState::Done) if is_person => {
                    ("Verified".to_owned(), format!("You\u{2019}ve verified {name}."))
                }
                now => copy::verification_words(now.as_ref(), other.as_deref(), incoming),
            }
        }
    };
    let title_words = words.clone();
    let message_words = words.clone();
    let several = untracked(|| store.has_several_accounts());
    let account_title = untracked(|| store.account(&account)).map(|a| a.title).unwrap_or_default();
    let finished = Rc::new(move || {
        let done = matches!(untracked(state), Some(VerificationState::Done));
        if untracked(platform).is_mobile() {
            haptic(Haptic::Notification(if done { HapticNotification::Success } else { HapticNotification::Error }));
        }
    });
    {
        let finished = finished.clone();
        let seen = stored(false);
        effect(move || {
            if v.is_finished() && !seen.replace(true) {
                finished();
            }
        });
    }
    let close_cancel = close.clone();
    let cancel = move || {
        v.cancel();
        close_cancel();
    };
    let artwork = dynamic(move || {
        let m = untracked(motion_tokens);
        let swap = motion().entering(enter_motion(MotionDuration::Base, 0.0, true));
        match state() {
            Some(VerificationState::Compare { emojis, .. }) => emoji_grid(emojis).into_element(),
            Some(VerificationState::Done) => {
                view().bind_motion(&swap).child(hero_tile(|| Icon::Verified, || Role::Success)).into_element()
            }
            Some(VerificationState::Ended { .. }) => {
                view().bind_motion(&swap).child(hero_tile(|| Icon::ShieldWarning, || Role::Warning)).into_element()
            }
            _ if v.failed().is_some() => {
                view().bind_motion(&swap).child(hero_tile(|| Icon::ShieldWarning, || Role::Warning)).into_element()
            }
            _ => {
                let _ = m;
                view().bind_motion(&swap).child(hero_tile(|| Icon::Shield, || Role::Primary)).into_element()
            }
        }
    });
    let actions = {
        let close = close.clone();
        let cancel = cancel.clone();
        dynamic(move || {
            let close = close.clone();
            let cancel = cancel.clone();
            let primary = |label: &'static str, press: Rc<dyn Fn()>| {
                button()
                    .label(SharedString::from(label))
                    .variant(ButtonVariant::Primary)
                    .control_size(Size::Large)
                    .on_press(move || press())
                    .w_full()
                    .into_element()
            };
            let plain = |label: &'static str, variant: ButtonVariant, press: Rc<dyn Fn()>| {
                button()
                    .label(SharedString::from(label))
                    .variant(variant)
                    .on_press(move || press())
                    .w_full()
                    .into_element()
            };
            let buttons: Vec<AnyElement> = if v.failed().is_some() {
                vec![primary("Close", close)]
            } else {
                match state() {
                    Some(VerificationState::Incoming) => vec![
                        primary("Accept", Rc::new(move || v.accept())),
                        plain("Decline", ButtonVariant::Plain, Rc::new(cancel)),
                    ],
                    Some(VerificationState::Compare { .. }) => vec![
                        primary("They Match", Rc::new(move || v.confirm())),
                        plain("They Don’t Match", ButtonVariant::Destructive, Rc::new(move || v.mismatch())),
                    ],
                    Some(VerificationState::Done) => vec![primary("Done", close)],
                    Some(VerificationState::Ended { .. }) => vec![primary("Close", close)],
                    Some(VerificationState::Confirmed | VerificationState::Starting) => vec![
                        view().items_center().child(spinner(IconSize::Bar)).into_element(),
                        plain("Cancel", ButtonVariant::Plain, Rc::new(cancel)),
                    ],
                    _ => vec![plain("Cancel", ButtonVariant::Plain, Rc::new(cancel))],
                }
            };
            view().gap_2().children(buttons).into_element()
        })
    };
    view()
        .items_center()
        .gap_4()
        .px(px(untracked(metrics).margin))
        .pb_4()
        .min_h(px(380.0))
        .child(
            several.then(|| {
                text(account_title.clone()).typeset(TextRole::Subhead).text_color(tone(Role::MutedForeground))
            }),
        )
        .child(artwork)
        .child(
            text(move || SharedString::from(title_words().0))
                .typeset(TextRole::Title)
                .text_center()
                .role(AccessibilityRole::Header),
        )
        .child(
            text(move || match v.failed() {
                Some(error) => SharedString::from(copy::error(&error)),
                None => SharedString::from(message_words().1),
            })
            .typeset(TextRole::Body)
            .text_color(tone(Role::MutedForeground))
            .text_center()
            .max_w(px(420.0))
            .accessibility_live_region(|| nsh_core::LiveRegion::Polite),
        )
        .child(view().w_full().max_w(px(420.0)).child(actions))
}

fn emoji_grid(emojis: Vec<xenia_core::SasEmoji>) -> impl IntoElement {
    let m = untracked(motion_tokens);
    let rise = m.distance(0);
    view().flex_row().flex_wrap().justify_center().gap_3().max_w(px(420.0)).role(AccessibilityRole::List).children(
        emojis.into_iter().enumerate().map(move |(i, emoji)| {
            let arrive = motion()
                .entering(enter_motion(MotionDuration::Slower, rise, false).timing(|t| t.delay(i as f32 * 30.0)));
            let name = emoji.description.clone();
            view()
                .bind_motion(&arrive)
                .w(px(76.0))
                .items_center()
                .gap_1()
                .py_2()
                .rounded(crate::theme::corner(crate::theme::RadiusRole::Card))
                .bg(tone(Role::Secondary))
                .label(name.clone())
                .child(text(emoji.symbol).text_size(px(34.0)).accessibility_elements_hidden(true))
                .child(
                    text(name)
                        .typeset(TextRole::Caption)
                        .text_color(tone(Role::MutedForeground))
                        .number_of_lines(1)
                        .accessibility_elements_hidden(true),
                )
        }),
    )
}

// MARK: Devices in a conversation

/// The devices that can read an encrypted conversation, each with its fingerprint and trust:
/// accept, verify or refuse them. A page of its own.
pub fn encryption_devices(conversation: ConversationRef) -> impl IntoElement {
    let store = app_store();
    let devices = encryption::Devices::new(store, conversation.clone(), None);
    devices.load();
    settings_page(vec![encryption::devices_list(store, conversation, devices).into_element()])
}
