//! A conversation's details: its face with quick actions (Search, Threads, Mentions, Mute, Pin),
//! its topic and name, how it notifies, who is in it and adding more, its encryption and the
//! person's verification, the account it sends from, blocking, and leaving. An inspector beside
//! the timeline on wide desktop windows, a sheet elsewhere; phones push [`conversation_details`]
//! as a page. Only what the account's network and my power in the room allow is offered.

use std::rc::Rc;
use std::time::Duration;

use nsh_core::prelude::*;
use xenia_core::{
    AccountCapabilities, AccountId, ConversationRef, ConversationSummary, EncryptionState, Member, NotificationMode,
    PersonTrust, RoomPowers,
};

use super::{Ctx, panels};
use crate::engine::{AppStore, AvatarSource, Latest, app_store, spawn_in};
use crate::screens::accounts::copy as account_copy;
use crate::screens::compose::model::{self as compose, Recipient};
use crate::screens::security::{self, Ask, ask_dialog};
use crate::theme::{
    Ease, MotionDuration, Moves, RadiusRole, Role, TextRole, Typeset, cased, cased_with, corner, enter_motion, metrics,
    motion_tokens, person_index, platform, tone,
};
use crate::ui::{
    AvatarKind, AvatarSize, ButtonVariant, Footer, Icon, IconSize, ListRow, MenuEntry, Size, avatar, bare_input,
    button, confirm, divider, focus_ring, group, header_row, icon, icon_points, list_row, menu, row, select, sheet,
    show_toast, spinner, status_line, token,
};

/// Members shown before Show All.
const MEMBERS_SHOWN: usize = 8;
/// Typing settles this long before the directory is asked.
const SETTLE: Duration = Duration::from_millis(250);
/// How many people Add People suggests.
const SUGGESTIONS: usize = 30;

/// The details of `conversation`, as a page of its own (phones). Its quick actions open over
/// the conversation beneath it.
pub fn conversation_details(conversation: ConversationRef) -> impl IntoElement {
    details_view(app_store(), conversation, None, Go::Registry { back: None })
}

/// [`conversation_details`] for a host that pops the page first: `back` runs before Search,
/// Threads or Mentions opens over the conversation.
pub fn conversation_details_then(conversation: ConversationRef, back: Rc<dyn Fn()>) -> impl IntoElement {
    details_view(app_store(), conversation, None, Go::Registry { back: Some(back) })
}

/// The page in the inspector, which it fills, or in a sheet, which sizes to its content: there
/// it takes most of the window's height and scrolls.
pub fn details_page(ctx: &Ctx, inspector: bool) -> impl IntoElement {
    let content =
        details_view(ctx.store, ctx.conversation.clone(), ctx.preview_name.clone(), Go::Screen(Box::new(ctx.clone())));
    if inspector {
        content.into_element()
    } else {
        view().h(px((untracked(window).height.0 * 0.7).max(320.0))).child(content).into_element()
    }
}

/// Where the quick actions go: the screen the details belong to, or the open one found by its
/// reference.
#[derive(Clone)]
enum Go {
    Screen(Box<Ctx>),
    Registry { back: Option<Rc<dyn Fn()>> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quick {
    Search,
    Threads,
    Mentions,
}

impl Go {
    fn has_search(&self) -> bool {
        match self {
            Go::Screen(ctx) => ctx.find.is_some(),
            Go::Registry { .. } => true,
        }
    }

    fn run(&self, conversation: &ConversationRef, quick: Quick) {
        match self {
            Go::Screen(ctx) => match quick {
                Quick::Search => {
                    if let Some(find) = ctx.find {
                        ctx.details.set(false);
                        find.open_and_focus();
                    }
                }
                Quick::Threads => panels::show_threads(ctx),
                Quick::Mentions => panels::show_mentions(ctx),
            },
            Go::Registry { back } => {
                if let Some(back) = back {
                    back();
                }
                match quick {
                    Quick::Search => panels::show_find_for(conversation),
                    Quick::Threads => panels::show_threads_for(conversation),
                    Quick::Mentions => panels::show_mentions_for(conversation),
                };
            }
        }
    }
}

/// What a details page shows in place of the main list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inner {
    Main,
    Encryption,
}

fn mode_value(mode: NotificationMode) -> SharedString {
    match mode {
        NotificationMode::AllMessages => "all",
        NotificationMode::MentionsOnly => "mentions",
        NotificationMode::Mute => "mute",
    }
    .into()
}

/// What the notification choice means here, as the SwiftUI app says it.
pub fn notification_footer(summary: &ConversationSummary, mode: NotificationMode) -> &'static str {
    match mode {
        NotificationMode::AllMessages => "You\u{2019}re notified of every new message.",
        NotificationMode::MentionsOnly if summary.has_own_notification_mode => {
            "You\u{2019}re notified only when someone mentions you."
        }
        NotificationMode::MentionsOnly if summary.is_public => {
            "Public rooms notify you only when someone mentions you. Choose All Messages to hear about everything here."
        }
        NotificationMode::MentionsOnly => {
            "Rooms notify you only when someone mentions you, as set in Settings. Choose All Messages to hear about everything here."
        }
        NotificationMode::Mute => "You won\u{2019}t be notified, even when someone mentions you.",
    }
}

/// "3 members · Public", or the other person's address in a DM.
pub fn subtitle(summary: &ConversationSummary) -> String {
    room_subtitle(summary.is_dm, summary.dm_user_id.as_deref(), summary.member_count, summary.is_public)
}

fn room_subtitle(is_dm: bool, dm_user: Option<&str>, count: u64, public: bool) -> String {
    if is_dm {
        return dm_user.unwrap_or_default().to_owned();
    }
    let mut parts = vec![if count == 1 { "1 member".to_owned() } else { format!("{count} members") }];
    if public {
        parts.push("Public".to_owned());
    }
    parts.join(" \u{b7} ")
}

/// The first word of someone's name, for "Block Maya…".
pub fn first_name(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name)
}

/// What I may change here: the network's capabilities, then my power in the room once it is
/// known (until then the server has the last word). The room's own rules decide renaming and
/// the topic where the network has them; elsewhere being an admin does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Allowed {
    pub rename: bool,
    pub topic: bool,
    pub invite: bool,
    pub block: bool,
}

/// The facts about a conversation that decide what may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RoomFacts {
    pub is_dm: bool,
    pub is_invite: bool,
    pub renames_only_for_me: bool,
    pub has_dm_user: bool,
}

impl RoomFacts {
    pub fn of(summary: &ConversationSummary) -> Self {
        Self {
            is_dm: summary.is_dm,
            is_invite: summary.is_invite,
            renames_only_for_me: summary.renames_only_for_me,
            has_dm_user: summary.dm_user_id.is_some(),
        }
    }
}

impl Allowed {
    pub fn new(
        caps: &AccountCapabilities,
        room: RoomFacts,
        me_admin: Option<bool>,
        powers: Option<RoomPowers>,
    ) -> Self {
        let settings = caps.group_settings && !room.is_invite;
        let can_moderate = me_admin != Some(false);
        let may = |power: fn(&RoomPowers) -> bool| powers.as_ref().map_or(can_moderate, power);
        Self {
            rename: settings && (room.renames_only_for_me || (!room.is_dm && may(|p| p.rename))),
            topic: settings && !room.is_dm && may(|p| p.topic),
            invite: caps.invites && !room.is_dm && !room.is_invite,
            block: caps.blocking && room.is_dm && room.has_dm_user,
        }
    }
}

/// The leading column every row shares, as wide as a member's face, so titles line up.
const SLOT: f32 = 32.0;

fn slot(glyph: Icon) -> View {
    view().w(px(SLOT)).items_center().child(icon(glyph, IconSize::Inline))
}

/// Rows in a card, with a footer that may change.
fn card(header: Option<SharedString>, footer: Option<Footer>, rows: Vec<ListRow>) -> AnyElement {
    group(header, footer, rows.into_iter().map(|r| r.surface(Role::Card).into_element()).collect()).into_element()
}

fn details_view(store: AppStore, conversation: ConversationRef, preview: Option<String>, go: Go) -> impl IntoElement {
    let inner = signal(Inner::Main);
    let main = main_page(store, conversation.clone(), preview, go, inner);
    let encryption_ref = conversation.clone();
    // Encryption slides over the main page, which stays, so its scroll and loaded members
    // survive the visit.
    view().flex_1().relative().bg(tone(Role::GroupedBackground)).test_id("details").child(main).child(when(
        move || inner.get() == Inner::Encryption,
        move || {
            let slide = motion().entering(enter_motion(MotionDuration::Base, 24.0, false));
            view()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .bg(tone(Role::GroupedBackground))
                .bind_motion(&slide)
                .child(
                    view().flex_row().px_2().py_1().child(
                        button()
                            .label("Details")
                            .icon(Icon::ChevronLeft)
                            .variant(ButtonVariant::Plain)
                            .control_size(Size::Small)
                            .on_press(move || inner.set(Inner::Main)),
                    ),
                )
                .child(security::encryption_view(encryption_ref.clone(), None))
        },
    ))
}

fn main_page(
    store: AppStore,
    conversation: ConversationRef,
    preview: Option<String>,
    go: Go,
    inner: Signal<Inner>,
) -> AnyElement {
    let summary = {
        let c = conversation.clone();
        computed(move || store.conversation(&c))
    };
    let account = conversation.account_id.clone();
    let caps = computed({
        let account = account.clone();
        move || store.account(&account).map(|a| a.capabilities)
    });
    let name = {
        let preview = preview.clone();
        move || summary.with(|s| s.as_ref().map(|s| s.name.clone())).or_else(|| preview.clone()).unwrap_or_default()
    };

    // Work a dialog or row starts runs under the page, so dismissing it can't leave it waiting.
    let owner = Owner::current();
    // People here, mine first among them for my power.
    let members = signal(None::<Result<Vec<Member>, ()>>);
    let powers = signal(None::<RoomPowers>);
    let latest = Latest::new();
    let load_members = Rc::new({
        let c = conversation.clone();
        move || {
            let c = c.clone();
            let answer = store.call(move |m| async move {
                let mine = m.my_powers(c.clone()).await;
                Ok((m.members(c).await, mine))
            });
            latest.apply(answer, move |answer| {
                let (list, mine) = answer.map_or((None, None), |(list, mine)| (Some(list), mine));
                members.set(Some(list.and_then(Result::ok).ok_or(())));
                powers.set(mine);
            });
        }
    });
    load_members();
    let me_admin = computed(move || {
        members.with(|m| {
            m.as_ref().and_then(|r| r.as_ref().ok()).and_then(|l| l.iter().find(|m| m.is_you)).map(|m| m.is_admin)
        })
    });
    let allowed = computed(move || match (caps.get(), summary.get()) {
        (Some(caps), Some(s)) => Allowed::new(&caps, RoomFacts::of(&s), me_admin.get(), powers.get()),
        _ => Allowed::default(),
    });

    // Blocking, as this device last heard, and the person's verification.
    let blocked = signal(None::<bool>);
    let trust = signal(None::<PersonTrust>);
    {
        let dm_user = untracked(|| summary.get()).filter(|s| s.is_dm).and_then(|s| s.dm_user_id);
        if let Some(user) = dm_user {
            let (b, t) = (store.is_blocked(account.clone(), user.clone()), store.person_trust(account.clone(), user));
            spawn(async move {
                if let Ok(is) = b.await {
                    blocked.set(Some(is));
                }
                if let Ok(is) = t.await {
                    trust.set(Some(is));
                }
            });
        }
    }

    let head = head(store, &conversation, summary, name.clone(), go.clone(), caps);
    let topic = dynamic(move || {
        let topic = summary.with(|s| s.as_ref().filter(|s| !s.is_dm).and_then(|s| s.topic.clone()));
        untracked(|| {
            topic.filter(|t| !t.trim().is_empty()).map(|t| group(Some(cased("Topic").into()), None, vec![topic_row(t)]))
        })
    });

    // Rename and topic, in one dialog each.
    let ask = signal(None::<Ask>);
    let asking_topic = signal(false);
    let working = signal(false);
    let failed = signal(None::<SharedString>);
    let submit: Rc<dyn Fn(String)> = {
        let conversation = conversation.clone();
        Rc::new(move |typed: String| {
            let typed = typed.trim().to_owned();
            let topic = untracked(|| asking_topic.get());
            let current = untracked(|| summary.get());
            let unchanged = current
                .as_ref()
                .is_some_and(|s| if topic { s.topic.as_deref().unwrap_or("") == typed } else { s.name == typed });
            if unchanged {
                ask.set(None);
                return;
            }
            working.set(true);
            failed.set(None);
            let reply = if topic {
                store.set_conversation_topic(conversation.clone(), typed)
            } else {
                store.rename_conversation(conversation.clone(), typed)
            };
            spawn_in(owner, async move {
                let answer = reply.await;
                working.set(false);
                match answer {
                    Ok(()) => ask.set(None),
                    Err(e) => failed.set(Some(account_copy::error(&e).into())),
                }
            });
        })
    };
    let names = dynamic(move || {
        let a = allowed.get();
        let only_me = summary.with(|s| s.as_ref().is_some_and(|s| s.renames_only_for_me));
        untracked(|| {
            let mut rows = Vec::new();
            if a.rename {
                rows.push(row("Rename\u{2026}").leading(slot(Icon::Edit)).on_press(move || {
                    asking_topic.set(false);
                    failed.set(None);
                    let current = untracked(|| summary.get()).map(|s| s.name).unwrap_or_default();
                    ask.set(Some(Ask::new("Rename Conversation", "Name", "Rename").initial(current)));
                }));
            }
            if a.topic {
                rows.push(row("Edit Topic\u{2026}").leading(slot(Icon::FileText)).on_press(move || {
                    asking_topic.set(true);
                    failed.set(None);
                    let current = untracked(|| summary.get()).and_then(|s| s.topic).unwrap_or_default();
                    ask.set(Some(Ask::new("Edit Topic", "Topic", "Save").initial(current)));
                }));
            }
            (!rows.is_empty()).then(|| {
                let footer: Option<Footer> =
                    only_me.then(|| -> Footer { Rc::new(|| "Only you see this name.".into()) });
                card(None, footer, rows)
            })
        })
    });

    let notify = notifications(store, &conversation, summary, caps);
    let people = people(store, &conversation, summary, members, allowed, load_members.clone());
    let security = security_section(store, &conversation, summary, trust, inner);
    let leave = leave_section(store, &conversation, summary, allowed, blocked);

    let page = scroll().flex_1().child(
        view()
            .gap_6()
            .pb_6()
            .child(head)
            .child(topic)
            .child(names)
            .child(notify)
            .child(people)
            .child(security)
            .child(leave),
    );
    view().flex_1().child(page).child(ask_dialog(ask, working, failed, submit)).into_element()
}

/// The topic in two lines; a press shows all of it.
fn topic_row(topic: String) -> AnyElement {
    let open = signal(false);
    let long = topic.chars().count() > 90 || topic.lines().count() > 2;
    let body = text(topic)
        .typeset(TextRole::Body)
        .selectable(true)
        .number_of_lines(move || if open.get() { 0_u32 } else { 2_u32 });
    let more = when(
        move || long && !open.get(),
        move || {
            button()
                .label("More")
                .variant(ButtonVariant::Plain)
                .control_size(Size::Small)
                .on_press(move || open.set(true))
        },
    );
    view()
        .px(px(untracked(metrics).margin))
        .py_3()
        .gap_1()
        .items_start()
        .bg(tone(Role::Card))
        .child(body)
        .child(more)
        .into_element()
}

/// How notifications are chosen: the iOS menu picker (the value in secondary text with an
/// up-down chevron), the dialect's select elsewhere.
fn mode_picker(
    shown: impl Fn() -> Option<NotificationMode> + Clone + 'static,
    choose: Rc<dyn Fn(NotificationMode)>,
) -> AnyElement {
    let modes = [
        (NotificationMode::AllMessages, "All Messages"),
        (NotificationMode::MentionsOnly, "Mentions Only"),
        (NotificationMode::Mute, "Mute"),
    ];
    if untracked(platform) == crate::theme::Platform::Ios {
        let words = shown.clone();
        let trigger = nsh_base::button()
            .accessibility_label("Notifications")
            .flex_row()
            .items_center()
            .gap_1()
            .min_h(px(44.0))
            .text_color(tone(Role::MutedForeground))
            .active(|s| s.opacity(0.5))
            .focus_visible(focus_ring)
            .child(
                text(move || -> SharedString {
                    let now = words();
                    modes.iter().find(|(m, _)| Some(*m) == now).map(|(_, w)| *w).unwrap_or_default().into()
                })
                .typeset(TextRole::Body),
            )
            .child(view().items_center().child(icon_points(Icon::ChevronUp, 8.0, true)).child(icon_points(
                Icon::ChevronDown,
                8.0,
                true,
            )));
        let entries = modes
            .iter()
            .map(|(mode, word)| {
                let (mode, shown, choose) = (*mode, shown.clone(), choose.clone());
                MenuEntry::Check {
                    label: (*word).into(),
                    checked: Rc::new(move || shown() == Some(mode)),
                    toggle: Rc::new(move || choose(mode)),
                }
            })
            .collect();
        return menu(trigger, entries).into_element();
    }
    select(
        cased("Notifications"),
        modes.iter().map(|(m, w)| (mode_value(*m), SharedString::from(cased(w)))).collect(),
        move || shown().map(mode_value),
        move |value| {
            let mode = match value.as_deref() {
                Some("mentions") => NotificationMode::MentionsOnly,
                Some("mute") => NotificationMode::Mute,
                _ => NotificationMode::AllMessages,
            };
            choose(mode);
        },
    )
    .into_element()
}

// MARK: The head

fn head(
    store: AppStore,
    conversation: &ConversationRef,
    summary: Memo<Option<ConversationSummary>>,
    name: impl Fn() -> String + Clone + 'static,
    go: Go,
    caps: Memo<Option<AccountCapabilities>>,
) -> AnyElement {
    let face = {
        let name = name.clone();
        move || {
            let shown = summary.get();
            let source = shown.as_ref().and_then(AvatarSource::of_conversation);
            let room = shown.filter(|s| !s.is_dm && !s.is_direct).map(|s| person_index(&s.avatar_seed));
            let face = avatar(name()).size(AvatarSize::Points(72.0)).source(source);
            untracked(|| match room {
                Some(index) => face.kind(AvatarKind::Room).color(index),
                None => face,
            })
        }
    };
    let quick = {
        let conversation = conversation.clone();
        dynamic(move || {
            let caps = caps.get().unwrap_or_default();
            let go = go.clone();
            let conversation = conversation.clone();
            untracked(move || {
                let mut tiles: Vec<AnyElement> = Vec::new();
                let tile = |glyph: Icon, label: &'static str, which: Quick| {
                    let (go, conversation) = (go.clone(), conversation.clone());
                    quick_action(move || glyph, move || label.into(), move || go.run(&conversation, which))
                };
                if go.has_search() {
                    tiles.push(tile(Icon::Search, "Search", Quick::Search));
                }
                if caps.threads {
                    tiles.push(tile(Icon::Thread, "Threads", Quick::Threads));
                }
                if caps.mentions_list {
                    tiles.push(tile(Icon::At, "Mentions", Quick::Mentions));
                }
                if caps.notification_modes {
                    let reference = conversation.clone();
                    let muted = move || summary.with(|s| s.as_ref().is_some_and(|s| store.shown(s).is_muted));
                    tiles.push(quick_action(
                        move || if muted() { Icon::Bell } else { Icon::Mute },
                        move || if muted() { "Unmute".into() } else { "Mute".into() },
                        move || {
                            let mode =
                                if untracked(muted) { NotificationMode::AllMessages } else { NotificationMode::Mute };
                            store.set_notification_mode(reference.clone(), mode);
                        },
                    ));
                }
                if caps.pins {
                    let reference = conversation.clone();
                    let pinned = move || summary.with(|s| s.as_ref().is_some_and(|s| store.shown(s).is_pinned));
                    tiles.push(quick_action(
                        move || if pinned() { Icon::Unpin } else { Icon::Pin },
                        move || if pinned() { "Unpin".into() } else { "Pin".into() },
                        move || store.set_pinned(reference.clone(), !untracked(pinned)),
                    ));
                }
                view().flex_row().gap(px(6.0)).w_full().max_w(px(420.0)).children(tiles).into_element()
            })
        })
    };
    view()
        .items_center()
        .gap_2()
        .px(px(untracked(metrics).margin))
        .pt_6()
        .child(dynamic(face))
        .child(
            text(move || SharedString::from(name()))
                .typeset(TextRole::Title)
                .text_center()
                .role(AccessibilityRole::Header),
        )
        .child(
            text(move || SharedString::from(summary.with(|s| s.as_ref().map(subtitle).unwrap_or_default())))
                .typeset(TextRole::Subhead)
                .text_color(tone(Role::MutedForeground))
                .text_center()
                .selectable(true),
        )
        .child(view().w_full().items_center().pt_2().child(quick))
        .into_element()
}

/// One of the head's actions: a glyph over a short word, in a tile.
fn quick_action(
    glyph: impl Fn() -> Icon + 'static,
    label: impl Fn() -> SharedString + Clone + 'static,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let m = untracked(motion_tokens);
    let mobile = untracked(platform).is_mobile();
    let name = label.clone();
    nsh_base::button()
        .accessibility_label(move || Some(name()))
        .on_press(move || {
            if mobile {
                haptic(Haptic::Selection);
            }
            on_press();
        })
        .flex_1()
        .min_w(px(0.0))
        .h(px(if mobile { 60.0 } else { 52.0 }))
        .items_center()
        .justify_center()
        .gap_1()
        .rounded(corner(RadiusRole::Card))
        .bg(tone(Role::Card))
        .text_color(tone(Role::AccentText))
        .moves_colors(MotionDuration::Instant, Ease::Move)
        .when(!mobile, |b| b.hover(|s| s.bg(tone(Role::Hover))))
        .active(move |s| s.bg(tone(Role::Pressed)).scale(m.press_scale(false)))
        .focus_visible(focus_ring)
        .child(dynamic(move || icon(glyph(), IconSize::Inline)))
        .child(text(label).typeset(TextRole::Caption).text_color(tone(Role::Foreground)).number_of_lines(1))
        .into_element()
}

// MARK: Notifications

fn notifications(
    store: AppStore,
    conversation: &ConversationRef,
    summary: Memo<Option<ConversationSummary>>,
    caps: Memo<Option<AccountCapabilities>>,
) -> impl IntoElement {
    let reference = conversation.clone();
    when(
        move || caps.with(|c| c.as_ref().is_some_and(|c| c.notification_modes)),
        move || {
            // The choice shows at once; the store's own word can't tell Mentions Only from All
            // Messages until the core confirms it.
            let chosen = signal(None::<NotificationMode>);
            let effective = computed(move || summary.with(|s| s.as_ref().map(|s| store.notification_mode(s))));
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
            let shown = move || chosen.get().or_else(|| effective.get());
            let reference = reference.clone();
            let glyph = move || if shown() == Some(NotificationMode::Mute) { Icon::Mute } else { Icon::Bell };
            let footer: Footer = Rc::new(move || {
                match (summary.get(), shown()) {
                    (Some(s), Some(mode)) => notification_footer(&s, mode),
                    _ => "",
                }
                .into()
            });
            let choose: Rc<dyn Fn(NotificationMode)> = Rc::new(move |mode| {
                store.set_notification_mode(reference.clone(), mode);
                chosen.set(Some(mode));
            });
            // iOS keeps its menu picker in the row; elsewhere the select spans the card under a
            // header, so a narrow inspector never cuts the title short.
            if untracked(platform) == crate::theme::Platform::Ios {
                card(
                    None,
                    Some(footer),
                    vec![
                        row("Notifications")
                            .leading(
                                view()
                                    .w(px(SLOT))
                                    .items_center()
                                    .child(dynamic(move || icon(glyph(), IconSize::Inline))),
                            )
                            .trailing(mode_picker(shown, choose)),
                    ],
                )
            } else {
                group(
                    Some("Notifications".into()),
                    Some(footer),
                    vec![view().p_2().bg(tone(Role::Card)).child(mode_picker(shown, choose)).into_element()],
                )
                .into_element()
            }
        },
    )
}

// MARK: People

fn member_row(account: &AccountId, member: &Member) -> ListRow {
    let name = if member.is_you { format!("{} (You)", member.name) } else { member.name.clone() };
    let id = member.user_id.clone();
    let mut r = row(name).subtitle(move || id.clone().into()).leading(
        avatar(member.name.clone())
            .size(AvatarSize::Points(32.0))
            .color(person_index(&member.user_id))
            .source(AvatarSource::new(account, member.avatar_url.as_deref())),
    );
    if member.is_invited {
        r = r.detail("Invited");
    } else if member.is_admin {
        r = r.detail("Admin");
    }
    r
}

fn people(
    store: AppStore,
    conversation: &ConversationRef,
    summary: Memo<Option<ConversationSummary>>,
    members: Signal<Option<Result<Vec<Member>, ()>>>,
    allowed: Memo<Allowed>,
    reload: Rc<dyn Fn()>,
) -> impl IntoElement {
    let all = signal(false);
    let adding = signal(false);
    let account = conversation.account_id.clone();
    let retry = reload.clone();
    let list = dynamic(move || {
        let is_dm = summary.with(|s| s.as_ref().is_none_or(|s| s.is_dm));
        if is_dm {
            return None;
        }
        let count = summary.with(|s| s.as_ref().map_or(0, |s| s.member_count));
        let invite = allowed.get().invite;
        let showing_all = all.get();
        let loaded = members.get();
        let account = account.clone();
        let retry = retry.clone();
        Some(untracked(move || {
            let mut rows: Vec<ListRow> = Vec::new();
            if invite {
                rows.push(
                    row("Add People\u{2026}")
                        .leading(slot(Icon::PersonAdd))
                        .on_press(move || adding.set(true))
                        .test_id("add-people"),
                );
            }
            match &loaded {
                Some(Ok(list)) => {
                    let shown = if showing_all { list.len() } else { list.len().min(MEMBERS_SHOWN) };
                    rows.extend(list.iter().take(shown).map(|m| member_row(&account, m)));
                    if list.len() > shown {
                        rows.push(
                            row(cased(&format!("Show All {} Members", list.len())))
                                .leading(slot(Icon::People))
                                .on_press(move || all.set(true)),
                        );
                    }
                }
                Some(Err(())) => {
                    let reload = retry.clone();
                    rows.push(
                        row("Couldn\u{2019}t Load Members")
                            .leading(slot(Icon::Retry))
                            .detail("Try Again")
                            .on_press(move || reload()),
                    );
                }
                None => rows
                    .push(row("Loading").leading(view().w(px(SLOT)).items_center().child(spinner(IconSize::Inline)))),
            }
            let _ = count;
            card(Some("Members".into()), None, rows)
        }))
    });
    let invite_ref = conversation.clone();
    let open = signal(false);
    effect(move || open.set(adding.get()));
    effect(move || {
        if !open.get() {
            untracked(|| adding.set(false));
        }
    });
    view().child(list).child(sheet(open, "Add People", move || {
        let reload = reload.clone();
        let existing: Vec<String> = untracked(|| {
            members.with(|m| {
                m.as_ref().and_then(|r| r.as_ref().ok()).map(|l| l.iter().map(|m| m.user_id.clone()).collect())
            })
        })
        .unwrap_or_default();
        add_people_view(
            store,
            invite_ref.clone(),
            existing,
            Rc::new(move |added: bool| {
                open.set(false);
                if added {
                    reload();
                }
            }),
        )
        .into_element()
    }))
}

/// Who Add People suggests: people already chatted with, then the directory's, then an
/// address typed in full; none already here or chosen.
pub fn add_suggestions(
    query: &str,
    known: &[Recipient],
    directory: &[Recipient],
    chosen: &[Recipient],
    existing: &[String],
    typed: Option<Recipient>,
) -> Vec<Recipient> {
    let mut out: Vec<Recipient> = Vec::new();
    if let Some(typed) = typed
        && !existing.contains(&typed.address)
        && !chosen.iter().any(|c| c.same(&typed))
    {
        out.push(typed);
    }
    let from = known.first().or(directory.first()).map(|r| r.account.clone());
    for person in compose::rank(query, known, directory, chosen, from.as_ref(), SUGGESTIONS) {
        if !existing.contains(&person.address) && !out.iter().any(|o| o.same(&person)) {
            out.push(person);
        }
    }
    out.truncate(SUGGESTIONS);
    out
}

/// Add People: a To line of people to invite, suggestions under it, and Add.
pub fn add_people_view(
    store: AppStore,
    conversation: ConversationRef,
    existing: Vec<String>,
    done: Rc<dyn Fn(bool)>,
) -> impl IntoElement {
    let account_id = conversation.account_id.clone();
    let network = untracked(|| store.account(&account_id)).map(|a| a.network).unwrap_or(xenia_core::Network::Matrix);
    let known: Vec<Recipient> = {
        let accounts: Vec<_> = untracked(|| store.accounts()).iter().filter(|a| a.id == account_id).cloned().collect();
        compose::known_people(&untracked(|| store.directory()).newest_first(), &accounts)
    };
    let query = signal(String::new());
    let chosen = signal(Vec::<Recipient>::new());
    let picked = signal(None::<String>);
    let directory = signal(Vec::<Recipient>::new());
    let searching = signal(false);
    let working = signal(false);
    let failed = signal(None::<SharedString>);
    let field = element_ref();

    // The directory, once typing settles; an older answer never lands over a newer one.
    let latest = Latest::new();
    {
        let account = account_id.clone();
        effect(move || {
            let term = query.get().trim().to_owned();
            let account = account.clone();
            untracked(move || {
                latest.cancel();
                if term.chars().count() < compose::SEARCH_MIN_CHARS {
                    searching.set(false);
                    directory.set(Vec::new());
                    return;
                }
                searching.set(true);
                let ticket = latest.begin();
                spawn(async move {
                    timer(SETTLE).await;
                    if !latest.is_current(ticket) {
                        return;
                    }
                    let asked = account.clone();
                    let reply =
                        store.call_for(account.clone(), move |m| async move { m.search_people(asked, term).await });
                    let answer = reply.await;
                    if latest.is_current(ticket) {
                        searching.set(false);
                        let found = answer.unwrap_or_default();
                        directory.set(found.iter().map(|p| Recipient::of_person(p, &account)).collect());
                    }
                });
            });
        });
    }
    let suggestions = {
        let existing = existing.clone();
        let account = account_id.clone();
        computed(move || {
            let q = query.get();
            let typed = compose::address(q.trim(), network).map(|a| Recipient::new(account.clone(), a, None, None));
            chosen.with(|c| directory.with(|d| add_suggestions(&q, &known, d, c, &existing, typed)))
        })
    };
    let add = move |person: Recipient| {
        chosen.update(|c| {
            if !c.iter().any(|o| o.same(&person)) {
                c.push(person);
            }
        });
        query.set(String::new());
        picked.set(None);
        if untracked(platform).is_mobile() {
            haptic(Haptic::Selection);
        }
        field.focus();
    };
    let invite = {
        let conversation = conversation.clone();
        let done = done.clone();
        Rc::new(move || {
            let people: Vec<String> = untracked(|| chosen.with(|c| c.iter().map(|r| r.address.clone()).collect()));
            if people.is_empty() || untracked(|| working.get()) {
                return;
            }
            working.set(true);
            failed.set(None);
            let reply = store.invite(conversation.clone(), people);
            let done = done.clone();
            spawn(async move {
                let answer = reply.await;
                working.set(false);
                match answer {
                    Ok(()) => {
                        if untracked(platform).is_mobile() {
                            haptic(Haptic::Notification(HapticNotification::Success));
                        }
                        done(true);
                    }
                    Err(e) => failed.set(Some(account_copy::error(&e).into())),
                }
            });
        })
    };

    let tokens = each(
        move || chosen.get(),
        Recipient::key,
        move |person, _| {
            let person = person.get_untracked();
            let key = person.key();
            let selected_key = key.clone();
            let selected = computed(move || picked.with(|p| p.as_deref() == Some(selected_key.as_str())));
            let name: SharedString = person.name.clone().into();
            token(
                move || name.clone(),
                move || selected.get(),
                move || {
                    picked.set(Some(key.clone()));
                    field.focus();
                },
                move || {
                    chosen.update(|c| c.retain(|o| !o.same(&person)));
                    picked.set(None);
                    field.focus();
                },
            )
        },
    );
    let first = move || untracked(|| suggestions.with(|s| s.first().cloned()));
    let input = bare_input("To", "")
        .placeholder(move || {
            if chosen.with(Vec::is_empty) {
                crate::screens::compose::copy::address_prompt(network).to_owned()
            } else {
                String::new()
            }
        })
        .value(move || query.get())
        .on_change(move |text: &str| {
            picked.set(None);
            query.set(text.to_owned());
        })
        .on_submit(move |_: &str| {
            if let Some(person) = first() {
                add(person);
            }
        })
        .on_key_press(move |key: &str| {
            if key == "Backspace" && untracked(|| query.with(String::is_empty)) {
                let last = untracked(|| chosen.with(|c| c.last().cloned()));
                if let Some(last) = last {
                    if untracked(|| picked.get()) == Some(last.key()) {
                        chosen.update(|c| {
                            c.pop();
                        });
                        picked.set(None);
                    } else {
                        picked.set(Some(last.key()));
                    }
                }
            }
        })
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .auto_focus(true)
        .flex_1()
        .min_w(px(120.0))
        .element_ref(&field);
    let to_line = header_row(
        crate::screens::compose::copy::TO,
        view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .child(tokens)
            .child(input)
            .child(when(move || searching.get(), || spinner(IconSize::Inline))),
    );
    let list_account = account_id.clone();
    let list = scroll().flex_1().child(dynamic(move || {
        let people = suggestions.get();
        let account = list_account.clone();
        untracked(move || {
            let several = false;
            let _ = (several, &account);
            view()
                .children(people.into_iter().map(|person| {
                    let face = avatar(person.name.clone())
                        .size(AvatarSize::Points(if untracked(platform).is_mobile() { 36.0 } else { 28.0 }))
                        .source(AvatarSource::new(&person.account, person.avatar_url.as_deref()));
                    let title = person.name.clone();
                    let address = person.address.clone();
                    let named = person.name != person.address;
                    let mut r = list_row(move || SharedString::from(title.clone()))
                        .leading(face)
                        .on_press(move || add(person.clone()));
                    if named {
                        r = r.subtitle(move || SharedString::from(address.clone()));
                    }
                    r.into_element()
                }))
                .into_element()
        })
    }));
    let submit = invite.clone();
    let cancel = done.clone();
    view()
        .h(px((untracked(window).height.0 * 0.7).clamp(320.0, 560.0)))
        .w_full()
        .test_id("add-people-sheet")
        .child(to_line)
        .child(divider(0.0))
        .child(list)
        .child(when(
            move || failed.with(Option::is_some),
            move || {
                view().px(px(untracked(metrics).margin)).py_2().child(status_line(
                    Icon::WarningCircle,
                    Role::Destructive,
                    move || failed.get().unwrap_or_default(),
                ))
            },
        ))
        .child(
            view()
                .flex_row()
                .justify_end()
                .gap_2()
                .px(px(untracked(metrics).margin))
                .py_3()
                .child(
                    button()
                        .label("Cancel")
                        .variant(ButtonVariant::Secondary)
                        .disabled(move || working.get())
                        .on_press(move || cancel(false)),
                )
                .child(
                    button()
                        .label("Add")
                        .variant(ButtonVariant::Primary)
                        .disabled(move || chosen.with(Vec::is_empty))
                        .loading(working)
                        .on_press(move || submit()),
                ),
        )
}

// MARK: Encryption, address and account

fn security_section(
    store: AppStore,
    conversation: &ConversationRef,
    summary: Memo<Option<ConversationSummary>>,
    trust: Signal<Option<PersonTrust>>,
    inner: Signal<Inner>,
) -> impl IntoElement {
    let account = conversation.account_id.clone();
    let verifying = signal(false);
    let owner = Owner::current();
    let rows = dynamic({
        let account = account.clone();
        move || {
            let s = summary.get()?;
            let trust = trust.get();
            let several = store.has_several_accounts();
            let info = store.account(&account);
            let account = account.clone();
            Some(untracked(move || {
                let mut rows: Vec<AnyElement> = Vec::new();
                let encrypted = matches!(s.encryption, EncryptionState::Encrypted { .. });
                let label = match &s.encryption {
                    EncryptionState::Encrypted { protocol } => security::protocol_name(*protocol).to_owned(),
                    EncryptionState::NotEncrypted => "Off".to_owned(),
                    EncryptionState::Unavailable => "Unavailable".to_owned(),
                    EncryptionState::Unknown => String::new(),
                };
                rows.push(
                    list_row(move || cased(if encrypted { "End-to-End Encrypted" } else { "Not Encrypted" }).into())
                        .leading(
                            view()
                                .w(px(SLOT))
                                .items_center()
                                .text_color(tone(if encrypted { Role::Success } else { Role::Warning }))
                                .child(icon(if encrypted { Icon::Lock } else { Icon::LockOpen }, IconSize::Inline)),
                        )
                        .detail(label)
                        .chevron()
                        .on_press(move || inner.set(Inner::Encryption))
                        .surface(Role::Card)
                        .test_id("details-encryption")
                        .into_element(),
                );
                if encrypted
                    && s.is_dm
                    && s.dm_user_id.is_some()
                    && let Some(trust) = trust.filter(|t| *t != PersonTrust::Unknown)
                {
                    let first = first_name(&s.name).to_owned();
                    let (title, glyph, tint, press) = match trust {
                        PersonTrust::Verified => {
                            (format!("You\u{2019}ve verified {first}"), Icon::Verified, Role::Success, false)
                        }
                        PersonTrust::ChangedSinceVerified => (
                            cased_with("{}\u{2019}s keys changed. Verify Again\u{2026}", &first),
                            Icon::ShieldWarning,
                            Role::Warning,
                            true,
                        ),
                        _ => (cased_with("Verify {}\u{2026}", &first), Icon::Shield, Role::AccentText, true),
                    };
                    let mut r = row(title)
                        .leading(
                            view()
                                .w(px(SLOT))
                                .items_center()
                                .text_color(tone(tint))
                                .child(icon(glyph, IconSize::Inline)),
                        )
                        .surface(Role::Card);
                    if press {
                        r = r.on_press(move || verifying.set(true));
                    }
                    rows.push(r.into_element());
                }
                if let Some(alias) = s.alias.clone() {
                    rows.push(
                        row("Address")
                            .leading(slot(Icon::Link))
                            .trailing(
                                text(alias)
                                    .typeset(TextRole::Body)
                                    .text_color(tone(Role::MutedForeground))
                                    .selectable(true),
                            )
                            .surface(Role::Card)
                            .into_element(),
                    );
                }
                if several && let Some(info) = info {
                    rows.push(security::sent_from(&info));
                }
                let _ = account;
                group(None, None, rows).into_element()
            }))
        }
    });
    let open = signal(false);
    effect(move || open.set(verifying.get()));
    effect(move || {
        if !open.get() {
            untracked(|| verifying.set(false));
        }
    });
    view().child(rows).child(sheet(open, "Verify", move || {
        let Some(s) = untracked(|| summary.get()) else { return view().into_element() };
        let Some(user) = s.dm_user_id.clone() else { return view().into_element() };
        security::person_verification_view(
            store,
            account.clone(),
            user.clone(),
            first_name(&s.name).to_owned(),
            Rc::new(move || {
                open.set(false);
                let reply = store.person_trust(account_of(&s), user.clone());
                spawn_in(owner, async move {
                    if let Ok(now) = reply.await {
                        trust.set(Some(now));
                    }
                });
            }),
        )
        .into_element()
    }))
}

fn account_of(summary: &ConversationSummary) -> AccountId {
    summary.account_id.clone()
}

// MARK: Block and leave

fn leave_section(
    store: AppStore,
    conversation: &ConversationRef,
    summary: Memo<Option<ConversationSummary>>,
    allowed: Memo<Allowed>,
    blocked: Signal<Option<bool>>,
) -> impl IntoElement {
    let reference = conversation.clone();
    // Rows come and go with every change to the conversation; what they start must not.
    let owner = Owner::current();
    dynamic(move || {
        let s = summary.get()?;
        let can_block = allowed.get().block;
        let is_blocked = blocked.get();
        let reference = reference.clone();
        Some(untracked(move || {
            let mut rows: Vec<ListRow> = Vec::new();
            let first = first_name(&s.name).to_owned();
            if can_block && let (Some(user), Some(is_blocked)) = (s.dm_user_id.clone(), is_blocked) {
                let account = s.account_id.clone();
                if is_blocked {
                    rows.push(
                        row(cased_with("Unblock {}", &first))
                            .leading(slot(Icon::Blocked))
                            .on_press(move || set_blocked(store, account.clone(), user.clone(), false, blocked, owner)),
                    );
                } else {
                    let full = s.name.clone();
                    rows.push(
                        row(cased_with("Block {}\u{2026}", &first))
                            .leading(slot(Icon::Blocked))
                            .destructive()
                            .on_press(move || {
                                let (account, user, full) = (account.clone(), user.clone(), full.clone());
                                spawn_in(owner, async move {
                                    let message = "They won\u{2019}t be able to message you or invite you, and they aren\u{2019}t told. You can unblock them in Settings.";
                                    if confirm(format!("Block {full}?"), message, "Block").await {
                                        set_blocked(store, account, user, true, blocked, owner);
                                    }
                                });
                            }),
                    );
                }
            }
            let dm = s.is_dm;
            let name = s.name.clone();
            let leaving = reference.clone();
            rows.push(
                row(if dm { "Delete Chat" } else { "Leave Room" })
                    .leading(slot(Icon::SignOut))
                    .destructive()
                    .on_press(move || {
                        let (reference, name) = (leaving.clone(), name.clone());
                        spawn_in(owner, async move {
                            let (title, message, action) = if dm {
                                (
                                    format!("Delete Chat with {name}?"),
                                    format!("You\u{2019}ll leave the chat and it disappears from your list. {name} keeps the messages sent so far."),
                                    "Delete Chat",
                                )
                            } else {
                                (
                                    format!("Leave \u{201c}{name}\u{201d}?"),
                                    format!("You won\u{2019}t get new messages from \u{201c}{name}\u{201d}. To come back, you\u{2019}ll need to be invited again unless it\u{2019}s public."),
                                    "Leave",
                                )
                            };
                            if confirm(title, message, action).await {
                                store.leave(reference);
                            }
                        });
                    }),
            );
            card(None, None, rows)
        }))
    })
}

fn set_blocked(
    store: AppStore,
    account: AccountId,
    user: String,
    block: bool,
    blocked: Signal<Option<bool>>,
    owner: Owner,
) {
    let before = untracked(|| blocked.get());
    blocked.set(Some(block));
    let reply = store.set_blocked(account, user, block);
    spawn_in(owner, async move {
        if let Err(e) = reply.await {
            blocked.set(before);
            show_toast(account_copy::error(&e), Some(Icon::WarningCircle), None);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use xenia_core::Network;

    fn room(is_dm: bool) -> RoomFacts {
        RoomFacts { is_dm, has_dm_user: is_dm, ..Default::default() }
    }

    fn caps() -> AccountCapabilities {
        AccountCapabilities { group_settings: true, invites: true, blocking: true, ..Default::default() }
    }

    #[test]
    fn power_in_the_room_decides_renaming() {
        assert!(Allowed::new(&caps(), room(false), None, None).rename);
        assert!(Allowed::new(&caps(), room(false), Some(true), None).topic);
        let me = Allowed::new(&caps(), room(false), Some(false), None);
        assert!(!me.rename && !me.topic);
        assert!(me.invite, "inviting needs no power by default");
        assert!(!me.block);
        let invited = RoomFacts { is_invite: true, ..room(false) };
        assert_eq!(Allowed::new(&caps(), invited, Some(true), None), Allowed::default());
    }

    #[test]
    fn the_rooms_rules_outrank_being_an_admin() {
        let topic_only = Some(RoomPowers { rename: false, topic: true });
        let a = Allowed::new(&caps(), room(false), Some(false), topic_only);
        assert!(!a.rename && a.topic);
        let none = Allowed::new(&caps(), room(false), Some(true), Some(RoomPowers::default()));
        assert!(!none.rename && !none.topic);
    }

    #[test]
    fn a_dm_blocks_and_renames_only_for_me() {
        let a = Allowed::new(&caps(), room(true), Some(false), None);
        assert!(a.block && !a.invite && !a.rename && !a.topic);
        let only_me = RoomFacts { renames_only_for_me: true, ..room(true) };
        assert!(Allowed::new(&caps(), only_me, Some(false), None).rename);
        assert!(!Allowed::new(&AccountCapabilities::default(), room(true), None, None).block);
    }

    #[test]
    fn subtitles() {
        assert_eq!(room_subtitle(false, None, 3, true), "3 members \u{b7} Public");
        assert_eq!(room_subtitle(false, None, 1, false), "1 member");
        assert_eq!(room_subtitle(true, Some("@maya:example.org"), 2, false), "@maya:example.org");
        assert_eq!(first_name("Maya Lin"), "Maya");
    }

    #[test]
    fn suggestions_skip_people_already_here() {
        let account = {
            use serde::{Deserialize, de::IntoDeserializer, de::value::Error};
            let raw: serde::de::value::StringDeserializer<Error> =
                "6f9619ff-8b86-d011-b42d-00c04fc964f1".to_owned().into_deserializer();
            AccountId::deserialize(raw).unwrap_or_else(|_| unreachable!("a string is an account id"))
        };
        let person = |id: &str, name: &str| Recipient::new(account.clone(), id.to_owned(), Some(name), None);
        let known = vec![person("@maya:x", "Maya"), person("@sam:x", "Sam")];
        let existing = vec!["@sam:x".to_owned()];
        let found = add_suggestions("", &known, &[], &[], &existing, None);
        assert_eq!(found.iter().map(|r| r.address.as_str()).collect::<Vec<_>>(), vec!["@maya:x"]);
        let typed = compose::address("@lee:x", Network::Matrix).map(|a| Recipient::new(account.clone(), a, None, None));
        let found = add_suggestions("@lee:x", &known, &[], &[person("@maya:x", "Maya")], &existing, typed);
        assert_eq!(found.first().map(|r| r.address.as_str()), Some("@lee:x"));
        assert!(!found.iter().any(|r| r.address == "@maya:x"), "chosen people aren't suggested again");
    }
}
