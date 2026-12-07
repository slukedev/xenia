//! An open conversation: its timeline in a virtualized list anchored at the bottom, the composer,
//! message actions, the media viewer, threads and the room's details. The core's rows are
//! prepared off the UI thread (`prep`), followed through `model`, drawn by `row`.

mod actions;
mod composer;
mod details;
#[cfg(debug_assertions)]
pub mod fixtures;
mod links;
mod media;
pub mod model;
pub mod prep;
#[cfg(debug_assertions)]
pub mod preview;
mod rich;
mod row;

use std::rc::Rc;
use std::sync::Arc;

use nsh_core::prelude::*;
use tokio::sync::mpsc;
use xenia_core::{AccountCapabilities, ConversationRef, Reader};

pub use composer::Composer;
pub use details::conversation_details;
pub use model::{Backend, CoreBackend, Feed, Timeline};

use crate::engine::{AppStore, AvatarSource, app_store};
use crate::theme::{
    Ease, MotionDuration, Moves, Platform, RadiusRole, Role, TextRole, Typeset, corner, enter_motion, metrics,
    motion_tokens, platform, tone,
};
use crate::ui::{
    AvatarKind, AvatarSize, ButtonVariant, Icon, IconSize, avatar, button, empty_state, icon, icon_button, icon_points,
    page_header, spinner, window_title_bar_on,
};

/// Everything a conversation's parts share.
#[derive(Clone)]
pub struct Ctx {
    pub store: AppStore,
    pub conversation: ConversationRef,
    pub backend: Rc<dyn Backend>,
    pub timeline: Timeline,
    pub composer: Composer,
    pub caps: Option<AccountCapabilities>,
    pub is_group: bool,
    pub in_thread: bool,
    pub thread_root: Option<String>,
    /// Set in previews: the name to show without a store entry, and no drafts are saved.
    pub preview_name: Option<String>,
    pub list: ElementRef,
    pub near_bottom: Signal<bool>,
    pub unseen: Signal<u32>,
    pub hovered: Signal<Option<String>>,
    pub highlight: Signal<Option<String>>,
    pub lifted: Signal<Option<Arc<prep::RowItem>>>,
    pub deleting: Signal<Option<String>>,
    pub forwarding: Signal<Option<String>>,
    pub receipts: Signal<Option<String>>,
    pub selecting: Signal<Option<String>>,
    pub viewing: Signal<Option<media::Viewing>>,
    pub pending_link: Signal<Option<String>>,
    pub thread: Signal<Option<String>>,
    pub details: Signal<bool>,
    /// How far a sideways swipe has pulled the timeline (0 to `-REVEAL_WIDTH`), bringing the
    /// times and read faces waiting past the trailing edge into view, as in Messages.
    pub reveal: AnimatedValue,
    /// `reveal` held within its range, which message rows move by.
    pub shift: AnimatedNode,
}

/// How far the times and read faces wait past the trailing edge (the SwiftUI app's
/// `revealWidth`).
pub const REVEAL_WIDTH: f32 = 96.0;

impl Ctx {
    /// A conversation's state around `backend`, which sends its updates to `timeline`.
    pub fn new(
        store: AppStore,
        conversation: ConversationRef,
        backend: Rc<dyn Backend>,
        timeline: Timeline,
        thread_root: Option<String>,
    ) -> Self {
        let summary = untracked(|| store.conversation(&conversation));
        let caps = untracked(|| store.account(&conversation.account_id)).map(|a| a.capabilities);
        let reveal = animated_value(0.0);
        Self {
            store,
            is_group: summary.as_ref().is_none_or(|s| !s.is_dm),
            conversation,
            backend,
            timeline,
            composer: Composer::new(),
            caps,
            in_thread: thread_root.is_some(),
            thread_root,
            preview_name: None,
            list: element_ref(),
            near_bottom: signal(true),
            unseen: signal(0),
            hovered: signal(None),
            highlight: signal(None),
            lifted: signal(None),
            deleting: signal(None),
            forwarding: signal(None),
            receipts: signal(None),
            selecting: signal(None),
            viewing: signal(None),
            pending_link: signal(None),
            thread: signal(None),
            details: signal(false),
            reveal,
            shift: reveal.interpolate(&[-REVEAL_WIDTH, 0.0], &[-REVEAL_WIDTH, 0.0]),
        }
    }

    /// Whether the account allows something; unknown accounts (previews) allow everything.
    pub fn can(&self, check: impl Fn(&AccountCapabilities) -> bool) -> bool {
        self.caps.as_ref().is_none_or(check)
    }

    pub fn scroll_to_latest(&self, animated: bool) {
        self.unseen.set(0);
        self.list.scroll_to_end(animated && !untracked(reduce_motion));
    }

    /// Scrolls to the message `event_id` and washes it briefly, if it is loaded.
    pub fn jump_to_event(&self, event_id: &str) {
        let found = self.timeline.prepared.with(|p| p.0.index_of_event(event_id).map(|i| (i, p.0.rows[i].id.clone())));
        let Some((index, id)) = found else {
            crate::ui::show_toast("The original message isn\u{2019}t loaded.", Some(Icon::Info), None);
            return;
        };
        self.list.scroll_to_index(index as u32, Percentage(0.5), Points(0.0), !untracked(reduce_motion));
        self.highlight.set(Some(id));
        let highlight = self.highlight;
        spawn(async move {
            timer(std::time::Duration::from_millis(1600)).await;
            highlight.set(None);
        });
    }
}

/// The conversation screen: its header, timeline and composer, with details beside it on wide
/// windows. `details` says whether they show; the host owns it (the shell's Show Details, the
/// header's button and the sheet all set the same signal).
pub fn conversation_screen(conversation: ConversationRef, details: Signal<bool>) -> impl IntoElement {
    screen(open_ctx(conversation, details), true)
}

/// The conversation without its header, for a host that draws one with
/// [`conversation_header_title`] (phones, where the stack's header carries Back and Details).
pub fn conversation_body(conversation: ConversationRef) -> impl IntoElement {
    screen(open_ctx(conversation, signal(false)), false)
}

fn open_ctx(conversation: ConversationRef, details: Signal<bool>) -> Ctx {
    let store = app_store();
    let (tx, rx) = mpsc::unbounded_channel();
    let timeline = Timeline::new();
    let backend = CoreBackend::open(store, conversation.clone(), tx, move |error| timeline.failed.set(Some(error)));
    timeline.follow(rx);
    let mut ctx = Ctx::new(store, conversation.clone(), backend, timeline, None);
    ctx.details = details;
    store.set_open_conversation(Some(conversation.clone()));
    // Opening another one may already have told the store; only this one's own goes.
    cleanup(move || {
        if untracked(|| store.open_conversation()).as_ref() == Some(&conversation) {
            store.set_open_conversation(None);
        }
    });
    ctx
}

/// What a host's header shows for `conversation`: its face and name, and the lock when it is
/// encrypted. iOS stacks the face over the name, as Messages does; elsewhere they sit in a row.
pub fn conversation_header_title(conversation: ConversationRef) -> impl IntoElement {
    let store = app_store();
    let p = untracked(platform);
    let summary = computed(move || store.conversation(&conversation));
    let name =
        move || -> SharedString { summary.with(|s| s.as_ref().map(|s| s.name.clone()).unwrap_or_default()).into() };
    let face = dynamic(move || {
        let (seed, room, color, source) = summary.with(|s| {
            s.as_ref().map_or((String::new(), false, 0, None), |s| {
                (
                    s.name.clone(),
                    !s.is_dm && !s.is_direct,
                    crate::theme::person_index(&s.avatar_seed),
                    AvatarSource::of_conversation(s),
                )
            })
        });
        untracked(move || {
            let mut face = avatar(seed)
                .kind(if room { AvatarKind::Room } else { AvatarKind::Person })
                .size(AvatarSize::Points(match p {
                    Platform::Ios => 28.0,
                    Platform::Android => 40.0,
                    _ => 28.0,
                }))
                .source(source);
            if room {
                face = face.color(color);
            }
            face
        })
    });
    let lock = dynamic(move || {
        summary.with(|s| s.as_ref().is_some_and(|s| s.encryption.is_encrypted())).then(|| {
            view()
                .text_color(tone(Role::MutedForeground))
                .accessible(true)
                .label("End-to-end encrypted")
                .child(icon_points(Icon::Lock, 11.0, true))
        })
    });
    let label = text(name)
        .typeset_weight(
            match p {
                Platform::Ios => TextRole::Caption,
                Platform::Android => TextRole::Title,
                _ => TextRole::Headline,
            },
            if p == Platform::Android { FontWeight::NORMAL } else { FontWeight::SEMIBOLD },
        )
        .number_of_lines(1)
        .flex_shrink(1.0)
        .role(AccessibilityRole::Header);
    let line = view().flex_row().items_center().gap_1().min_w(px(0.0)).child(label).child(lock);
    if p == Platform::Ios {
        view().items_center().gap(px(2.0)).min_w(px(0.0)).child(face).child(line).into_element()
    } else {
        view()
            .flex_row()
            .items_center()
            .gap_3()
            .min_w(px(0.0))
            .when(p == Platform::Gnome, |v| v.justify_center())
            .child(face)
            .child(line)
            .into_element()
    }
}

/// The whole screen around `ctx`, with its own header when `header`.
pub fn screen(ctx: Ctx, header: bool) -> impl IntoElement {
    ctx.load_draft();
    // A cleanup runs after its owner's signals are gone, so the draft it saves is kept here, a
    // plain value, from the first change on (one never touched isn't saved over the stored one).
    let draft = Rc::new(std::cell::RefCell::new(None::<String>));
    {
        let mirror = draft.clone();
        let c = ctx.composer;
        let first = std::cell::Cell::new(true);
        effect(move || {
            let now = c.draft_text();
            if !first.replace(false) {
                mirror.replace(Some(now));
            }
        });
    }
    let closing = ctx.clone();
    cleanup(move || {
        closing.backend.set_typing(false);
        if let Some(text) = draft.take() {
            closing.save_draft_text(text);
        }
    });
    follow_reading(&ctx);
    let p = untracked(platform);
    let drop_ctx = ctx.clone();
    let wide = move || window().width.0 >= 900.0 && !untracked(platform).is_mobile();
    let details_ctx = ctx.clone();
    let main = view()
        .flex_1()
        .min_w(px(0.0))
        .bg(tone(Role::Background))
        .text_color(tone(Role::Foreground))
        .on_file_drop(move |e: &FileDropEvent| composer::dropped(&drop_ctx, e))
        .child(header.then(|| title_bar(&ctx)))
        .child(view().flex_1().relative().child(timeline_list(&ctx)).child(jump_button(&ctx)))
        .child(typing_line(&ctx))
        .child(bottom(&ctx));
    view()
        .flex_1()
        .flex_row()
        .child(main)
        .child(when(move || details_ctx.details.get() && wide(), {
            let ctx = ctx.clone();
            move || {
                let slide = motion().entering(enter_motion(MotionDuration::Slow, 0.0, false));
                let surface = if p == Platform::MacOs { Role::Sidebar } else { Role::Layer };
                view()
                    .bind_motion(&slide)
                    .w(px(if p == Platform::MacOs { 300.0 } else { 340.0 }))
                    .h_full()
                    .bg(tone(surface))
                    .child(
                        (!p.is_mobile()).then(|| window_title_bar_on(surface, SharedString::default, vec![], vec![])),
                    )
                    .child(details::details_page(&ctx, true))
                    .into_element()
            }
        }))
        .child(details_sheet(&ctx, wide))
        .child(actions::lifted_menu(&ctx))
        .child(actions::delete_dialog(&ctx))
        .child(actions::select_sheet(&ctx))
        .child(actions::receipts_sheet(&ctx))
        .child(actions::forward_sheet(&ctx))
        .child(media::viewer(ctx.viewing))
        .child(links::confirm_dialog(ctx.pending_link))
        .child(thread_overlay(&ctx))
        .child(failed_overlay(&ctx))
}

fn details_sheet(ctx: &Ctx, wide: impl Fn() -> bool + Clone + 'static) -> impl IntoElement {
    let details = ctx.details;
    let open = signal(false);
    let w = wide.clone();
    effect(move || open.set(details.get() && !w()));
    effect(move || {
        if !open.get() && !untracked(&wide) {
            untracked(|| details.set(false));
        }
    });
    let ctx = ctx.clone();
    crate::ui::sheet(open, "Details", move || details::details_page(&ctx, false).into_element())
}

/// Marks the conversation read when its newest message is on screen, the window is active and
/// the timeline is at its live end: once per newest message.
fn follow_reading(ctx: &Ctx) {
    let ctx2 = ctx.clone();
    let ctx = ctx.clone();
    let marked = stored(None::<String>);
    effect(move || {
        let active = lifecycle() == nsh_core::platform::Lifecycle::Active;
        let near = ctx.near_bottom.get();
        let newest = ctx.timeline.prepared.with(|p| {
            (p.0.is_ready && p.0.is_at_end).then(|| p.0.newest_message().map(|m| m.message.id.clone())).flatten()
        });
        if let Some(newest) = newest
            && active
            && near
            && marked.with(|m| m.as_deref() != Some(newest.as_str()))
        {
            marked.replace(Some(newest));
            untracked(|| ctx.backend.mark_read());
        }
    });
    // Others' new messages while scrolled up count toward the jump button.
    let counted = stored(None::<String>);
    effect(move || {
        let (newest, arrivals) = ctx2.timeline.prepared.with(|p| {
            let newest = p.0.newest_message().map(|m| m.message.id.clone());
            let arrivals =
                p.0.rows
                    .iter()
                    .filter(|r| r.arriving && matches!(&r.kind, prep::RowKind::Message(m) if !m.message.is_own))
                    .count() as u32;
            (newest, arrivals)
        });
        if newest.is_none() || counted.with(|c| *c == newest) {
            return;
        }
        counted.replace(newest);
        if untracked(|| ctx2.near_bottom.get()) {
            untracked(|| ctx2.unseen.set(0));
        } else if arrivals > 0 {
            untracked(|| ctx2.unseen.update(|u| *u += 1));
        }
    });
}

fn title_bar(ctx: &Ctx) -> AnyElement {
    let p = untracked(platform);
    let store = ctx.store;
    let conversation = ctx.conversation.clone();
    let preview = ctx.preview_name.clone();
    let name = {
        let conversation = conversation.clone();
        move || -> SharedString {
            store.conversation(&conversation).map(|c| c.name).or_else(|| preview.clone()).unwrap_or_default().into()
        }
    };
    let details = ctx.details;
    let info = icon_button(Icon::Info, "Details").on_press(move || details.update(|d| *d = !*d)).into_element();
    let encryption = ctx.timeline.prepared;
    let lock = view()
        .text_color(tone(Role::MutedForeground))
        .child(dynamic(move || {
            encryption.with(|p| p.0.encryption.is_encrypted()).then(|| {
                view().accessible(true).label("End-to-end encrypted").child(icon_points(Icon::Lock, 12.0, true))
            })
        }))
        .into_element();
    let seed = name.clone();
    let group = ctx.is_group;
    let color_ref = ctx.conversation.clone();
    let face = dynamic(move || {
        let summary = store.conversation(&color_ref);
        let face = avatar(seed())
            .kind(if group { AvatarKind::Room } else { AvatarKind::Person })
            .size(AvatarSize::Points(if p.is_mobile() { 32.0 } else { 28.0 }))
            .source(summary.as_ref().and_then(AvatarSource::of_conversation));
        match summary.filter(|_| group) {
            Some(s) => face.color(crate::theme::person_index(&s.avatar_seed)),
            None => face,
        }
    });
    match p {
        Platform::MacOs | Platform::Gnome | Platform::Windows => {
            window_title_bar_on(Role::Background, name, vec![face, lock], vec![info]).into_element()
        }
        _ => page_header(name, vec![face], vec![lock, info], false).into_element(),
    }
}

fn timeline_list(ctx: &Ctx) -> impl IntoElement {
    let p = untracked(platform);
    let m = untracked(metrics);
    let prepared = ctx.timeline.prepared;
    let count = move || prepared.with(|p| p.0.rows.len());
    let row_ctx = ctx.clone();
    let older_ctx = ctx.clone();
    let near = ctx.near_bottom;
    let unseen = ctx.unseen;
    let loading = move || prepared.with(|p| p.0.is_loading_older);
    let ready = move || prepared.with(|p| p.0.is_ready);
    let list = virtual_list(count, move |at: Position| {
        let ctx = row_ctx.clone();
        let item = computed(move || prepared.with(|p| p.0.rows.get(at.index()).cloned().map(RowRef)));
        dynamic(move || item.get().map(|r| untracked(|| row::row(&ctx, r.0))))
    })
    .keys(move || prepared.with(|p| p.0.rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>()))
    .alignment(ListAlignment::Bottom)
    .follow_end(Points(120.0))
    .follow_end_animated(true)
    .estimated_item_size(Points(56.0))
    .content_padding_top(Points(8.0))
    .content_padding_bottom(Points(8.0))
    .header(when(loading, move || view().py_3().items_center().child(spinner(IconSize::Inline))))
    .on_load_more_at_start(move || {
        let can = older_ctx.timeline.prepared.with(|p| p.0.is_ready && !p.0.is_loading_older && !p.0.is_at_start);
        if can {
            older_ctx.backend.load_older();
        }
    })
    .load_more_at_start_threshold(1.5)
    .on_viewable_items_change(move |v: &ViewableItems| {
        let last = prepared.with(|p| p.0.rows.len()).saturating_sub(1);
        let at_end = v.viewable.is_some_and(|(_, end)| end + 2 >= last);
        if at_end != untracked(|| near.get()) {
            near.set(at_end);
        }
        if at_end {
            unseen.set(0);
        }
    })
    .element_ref(&ctx.list)
    .flex_1()
    .label("Messages");
    let _ = (p, m);
    let reveal = ctx.reveal;
    let settle = move || {
        let m = untracked(motion_tokens);
        match m.structure_spring() {
            Some(spring) if !m.reduced => {
                reveal.spring(0.0, spring);
            }
            _ => {
                reveal.timing(0.0, m.ms(MotionDuration::Base), m.easing(Ease::Move));
            }
        }
    };
    // A touchpad's sideways scroll pulls the times in as a finger's drag does; they go back a
    // moment after it stops.
    let pulled = Rc::new(std::cell::Cell::new((0.0_f32, 0_u64)));
    let on_wheel = move |e: &WheelEvent| {
        let (dx, dy) = match e.delta {
            WheelDelta::Points(d) => (d.x.0, d.y.0),
            WheelDelta::Lines(d) => (d.x * 40.0, d.y * 40.0),
        };
        if dx.abs() <= dy.abs() {
            return;
        }
        let (at, generation) = pulled.get();
        let at = (at - dx).clamp(-REVEAL_WIDTH, 0.0);
        pulled.set((at, generation + 1));
        reveal.set(at);
        let pulled = pulled.clone();
        spawn(async move {
            timer(std::time::Duration::from_millis(260)).await;
            if pulled.get().1 == generation + 1 {
                pulled.set((0.0, generation + 1));
                settle();
            }
        });
    };
    view()
        .flex_1()
        .pan_values(Some(&reveal), None)
        .pan_activation(PanActivation {
            active_offset_x: Some(px(12.0)),
            fail_offset_y: Some(px(10.0)),
            direction: Some(PanDirection::Left),
            ..PanActivation::default()
        })
        .on_pan_end(move |_: &PanEvent| settle())
        .on_wheel(on_wheel)
        .child(when(move || !ready(), || view().flex_1().items_center().justify_center().child(spinner(IconSize::Bar))))
        .child(when(ready, move || list.clone()))
}

/// A row, compared by identity: a list cell rebuilds only when its row changed.
#[derive(Clone)]
struct RowRef(Arc<prep::RowItem>);

impl PartialEq for RowRef {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

fn jump_button(ctx: &Ctx) -> impl IntoElement {
    let near = ctx.near_bottom;
    let prepared = ctx.timeline.prepared;
    let unseen = ctx.unseen;
    let jump = ctx.clone();
    let p = untracked(platform);
    let label = if p == Platform::MacOs { "Jump to Latest (\u{2325}\u{2318}\u{2193})" } else { "Jump to Latest" };
    if p == Platform::MacOs || !p.is_mobile() {
        let key_ctx = ctx.clone();
        on_key("alt+mod+down", move |_| key_ctx.scroll_to_latest(true));
    }
    when(
        move || !near.get() || prepared.with(|p| !p.0.is_at_end),
        move || {
            let jump = jump.clone();
            let m = untracked(motion_tokens);
            let pop = motion().entering(enter_motion(MotionDuration::Base, m.distance(1), true));
            view()
                .absolute()
                .right(px(16.0))
                .bottom(px(12.0))
                .bind_motion(&pop)
                .child(
                    view()
                        .w(px(44.0))
                        .h(px(44.0))
                        .rounded_full()
                        .items_center()
                        .justify_center()
                        .bg(tone(if p.is_apple() { Role::GlassTint } else { Role::Popover }))
                        .when(p.is_apple(), |v| {
                            v.glass_effect(nsh_core::GlassEffect::Regular)
                                .border_1()
                                .border_color(tone(Role::Separator))
                        })
                        .shadow_md()
                        .hover(|s| s.bg(tone(Role::Hover)))
                        .active(|s| s.scale(0.95))
                        .moves_all(MotionDuration::Fast, Ease::Move)
                        .role(AccessibilityRole::Button)
                        .label(move || -> SharedString {
                            let n = unseen.get();
                            match n {
                                0 => label.into(),
                                1 => "Jump to Latest, 1 new message".into(),
                                n => format!("Jump to Latest, {n} new messages").into(),
                            }
                        })
                        .on_press(move || jump.scroll_to_latest(true))
                        .child(icon(Icon::ArrowDown, IconSize::Bar))
                        .child(when(
                            move || unseen.get() > 0,
                            move || {
                                view()
                                    .absolute()
                                    .top(px(-4.0))
                                    .right(px(-4.0))
                                    .min_w(px(20.0))
                                    .h(px(20.0))
                                    .px_1()
                                    .rounded_full()
                                    .items_center()
                                    .justify_center()
                                    .bg(tone(Role::Unread))
                                    .child(
                                        text(move || unseen.get().to_string())
                                            .typeset_weight(TextRole::Caption, FontWeight::SEMIBOLD)
                                            .tabular_nums()
                                            .text_color(tone(Role::PrimaryForeground)),
                                    )
                            },
                        )),
                )
                .into_element()
        },
    )
}

fn typing_line(ctx: &Ctx) -> impl IntoElement {
    let typing = ctx.timeline.typing;
    when(
        move || typing.with(|t| !t.is_empty()),
        move || {
            let m = untracked(motion_tokens);
            let arrive = motion().entering(enter_motion(MotionDuration::Base, m.distance(0), false));
            let dots = (0..3).map(|i| {
                let pulse = animated_value(0.35);
                if !untracked(reduce_motion) {
                    let frame = Keyframe::new;
                    pulse.keyframes(
                        [frame(0.35), frame(1.0), frame(0.35)],
                        KeyframeTiming::new(1200.0).delay(i as f32 * 200.0).infinite(),
                    );
                }
                view().w(px(6.0)).h(px(6.0)).rounded_full().bg(tone(Role::MutedForeground)).bind_opacity(&pulse)
            });
            view()
                .bind_motion(&arrive)
                .flex_row()
                .items_center()
                .gap_2()
                .px_4()
                .py_1()
                .accessible(true)
                .label(move || typing_text(&typing.get()))
                .child(view().flex_row().gap_1().px_3().py_2().rounded_full().bg(tone(Role::BubbleIn)).children(dots))
                .child(
                    text(move || typing_text(&typing.get()))
                        .typeset(TextRole::Footnote)
                        .text_color(tone(Role::MutedForeground))
                        .number_of_lines(1),
                )
                .into_element()
        },
    )
}

fn typing_text(people: &[Reader]) -> String {
    let first = |r: &Reader| r.name.split_whitespace().next().unwrap_or(&r.name).to_owned();
    match people {
        [] => "Typing".into(),
        [a] => format!("{} is typing", first(a)),
        [a, b] => format!("{} and {} are typing", first(a), first(b)),
        [a, rest @ ..] => format!("{} and {} others are typing", first(a), rest.len()),
    }
}

/// The composer, or the invitation's answer in its place.
fn bottom(ctx: &Ctx) -> impl IntoElement {
    let store = ctx.store;
    let conversation = ctx.conversation.clone();
    let invite = move || store.conversation(&conversation).is_some_and(|s| s.is_invite);
    let c = ctx.clone();
    let reference = ctx.conversation.clone();
    dynamic(move || {
        if invite() {
            let accept = reference.clone();
            view()
                .flex_row()
                .gap_3()
                .justify_center()
                .p_4()
                .pb_safe_area()
                .child(button().label("Decline").variant(ButtonVariant::Secondary).on_press({
                    let r = reference.clone();
                    move || {
                        let r = r.clone();
                        drop(store.call(move |m| async move { m.decline_invite(r).await }));
                    }
                }))
                .child(button().label("Join").variant(ButtonVariant::Primary).on_press(move || {
                    let r = accept.clone();
                    drop(store.call(move |m| async move { m.accept_invite(r).await }));
                }))
                .into_element()
        } else {
            untracked(|| composer::composer(&c).into_element())
        }
    })
}

fn failed_overlay(ctx: &Ctx) -> impl IntoElement {
    let failed = ctx.timeline.failed;
    when(
        move || failed.with(Option::is_some),
        move || {
            view()
                .absolute()
                .inset_0()
                .bg(tone(Role::Background))
                .child(empty_state(
                    Icon::WarningCircle,
                    "Couldn\u{2019}t Open the Conversation",
                    Some("Check your connection, then try again.".into()),
                    None,
                ))
                .into_element()
        },
    )
}

/// A thread over the conversation: its own timeline and composer.
fn thread_overlay(ctx: &Ctx) -> impl IntoElement {
    let thread = ctx.thread;
    let ctx = ctx.clone();
    when(
        move || thread.with(Option::is_some),
        move || {
            let Some(root) = untracked(|| thread.get()) else { return view().into_element() };
            let close = move || thread.set(None);
            let body = if let Some(t) = preview_thread(&ctx, &root) {
                t
            } else {
                let (tx, rx) = mpsc::unbounded_channel();
                let timeline = Timeline::new();
                let backend = model::CoreBackend::open_focus(
                    ctx.store,
                    ctx.conversation.clone(),
                    xenia_core::TimelineFocus::Thread { root_event_id: root.clone() },
                    tx,
                    move |error| timeline.failed.set(Some(error)),
                );
                timeline.follow(rx);
                Ctx::new(ctx.store, ctx.conversation.clone(), backend, timeline, Some(root))
            };
            let header = page_header(
                || "Thread".into(),
                Vec::new(),
                vec![icon_button(Icon::Close, "Close").on_press(close).into_element()],
                false,
            );
            let p = untracked(platform);
            let panel = view()
                .flex_1()
                .when(!p.is_mobile(), |v| v.max_w(px(560.0)).w_full().self_end().my_4().mr_4())
                .rounded(if p.is_mobile() { px(0.0).into() } else { corner(RadiusRole::Sheet)() })
                .overflow_hidden()
                .bg(tone(Role::Background))
                .shadow_xl()
                .child(header)
                .child(screen(body, false));
            crate::ui::lifted("Thread", crate::ui::Backdrop::Dim, panel, close).into_element()
        },
    )
}

#[cfg(debug_assertions)]
fn preview_thread(ctx: &Ctx, root: &str) -> Option<Ctx> {
    preview::thread(ctx, root)
}

#[cfg(not(debug_assertions))]
fn preview_thread(_: &Ctx, _: &str) -> Option<Ctx> {
    None
}
