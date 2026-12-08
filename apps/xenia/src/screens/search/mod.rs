//! Search everything, in each platform's place for it: the Mac's toolbar field and Windows'
//! title bar box with suggestions under them, GNOME's search bar filtering the list in place with
//! messages below, a pushed page on phones. Words find conversations by name, people in
//! directories, public rooms and messages, with the matches marked. The command palette
//! (`mod+k`) runs commands and searches nothing else.

pub mod conversation;
mod model;
pub mod syntax;

use std::collections::HashMap;
use std::rc::Rc;

use nsh_core::keymap::Keystroke;
use nsh_core::prelude::*;
use xenia_core::{ConversationRef, ConversationSummary, MessageHit};

pub use model::{FoundPerson, FoundRoom, SearchModel, matching};

use crate::engine::{AppStore, AvatarSource, app_store};
use crate::screens::lists::{self, copy};
use crate::shell::{Nav, nav};
use crate::theme::{DateStyle, Role, TextRole, Typeset, dates, person_index, platform, tone};
use crate::ui::{
    AvatarKind, AvatarSize, CommandEntry, CommandItem, Icon, IconSize, SearchKeys, Suggest, SuggestItem, SuggestLook,
    SuggestSection, avatar, command_palette, empty_state, icon, marked_text, press_row, search_field_with, spinner,
    suggest_field,
};

/// A command search can run, found by its name or a word for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteAction {
    NewMessage,
    NewGroup,
    BrowseRooms,
    Settings,
    MarkAllRead,
}

impl PaletteAction {
    const ALL: [PaletteAction; 5] = [
        PaletteAction::NewMessage,
        PaletteAction::NewGroup,
        PaletteAction::BrowseRooms,
        PaletteAction::Settings,
        PaletteAction::MarkAllRead,
    ];

    /// The commands this setup can run: Browse Rooms needs a server with a directory.
    fn available(store: AppStore) -> impl Iterator<Item = PaletteAction> {
        let browse = !crate::screens::rooms::directory_accounts(store).is_empty();
        Self::ALL.into_iter().filter(move |a| *a != PaletteAction::BrowseRooms || browse)
    }

    pub fn title(self) -> &'static str {
        match self {
            PaletteAction::NewMessage => "New Message",
            PaletteAction::NewGroup => "New Group",
            PaletteAction::BrowseRooms => "Browse Rooms",
            PaletteAction::Settings => "Settings",
            PaletteAction::MarkAllRead => "Mark All as Read",
        }
    }

    fn icon(self) -> Icon {
        match self {
            PaletteAction::NewMessage => Icon::Compose,
            PaletteAction::NewGroup => Icon::People,
            PaletteAction::BrowseRooms => Icon::Globe,
            PaletteAction::Settings => Icon::Settings,
            PaletteAction::MarkAllRead => Icon::CheckCircle,
        }
    }

    fn shortcut(self) -> &'static str {
        match self {
            PaletteAction::NewMessage => "mod+n",
            PaletteAction::NewGroup => "shift+mod+n",
            PaletteAction::BrowseRooms => "shift+mod+b",
            PaletteAction::Settings => "mod+,",
            PaletteAction::MarkAllRead => "shift+mod+k",
        }
    }

    fn keywords(self) -> &'static [&'static str] {
        match self {
            PaletteAction::NewMessage => &["compose", "write", "chat", "start", "dm"],
            PaletteAction::NewGroup => &["compose", "create", "room", "start"],
            PaletteAction::BrowseRooms => &["join", "directory", "public", "explore", "find"],
            PaletteAction::Settings => &["preferences", "account", "options"],
            PaletteAction::MarkAllRead => &["unread", "clear"],
        }
    }

    /// Every word typed starts a word of the title or a keyword, in any order.
    pub fn matches(self, query: &str) -> bool {
        let own: Vec<String> = std::iter::once(self.title())
            .chain(self.keywords().iter().copied())
            .flat_map(|w| w.split_whitespace())
            .map(str::to_lowercase)
            .collect();
        query.to_lowercase().split_whitespace().all(|typed| own.iter().any(|w| w.starts_with(typed)))
    }
}

/// One result: what choosing it opens or does.
#[derive(Debug, Clone, PartialEq)]
pub enum Hit {
    Conversation(ConversationSummary),
    Person(FoundPerson),
    Message(MessageHit),
    PublicRoom(FoundRoom),
    Action(PaletteAction),
}

impl Hit {
    fn id(&self) -> String {
        match self {
            Hit::Conversation(c) => format!("room:{}|{}", c.account_id, c.id),
            Hit::Person(p) => format!("person:{}|{}", p.account, p.person.user_id),
            Hit::Message(m) => format!("message:{}|{}", m.account_id, m.event_id),
            Hit::PublicRoom(r) => format!("public:{}|{}", r.account, r.room.id),
            Hit::Action(a) => format!("action:{}", a.title()),
        }
    }

    fn label(&self) -> String {
        match self {
            Hit::Conversation(c) => c.name.clone(),
            Hit::Person(p) => p.person.name(),
            Hit::Message(m) => m.text.clone(),
            Hit::PublicRoom(r) => r.room.name.clone(),
            Hit::Action(a) => a.title().into(),
        }
    }
}

/// The sections search shows now, in order, each with its results.
pub fn sections(store: AppStore, search: SearchModel) -> Vec<(&'static str, Vec<Hit>)> {
    let term = search.trimmed();
    let mut out: Vec<(&'static str, Vec<Hit>)> = Vec::new();
    let mut add = |title: &'static str, hits: Vec<Hit>| {
        if !hits.is_empty() {
            out.push((title, hits));
        }
    };
    if term.is_empty() {
        let list = store.list(&crate::engine::ListSource::Together).list;
        let pins: Vec<Hit> =
            list.pins.iter().filter(|c| !c.is_invite).take(5).cloned().map(Hit::Conversation).collect();
        let recent: Vec<Hit> =
            list.rows.iter().filter(|c| !c.is_invite).take(6).cloned().map(Hit::Conversation).collect();
        add("Pinned", pins);
        add("Recent", recent);
        return out;
    }
    let conversations = search.conversations.get();
    add("Top Hit", conversations.iter().take(1).cloned().map(Hit::Conversation).collect());
    add("Conversations", conversations.iter().skip(1).take(7).cloned().map(Hit::Conversation).collect());
    add("People", search.people.get().into_iter().take(6).map(Hit::Person).collect());
    add("Public Rooms", search.rooms.get().into_iter().take(5).map(Hit::PublicRoom).collect());
    add("Messages", search.messages.get().into_iter().map(Hit::Message).collect());
    out
}

/// Does what choosing `hit` means; `compact` pushes conversations on phones.
pub fn choose(store: AppStore, nav: Nav, hit: &Hit, compact: bool) {
    match hit {
        Hit::Conversation(c) => nav.open(lists::actions::reference(c), compact),
        Hit::Message(m) => nav.open_message(
            ConversationRef { account_id: m.account_id.clone(), id: m.room_id.clone() },
            Some(m.event_id.clone()),
            compact,
        ),
        Hit::Person(p) => {
            let (account, user) = (p.account.clone(), p.person.user_id.clone());
            let reply =
                store.call_for(account.clone(), move |m| async move { m.start_direct_chat(account, user).await });
            nav.spawn(async move {
                match reply.await {
                    Ok(conversation) => nav.open(conversation, compact),
                    Err(error) => store.present(error),
                }
            });
        }
        Hit::PublicRoom(r) => {
            if r.room.is_joined {
                nav.open(ConversationRef { account_id: r.account.clone(), id: r.room.id.clone() }, compact);
            } else {
                let address = r.room.alias.clone().unwrap_or_else(|| r.room.id.clone());
                crate::screens::rooms::join(store, r.account.clone(), address, || {});
            }
        }
        Hit::Action(PaletteAction::NewMessage) => nav.new_message(),
        Hit::Action(PaletteAction::NewGroup) => nav.new_group(),
        Hit::Action(PaletteAction::BrowseRooms) => nav.browse_rooms(),
        Hit::Action(PaletteAction::Settings) => nav.settings.set(true),
        Hit::Action(PaletteAction::MarkAllRead) => {
            let page = nav.page.get_untracked();
            lists::mark_all_read(store, &page);
        }
    }
}

/// A result's row: what it is, and the words that matched.
fn hit_row(store: AppStore, hit: &Hit) -> AnyElement {
    let p = untracked(platform);
    let (lead, title, detail): (AnyElement, AnyElement, Option<AnyElement>) = match hit {
        Hit::Conversation(c) => {
            let room = !c.is_dm && !c.is_direct;
            let mut face = avatar(c.name.clone())
                .size(AvatarSize::Points(28.0))
                .kind(if room { AvatarKind::Room } else { AvatarKind::Person })
                .source(AvatarSource::of_conversation(c));
            if room {
                face = face.color(person_index(&c.avatar_seed));
            }
            let (preview, _) = copy::row_preview(c);
            (
                face.into_element(),
                text(c.name.clone()).typeset(TextRole::Body).number_of_lines(1).into_element(),
                Some(
                    text(preview)
                        .typeset(TextRole::Footnote)
                        .text_color(tone(Role::MutedForeground))
                        .number_of_lines(1)
                        .into_element(),
                ),
            )
        }
        Hit::Person(f) => (
            avatar(f.person.name())
                .size(AvatarSize::Points(28.0))
                .source(AvatarSource::of_person(&f.account, &f.person))
                .into_element(),
            text(f.person.name()).typeset(TextRole::Body).number_of_lines(1).into_element(),
            Some(
                text(f.person.user_id.clone())
                    .typeset(TextRole::Footnote)
                    .text_color(tone(Role::MutedForeground))
                    .number_of_lines(1)
                    .into_element(),
            ),
        ),
        Hit::Message(m) => {
            let room = store.conversation(&ConversationRef { account_id: m.account_id.clone(), id: m.room_id.clone() });
            let who = if m.is_own { "You".to_owned() } else { sender_name(store, m) };
            let direct = room.as_ref().is_some_and(|r| r.is_dm || r.is_direct);
            let place = room.map(|r| r.name).unwrap_or_default();
            // In a chat with one person the place already says who.
            let mut runs = if direct { Vec::new() } else { vec![(format!("{who}: "), false)] };
            runs.extend(m.snippet.iter().map(|mark| (mark.text.clone(), mark.is_match)));
            let time = dates::list_time(m.timestamp_ms, untracked(DateStyle::current));
            (
                avatar(m.sender_name.clone())
                    .size(AvatarSize::Points(28.0))
                    .source(AvatarSource::new(&m.account_id, m.sender_avatar_url.as_deref()))
                    .into_element(),
                marked_text(runs, TextRole::Body, 2).into_element(),
                Some(
                    text(if place.is_empty() { time } else { format!("{place}, {time}") })
                        .typeset(TextRole::Footnote)
                        .text_color(tone(Role::MutedForeground))
                        .number_of_lines(1)
                        .into_element(),
                ),
            )
        }
        Hit::PublicRoom(r) => {
            let members = if r.room.member_count == 1 {
                "1 member".to_owned()
            } else {
                format!("{} members", r.room.member_count)
            };
            let detail = match r.room.topic.as_deref().filter(|t| !t.trim().is_empty()) {
                Some(topic) => format!("{members}, {topic}"),
                None => members,
            };
            (
                avatar(r.room.name.clone())
                    .size(AvatarSize::Points(28.0))
                    .kind(AvatarKind::Room)
                    .color(person_index(&r.room.id))
                    .source(AvatarSource::new(&r.account, r.room.avatar_url.as_deref()))
                    .into_element(),
                text(r.room.name.clone()).typeset(TextRole::Body).number_of_lines(1).into_element(),
                Some(
                    text(detail)
                        .typeset(TextRole::Footnote)
                        .text_color(tone(Role::MutedForeground))
                        .number_of_lines(1)
                        .into_element(),
                ),
            )
        }
        Hit::Action(a) => (
            view()
                .size(px(28.0))
                .items_center()
                .justify_center()
                .child(icon(a.icon(), IconSize::Inline))
                .into_element(),
            text(a.title()).typeset(TextRole::Body).into_element(),
            None,
        ),
    };
    let shortcut = match hit {
        Hit::Action(a) if !p.is_mobile() => Keystroke::parse(a.shortcut(), os()).ok().map(|keys| {
            text(keystroke_label(keys))
                .typeset(TextRole::Footnote)
                .text_color(tone(Role::MutedForeground))
                .into_element()
        }),
        _ => None,
    };
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .flex_1()
        .min_w(px(0.0))
        .child(lead)
        .child(view().flex_1().min_w(px(0.0)).gap(px(1.0)).child(title).child(detail))
        .child(shortcut)
        .into_element()
}

/// Who sent `m`, by the name they go by: the core's name, else the chat's name when it is a chat
/// with them, else the address.
fn sender_name(store: AppStore, m: &MessageHit) -> String {
    let local = m.sender_id.trim_start_matches('@').split(':').next().unwrap_or_default();
    if !m.sender_name.trim().is_empty() && m.sender_name != local && m.sender_name != m.sender_id {
        return m.sender_name.clone();
    }
    let room = store.conversation(&ConversationRef { account_id: m.account_id.clone(), id: m.room_id.clone() });
    match room {
        Some(r) if r.dm_user_id.as_deref() == Some(m.sender_id.as_str()) => r.name,
        _ if m.sender_name.trim().is_empty() => m.sender_id.clone(),
        _ => m.sender_name.clone(),
    }
}

/// The status under the results: searching, nothing found, or the message search failing.
fn status(search: SearchModel) -> impl IntoElement {
    dynamic(move || {
        let progress = search.shows_progress.get();
        let failed = search.messages_failed.get();
        let empty = search.is_empty_result();
        untracked(move || {
            if empty {
                return Some(empty_state(Icon::Search, "No Results", None, None).into_element());
            }
            if progress {
                return Some(
                    view()
                        .flex_row()
                        .gap_2()
                        .p_3()
                        .items_center()
                        .text_color(tone(Role::MutedForeground))
                        .child(spinner(IconSize::Inline))
                        .child(text("Searching messages").typeset(TextRole::Footnote))
                        .into_element(),
                );
            }
            failed.then(|| {
                text("Messages couldn\u{2019}t be searched. Check your connection.")
                    .typeset(TextRole::Footnote)
                    .text_color(tone(Role::MutedForeground))
                    .p_3()
                    .into_element()
            })
        })
    })
}

/// The command palette (`mod+k`): the app's commands, found by name or a word for them, with
/// their shortcuts. It runs commands; searching is the platform's search field.
pub fn command_palette_panel(on_close: impl Fn() + Clone + 'static) -> impl IntoElement {
    let store = app_store();
    let nav = nav();
    let query = signal(String::new());
    let found = computed(move || {
        let q = query.get();
        PaletteAction::available(store).filter(|a| q.trim().is_empty() || a.matches(&q)).collect::<Vec<_>>()
    });
    let find = move |id: &str| found.with_untracked(|f| f.iter().find(|a| Hit::Action(**a).id() == id).copied());
    let items = move || found.with(|f| f.iter().map(|a| CommandItem::new(Hit::Action(*a).id(), a.title())).collect());
    let render = move |entry: &CommandEntry| {
        let action = find(entry.id.as_str());
        view().flex_1().min_w(px(0.0)).child(action.map(|a| hit_row(store, &Hit::Action(a)))).into_element()
    };
    let close = on_close.clone();
    view()
        .w_full()
        .gap_1()
        .test_id("command-palette")
        .child(
            command_palette(
                "Commands",
                items,
                move || SharedString::from(query.get()),
                move |q| query.set(q.to_string()),
                render,
            )
            .on_select(move |id: &SharedString| {
                if let Some(action) = find(id.as_str()) {
                    close();
                    choose(store, nav, &Hit::Action(action), false);
                }
            })
            .on_cancel(on_close),
        )
        .child(when(move || found.with(Vec::is_empty), || empty_state(Icon::Search, "No Commands", None, None)))
}

/// The search field in the window's chrome (the Mac's toolbar, Windows' title bar, a tablet's list
/// column), with suggestions under it: conversations, people, public rooms and messages. Search
/// (`alt+mod+f`, or `mod+f` with no conversation open) gives it the keyboard. Nothing outside the
/// shell.
pub fn chrome_search(look: SuggestLook) -> Option<AnyElement> {
    let nav = use_context::<Nav>()?;
    let store = app_store();
    let search = SearchModel::new(store);
    let found = computed(move || sections(store, search));
    let by_id = computed(move || {
        found.with(|s| {
            s.iter().flat_map(|(_, hits)| hits.iter().map(|h| (h.id(), h.clone()))).collect::<HashMap<_, _>>()
        })
    });
    let field = element_ref();
    let asked = nav.find.get_untracked();
    effect(move || {
        if nav.find.get() != asked {
            field.focus();
        }
    });
    let suggest = Suggest {
        query: Rc::new(move || search.query.get()),
        on_query: Rc::new(move |q| search.set_query(q)),
        sections: Rc::new(move || {
            found.with(|s| {
                s.iter()
                    .map(|(title, hits)| SuggestSection {
                        title: (*title).into(),
                        items: hits
                            .iter()
                            .take(SUGGESTED)
                            .map(|h| SuggestItem { id: h.id().into(), label: h.label().into() })
                            .collect(),
                    })
                    .collect()
            })
        }),
        render: Rc::new(move |id: &str| {
            let hit = by_id.with_untracked(|m| m.get(id).cloned());
            hit.map(|h| hit_row(store, &h)).unwrap_or_else(|| view().into_element())
        }),
        on_choose: Rc::new(move |id: &str| {
            if let Some(hit) = by_id.with_untracked(|m| m.get(id).cloned()) {
                choose(store, nav, &hit, false);
            }
        }),
        status: Some(Rc::new(move || status(search).into_element())),
        field,
    };
    Some(
        view()
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .when(look == SuggestLook::Field, |v| v.flex_1().flex_row())
            .test_id("search-everything")
            .child(suggest_field(look, suggest))
            .into_element(),
    )
}

/// Suggestions a section shows under the chrome's field.
const SUGGESTED: usize = 8;

/// GNOME's search bar finds messages too: their section under the conversations the bar filters
/// in place, following `words`.
pub fn message_results(words: impl Fn() -> String + 'static) -> impl IntoElement {
    let store = app_store();
    let nav = nav();
    let search = SearchModel::new(store);
    effect(move || {
        let typed = words();
        untracked(|| search.set_query(typed));
    });
    let margin = untracked(crate::theme::metrics).margin;
    view().test_id("message-results").child(dynamic(move || {
        let hits = search.messages.get();
        let typed = !search.trimmed().is_empty();
        untracked(move || {
            typed.then(|| {
                view()
                    .pt_3()
                    .child((!hits.is_empty()).then(|| {
                        text("Messages")
                            .typeset_weight(TextRole::Subhead, FontWeight::SEMIBOLD)
                            .text_color(tone(Role::MutedForeground))
                            .px(px(margin))
                            .pb_1()
                            .role(AccessibilityRole::Header)
                    }))
                    .children(hits.into_iter().map(|m| {
                        let hit = Hit::Message(m);
                        let chosen = hit.clone();
                        press_row(
                            hit.label(),
                            move || choose(store, nav, &chosen, crate::shell::is_compact()),
                            view().flex_1().min_w(px(0.0)).py(px(6.0)).child(hit_row(store, &hit)),
                        )
                    }))
                    .child(dynamic(move || {
                        let progress = search.shows_progress.get();
                        let failed = search.messages_failed.get();
                        untracked(move || message_status(progress, failed))
                    }))
            })
        })
    }))
}

fn message_status(progress: bool, failed: bool) -> Option<AnyElement> {
    if progress {
        return Some(
            view()
                .flex_row()
                .gap_2()
                .p_3()
                .items_center()
                .text_color(tone(Role::MutedForeground))
                .child(spinner(IconSize::Inline))
                .child(text("Searching messages").typeset(TextRole::Footnote))
                .into_element(),
        );
    }
    failed.then(|| {
        text("Messages couldn\u{2019}t be searched. Check your connection.")
            .typeset(TextRole::Footnote)
            .text_color(tone(Role::MutedForeground))
            .p_3()
            .into_element()
    })
}

/// The phone search page: its field (for the page's header, with the keyboard on arrival) and its
/// sections of results, sharing one search. No commands on phones: they search.
pub fn search_parts() -> (AnyElement, AnyElement) {
    let store = app_store();
    let nav = nav();
    let search = SearchModel::new(store);
    let found = computed(move || sections(store, search));
    let margin = untracked(crate::theme::metrics).margin;
    let field = element_ref();
    // The field takes the keyboard once it is laid out in the page's header, wherever the
    // platform's header mounts it.
    let arrived = signal(false);
    let keys = SearchKeys { field: Some(field), ..SearchKeys::default() };
    let input = view()
        .w_full()
        .on_layout(move |_: &Bounds<Points>| {
            if !arrived.get_untracked() {
                arrived.set(true);
                field.focus();
            }
        })
        .child(search_field_with("Search", move || search.query.get(), move |q| search.set_query(q), keys))
        .into_element();
    let results = scroll()
        .flex_1()
        .keyboard_dismiss_mode(KeyboardDismissMode::OnDrag)
        .test_id("search-results")
        .child(
            view()
                .pb_safe_area()
                .child(dynamic(move || {
                    found
                        .get()
                        .into_iter()
                        .map(|(title, hits)| {
                            untracked(|| {
                                view()
                                    .pt_3()
                                    .child(
                                        text(title)
                                            .typeset_weight(TextRole::Subhead, FontWeight::SEMIBOLD)
                                            .text_color(tone(Role::MutedForeground))
                                            .px(px(margin))
                                            .pb_1()
                                            .role(AccessibilityRole::Header),
                                    )
                                    .children(hits.into_iter().map(|hit| {
                                        let chosen = hit.clone();
                                        let label = hit.label();
                                        press_row(
                                            label,
                                            move || choose(store, nav, &chosen, true),
                                            hit_row(store, &hit),
                                        )
                                    }))
                                    .into_element()
                            })
                        })
                        .collect::<Vec<_>>()
                }))
                .child(status(search)),
        )
        .into_element();
    (input, results)
}
