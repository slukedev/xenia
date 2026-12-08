//! What can be done to a message: a context menu and hover actions on the desktops, and on
//! phones the message lifted over the page with reactions above it and actions under it. Only
//! what the account allows for that message is offered.

use std::sync::Arc;

use nsh_core::prelude::*;
use xenia_core::{MessageContent, SendState};

use super::Ctx;
use super::prep::{MessageItem, RowItem, RowKind};
use crate::theme::{
    Ease, MotionDuration, Moves, RadiusRole, Role, TextRole, Typeset, cased, corner, motion_tokens, platform, tone,
};
use crate::ui::{
    Backdrop, ButtonVariant, Icon, IconSize, MenuEntry, context_menu, dialog_action, dialog_card, icon, icon_button,
    lifted, menu, popover, sheet, show_toast,
};

/// The quick reactions, in Messages' order of use.
pub const QUICK: [&str; 6] = ["\u{2764}\u{fe0f}", "\u{1f44d}", "\u{1f602}", "\u{1f62e}", "\u{1f622}", "\u{1f64f}"];

fn message_of(item: &RowItem) -> Option<&MessageItem> {
    match &item.kind {
        RowKind::Message(m) => Some(m),
        _ => None,
    }
}

fn is_sent(m: &MessageItem) -> bool {
    m.message.event_id.is_some() && m.message.send_state == SendState::Sent
}

/// The actions on `item`, in groups.
pub fn entries(ctx: &Ctx, item: &MessageItem) -> Vec<MenuEntry> {
    let m = &item.message;
    let mut out = Vec::new();
    let deleted = m.content == MessageContent::Deleted;
    if m.can_reply && !deleted && ctx.can(|c| c.replies) {
        let (c, i) = (ctx.clone(), item.clone());
        out.push(MenuEntry::item(Some(Icon::Reply), "Reply", move || c.reply_to(&i)));
        if !ctx.in_thread
            && let Some(root) = m.event_id.clone()
        {
            let open = ctx.thread;
            out.push(MenuEntry::item(Some(Icon::Thread), "Reply in Thread", move || open.set(Some(root.clone()))));
        }
    }
    if m.can_edit && !deleted && ctx.can(|c| c.edits) {
        let (c, i) = (ctx.clone(), item.clone());
        out.push(MenuEntry::item(Some(Icon::Edit), "Edit", move || c.start_edit(&i)));
    }
    out.push(MenuEntry::Separator);
    if let Some(text) = item.copy_text.clone().filter(|t| !t.is_empty()) {
        let copied = text.clone();
        out.push(MenuEntry::item(Some(Icon::Copy), "Copy", move || copy(copied.clone())));
        if untracked(platform).is_mobile() {
            let selecting = ctx.selecting;
            out.push(MenuEntry::item(Some(Icon::FileText), "Select Text", move || selecting.set(Some(text.clone()))));
        }
    }
    out.push(MenuEntry::Separator);
    if m.can_forward && !deleted && ctx.can(|c| c.forwarding) {
        let (forwarding, id) = (ctx.forwarding, m.id.clone());
        out.push(MenuEntry::item(Some(Icon::Forward), "Forward\u{2026}", move || forwarding.set(Some(id.clone()))));
    }
    if is_sent(item) && ctx.can(|c| c.permalinks) {
        let (backend, id, host) = (ctx.backend.clone(), m.id.clone(), ctx.clone());
        out.push(MenuEntry::item(Some(Icon::Link), "Copy Link", move || {
            let reply = backend.permalink(id.clone());
            host.spawn(async move {
                if let Ok(link) = reply.await {
                    copy(link);
                }
            });
        }));
    }
    if is_sent(item) && m.is_own && !deleted && ctx.can(|c| c.read_receipt_details) {
        let (receipts, id) = (ctx.receipts, m.id.clone());
        out.push(MenuEntry::item(Some(Icon::Eye), "Read Receipts", move || receipts.set(Some(id.clone()))));
    }
    out.push(MenuEntry::Separator);
    if is_sent(item) && !deleted && ctx.can(|c| c.message_pins) {
        let (backend, id, pinned) = (ctx.backend.clone(), m.id.clone(), m.is_pinned);
        let (glyph, label) = if pinned { (Icon::Unpin, "Unpin") } else { (Icon::Pin, "Pin") };
        out.push(MenuEntry::item(Some(glyph), label, move || drop(backend.set_pinned(id.clone(), !pinned))));
    }
    if let MessageContent::Poll { can_end: true, is_ended: false, .. } = &m.content
        && is_sent(item)
        && ctx.can(|c| c.polls)
    {
        let (ending, id) = (ctx.ending_poll, m.id.clone());
        out.push(MenuEntry::item(Some(Icon::Poll), "End Poll\u{2026}", move || ending.set(Some(id.clone()))));
    }
    if super::report::can_report(ctx, item) {
        let (reporting, row) = (ctx.reporting, ctx.row_of(&m.id));
        if let Some(row) = row {
            out.push(MenuEntry::item(Some(Icon::Warning), "Report\u{2026}", move || {
                reporting.set(Some(Arc::clone(&row)))
            }));
        }
    }
    if m.send_state == SendState::Failed {
        let (backend, id) = (ctx.backend.clone(), m.id.clone());
        out.push(MenuEntry::item(Some(Icon::Retry), "Try Again", move || drop(backend.retry(id.clone()))));
    }
    if m.can_redact && !deleted && ctx.can(|c| c.deletes) {
        out.push(MenuEntry::Separator);
        let (deleting, id) = (ctx.deleting, m.id.clone());
        out.push(MenuEntry::destructive(Some(Icon::Trash), "Delete\u{2026}", move || deleting.set(Some(id.clone()))));
    }
    tidy(out)
}

/// No separator first, last or twice.
fn tidy(entries: Vec<MenuEntry>) -> Vec<MenuEntry> {
    let mut out: Vec<MenuEntry> = Vec::with_capacity(entries.len());
    for e in entries {
        let sep = matches!(e, MenuEntry::Separator);
        if sep && out.last().is_none_or(|l| matches!(l, MenuEntry::Separator)) {
            continue;
        }
        out.push(e);
    }
    if matches!(out.last(), Some(MenuEntry::Separator)) {
        out.pop();
    }
    out
}

fn copy(text: String) {
    crate::integrations::run_task(async move {
        let _ = set_clipboard(text).await;
        show_toast("Copied", Some(Icon::Copy), None);
    });
}

/// A message row with its actions: right click and hover on the desktops, long press on phones.
pub fn wrap(ctx: &Ctx, item: Arc<RowItem>, content: AnyElement) -> AnyElement {
    let Some(m) = message_of(&item).cloned() else { return content };
    if untracked(platform).is_mobile() {
        let lift = ctx.lifted;
        let shown = Arc::clone(&item);
        let tapped = Arc::clone(&item);
        let shown_time = ctx.shown_time;
        let tapping_time = super::row::time_shown(untracked(platform)) == super::row::TimeShown::Tapped;
        let id = m.message.id.clone();
        let last_tap = std::rc::Rc::new(std::cell::Cell::new(None::<std::time::Instant>));
        let content = swipe_to_reply(ctx, &m, content);
        return view()
            .w_full()
            .on_press(move || {
                // A second tap soon after the first is a double tap: the Tapback strip, as in
                // Messages. One tap on Android shows the time, as Google Messages does.
                let now = std::time::Instant::now();
                let double = last_tap.get().is_some_and(|t| now.duration_since(t).as_millis() <= DOUBLE_TAP_MS);
                last_tap.set(if double { None } else { Some(now) });
                if double {
                    if tapping_time {
                        shown_time.set(None);
                    }
                    haptic(Haptic::Impact(HapticImpact::Light));
                    lift.set(Some(Arc::clone(&tapped)));
                } else if tapping_time {
                    shown_time.update(|s| *s = if s.as_deref() == Some(id.as_str()) { None } else { Some(id.clone()) });
                }
            })
            .on_long_press(move |_: &PressEvent| {
                haptic(Haptic::Impact(HapticImpact::Medium));
                lift.set(Some(Arc::clone(&shown)));
            })
            .accessibility_actions(vec![nsh_core::AccessibilityActionDef {
                name: "show-actions".into(),
                label: Some("Show Actions".into()),
            }])
            .on_accessibility_action({
                let shown = Arc::clone(&item);
                move |_: &str| lift.set(Some(Arc::clone(&shown)))
            })
            .child(content)
            .into_element();
    }
    let hovered = ctx.hovered;
    let id = m.message.id.clone();
    let enter_id = id.clone();
    let mine = m.message.is_own;
    let bar = hover_bar(ctx, &m);
    let entries = entries(ctx, &m);
    let lift = ctx.lifted;
    let clicked = Arc::clone(&item);
    let target = view()
        .relative()
        .w_full()
        .on_press(move |e: &PressEvent| {
            // A double click brings up Tapback, as in Messages on the Mac.
            if e.clicks == 2 {
                lift.set(Some(Arc::clone(&clicked)));
            }
        })
        .on_mouse_enter(move |_: &MouseEvent| hovered.set(Some(enter_id.clone())))
        .on_mouse_leave(move |_: &MouseEvent| {
            hovered.update(|h| {
                if h.as_deref() == Some(id.as_str()) {
                    *h = None;
                }
            })
        })
        .child(content)
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .when(mine, |v| v.left(px(16.0)))
                .when(!mine, |v| v.right(px(16.0)))
                .opacity({
                    let id = m.message.id.clone();
                    move || if hovered.with(|h| h.as_deref() == Some(id.as_str())) { 1.0_f32 } else { 0.0_f32 }
                })
                .moves_all(MotionDuration::Instant, Ease::Move)
                .child(bar),
        );
    context_menu(target, entries).into_element()
}

/// React, Reply and More, shown while the pointer is over a message.
fn hover_bar(ctx: &Ctx, m: &MessageItem) -> AnyElement {
    let message = &m.message;
    let deleted = message.content == MessageContent::Deleted;
    let reply = (message.can_reply && !deleted && ctx.can(|c| c.replies)).then(|| {
        let (c, i) = (ctx.clone(), m.clone());
        icon_button(Icon::Reply, "Reply").on_press(move || c.reply_to(&i)).into_element()
    });
    let react = (!deleted && message.event_id.is_some() && ctx.can(|c| c.reactions))
        .then(|| popover(icon_button(Icon::Emoji, "React"), reaction_strip(ctx, m)).into_element());
    let more = menu(icon_button(Icon::More, "More"), entries(ctx, m)).into_element();
    view()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .px_1()
        .rounded(corner(RadiusRole::Popup))
        .bg(tone(Role::Popover))
        .shadow_md()
        .child(react)
        .child(reply)
        .child(more)
        .into_element()
}

/// The quick reactions in a row, the ones I gave filled.
pub fn reaction_strip(ctx: &Ctx, m: &MessageItem) -> AnyElement {
    let mine: Vec<String> = m.message.reactions.iter().filter(|r| r.is_mine).map(|r| r.key.clone()).collect();
    let lift = ctx.lifted;
    view()
        .flex_row()
        .items_center()
        .gap_1()
        .role(AccessibilityRole::Toolbar)
        .label("Reactions")
        .children(QUICK.iter().map(|key| {
            let chosen = mine.iter().any(|k| k == key);
            let (backend, id, key) = (ctx.backend.clone(), m.message.id.clone(), (*key).to_owned());
            view()
                .w(px(40.0))
                .h(px(40.0))
                .rounded_full()
                .items_center()
                .justify_center()
                .bg(tone(if chosen { Role::Selection } else { Role::Popover }))
                .hover(|s| s.bg(tone(Role::Hover)))
                .active(|s| s.scale(0.9))
                .moves_all(MotionDuration::Fast, Ease::Move)
                .role(AccessibilityRole::Button)
                .label(key.clone())
                .child(text(key.clone()).typeset(TextRole::Title))
                .on_press(move || {
                    if untracked(platform).is_mobile() {
                        haptic(Haptic::Selection);
                    }
                    drop(backend.toggle_reaction(id.clone(), key.clone()));
                    lift.set(None);
                })
        }))
        .child({
            let (picking, id) = (ctx.picking, m.message.id.clone());
            view()
                .w(px(40.0))
                .h(px(40.0))
                .rounded_full()
                .items_center()
                .justify_center()
                .bg(tone(Role::Secondary))
                .text_color(tone(Role::MutedForeground))
                .hover(|s| s.bg(tone(Role::Hover)))
                .active(|s| s.scale(0.9))
                .moves_all(MotionDuration::Fast, Ease::Move)
                .role(AccessibilityRole::Button)
                .label("More Reactions")
                .child(icon(Icon::Plus, IconSize::Bar))
                .on_press(move || {
                    lift.set(None);
                    picking.set(Some(id.clone()));
                })
        })
        .into_element()
}

/// How soon a second tap makes a double tap.
const DOUBLE_TAP_MS: u128 = 300;
/// How far a message is pulled right before letting go replies to it.
pub const REPLY_PULL: f32 = 64.0;

/// Whether letting go a message pulled `moved` points right (with `velocity`) replies to it.
pub fn pull_replies(moved: f32, velocity: f32) -> bool {
    moved >= REPLY_PULL || (moved >= REPLY_PULL / 2.0 && velocity > 600.0)
}

/// A message on a phone that follows a finger dragging it right, with the reply arrow showing
/// behind it, and replies once let go far enough, as Messages and Google Messages do. The
/// timeline's own pull to the left (the times) is unaffected.
fn swipe_to_reply(ctx: &Ctx, m: &MessageItem, content: AnyElement) -> AnyElement {
    let message = &m.message;
    let deleted = message.content == MessageContent::Deleted;
    if !(message.can_reply && !deleted && ctx.can(|c| c.replies)) {
        return content;
    }
    let x = animated_value(0.0);
    // Follows the finger, then resists past the threshold.
    let moved = x.interpolate(&[0.0, REPLY_PULL, REPLY_PULL * 3.0], &[0.0, REPLY_PULL, REPLY_PULL * 1.5]);
    let arrow_opacity = x.interpolate(&[0.0, REPLY_PULL], &[0.0, 1.0]);
    let arrow_scale = x.interpolate(&[0.0, REPLY_PULL], &[0.6, 1.0]);
    let (c, i) = (ctx.clone(), m.clone());
    let settle = move || {
        let t = untracked(motion_tokens);
        match t.structure_spring() {
            Some(spring) if !t.reduced => {
                x.spring(0.0, spring);
            }
            _ => {
                x.timing(0.0, t.ms(MotionDuration::Base), t.easing(Ease::Move));
            }
        }
    };
    view()
        .relative()
        .w_full()
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .left(px(16.0))
                .justify_center()
                .text_color(tone(Role::MutedForeground))
                .bind_opacity(&arrow_opacity)
                .bind_scale(&arrow_scale)
                .accessibility_elements_hidden(true)
                .child(icon(Icon::Reply, IconSize::Bar)),
        )
        .child(
            view()
                .w_full()
                .bind_translate_x(&moved)
                .pan_values(Some(&x), None)
                .pan_activation(PanActivation {
                    active_offset_x: Some(px(14.0)),
                    fail_offset_y: Some(px(10.0)),
                    direction: Some(PanDirection::Right),
                    ..PanActivation::default()
                })
                .on_pan_end(move |e: &PanEvent| {
                    let at = e.value_x.unwrap_or(e.translation.x.0);
                    if pull_replies(at, e.velocity_x) {
                        // NSH reports no movement during a pan, so the tap comes as it lets go.
                        haptic(Haptic::Impact(HapticImpact::Light));
                        c.reply_to(&i);
                    }
                    settle();
                })
                .child(content),
        )
        .into_element()
}

/// The full emoji picker for a reaction: a sheet on phones, a card over the conversation on the
/// desktops.
pub fn emoji_sheet(ctx: &Ctx) -> impl IntoElement {
    let picking = ctx.picking;
    let backend = ctx.backend.clone();
    let react = std::rc::Rc::new(move |emoji: String| {
        if let Some(id) = untracked(|| picking.get()) {
            if untracked(platform).is_mobile() {
                haptic(Haptic::Selection);
            }
            drop(backend.toggle_reaction(id, emoji));
        }
        picking.set(None);
    });
    if untracked(platform).is_mobile() {
        let open = signal(false);
        effect(move || open.set(picking.with(Option::is_some)));
        effect(move || {
            if !open.get() {
                untracked(|| picking.set(None));
            }
        });
        return sheet(open, "Add Reaction", move || {
            let react = react.clone();
            crate::ui::emoji_picker(move |e| react(e), move || picking.set(None)).into_element()
        })
        .into_element();
    }
    when(
        move || picking.with(Option::is_some),
        move || {
            let react = react.clone();
            let close = move || picking.set(None);
            let card = view().flex_1().items_center().justify_center().child(
                view()
                    .py_2()
                    .rounded(corner(RadiusRole::Popup))
                    .bg(tone(Role::Popover))
                    .text_color(tone(Role::PopoverForeground))
                    .shadow_xl()
                    .child(crate::ui::emoji_picker(move |e| react(e), close)),
            );
            lifted("Add Reaction", Backdrop::Dim, card, close).into_element()
        },
    )
    .into_element()
}

/// The lifted message on phones: reactions above, the message, actions under it.
pub fn lifted_menu(ctx: &Ctx) -> impl IntoElement {
    let ctx = ctx.clone();
    let shown = ctx.lifted;
    when(
        move || shown.with(Option::is_some),
        move || {
            let Some(item) = untracked(|| shown.get()) else { return view().into_element() };
            let Some(m) = message_of(&item).cloned() else { return view().into_element() };
            let mine = m.message.is_own;
            let close = move || shown.set(None);
            let rows = entries(&ctx, &m)
                .into_iter()
                .filter_map(|e| match e {
                    MenuEntry::Item { icon: glyph, label, destructive, run, .. } => Some(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .px_4()
                            .min_h(px(48.0))
                            .active(|s| s.bg(tone(Role::Pressed)))
                            .role(AccessibilityRole::Button)
                            .label(label.clone())
                            .on_press(move || {
                                shown.set(None);
                                run();
                            })
                            .text_color(tone(if destructive { Role::Destructive } else { Role::PopoverForeground }))
                            .child(text(label).typeset(TextRole::Body).flex_1())
                            .child(glyph.map(|g| icon(g, IconSize::Inline)))
                            .into_element(),
                    ),
                    MenuEntry::Separator => {
                        Some(view().h(px(6.0)).bg(tone(Role::Separator)).opacity(0.4).into_element())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            let preview = view()
                .max_w(px(320.0))
                .px_3()
                .py_2()
                .rounded(corner(RadiusRole::Bubble))
                .bg(tone(if mine { Role::Primary } else { Role::BubbleIn }))
                .text_color(tone(if mine { Role::PrimaryForeground } else { Role::BubbleInForeground }))
                .child(text(super::prep::content_line(&m.message.content)).typeset(TextRole::Body).number_of_lines(8));
            let column = view()
                .flex_1()
                .justify_center()
                .gap_2()
                .px_4()
                .when(mine, |v| v.items_end())
                .when(!mine, |v| v.items_start())
                .child((ctx.can(|c| c.reactions) && m.message.event_id.is_some()).then(|| {
                    view().p_1().rounded_full().bg(tone(Role::Popover)).shadow_lg().child(reaction_strip(&ctx, &m))
                }))
                .child(preview)
                .child(
                    view()
                        .w(px(250.0))
                        .rounded(corner(RadiusRole::Popup))
                        .overflow_hidden()
                        .bg(tone(Role::Popover))
                        .shadow_lg()
                        .children(rows),
                );
            lifted("Message actions", Backdrop::Dim, column, close).into_element()
        },
    )
}

/// "Delete This Message?" before a delete.
pub fn delete_dialog(ctx: &Ctx) -> impl IntoElement {
    let deleting = ctx.deleting;
    let backend = ctx.backend.clone();
    when(
        move || deleting.with(Option::is_some),
        move || {
            let backend = backend.clone();
            dialog_card(
                cased("Delete This Message?"),
                text("It\u{2019}s removed for everyone in the conversation.").typeset(TextRole::Body),
                vec![
                    dialog_action("Cancel", ButtonVariant::Secondary, move || deleting.set(None)),
                    dialog_action("Delete", ButtonVariant::Destructive, move || {
                        if let Some(id) = deleting.get() {
                            drop(backend.delete(id));
                        }
                        deleting.set(None);
                    }),
                ],
                move || deleting.set(None),
            )
        },
    )
}

/// Selectable text of one message, for phones where a bubble's text isn't.
pub fn select_sheet(ctx: &Ctx) -> impl IntoElement {
    let selecting = ctx.selecting;
    let open = signal(false);
    effect(move || open.set(selecting.with(Option::is_some)));
    effect(move || {
        if !open.get() {
            untracked(|| selecting.set(None));
        }
    });
    sheet(open, "Select Text", move || {
        text(selecting.get().unwrap_or_default()).typeset(TextRole::Body).select_text().into_element()
    })
}

/// Who read one of my messages, and who hasn't yet.
pub fn receipts_sheet(ctx: &Ctx) -> impl IntoElement {
    let receipts = ctx.receipts;
    let backend = ctx.backend.clone();
    let open = signal(false);
    let loaded = signal(None::<Result<xenia_core::ReadReceipts, ()>>);
    let latest = crate::engine::Latest::new();
    effect(move || {
        let id = receipts.get();
        open.set(id.is_some());
        loaded.set(None);
        match id {
            Some(id) => latest.apply(backend.read_receipts(id), move |answer| loaded.set(Some(answer.map_err(|_| ())))),
            None => latest.cancel(),
        }
    });
    effect(move || {
        if !open.get() {
            untracked(|| receipts.set(None));
        }
    });
    sheet(open, "Read Receipts", move || match loaded.get() {
        None => crate::ui::spinner(IconSize::Bar).into_element(),
        Some(Err(())) => text("Couldn\u{2019}t load read receipts.").typeset(TextRole::Body).into_element(),
        Some(Ok(r)) => view()
            .gap_2()
            .children(r.read.into_iter().map(|e| {
                let at = e
                    .timestamp_ms
                    .map(|t| super::prep::receipt_time(t, untracked(crate::theme::DateStyle::current)))
                    .unwrap_or_default();
                view()
                    .flex_row()
                    .justify_between()
                    .child(text(e.reader.name).typeset(TextRole::Body))
                    .child(text(at).typeset(TextRole::Footnote).text_color(tone(Role::MutedForeground)))
            }))
            .children(
                r.unread
                    .into_iter()
                    .map(|p| text(p.name).typeset(TextRole::Body).text_color(tone(Role::MutedForeground))),
            )
            .into_element(),
    })
}

/// The conversations of the same account to forward to.
pub fn forward_sheet(ctx: &Ctx) -> impl IntoElement {
    let forwarding = ctx.forwarding;
    let host = ctx.clone();
    let backend = ctx.backend.clone();
    let store = ctx.store;
    let account = ctx.conversation.account_id.clone();
    let here = ctx.conversation.id.clone();
    let open = signal(false);
    effect(move || open.set(forwarding.with(Option::is_some)));
    effect(move || {
        if !open.get() {
            untracked(|| forwarding.set(None));
        }
    });
    sheet(open, "Forward", move || {
        let targets: Vec<_> = store
            .directory()
            .0
            .newest_first()
            .into_iter()
            .filter(|c| c.account_id == account && c.id != here && !c.is_invite)
            .take(50)
            .collect();
        if targets.is_empty() {
            return text("No other conversations")
                .typeset(TextRole::Body)
                .text_color(tone(Role::MutedForeground))
                .into_element();
        }
        let tall = (untracked(window).height.0 * 0.6).max(240.0);
        scroll()
            .max_h(px(tall))
            .child(view().gap_1().children(targets.into_iter().map(|c| {
                let backend = backend.clone();
                let host = host.clone();
                let to = xenia_core::ConversationRef { account_id: c.account_id.clone(), id: c.id.clone() };
                let name = c.name.clone();
                view()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .min_h(px(48.0))
                    .rounded(corner(RadiusRole::Row))
                    .hover(|s| s.bg(tone(Role::Hover)))
                    .active(|s| s.bg(tone(Role::Pressed)))
                    .moves_colors(MotionDuration::Instant, Ease::Move)
                    .role(AccessibilityRole::Button)
                    .on_press(move || {
                        if let Some(id) = forwarding.get() {
                            let reply = backend.forward(id, to.clone());
                            host.spawn(async move {
                                match reply.await {
                                    Ok(()) => show_toast("Forwarded", Some(Icon::Forward), None),
                                    Err(_) => show_toast(
                                        "Couldn\u{2019}t forward the message.",
                                        Some(Icon::WarningCircle),
                                        None,
                                    ),
                                }
                            });
                        }
                        forwarding.set(None);
                    })
                    .child(
                        crate::ui::avatar(name.clone())
                            .size(crate::ui::AvatarSize::Points(32.0))
                            .source(crate::engine::AvatarSource::of_conversation(&c)),
                    )
                    .child(text(name).typeset(TextRole::Body).number_of_lines(1).flex_1())
            })))
            .into_element()
    })
}
