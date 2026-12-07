//! A conversation's details: who is in it, how it notifies, its encryption, and pin, archive and
//! leave. An inspector beside the timeline on wide desktop windows, a sheet elsewhere; the
//! shell can also show [`conversation_details`] as a page.

use nsh_core::prelude::*;
use xenia_core::{ConversationRef, EncryptionState, Member, NotificationMode};

use super::Ctx;
use crate::engine::{AvatarSource, Latest, app_store};
use crate::theme::{Role, TextRole, Typeset, person_index, tone};
use crate::ui::{
    AvatarKind, AvatarSize, ButtonVariant, Icon, IconSize, avatar, button, confirm, icon, list_row, row, section,
    select, spinner, switch,
};

/// The details of `conversation`, as a page of its own.
pub fn conversation_details(conversation: ConversationRef) -> impl IntoElement {
    let store = app_store();
    page(store, conversation, None)
}

/// The page in the inspector, which it fills, or in a sheet, which sizes to its content: there
/// it takes most of the window's height and scrolls.
pub fn details_page(ctx: &Ctx, inspector: bool) -> impl IntoElement {
    let content = page(ctx.store, ctx.conversation.clone(), ctx.preview_name.clone());
    if inspector {
        content.into_element()
    } else {
        view().h(px((untracked(window).height.0 * 0.7).max(320.0))).child(content).into_element()
    }
}

fn mode_value(mode: NotificationMode) -> SharedString {
    match mode {
        NotificationMode::AllMessages => "all",
        NotificationMode::MentionsOnly => "mentions",
        NotificationMode::Mute => "mute",
    }
    .into()
}

fn page(store: crate::engine::AppStore, conversation: ConversationRef, preview: Option<String>) -> impl IntoElement {
    let summary = {
        let c = conversation.clone();
        move || store.conversation(&c)
    };
    let caps = untracked(|| store.account(&conversation.account_id)).map(|a| a.capabilities);
    let can = move |check: fn(&xenia_core::AccountCapabilities) -> bool| caps.as_ref().is_none_or(check);
    let name = {
        let summary = summary.clone();
        move || summary().map(|s| s.name).or_else(|| preview.clone()).unwrap_or_default()
    };
    let topic = {
        let summary = summary.clone();
        move || summary().and_then(|s| s.topic).unwrap_or_default()
    };
    let members = signal(None::<Result<Vec<Member>, ()>>);
    let latest = Latest::new();
    {
        let c = conversation.clone();
        latest.apply(store.call(move |m| async move { m.members(c).await }), move |answer| {
            members.set(Some(answer.map_err(|_| ())));
        });
    }
    let face = {
        let (name, summary) = (name.clone(), summary.clone());
        move || {
            let shown = summary();
            let source = shown.as_ref().and_then(AvatarSource::of_conversation);
            let room = shown.filter(|s| !s.is_dm && !s.is_direct).map(|s| person_index(&s.avatar_seed));
            let face = avatar(name()).size(AvatarSize::Points(72.0)).source(source);
            match room {
                Some(index) => face.kind(AvatarKind::Room).color(index),
                None => face,
            }
        }
    };
    let head = view()
        .items_center()
        .gap_2()
        .px_4()
        .pt_6()
        .pb_2()
        .child(dynamic(face))
        .child(
            text(move || SharedString::from(name()))
                .typeset(TextRole::Title)
                .text_center()
                .role(AccessibilityRole::Header),
        )
        .child(dynamic({
            let topic = topic.clone();
            move || {
                let t = topic();
                (!t.is_empty())
                    .then(|| text(t).typeset(TextRole::Footnote).text_color(tone(Role::MutedForeground)).text_center())
            }
        }));

    let notify = can(|c| c.notification_modes).then(|| {
        let summary = summary.clone();
        let reference = conversation.clone();
        // The choice shows at once; the store's own word can't tell Mentions Only from All
        // Messages until the core confirms it.
        let chosen = signal(None::<NotificationMode>);
        let effective = computed(move || summary().map(|s| store.notification_mode(&s)));
        let in_flight = {
            let reference = reference.clone();
            computed(move || store.pending(&reference).is_some_and(|p| p.is_muted.is_some()))
        };
        effect(move || {
            let settled = effective.get() == chosen.get() || !in_flight.get();
            if settled && untracked(|| chosen.get()).is_some() {
                chosen.set(None);
            }
        });
        row("Notifications").trailing(select(
            "Notifications",
            vec![
                ("all".into(), "All Messages".into()),
                ("mentions".into(), "Mentions Only".into()),
                ("mute".into(), "Mute".into()),
            ],
            move || chosen.get().or_else(|| effective.get()).map(mode_value),
            move |value| {
                let mode = match value.as_deref() {
                    Some("mentions") => NotificationMode::MentionsOnly,
                    Some("mute") => NotificationMode::Mute,
                    _ => NotificationMode::AllMessages,
                };
                store.set_notification_mode(reference.clone(), mode);
                chosen.set(Some(mode));
            },
        ))
    });
    let pin = can(|c| c.pins).then(|| {
        let summary = summary.clone();
        let reference = conversation.clone();
        row("Pin").trailing(switch(
            move || summary().is_some_and(|s| s.is_pinned),
            "Pin",
            move |on| store.set_pinned(reference.clone(), on),
        ))
    });
    let archive = can(|c| c.archive).then(|| {
        let summary = summary.clone();
        let reference = conversation.clone();
        row("Archive").trailing(switch(
            move || summary().is_some_and(|s| s.is_archived),
            "Archive",
            move |on| store.set_archived(reference.clone(), on),
        ))
    });
    let encryption = {
        let summary = summary.clone();
        let reference = conversation.clone();
        let state = move || summary().map(|s| s.encryption).unwrap_or(EncryptionState::Unknown);
        let label = {
            let state = state.clone();
            move || -> SharedString {
                match state() {
                    EncryptionState::Encrypted { .. } => "On",
                    EncryptionState::NotEncrypted => "Off",
                    EncryptionState::Unavailable => "Unavailable",
                    EncryptionState::Unknown => "",
                }
                .into()
            }
        };
        let turn_on = {
            let state = state.clone();
            dynamic(move || {
                let reference = reference.clone();
                (state() == EncryptionState::NotEncrypted).then(|| {
                    button()
                        .label("Turn On")
                        .variant(ButtonVariant::Secondary)
                        .control_size(crate::ui::Size::Small)
                        .on_press(move || {
                            let reference = reference.clone();
                            spawn(async move {
                                if confirm("Turn On Encryption?", "It can\u{2019}t be turned off later.", "Turn On")
                                    .await
                                {
                                    drop(store.call(move |m| async move {
                                        m.set_conversation_encryption(reference, true).await
                                    }));
                                }
                            });
                        })
                })
            })
        };
        list_row(move || "Encryption".into())
            .leading(icon(Icon::Lock, IconSize::Inline))
            .subtitle(label)
            .trailing(turn_on)
    };
    let leave = {
        let reference = conversation.clone();
        let is_dm = summary.clone();
        row("Leave").leading(icon(Icon::SignOut, IconSize::Inline)).destructive().on_press(move || {
            let reference = reference.clone();
            let dm = is_dm().is_some_and(|s| s.is_dm);
            spawn(async move {
                let title = if dm { "Leave This Chat?" } else { "Leave This Conversation?" };
                if confirm(title, "You won\u{2019}t get its new messages.", "Leave").await {
                    store.leave(reference);
                }
            });
        })
    };
    let account = conversation.account_id.clone();
    let people = dynamic(move || match members.get() {
        None => view().py_4().items_center().child(spinner(IconSize::Bar)).into_element(),
        Some(Err(())) => text("Couldn\u{2019}t load the people here.")
            .typeset(TextRole::Footnote)
            .text_color(tone(Role::MutedForeground))
            .px_4()
            .into_element(),
        Some(Ok(list)) => {
            let count = list.len();
            let rows = list
                .into_iter()
                .take(200)
                .map(|m| {
                    let detail = if m.is_invited {
                        "Invited"
                    } else if m.is_admin {
                        "Admin"
                    } else {
                        ""
                    };
                    let name = if m.is_you { format!("{} (You)", m.name) } else { m.name.clone() };
                    let mut r = row(name).leading(
                        avatar(m.name.clone())
                            .size(AvatarSize::Points(32.0))
                            .color(person_index(&m.user_id))
                            .source(AvatarSource::new(&account, m.avatar_url.as_deref())),
                    );
                    if !detail.is_empty() {
                        r = r.detail(detail);
                    }
                    r
                })
                .collect();
            section(Some(format!("{count} People").into()), None, rows).into_element()
        }
    });
    scroll().flex_1().child(
        view()
            .gap_4()
            .pb_6()
            .child(head)
            .child(section(None, None, [notify, pin, archive].into_iter().flatten().collect()))
            .child(section(None, None, vec![encryption]))
            .child(people)
            .child(section(None, None, vec![leave])),
    )
}
