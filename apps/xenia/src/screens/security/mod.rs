//! Security: chat backup and the recovery key, the account's devices and verifying them by
//! comparing emoji, and trusting the devices in an encrypted conversation (OMEMO and Matrix).

use std::{rc::Rc, time::Duration};

use nsh_core::prelude::*;
use xenia_core::{
    AccountId, BackupStatus, ConversationRef, EncryptionIdentity, IdentityTrust, Session, VerificationState,
};

use crate::engine::{AppStore, VerificationRequest, VerifyTarget, app_store};
use crate::screens::accounts::copy;
use crate::theme::{MotionDuration, Role, TextRole, Typeset, enter_motion, metrics, motion_tokens, platform, tone};
use crate::ui::{
    BadgeTone, ButtonVariant, FieldContent, Footer, Icon, IconSize, Size, SkeletonShape, badge, button, code_well,
    confirm, content_row, group, hero, hero_tile, list_row, settings_page, sheet, skeleton, spinner, status_line,
    text_field,
};

const COPIED_FOR: Duration = Duration::from_secs(2);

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
    let run = {
        let account = account.clone();
        Rc::new(move |kind: KeyAction| {
            if untracked(|| working.get()) {
                return;
            }
            let account = account.clone();
            spawn(async move {
                if matches!(kind, KeyAction::Replace)
                    && !confirm(
                        "Replace Your Recovery Key?",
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
                                text_field("Recovery Key")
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
                            list_row(|| "Lost Your Key? Replace It…".into())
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
                    list_row(|| "Change Recovery Key…".into())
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
            || "Chat Backup".into(),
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
                                drop(set_clipboard(copy_key.clone()));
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
    let Some(seen) = chrono::DateTime::from_timestamp_millis(ms) else { return SharedString::default() };
    let days = (chrono::Utc::now() - seen).num_days();
    match days {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=30 => format!("{days} days ago").into(),
        _ => seen.format("%b %Y").to_string().into(),
    }
}

fn session_row(session: &Session, verified: bool, on_press: Option<Rc<dyn Fn()>>) -> AnyElement {
    let name: SharedString = session.name.clone().unwrap_or_else(|| session.device_id.clone()).into();
    let detail = {
        let seen = last_seen(session);
        let id = session.device_id.clone();
        move || if seen.is_empty() { SharedString::from(id.clone()) } else { format!("{id} · {seen}").into() }
    };
    let row = list_row(move || name.clone())
        .subtitle(detail)
        .leading(crate::ui::row_icon(
            if verified { Icon::Verified } else { Icon::Key },
            if verified { Role::Success } else { Role::Warning },
        ))
        .trailing(badge(
            if verified { "Verified" } else { "Not Verified" },
            if verified { BadgeTone::Success } else { BadgeTone::Warning },
        ))
        .surface(Role::Card);
    match on_press {
        Some(press) => row.on_press(move || press()).into_element(),
        None => row.into_element(),
    }
}

/// The account's devices: this one first, verifying it, then the others.
pub fn devices(account: AccountId) -> impl IntoElement {
    let store = app_store();
    let sessions: Signal<Option<Result<Vec<Session>, SharedString>>> = signal(None);
    let load = {
        let account = account.clone();
        Rc::new(move || {
            let reply = store.sessions(account.clone());
            spawn(async move {
                sessions.set(Some(reply.await.map_err(|e| SharedString::from(copy::error(&e)))));
            });
        })
    };
    load();
    let verifying: Signal<Option<VerifyTarget>> = signal(None);
    // Debug builds: `XENIA_SETTINGS_VERIFY` opens the verification sheet for screenshots.
    if cfg!(debug_assertions) && std::env::var_os("XENIA_SETTINGS_VERIFY").is_some() {
        verifying.set(Some(VerifyTarget::ThisDevice));
    }
    let verified_here = {
        let account = account.clone();
        move || store.encryption(&account).map(|e| e.is_device_verified)
    };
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
            let mut this_rows = Vec::new();
            if let Some(current) = &current {
                this_rows.push(session_row(current, here_verified.unwrap_or(current.is_verified), None));
            }
            if here_verified == Some(false) {
                this_rows.push(content_row(
                    button()
                        .label(SharedString::from("Verify…"))
                        .variant(ButtonVariant::Primary)
                        .disabled(move || false)
                        .on_press(move || verifying.set(Some(VerifyTarget::ThisDevice)))
                        .w_full(),
                ));
            }
            let other_rows: Vec<AnyElement> = others
                .iter()
                .map(|session| {
                    let device = session.device_id.clone();
                    let press: Option<Rc<dyn Fn()>> =
                        (!session.is_verified && here_verified == Some(true)).then(|| {
                            Rc::new(move || verifying.set(Some(VerifyTarget::Session(device.clone())))) as Rc<dyn Fn()>
                        });
                    session_row(session, session.is_verified, press)
                })
                .collect();
            view()
                .gap_6()
                .child(group(Some(format!("This {}", copy::device_kind()).into()), None, this_rows))
                .child((!other_rows.is_empty()).then(|| group(Some("Other Devices".into()), None, other_rows)))
                .into_element()
        }
    });
    let sheet_account = account.clone();
    let open = signal(false);
    effect(move || open.set(verifying.get().is_some()));
    effect(move || {
        if !open.get() {
            verifying.set(None);
        }
    });
    view()
        .flex_1()
        .child(settings_page(vec![
            hero(hero_tile(|| Icon::Shield, || Role::Primary), || "Devices".into(), Some(subtitle)),
            list.into_element(),
        ]))
        .child(sheet(open, "Verify", move || {
            let Some(target) = untracked(|| verifying.get()) else { return view().into_element() };
            let reload = load.clone();
            verification_view(
                store,
                sheet_account.clone(),
                target,
                Rc::new(move || {
                    open.set(false);
                    reload();
                }),
            )
            .into_element()
        }))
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
    let incoming = matches!(target, VerifyTarget::Incoming(_));
    let other: Option<String> = match &target {
        VerifyTarget::ThisDevice => None,
        VerifyTarget::Session(device) => Some(device.clone()),
        VerifyTarget::Incoming(peer) => Some(peer.device_name.clone().or(peer.device_id.clone()).unwrap_or_default()),
    };
    let v = store.start_verification(account.clone(), target);
    let state = move || match v.state() {
        None if incoming => Some(VerificationState::Incoming),
        other => other,
    };
    let words = {
        let other = other.clone();
        move || copy::verification_words(state().as_ref(), other.as_deref(), incoming)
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

/// A fingerprint as people compare it: groups of eight lowercase hex digits.
pub fn format_fingerprint(fingerprint: &str) -> String {
    let digits: Vec<char> =
        fingerprint.chars().filter(char::is_ascii_hexdigit).map(|c| c.to_ascii_lowercase()).collect();
    digits.chunks(8).map(|chunk| chunk.iter().collect::<String>()).collect::<Vec<_>>().join(" ")
}

fn trust_badge(trust: IdentityTrust) -> (&'static str, BadgeTone) {
    match trust {
        IdentityTrust::Verified => ("Verified", BadgeTone::Success),
        IdentityTrust::Undecided => ("Not Verified", BadgeTone::Neutral),
        IdentityTrust::Distrusted => ("Not Trusted", BadgeTone::Danger),
        IdentityTrust::NeedsDecision => ("New Device", BadgeTone::Warning),
    }
}

/// Mine first, then by owner; old devices only while they need a decision.
pub fn arrange_identities(mut identities: Vec<EncryptionIdentity>) -> Vec<EncryptionIdentity> {
    identities.retain(|i| i.is_active || i.trust == IdentityTrust::NeedsDecision);
    identities.sort_by(|a, b| b.is_mine.cmp(&a.is_mine).then_with(|| a.owner.cmp(&b.owner)));
    identities.dedup_by(|a, b| a.owner == b.owner && a.device_id == b.device_id);
    identities
}

/// The devices that can read an encrypted conversation, each with its fingerprint and trust:
/// accept, verify or refuse them. For the conversation's details.
pub fn encryption_devices(conversation: ConversationRef) -> impl IntoElement {
    let store = app_store();
    let identities: Signal<Option<Result<Vec<EncryptionIdentity>, SharedString>>> = signal(None);
    let working: Signal<Option<String>> = signal(None);
    let failed: Signal<Option<SharedString>> = signal(None);
    {
        let reply = store.encryption_identities(conversation.clone());
        spawn(async move {
            identities.set(Some(reply.await.map(arrange_identities).map_err(|e| SharedString::from(copy::error(&e)))));
        });
    }
    let account = conversation.account_id.clone();
    let set_trust = Rc::new(move |identity: EncryptionIdentity, trust: IdentityTrust| {
        let key = format!("{}\n{}", identity.owner, identity.device_id);
        if untracked(|| working.get()).is_some() {
            return;
        }
        working.set(Some(key));
        failed.set(None);
        let reply =
            store.set_identity_trust(account.clone(), identity.owner.clone(), identity.device_id.clone(), trust);
        spawn(async move {
            let answer = reply.await;
            working.set(None);
            match answer {
                Ok(()) => identities.update(|list| {
                    if let Some(Ok(list)) = list
                        && let Some(slot) =
                            list.iter_mut().find(|i| i.owner == identity.owner && i.device_id == identity.device_id)
                    {
                        slot.trust = trust;
                    }
                }),
                Err(error) => failed.set(Some(copy::error(&error).into())),
            }
        });
    });
    let list = dynamic(move || match identities.get() {
        None => content_row(skeleton(SkeletonShape::Block(120.0))).into_element(),
        Some(Err(message)) => view()
            .px_4()
            .child(status_line(Icon::WarningCircle, Role::Destructive, move || message.clone()))
            .into_element(),
        Some(Ok(list)) => {
            let set_trust = set_trust.clone();
            let mine: Vec<AnyElement> = list
                .iter()
                .filter(|i| i.is_mine)
                .map(|i| identity_row(i.clone(), set_trust.clone(), working))
                .collect();
            let theirs: Vec<AnyElement> = list
                .iter()
                .filter(|i| !i.is_mine)
                .map(|i| identity_row(i.clone(), set_trust.clone(), working))
                .collect();
            view()
                .gap_6()
                .child((!theirs.is_empty()).then(|| group(Some("Devices".into()), None, theirs)))
                .child((!mine.is_empty()).then(|| group(Some("My Devices".into()), None, mine)))
                .into_element()
        }
    });
    settings_page(vec![
        list.into_element(),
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

fn identity_row(
    identity: EncryptionIdentity,
    set_trust: Rc<dyn Fn(EncryptionIdentity, IdentityTrust)>,
    working: Signal<Option<String>>,
) -> AnyElement {
    let key = format!("{}\n{}", identity.owner, identity.device_id);
    let busy = move || working.with(|w| w.as_deref() == Some(key.as_str()));
    let (label, tone_) = trust_badge(identity.trust);
    let fingerprint = format_fingerprint(&identity.fingerprint);
    let verify = {
        let identity = identity.clone();
        let set_trust = set_trust.clone();
        let fingerprint = fingerprint.clone();
        Rc::new(move || {
            let identity = identity.clone();
            let set_trust = set_trust.clone();
            let message = format!("Verify only if this fingerprint matches the one on the device.\n\n{fingerprint}");
            spawn(async move {
                if confirm("Verify This Device?", message, "Verify").await {
                    set_trust(identity, IdentityTrust::Verified);
                }
            });
        })
    };
    let action = |label: &'static str, variant: ButtonVariant, press: Rc<dyn Fn()>| {
        button().label(SharedString::from(label)).variant(variant).control_size(Size::Small).on_press(move || press())
    };
    let trust = identity.trust;
    let accept = {
        let identity = identity.clone();
        let set_trust = set_trust.clone();
        Rc::new(move || set_trust(identity.clone(), IdentityTrust::Undecided)) as Rc<dyn Fn()>
    };
    let refuse = {
        let identity = identity.clone();
        let set_trust = set_trust.clone();
        Rc::new(move || set_trust(identity.clone(), IdentityTrust::Distrusted)) as Rc<dyn Fn()>
    };
    let unverify = {
        let identity = identity.clone();
        Rc::new(move || set_trust(identity.clone(), IdentityTrust::Undecided)) as Rc<dyn Fn()>
    };
    let mut buttons: Vec<AnyElement> = Vec::new();
    match trust {
        IdentityTrust::NeedsDecision => {
            buttons.push(action("Accept", ButtonVariant::Secondary, accept).into_element());
            buttons.push(action("Verify…", ButtonVariant::Secondary, verify).into_element());
            buttons.push(action("Don’t Trust", ButtonVariant::Destructive, refuse).into_element());
        }
        IdentityTrust::Undecided => {
            buttons.push(action("Verify…", ButtonVariant::Secondary, verify).into_element());
            buttons.push(action("Don’t Trust", ButtonVariant::Plain, refuse).into_element());
        }
        IdentityTrust::Verified => {
            buttons.push(action("Remove Verification", ButtonVariant::Plain, unverify).into_element());
        }
        IdentityTrust::Distrusted => {
            buttons.push(action("Trust", ButtonVariant::Secondary, accept).into_element());
        }
    }
    content_row(
        view()
            .gap_2()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        text(format!("{} · {}", identity.owner, identity.device_id))
                            .typeset(TextRole::Body)
                            .number_of_lines(1)
                            .flex_1(),
                    )
                    .child(badge(label, tone_)),
            )
            .child(
                text(fingerprint)
                    .typeset(TextRole::Footnote)
                    .font_family("monospace")
                    .text_color(tone(Role::MutedForeground))
                    .selectable(true),
            )
            .child(view().flex_row().flex_wrap().gap_2().style_when(busy, |s| s.opacity(0.5)).children(buttons)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_read_in_groups_of_eight() {
        assert_eq!(format_fingerprint("1A2B 3C4D 5E6F 7081 92A3"), "1a2b3c4d 5e6f7081 92a3");
    }

    #[test]
    fn mine_come_first_and_old_devices_only_when_undecided() {
        let identity = |owner: &str, device: &str, mine: bool, active: bool, trust| EncryptionIdentity {
            owner: owner.into(),
            device_id: device.into(),
            fingerprint: String::new(),
            trust,
            is_mine: mine,
            is_active: active,
        };
        let arranged = arrange_identities(vec![
            identity("b@x", "1", false, true, IdentityTrust::Undecided),
            identity("me@x", "2", true, true, IdentityTrust::Verified),
            identity("a@x", "3", false, false, IdentityTrust::Undecided),
            identity("a@x", "4", false, false, IdentityTrust::NeedsDecision),
        ]);
        let order: Vec<&str> = arranged.iter().map(|i| i.device_id.as_str()).collect();
        assert_eq!(order, ["2", "4", "1"]);
    }
}
