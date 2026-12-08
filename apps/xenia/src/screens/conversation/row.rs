//! One timeline row: a message in its bubble with what hangs off it (reply quote, reactions,
//! status, readers, thread), a day header, a note, the new-messages divider or the beginning.

use std::rc::Rc;
use std::sync::Arc;

use nsh_core::prelude::*;
use xenia_core::{MessageContent, SendState, SenderTrust, TextKind, ThreadSummary, UnreadKind};

use super::actions;
use super::media;
use super::prep::{MessageItem, RowItem, RowKind};
use super::rich::{OnLink, rich_text};
use super::{Ctx, REVEAL_WIDTH};
use crate::engine::AvatarSource;
use crate::engine::conversation_prefs::conversation_prefs;
use crate::theme::{
    Ease, MotionDuration, Moves, RadiusRole, Role, TextRole, Typeset, cased, color, corner, person_index, platform,
    tone,
};
use crate::ui::{AvatarSize, Delivery, Icon, IconSize, RunPosition, avatar, icon, icon_points, message_bubble_with};

pub fn row(ctx: &Ctx, item: Arc<RowItem>) -> AnyElement {
    match &item.kind {
        RowKind::Message(m) => message_row(ctx, &item, m),
        RowKind::Day { label } => day(label),
        RowKind::Note { text: t } => note(t.clone(), None),
        RowKind::NoteGroup { summary } => {
            let backend = ctx.backend.clone();
            let id = item.id.clone();
            note(summary.clone(), Some(Rc::new(move || backend.expand_notes(id.clone()))))
        }
        RowKind::ReadMarker => read_marker(),
        RowKind::Start { at_join } => start(ctx, *at_join),
    }
}

fn day(label: &str) -> AnyElement {
    let (day, time) = label.rsplit_once(' ').map_or((label, ""), |(d, t)| (d, t));
    let time = if day.ends_with("AM") || day.ends_with("PM") { label.to_owned() } else { time.to_owned() };
    let day = if time == label { String::new() } else { day.to_owned() };
    text(SharedString::default())
        .typeset(TextRole::Caption)
        .text_color(tone(Role::MutedForeground))
        .text_center()
        .w_full()
        .pt_4()
        .pb_2()
        .role(AccessibilityRole::Header)
        .child(text(day).font_weight(FontWeight::SEMIBOLD))
        .child(format!(" {time}"))
        .into_element()
}

fn note(line: String, on_press: Option<Rc<dyn Fn()>>) -> AnyElement {
    let pressable = on_press.is_some();
    view()
        .w_full()
        .items_center()
        .px_6()
        .py_1()
        .child(
            text(line)
                .typeset(TextRole::Footnote)
                .text_color(tone(Role::MutedForeground))
                .text_center()
                .when(pressable, |t| t.role(AccessibilityRole::Button).hint("Shows each change"))
                .when_some(on_press, |t, run| t.on_press(move || run())),
        )
        .into_element()
}

fn read_marker() -> AnyElement {
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .px_4()
        .py_2()
        .child(view().flex_1().h(px(1.0)).bg(tone(Role::Unread)).opacity(0.5))
        .child(
            text(cased("New Messages"))
                .typeset_weight(TextRole::Caption, FontWeight::SEMIBOLD)
                .text_color(tone(Role::Unread)),
        )
        .child(view().flex_1().h(px(1.0)).bg(tone(Role::Unread)).opacity(0.5))
        .into_element()
}

fn start(ctx: &Ctx, at_join: bool) -> AnyElement {
    let store = ctx.store;
    let conversation = ctx.conversation.clone();
    let preview = ctx.preview_name.clone();
    let summary = move || store.conversation(&conversation);
    let name = {
        let summary = summary.clone();
        let preview = preview.clone();
        move || summary().map(|s| s.name).or_else(|| preview.clone()).unwrap_or_default()
    };
    let line = {
        let summary = summary.clone();
        let name = name.clone();
        move || {
            if at_join {
                "Messages from before you joined aren\u{2019}t available.".to_owned()
            } else if summary().is_some_and(|s| s.is_dm) {
                format!("This is the beginning of your chat with {}.", name())
            } else {
                format!("This is the beginning of \u{201c}{}\u{201d}.", name())
            }
        }
    };
    let seed = name.clone();
    let summary_face = summary.clone();
    view()
        .items_center()
        .gap_2()
        .px_6()
        .pt_8()
        .pb_4()
        .child(dynamic(move || {
            let source = summary_face().as_ref().and_then(AvatarSource::of_conversation);
            avatar(seed()).size(AvatarSize::Points(64.0)).source(source)
        }))
        .child(text(move || SharedString::from(name())).typeset(TextRole::Headline).text_center())
        .child(
            text(move || SharedString::from(line()))
                .typeset(TextRole::Footnote)
                .text_color(tone(Role::MutedForeground))
                .text_center(),
        )
        .into_element()
}

fn position(m: &xenia_core::TimelineMessage) -> RunPosition {
    match (m.run.is_first, m.run.is_last) {
        (true, true) => RunPosition::Single,
        (true, false) => RunPosition::First,
        (false, true) => RunPosition::Last,
        (false, false) => RunPosition::Middle,
    }
}

fn delivery(m: &xenia_core::TimelineMessage) -> Option<Delivery> {
    if !m.is_own {
        return None;
    }
    Some(match m.send_state {
        SendState::Sending => Delivery::Sending,
        SendState::Failed => Delivery::Failed,
        SendState::Sent if m.delivery.as_ref().is_some_and(|d| d.is_read) => Delivery::Read,
        SendState::Sent => Delivery::Sent,
    })
}

/// "Edited · Read by Maya" under my last message, as Messages says it.
fn status(m: &xenia_core::TimelineMessage, is_group: bool) -> Option<String> {
    if m.send_state == SendState::Failed {
        return Some("Not Delivered".into());
    }
    let d = m.delivery.as_ref()?;
    if !d.is_read {
        return Some("Delivered".into());
    }
    if is_group && !d.readers.is_empty() {
        let first = |n: &str| n.split_whitespace().next().unwrap_or(n).to_owned();
        let names: Vec<String> = d.readers.iter().map(|r| first(&r.name)).collect();
        return Some(match names.as_slice() {
            [one] => format!("Read by {one}"),
            [a, b] => format!("Read by {a} and {b}"),
            _ => format!("Read by {} people", names.len()),
        });
    }
    Some("Read".into())
}

fn message_row(ctx: &Ctx, row_item: &Arc<RowItem>, item: &MessageItem) -> AnyElement {
    let m = &item.message;
    let mine = m.is_own;
    let account = ctx.conversation.account_id.clone();
    let pending_link = ctx.pending_link;
    let on_link: OnLink = Rc::new(move |url: String, confirm: bool| {
        if confirm {
            pending_link.set(Some(url));
        } else {
            super::links::open(&url);
        }
    });
    let (content, bare) = match &m.content {
        MessageContent::Text { kind, is_jumbo, .. } => {
            let body = rich_text(&item.text, mine, *is_jumbo, on_link);
            let body = if *kind == TextKind::Notice { view().opacity(0.8).child(body).into_element() } else { body };
            let body = match item.link.clone() {
                Some(url) => view()
                    .gap_1()
                    .items_start()
                    .child(body)
                    .child(super::link_preview::card(ctx, url, mine))
                    .into_element(),
                None => body,
            };
            (body, *is_jumbo)
        }
        MessageContent::Deleted
        | MessageContent::Encrypted
        | MessageContent::Undecryptable
        | MessageContent::Unsupported => {
            let glyph = match m.content {
                MessageContent::Deleted => Icon::Trash,
                MessageContent::Unsupported => Icon::Info,
                _ => Icon::Lock,
            };
            let line = super::prep::content_line(&m.content);
            (
                view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .opacity(0.75)
                    .child(icon_points(glyph, 14.0, false))
                    .child(text(line).typeset(TextRole::Body).italic())
                    .into_element(),
                false,
            )
        }
        MessageContent::Poll { .. } => (super::polls::card(ctx, item), true),
        MessageContent::Location { description, geo_uri } => {
            let label = description.clone().unwrap_or_else(|| "Location".into());
            let url = geo_uri.clone();
            (
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(icon(Icon::Location, IconSize::Inline))
                    .child(text(label).typeset(TextRole::Body))
                    .hint(url)
                    .into_element(),
                false,
            )
        }
        _ => match media::content(item, &account, ctx.viewing, &ctx.playback) {
            Some((el, bare)) => (el, bare),
            None => (text(super::prep::content_line(&m.content)).into_element(), false),
        },
    };
    let quote = item.reply_line.clone().zip(m.reply.clone()).map(|(line, reply)| {
        let who =
            if reply.is_own { "You".to_owned() } else { reply.sender_name.clone().unwrap_or_else(|| "Message".into()) };
        let line = if line.is_empty() { "Loading".to_owned() } else { line };
        let jump = ctx.clone();
        let target = reply.event_id.clone();
        view()
            .gap(px(1.0))
            .mb_1()
            .px_2()
            .py_1()
            .rounded(px(8.0))
            .bg(tone(Role::Layer))
            .opacity(0.9)
            .role(AccessibilityRole::Button)
            .label(format!("Reply to {who}: {line}"))
            .on_press(move || jump.jump_to_event(&target))
            .child(text(who).typeset_weight(TextRole::Footnote, FontWeight::SEMIBOLD).text_color(tone(Role::Link)))
            .child(text(line).typeset(TextRole::Footnote).number_of_lines(2).text_color(tone(Role::MutedForeground)))
            .into_element()
    });
    let attached = (!m.reactions.is_empty()).then(|| reactions(ctx, &item.message));
    let footer = footer(ctx, item);
    let name_color = person_index(&m.sender_id);
    let avatar_el = (!mine && ctx.is_group).then(|| {
        avatar(m.sender_name.clone())
            .size(AvatarSize::Message)
            .color(name_color)
            .source(AvatarSource::new(&account, m.sender_avatar_url.as_deref()))
            .into_element()
    });
    let backend = ctx.backend.clone();
    let id = m.id.clone();
    // A player, a poll or a link card: each control is reached on its own.
    let controls =
        item.link.is_some() || matches!(m.content, MessageContent::Poll { .. } | MessageContent::Audio { .. });
    let mut bubble = message_bubble_with(content, item.spoken.clone(), mine)
        .position(position(m))
        .bare(bare)
        .controls(controls)
        .quote(quote)
        .attached(attached)
        .footer(footer)
        .edited(m.is_edited)
        .highlighted({
            let (lit, highlight, id) = (m.is_highlighted, ctx.highlight, m.id.clone());
            move || lit || highlight.with(|h| h.as_deref() == Some(id.as_str()))
        })
        .arriving(row_item.arriving && ctx.arrived.borrow_mut().insert(row_item.id.clone()))
        .avatar(avatar_el, ctx.is_group && !mine)
        .on_retry(move || drop(backend.retry(id.clone())));
    if mine {
        let (store, account) = (ctx.store, account.clone());
        bubble = bubble.tint_with(move || {
            let prefs = conversation_prefs();
            if prefs.bubbles_match_account {
                store.account(&account).map(|a| a.color as usize)
            } else {
                Some(prefs.bubble_color)
            }
        });
    }
    if let Some(d) = delivery(m) {
        bubble = bubble.delivery(d);
    }
    let repeats = ctx.timeline.prepared.with_untracked(|p| p.0.continues_sender(&row_item.id));
    if m.show_sender && ctx.is_group && !mine && !repeats {
        bubble = bubble
            .sender_with(m.sender_name.clone(), move || conversation_prefs().color_code_people.then_some(name_color));
    }
    let shield = trust_mark(m.sender_trust);
    let row = view()
        .relative()
        .w_full()
        .bind_translate_x(&ctx.shift)
        .child(bubble)
        .child(shield.map(|s| {
            view().absolute().top(px(4.0)).when(mine, |v| v.left(px(8.0))).when(!mine, |v| v.right(px(8.0))).child(s)
        }))
        .child(revealed_detail(ctx, item))
        .child(hover_time(ctx, item));
    let row = view().w_full().child(row).child(tapped_time(ctx, item));
    actions::wrap(ctx, Arc::clone(row_item), row.into_element())
}

/// A shield where the sender's device can't be trusted.
fn trust_mark(trust: SenderTrust) -> Option<AnyElement> {
    let (glyph, label) = match trust {
        SenderTrust::Unverified => (Icon::ShieldWarning, "Sent from a device that isn\u{2019}t verified"),
        SenderTrust::Untrusted => (Icon::ShieldWarning, "Sent from a device you don\u{2019}t trust"),
        SenderTrust::Unknown => (Icon::ShieldWarning, "Sent from a device Xenia can\u{2019}t identify"),
        _ => return None,
    };
    Some(
        view()
            .text_color(tone(Role::Warning))
            .accessible(true)
            .label(label)
            .child(icon_points(glyph, 14.0, true))
            .into_element(),
    )
}

fn reactions(ctx: &Ctx, m: &xenia_core::TimelineMessage) -> AnyElement {
    let mine = m.is_own;
    let can_react = ctx.can(|c| c.reactions);
    view()
        .flex_row()
        .flex_wrap()
        .gap_1()
        .mt(px(if untracked(platform).is_apple() { -4.0 } else { 2.0 }))
        .when(mine, |v| v.justify_end())
        .children(m.reactions.iter().map(|r| {
            let backend = ctx.backend.clone();
            let (id, key) = (m.id.clone(), r.key.clone());
            let selected = r.is_mine;
            let who =
                r.sender_names.iter().map(|n| if n.is_empty() { "You" } else { n }).collect::<Vec<_>>().join(", ");
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .min_h(px(26.0))
                .rounded_full()
                .bg(tone(if selected { Role::Selection } else { Role::Layer }))
                .border_1()
                .border_color(tone(if selected { Role::Primary } else { Role::Background }))
                .moves_colors(MotionDuration::Instant, Ease::Move)
                .hover(|s| s.bg(tone(Role::Hover)))
                .active(|s| s.bg(tone(Role::Pressed)))
                .role(AccessibilityRole::Button)
                .label(format!("{} {}, {who}", r.key, r.count))
                .on_press(move || {
                    if !can_react {
                        return;
                    }
                    if untracked(platform).is_mobile() {
                        haptic(Haptic::Selection);
                    }
                    drop(backend.toggle_reaction(id.clone(), key.clone()));
                })
                .child(text(r.key.clone()).typeset(TextRole::Callout))
                .child((r.count > 1).then(|| {
                    text(r.count.to_string())
                        .typeset_weight(TextRole::Caption, FontWeight::SEMIBOLD)
                        .tabular_nums()
                        .text_color(tone(if selected { Role::SelectionForeground } else { Role::MutedForeground }))
                }))
        }))
        .into_element()
}

/// The time and who has read the run, waiting past the row's trailing edge until a sideways
/// swipe brings them in, as the SwiftUI app shows them: up to five faces, four and a count past
/// that, or "3 of 40" in a big room.
fn revealed_detail(ctx: &Ctx, item: &MessageItem) -> AnyElement {
    const FACES: usize = 5;
    let m = &item.message;
    let seen =
        m.seen.as_ref().filter(|s| s.read_count > 0).map(|s| -> AnyElement {
            let names = s.read.iter().map(|r| r.name.clone()).collect::<Vec<_>>().join(", ");
            if s.others as usize > FACES {
                return text(format!("{} of {}", s.read_count, s.others))
                    .typeset(TextRole::Caption)
                    .text_color(tone(Role::MutedForeground))
                    .tabular_nums()
                    .into_element();
            }
            let total = s.read_count as usize;
            let shown = s.read.len().min(if total > FACES { FACES - 1 } else { total });
            let faces = s.read.iter().take(shown).map(|r| {
                view().rounded_full().border(px(1.0)).border_color(tone(Role::Background)).ml(px(-4.0)).child(
                    avatar(r.name.clone())
                        .size(AvatarSize::Points(16.0))
                        .color(person_index(&r.user_id))
                        .source(AvatarSource::new(&ctx.conversation.account_id, r.avatar_url.as_deref())),
                )
            });
            let more = total - shown;
            view()
                .flex_row()
                .items_center()
                .pl(px(4.0))
                .gap(px(3.0))
                .accessible(true)
                .label(format!("Read by {names}"))
                .child(view().flex_row().children(faces))
                .child((more > 0).then(|| {
                    text(format!("+{more}")).typeset(TextRole::Caption).text_color(tone(Role::MutedForeground))
                }))
                .into_element()
        });
    view()
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .right(px(-REVEAL_WIDTH))
        .w(px(REVEAL_WIDTH))
        .pl_2()
        .justify_center()
        .gap(px(3.0))
        .child(
            text(item.time.clone())
                .typeset(TextRole::Caption)
                .text_color(tone(Role::MutedForeground))
                .tabular_nums()
                .accessibility_elements_hidden(true),
        )
        .child(seen)
        .into_element()
}

/// How a message's time shows on each platform: Messages' sideways pull on Apple platforms, a
/// tap on Android as Google Messages does, the pointer resting on it on Windows and GNOME.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeShown {
    Pulled,
    Tapped,
    Hovered,
}

pub fn time_shown(p: crate::theme::Platform) -> TimeShown {
    match p {
        crate::theme::Platform::Android => TimeShown::Tapped,
        crate::theme::Platform::Windows | crate::theme::Platform::Gnome => TimeShown::Hovered,
        _ => TimeShown::Pulled,
    }
}

/// The time under a message tapped on Android.
fn tapped_time(ctx: &Ctx, item: &MessageItem) -> Option<AnyElement> {
    if time_shown(untracked(platform)) != TimeShown::Tapped {
        return None;
    }
    let shown = ctx.shown_time;
    let id = item.message.id.clone();
    let mine = item.message.is_own;
    let time = item.time.clone();
    Some(
        when(
            move || shown.with(|s| s.as_deref() == Some(id.as_str())),
            move || {
                let arrive = motion().entering(crate::theme::enter_motion(MotionDuration::Fast, 0.0, false));
                view()
                    .w_full()
                    .px(px(untracked(crate::theme::metrics).margin + 4.0))
                    .pt(px(2.0))
                    .when(mine, |v| v.items_end())
                    .bind_motion(&arrive)
                    .child(
                        text(time.clone())
                            .typeset(TextRole::Caption)
                            .tabular_nums()
                            .text_color(tone(Role::MutedForeground)),
                    )
                    .into_element()
            },
        )
        .into_element(),
    )
}

/// The time beside a message while the pointer rests on it, on Windows and GNOME.
fn hover_time(ctx: &Ctx, item: &MessageItem) -> Option<AnyElement> {
    if time_shown(untracked(platform)) != TimeShown::Hovered {
        return None;
    }
    let hovered = ctx.hovered;
    let id = item.message.id.clone();
    let mine = item.message.is_own;
    Some(
        view()
            .absolute()
            .bottom(px(2.0))
            .when(mine, |v| v.left(px(16.0)))
            .when(!mine, |v| v.right(px(16.0)))
            .opacity(move || if hovered.with(|h| h.as_deref() == Some(id.as_str())) { 1.0_f32 } else { 0.0_f32 })
            .moves_all(MotionDuration::Fast, Ease::Move)
            .accessibility_elements_hidden(true)
            .child(
                text(item.time.clone())
                    .typeset(TextRole::Caption)
                    .tabular_nums()
                    .text_color(tone(Role::MutedForeground)),
            )
            .into_element(),
    )
}

fn footer(ctx: &Ctx, item: &MessageItem) -> Option<AnyElement> {
    let m = &item.message;
    let line = if m.is_own { status(m, ctx.is_group) } else { None };
    let thread = m.thread.clone().map(|t| thread_button(ctx, m, t));
    if line.is_none() && thread.is_none() {
        return None;
    }
    let failed = m.send_state == SendState::Failed;
    let p = untracked(platform);
    Some(
        view()
            .gap_1()
            .px_2()
            .pt(px(2.0))
            .when(m.is_own, |v| v.items_end())
            .child(thread)
            .child(line.filter(|_| p.is_apple() || failed).map(|l| {
                text(l)
                    .typeset_weight(TextRole::Caption, if failed { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                    .text_color(move || if failed { color(Role::Destructive) } else { color(Role::MutedForeground) })
            }))
            .into_element(),
    )
}

fn thread_button(ctx: &Ctx, m: &xenia_core::TimelineMessage, t: ThreadSummary) -> AnyElement {
    let label = if t.reply_count == 1 { "1 Reply".to_owned() } else { format!("{} Replies", t.reply_count) };
    let unread = t.unread != UnreadKind::None;
    let open = ctx.thread;
    let root = m.event_id.clone();
    view()
        .flex_row()
        .items_center()
        .gap_1()
        .px_2()
        .min_h(px(28.0))
        .rounded(corner(RadiusRole::Control))
        .bg(tone(Role::Layer))
        .hover(|s| s.bg(tone(Role::Hover)))
        .active(|s| s.bg(tone(Role::Pressed)))
        .moves_colors(MotionDuration::Instant, Ease::Move)
        .role(AccessibilityRole::Button)
        .hint("Opens the thread")
        .on_press(move || open.set(root.clone()))
        .child(icon_points(Icon::Thread, 14.0, false))
        .child(text(label).typeset_weight(TextRole::Footnote, FontWeight::SEMIBOLD))
        .child(unread.then(|| view().w(px(8.0)).h(px(8.0)).rounded_full().bg(tone(Role::Unread))))
        .into_element()
}
