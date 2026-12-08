//! The panels a conversation opens beside or over itself: its threads (Shift Cmd T) and the
//! messages that mention me (Shift Cmd M), what the lock opens on phones, and the devices that
//! held up a send. A pane at the trailing edge on wide desktop windows, a sheet elsewhere.
//!
//! Hosts open them with [`show_threads`], [`show_mentions`] and [`show_encryption`]; the
//! `*_for` forms find the open conversation by its reference (a shell command, the phone
//! header's lock).

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use nsh_core::prelude::*;
use xenia_core::{
    ConversationRef, EncryptionIdentity, MentionHit, ThreadEntry, ThreadListUpdate, UnreadKind, XeniaError,
};

use super::Ctx;
use crate::engine::{ActionError, AppStore, AvatarSource};
use crate::screens::accounts::copy as account_copy;
use crate::screens::lists::copy;
use crate::screens::security;
use crate::theme::{
    DateStyle, MotionDuration, Platform, Role, TextRole, Typeset, cased, dates, enter_motion, motion_tokens,
    person_index, platform, tone,
};
use crate::ui::{
    AvatarSize, ButtonVariant, Icon, IconSize, avatar, button, empty_state, icon, icon_button, press_row, sheet,
    show_toast, spinner, window_title_bar_on,
};

/// Which panel is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Threads,
    Mentions,
}

impl Panel {
    fn title(self) -> &'static str {
        match self {
            Panel::Threads => "Threads",
            Panel::Mentions => "Mentions",
        }
    }
}

/// Sends the held message again.
pub type Resend = Rc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<(), ActionError>>>>>;

/// A send new devices held up: tried again once they're decided, given back if not.
#[derive(Clone)]
pub struct HeldSend {
    pub identities: Vec<EncryptionIdentity>,
    pub send: Resend,
    pub give_back: Rc<dyn Fn()>,
}

#[derive(Clone, Copy)]
struct Hooks {
    id: u64,
    panel: Signal<Option<Panel>>,
    encryption: Signal<bool>,
    /// Bumped when a send is held, so the sheet shows the newest set of devices.
    held: Signal<u64>,
    in_thread: bool,
    find: Option<crate::screens::search::conversation::FindState>,
    details: Signal<bool>,
}

thread_local! {
    static OPEN: RefCell<Vec<(ConversationRef, Hooks)>> = const { RefCell::new(Vec::new()) };
    static HELD: RefCell<Vec<(u64, HeldSend)>> = const { RefCell::new(Vec::new()) };
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// The newest open screen of `conversation` (not a thread over it).
fn hooks_for(conversation: &ConversationRef) -> Option<Hooks> {
    OPEN.with_borrow(|open| open.iter().rev().find(|(c, h)| c == conversation && !h.in_thread).map(|(_, h)| *h))
}

fn hooks_of(ctx: &Ctx) -> Option<Hooks> {
    let in_thread = ctx.in_thread;
    OPEN.with_borrow(|open| {
        open.iter().rev().find(|(c, h)| *c == ctx.conversation && h.in_thread == in_thread).map(|(_, h)| *h)
    })
}

/// The details make way: the pane takes their place, the sheet theirs.
fn open_panel(hooks: Hooks, panel: Panel) {
    hooks.details.set(false);
    hooks.encryption.set(false);
    hooks.panel.set(Some(panel));
}

/// Opens the threads of `ctx`'s conversation.
pub fn show_threads(ctx: &Ctx) {
    if let Some(hooks) = hooks_of(ctx) {
        open_panel(hooks, Panel::Threads);
    }
}

/// Opens the messages in `ctx`'s conversation that mention me.
pub fn show_mentions(ctx: &Ctx) {
    if let Some(hooks) = hooks_of(ctx) {
        open_panel(hooks, Panel::Mentions);
    }
}

/// [`show_threads`] for the open screen of `conversation`; false when none is open.
pub fn show_threads_for(conversation: &ConversationRef) -> bool {
    hooks_for(conversation).map(|h| open_panel(h, Panel::Threads)).is_some()
}

/// [`show_mentions`] for the open screen of `conversation`; false when none is open.
pub fn show_mentions_for(conversation: &ConversationRef) -> bool {
    hooks_for(conversation).map(|h| open_panel(h, Panel::Mentions)).is_some()
}

/// Search in Conversation for the open screen of `conversation`; false when none is open or it
/// has no search.
pub fn show_find_for(conversation: &ConversationRef) -> bool {
    match hooks_for(conversation).and_then(|h| h.find.map(|f| (h, f))) {
        Some((hooks, find)) => {
            hooks.panel.set(None);
            find.open_and_focus();
            true
        }
        None => false,
    }
}

/// What the lock opens, as a sheet over the open screen of `conversation` (phones, and narrow
/// desktop windows whose header the host draws).
pub fn show_encryption(conversation: &ConversationRef) -> bool {
    hooks_for(conversation)
        .map(|h| {
            h.panel.set(None);
            h.encryption.set(true);
        })
        .is_some()
}

/// Holds a send until the new devices that refused it are decided. Two held at once go out
/// together, in order, after the sheet that's already up.
pub fn hold_send(ctx: &Ctx, held: HeldSend) {
    let Some(hooks) = hooks_of(ctx) else {
        (held.give_back)();
        show_toast(account_copy::core_error(&XeniaError::UndecidedDevices { identities: held.identities }), None, None);
        return;
    };
    HELD.with_borrow_mut(|all| match all.iter_mut().find(|(id, _)| *id == hooks.id) {
        Some((_, earlier)) => {
            let (first, then) = (earlier.send.clone(), held.send.clone());
            let (back_first, back_then) = (earlier.give_back.clone(), held.give_back.clone());
            earlier.send = Rc::new(move || {
                let (first, then) = (first.clone(), then.clone());
                Box::pin(async move {
                    first().await?;
                    then().await
                })
            });
            earlier.give_back = Rc::new(move || {
                back_first();
                back_then();
            });
        }
        None => all.push((hooks.id, held)),
    });
    hooks.held.update(|n| *n += 1);
}

fn take_held(id: u64) -> Option<HeldSend> {
    HELD.with_borrow_mut(|all| all.iter().position(|(i, _)| *i == id).map(|at| all.remove(at).1))
}

/// Room for a column beside the timeline: a wide desktop window, or a regular-width iPad or
/// expanded Android window, where Details and the panels become a column instead of a sheet.
pub fn roomy() -> bool {
    let wide_enough = if untracked(platform).is_mobile() { 700.0 } else { 900.0 };
    !crate::ui::is_compact() && window().width.0 >= wide_enough
}

/// The header's lock: on the desktops it opens the summary in a popover below it; on phones,
/// the sheet over the screen.
pub fn encryption_lock(conversation: ConversationRef, size: f32) -> AnyElement {
    let glyph = view().px_1().child(crate::ui::icon_points(Icon::Lock, size, true));
    let trigger = nsh_base::button()
        .accessibility_label("End-to-end encrypted")
        .text_color(tone(Role::MutedForeground))
        .hover(|s| s.text_color(tone(Role::Foreground)))
        .focus_visible(crate::ui::focus_ring);
    if untracked(platform).is_mobile() {
        let target = conversation.clone();
        return trigger
            .on_press(move || {
                show_encryption(&target);
            })
            .child(glyph)
            .into_element();
    }
    crate::ui::popover(
        trigger.child(glyph),
        view().w(px(340.0)).h(px(460.0)).child(security::encryption_view(conversation, None)),
    )
    .into_element()
}

/// The panels, the lock's sheet and the new devices sheet of `ctx`'s screen. Mount once per
/// screen.
pub fn overlays(ctx: &Ctx) -> impl IntoElement {
    let id = NEXT.with(|n| n.replace(n.get() + 1));
    let hooks = Hooks {
        id,
        panel: signal(None),
        encryption: signal(false),
        held: signal(0),
        in_thread: ctx.in_thread,
        find: ctx.find,
        details: ctx.details,
    };
    OPEN.with_borrow_mut(|open| open.push((ctx.conversation.clone(), hooks)));
    cleanup(move || {
        OPEN.with_borrow_mut(|open| open.retain(|(_, h)| h.id != id));
        if let Some(held) = take_held(id) {
            (held.give_back)();
        }
    });
    view().child(panel_host(ctx, hooks)).child(encryption_sheet(ctx, hooks)).child(new_devices_sheet(ctx, hooks))
}

/// The open panel: a pane at the trailing edge on wide desktop windows, a sheet elsewhere.
fn panel_host(ctx: &Ctx, hooks: Hooks) -> impl IntoElement {
    let panel = hooks.panel;
    let wide_now = roomy;
    let open = signal(false);
    effect(move || open.set(panel.with(Option::is_some) && !wide_now()));
    effect(move || {
        if !open.get() && !untracked(wide_now) {
            untracked(|| panel.set(None));
        }
    });
    // Which panel, for the pane and the sheet to follow: Threads can replace Mentions in place.
    let shown = computed(move || panel.get());
    let body = move |ctx: Ctx| dynamic(move || shown.get().map(|which| untracked(|| panel_body(&ctx, which, panel))));
    let title = move || -> SharedString { shown.get().map(Panel::title).unwrap_or_default().into() };
    let pane_ctx = ctx.clone();
    let sheet_ctx = ctx.clone();
    view()
        .child(when(
            move || panel.with(Option::is_some) && wide_now(),
            move || {
                let p = untracked(platform);
                let slide = motion().entering(enter_motion(MotionDuration::Slow, 0.0, false));
                let surface = if p == Platform::MacOs { Role::Sidebar } else { Role::Layer };
                let close = icon_button(Icon::Close, "Close").on_press(move || panel.set(None)).into_element();
                view()
                    .absolute()
                    .top(px(0.0))
                    .bottom(px(0.0))
                    .right(px(0.0))
                    .w(px(if p == Platform::MacOs { 300.0 } else { 340.0 }))
                    .bind_motion(&slide)
                    .bg(tone(surface))
                    .shadow_xl()
                    .test_id("conversation-panel")
                    .child(window_title_bar_on(surface, title, vec![], vec![close]))
                    .child(body(pane_ctx.clone()))
                    .into_element()
            },
        ))
        .child(sheet(open, "", move || {
            view()
                .h(px((untracked(window).height.0 * 0.75).max(360.0)))
                .gap_2()
                .child(text(title).typeset(TextRole::Headline).text_center().role(AccessibilityRole::Header))
                .child(body(sheet_ctx.clone()))
                .into_element()
        }))
}

fn panel_body(ctx: &Ctx, which: Panel, panel: Signal<Option<Panel>>) -> AnyElement {
    let close = move || panel.set(None);
    match which {
        Panel::Threads => {
            // Try Again opens the list afresh.
            let attempt = signal(0_u32);
            let ctx = ctx.clone();
            dynamic(move || {
                let _ = attempt.get();
                untracked(|| {
                    let feed = ctx.store.thread_feed(ctx.conversation.clone());
                    let state = signal(ThreadsState::default());
                    effect(move || {
                        let update = feed.update();
                        let failed = feed.failed();
                        untracked(|| state.set(ThreadsState::from_feed(update, failed)));
                    });
                    let thread = ctx.thread;
                    let open: Rc<dyn Fn(String)> = Rc::new(move |root: String| {
                        close();
                        thread.set(Some(root));
                    });
                    threads_list(
                        ctx.conversation.account_id.clone(),
                        state,
                        open,
                        Rc::new(move || feed.load_more()),
                        Rc::new(move || attempt.update(|n| *n += 1)),
                    )
                    .into_element()
                })
            })
            .into_element()
        }
        Panel::Mentions => {
            let state = signal(MentionsState::Loading);
            load_mentions(ctx.store, ctx.conversation.clone(), state);
            let target = ctx.clone();
            let open: Rc<dyn Fn(MentionHit)> = Rc::new(move |hit: MentionHit| {
                close();
                go_to_mention(&target, &hit);
            });
            // Under the panel's owner: the press comes from a branch that loading replaces.
            let reload = {
                let (store, conversation, owner) = (ctx.store, ctx.conversation.clone(), Owner::current());
                Rc::new(move || owner.run(|| load_mentions(store, conversation.clone(), state)))
            };
            mentions_list(ctx.conversation.account_id.clone(), state, open, reload).into_element()
        }
    }
}

/// The thread a mention is in, or the message: loaded, it scrolls there; otherwise the host
/// opens the timeline around it.
fn go_to_mention(ctx: &Ctx, hit: &MentionHit) {
    if let Some(root) = &hit.thread_root_id {
        ctx.thread.set(Some(root.clone()));
        return;
    }
    let loaded = ctx.timeline.prepared.with_untracked(|p| p.0.index_of_event(&hit.event_id).is_some());
    match (&ctx.refocus, loaded) {
        (Some(refocus), false) => refocus(hit.event_id.clone()),
        _ => ctx.jump_to_event(&hit.event_id),
    }
}

// MARK: Threads

/// What the threads list shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThreadsState {
    pub entries: Vec<ThreadEntry>,
    pub loading: bool,
    pub at_end: bool,
    pub loaded: bool,
    pub failure: Option<String>,
}

impl ThreadsState {
    fn from_feed(update: Option<ThreadListUpdate>, failed: Option<ActionError>) -> Self {
        match (update, failed) {
            (_, Some(error)) => Self { failure: Some(account_copy::error(&error)), loaded: true, ..Self::default() },
            (None, None) => Self { loading: true, ..Self::default() },
            (Some(u), None) => Self {
                loaded: !u.is_loading || !u.threads.is_empty(),
                entries: u.threads,
                loading: u.is_loading,
                at_end: u.is_at_end,
                failure: None,
            },
        }
    }
}

fn you_or(name: &str, is_own: bool) -> String {
    if is_own { "You".to_owned() } else { name.to_owned() }
}

fn first_name(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name)
}

fn replies(count: u32) -> String {
    if count == 1 { "1 Reply".to_owned() } else { format!("{count} Replies") }
}

fn time(ms: i64) -> String {
    dates::list_time(ms, untracked(DateStyle::current))
}

/// The threads in `state`, most recently active first; `open` gets a thread's root.
pub fn threads_list(
    account: xenia_core::AccountId,
    state: Signal<ThreadsState>,
    open: Rc<dyn Fn(String)>,
    more: Rc<dyn Fn()>,
    retry: Rc<dyn Fn()>,
) -> impl IntoElement {
    let count = move || state.with(|s| s.entries.len());
    let rows_account = account.clone();
    let list = virtual_list(count, move |at: Position| {
        let open = open.clone();
        let account = rows_account.clone();
        let item = computed(move || state.with(|s| s.entries.get(at.index()).cloned()));
        dynamic(move || {
            let open = open.clone();
            let account = account.clone();
            item.get().map(|entry| untracked(|| thread_row(&account, entry, open)))
        })
    })
    .keys(move || state.with(|s| s.entries.iter().map(|e| e.root.event_id.clone()).collect::<Vec<_>>()))
    .estimated_item_size(Points(88.0))
    .on_load_more(move || more())
    .load_more_threshold(1.0)
    .footer(when(
        move || state.with(|s| s.loading && !s.entries.is_empty()),
        || view().py_3().items_center().child(spinner(IconSize::Inline)),
    ))
    .flex_1()
    .label("Threads");
    let m = untracked(motion_tokens);
    let fade = motion().entering(enter_motion(MotionDuration::Base, m.distance(0), false));
    view().flex_1().test_id("threads").child(dynamic(move || {
        let (empty, failure, loaded) = state.with(|s| (s.entries.is_empty(), s.failure.clone(), s.loaded));
        if !empty {
            return list.clone().into_element();
        }
        let retry = retry.clone();
        untracked(|| match failure {
            Some(why) => view()
                .flex_1()
                .bind_motion(&fade)
                .child(empty_state(
                    Icon::WarningCircle,
                    cased("Couldn\u{2019}t Load Threads"),
                    Some(why.into()),
                    Some(
                        button()
                            .label("Try Again")
                            .variant(ButtonVariant::Secondary)
                            .on_press(move || retry())
                            .into_element(),
                    ),
                ))
                .into_element(),
            None if !loaded => {
                view().flex_1().items_center().justify_center().child(spinner(IconSize::Bar)).into_element()
            }
            None => view()
                .flex_1()
                .bind_motion(&fade)
                .child(empty_state(Icon::Thread, cased("No Threads"), None, None))
                .into_element(),
        })
    }))
}

fn thread_row(account: &xenia_core::AccountId, entry: ThreadEntry, open: Rc<dyn Fn(String)>) -> AnyElement {
    let root = entry.root.clone();
    let who = you_or(&root.sender_name, root.is_own);
    let preview = copy::body_preview(&root.body, Some(&root.sender_name));
    let latest = entry.latest.as_ref().map(|l| {
        format!(
            "{}: {}",
            if l.is_own { "You".to_owned() } else { first_name(&l.sender_name).to_owned() },
            copy::body_preview(&l.body, Some(&l.sender_name))
        )
    });
    let unread = entry.unread != UnreadKind::None;
    let label = format!("{who}, {preview}, {}", replies(entry.reply_count));
    let face = avatar(root.sender_name.clone())
        .size(AvatarSize::Points(32.0))
        .color(person_index(&root.sender_id))
        .source(AvatarSource::new(account, root.sender_avatar_url.as_deref()));
    let id = root.event_id.clone();
    press_row(
        label,
        move || open(id.clone()),
        view().flex_row().items_start().gap_3().py_2().flex_1().child(face).child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap_1()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            text(who)
                                .typeset_weight(TextRole::Subhead, FontWeight::SEMIBOLD)
                                .number_of_lines(1)
                                .flex_1(),
                        )
                        .child(
                            text(time(entry.activity_ms))
                                .typeset(TextRole::Caption)
                                .tabular_nums()
                                .text_color(tone(Role::MutedForeground)),
                        ),
                )
                .child(text(preview).typeset(TextRole::Subhead).number_of_lines(3))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(unread.then(|| {
                            view().w(px(8.0)).h(px(8.0)).rounded_full().bg(tone(
                                if entry.unread == UnreadKind::Mention { Role::Warning } else { Role::Unread },
                            ))
                        }))
                        .child(
                            text(replies(entry.reply_count))
                                .typeset_weight(TextRole::Footnote, FontWeight::SEMIBOLD)
                                .text_color(tone(Role::AccentText)),
                        )
                        .child(latest.map(|l| {
                            text(format!("\u{b7} {l}"))
                                .typeset(TextRole::Footnote)
                                .text_color(tone(Role::MutedForeground))
                                .number_of_lines(1)
                                .flex_1()
                        })),
                ),
        ),
    )
    .into_element()
}

// MARK: Mentions

/// What the mentions list shows.
#[derive(Debug, Clone, PartialEq)]
pub enum MentionsState {
    Loading,
    /// Still loading after a moment: worth a spinner.
    Slow,
    Loaded(Vec<MentionHit>),
    Failed(String),
}

fn load_mentions(store: AppStore, conversation: ConversationRef, state: Signal<MentionsState>) {
    state.set(MentionsState::Loading);
    let reply = store.mentions(conversation, 100);
    let slow = spawn(async move {
        timer(std::time::Duration::from_millis(400)).await;
        if untracked(|| state.get()) == MentionsState::Loading {
            state.set(MentionsState::Slow);
        }
    });
    spawn(async move {
        let answer = reply.await;
        slow.cancel();
        state.set(match answer {
            Ok(hits) => MentionsState::Loaded(hits),
            Err(e) => MentionsState::Failed(account_copy::error(&e)),
        });
    });
}

/// Messages here that mention me, newest first; `open` goes to one.
pub fn mentions_list(
    account: xenia_core::AccountId,
    state: Signal<MentionsState>,
    open: Rc<dyn Fn(MentionHit)>,
    reload: Rc<dyn Fn()>,
) -> impl IntoElement {
    let m = untracked(motion_tokens);
    view().flex_1().test_id("mentions").child(dynamic(move || {
        let now = state.get();
        let open = open.clone();
        let reload = reload.clone();
        let account = account.clone();
        let fade = motion().entering(enter_motion(MotionDuration::Base, m.distance(0), false));
        untracked(move || match now {
            MentionsState::Loading => view().flex_1().into_element(),
            MentionsState::Slow => {
                view().flex_1().items_center().justify_center().child(spinner(IconSize::Bar)).into_element()
            }
            MentionsState::Failed(why) => view()
                .flex_1()
                .bind_motion(&fade)
                .child(empty_state(
                    Icon::WarningCircle,
                    cased("Couldn\u{2019}t Load Mentions"),
                    Some(why.into()),
                    Some(
                        button()
                            .label("Try Again")
                            .variant(ButtonVariant::Secondary)
                            .on_press(move || reload())
                            .into_element(),
                    ),
                ))
                .into_element(),
            MentionsState::Loaded(hits) if hits.is_empty() => view()
                .flex_1()
                .bind_motion(&fade)
                .child(empty_state(Icon::At, cased("No Mentions"), None, None))
                .into_element(),
            MentionsState::Loaded(hits) => {
                scroll()
                    .flex_1()
                    .bind_motion(&fade)
                    .child(view().role(AccessibilityRole::List).children(
                        hits.into_iter().map(|hit| mention_row(&account, hit, open.clone())).collect::<Vec<_>>(),
                    ))
                    .into_element()
            }
        })
    }))
}

fn mention_row(account: &xenia_core::AccountId, hit: MentionHit, open: Rc<dyn Fn(MentionHit)>) -> AnyElement {
    let face = avatar(hit.sender_name.clone())
        .size(AvatarSize::Points(32.0))
        .color(person_index(&hit.sender_id))
        .source(AvatarSource::new(account, hit.sender_avatar_url.as_deref()));
    let marked = hit.preview.iter().any(|m| !m.text.is_empty());
    let words = if marked {
        let mut runs: Vec<AnyElement> = Vec::new();
        if matches!(hit.body, xenia_core::Body::Emote { .. }) {
            runs.push(text(format!("{} ", hit.sender_name)).into_element());
        }
        for mark in &hit.preview {
            runs.push(if mark.is_match {
                text(mark.text.clone())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tone(Role::AccentText))
                    .into_element()
            } else {
                text(mark.text.clone()).into_element()
            });
        }
        text("").typeset(TextRole::Subhead).number_of_lines(2).children(runs).into_element()
    } else {
        text(copy::body_preview(&hit.body, Some(&hit.sender_name)))
            .typeset(TextRole::Subhead)
            .number_of_lines(2)
            .into_element()
    };
    let plain: String = if marked {
        hit.preview.iter().map(|m| m.text.as_str()).collect()
    } else {
        copy::body_preview(&hit.body, Some(&hit.sender_name))
    };
    let label = format!("{}, {plain}", hit.sender_name);
    let in_thread = hit.thread_root_id.is_some();
    let name = hit.sender_name.clone();
    let when_ms = hit.timestamp_ms;
    press_row(
        label,
        move || open(hit.clone()),
        view().flex_row().items_start().gap_3().py_2().flex_1().child(face).child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap_1()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            text(name)
                                .typeset_weight(TextRole::Subhead, FontWeight::SEMIBOLD)
                                .number_of_lines(1)
                                .flex_1(),
                        )
                        .child(
                            text(time(when_ms))
                                .typeset(TextRole::Caption)
                                .tabular_nums()
                                .text_color(tone(Role::MutedForeground)),
                        ),
                )
                .child(words)
                .child(in_thread.then(|| {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .text_color(tone(Role::MutedForeground))
                        .child(icon(Icon::Thread, IconSize::Inline))
                        .child(text(cased("In a Thread")).typeset(TextRole::Footnote))
                })),
        ),
    )
    .into_element()
}

// MARK: The lock and new devices

fn encryption_sheet(ctx: &Ctx, hooks: Hooks) -> impl IntoElement {
    let conversation = ctx.conversation.clone();
    let open = hooks.encryption;
    sheet(open, "Encryption", move || {
        if !untracked(|| open.get()) {
            return view().into_element();
        }
        security::encryption_view(conversation.clone(), Some(Rc::new(move || open.set(false))))
    })
}

fn new_devices_sheet(ctx: &Ctx, hooks: Hooks) -> impl IntoElement {
    let conversation = ctx.conversation.clone();
    let id = hooks.id;
    let open = signal(false);
    let decided = stored(false);
    effect(move || {
        if hooks.held.get() > 0 && HELD.with_borrow(|all| all.iter().any(|(i, _)| *i == id)) {
            untracked(|| {
                decided.replace(false);
                open.set(true);
            });
        }
    });
    let store_ctx = ctx.clone();
    // Closed: decided, the held send goes; otherwise what was being sent comes back.
    effect(move || {
        if open.get() {
            return;
        }
        let Some(held) = take_held(id) else { return };
        if !decided.replace(false) {
            (held.give_back)();
            return;
        }
        let ctx = store_ctx.clone();
        store_ctx.spawn(async move {
            match (held.send)().await {
                Ok(()) => {}
                Err(ActionError::Core(XeniaError::UndecidedDevices { identities })) => {
                    hold_send(&ctx, HeldSend { identities, ..held });
                }
                Err(error) => {
                    (held.give_back)();
                    show_toast("Message not sent.", Some(Icon::WarningCircle), None);
                    ctx.store.present(error);
                }
            }
        });
    });
    let title = move || -> SharedString {
        let _ = hooks.held.get();
        HELD.with_borrow(|all| all.iter().find(|(i, _)| *i == id).map(|(_, h)| h.identities.len()))
            .map(security::new_devices_title)
            .unwrap_or_default()
            .into()
    };
    let _ = title;
    sheet(open, "New Devices", move || {
        let _ = hooks.held.get();
        let Some(identities) =
            HELD.with_borrow(|all| all.iter().find(|(i, _)| *i == id).map(|(_, h)| h.identities.clone()))
        else {
            return view().into_element();
        };
        let count = identities.len();
        view()
            .gap_3()
            .child(
                text(security::new_devices_title(count))
                    .typeset(TextRole::Title)
                    .text_center()
                    .role(AccessibilityRole::Header),
            )
            .child(security::new_devices_view(
                conversation.clone(),
                identities,
                Rc::new(move || {
                    decided.replace(true);
                    open.set(false);
                }),
            ))
            .child(view().px_4().child(
                button().label("Cancel").variant(ButtonVariant::Plain).on_press(move || open.set(false)).w_full(),
            ))
            .into_element()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_counts_read_naturally() {
        assert_eq!(replies(1), "1 Reply");
        assert_eq!(replies(4), "4 Replies");
    }

    #[test]
    fn a_feed_that_failed_says_so_and_stops_loading() {
        let state = ThreadsState::from_feed(None, Some(ActionError::Core(XeniaError::Unsupported)));
        assert!(state.failure.is_some());
        assert!(state.loaded);
        assert!(!ThreadsState::from_feed(None, None).loaded);
    }
}
