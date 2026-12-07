//! Search everything: a command palette over the window on the desktops (`mod+k`), a pushed
//! page on phones. An empty field is a switcher (pinned, recent, commands); words find
//! conversations by name, people in directories and messages, with the matches marked.

mod model;

use std::collections::HashMap;

use nsh_base::{CommandEntry, CommandItem, command};
use nsh_core::keymap::Keystroke;
use nsh_core::prelude::*;
use xenia_core::{ConversationRef, ConversationSummary, MessageHit};

pub use model::{FoundPerson, SearchModel, matching};

use crate::engine::{AppStore, app_store};
use crate::screens::lists::{self, copy};
use crate::shell::{Nav, nav};
use crate::theme::{Role, TextRole, Typeset, person_index, platform, tone};
use crate::ui::{
    AvatarKind, AvatarSize, Icon, IconSize, avatar, empty_state, icon, marked_text, press_row, search_field, spinner,
};

/// A command search can run, found by its name or a word for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteAction {
    Settings,
    MarkAllRead,
}

impl PaletteAction {
    const ALL: [PaletteAction; 2] = [PaletteAction::Settings, PaletteAction::MarkAllRead];

    pub fn title(self) -> &'static str {
        match self {
            PaletteAction::Settings => "Settings",
            PaletteAction::MarkAllRead => "Mark All as Read",
        }
    }

    fn icon(self) -> Icon {
        match self {
            PaletteAction::Settings => Icon::Settings,
            PaletteAction::MarkAllRead => Icon::CheckCircle,
        }
    }

    fn shortcut(self) -> &'static str {
        match self {
            PaletteAction::Settings => "mod+,",
            PaletteAction::MarkAllRead => "shift+mod+k",
        }
    }

    fn keywords(self) -> &'static [&'static str] {
        match self {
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
    Action(PaletteAction),
}

impl Hit {
    fn id(&self) -> String {
        match self {
            Hit::Conversation(c) => format!("room:{}|{}", c.account_id, c.id),
            Hit::Person(p) => format!("person:{}|{}", p.account, p.person.user_id),
            Hit::Message(m) => format!("message:{}|{}", m.account_id, m.event_id),
            Hit::Action(a) => format!("action:{}", a.title()),
        }
    }

    fn label(&self) -> String {
        match self {
            Hit::Conversation(c) => c.name.clone(),
            Hit::Person(p) => p.person.name(),
            Hit::Message(m) => m.text.clone(),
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
        add("Commands", PaletteAction::ALL.into_iter().map(Hit::Action).collect());
        return out;
    }
    let conversations = search.conversations.get();
    add("Top Hit", conversations.iter().take(1).cloned().map(Hit::Conversation).collect());
    add("Conversations", conversations.iter().skip(1).take(7).cloned().map(Hit::Conversation).collect());
    add("People", search.people.get().into_iter().take(6).map(Hit::Person).collect());
    add("Commands", PaletteAction::ALL.into_iter().filter(|a| a.matches(&term)).map(Hit::Action).collect());
    add("Messages", search.messages.get().into_iter().map(Hit::Message).collect());
    out
}

/// Does what choosing `hit` means; `compact` pushes conversations on phones.
pub fn choose(store: AppStore, nav: Nav, hit: &Hit, compact: bool) {
    match hit {
        Hit::Conversation(c) => nav.open(lists::actions::reference(c), compact),
        Hit::Message(m) => {
            nav.open(ConversationRef { account_id: m.account_id.clone(), id: m.room_id.clone() }, compact)
        }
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
            let mut face = avatar(c.name.clone()).size(AvatarSize::Points(28.0)).kind(if room {
                AvatarKind::Room
            } else {
                AvatarKind::Person
            });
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
            avatar(f.person.name()).size(AvatarSize::Points(28.0)).into_element(),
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
            let who = if m.is_own { "You".to_owned() } else { m.sender_name.clone() };
            let place = room.map(|r| r.name).unwrap_or_default();
            let mut runs = vec![(format!("{who}: "), false)];
            runs.extend(m.snippet.iter().map(|mark| (mark.text.clone(), mark.is_match)));
            let time = copy::list_time(m.timestamp_ms, untracked(locale_settings).hour_cycle.twelve_hour());
            (
                avatar(m.sender_name.clone()).size(AvatarSize::Points(28.0)).into_element(),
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

/// The desktop palette's content: a search field over results the arrow keys walk, Return
/// chooses, Escape clears and then closes.
pub fn palette(on_close: impl Fn() + Clone + 'static) -> impl IntoElement {
    let store = app_store();
    let nav = nav();
    let search = SearchModel::new(store);
    let found = computed(move || sections(store, search));
    let by_id = computed(move || {
        found.with(|s| {
            s.iter().flat_map(|(_, hits)| hits.iter().map(|h| (h.id(), h.clone()))).collect::<HashMap<_, _>>()
        })
    });
    let items = move || {
        found.with(|s| {
            s.iter()
                .flat_map(|(title, hits)| hits.iter().map(move |h| CommandItem::new(h.id(), h.label()).group(*title)))
                .collect::<Vec<_>>()
        })
    };
    let close = on_close.clone();
    let render = move |entry: &CommandEntry| {
        let hit = by_id.with_untracked(|m| m.get(entry.id.as_str()).cloned());
        view().flex_row().items_center().flex_1().px_2().py(px(6.0)).child(hit.map(|h| hit_row(store, &h)))
    };
    view()
        .w_full()
        .gap_1()
        .child(
            command()
                .items(items)
                .filterable(false)
                .query(move || Some(SharedString::from(search.query.get())))
                .on_query_change(move |q: &SharedString| search.set_query(q.to_string()))
                .on_select(move |id: &SharedString| {
                    if let Some(hit) = by_id.with_untracked(|m| m.get(id.as_str()).cloned()) {
                        close();
                        choose(store, nav, &hit, false);
                    }
                })
                .on_cancel(on_close)
                .placeholder("Search conversations, people and messages")
                .accessibility_label("Search conversations, people and messages")
                .auto_focus(true)
                .loading(move || search.searching_messages.get() || search.searching_people.get())
                .separator(false)
                .search_bar_class("flex-row items-center gap-2 px-3 h-11")
                .search_class("flex-1 text-base")
                .list_class("max-h-[420px]")
                .item_class("flex-row items-center rounded-md mx-1 focus:bg-selection hover:bg-hover")
                .group_class("px-3 pt-3 pb-1 text-xs font-semibold text-muted-foreground")
                .search_prefix(
                    view().text_color(tone(Role::MutedForeground)).child(icon(Icon::Search, IconSize::Inline)),
                )
                .render_item(render),
        )
        .child(status(search))
}

/// The phone search page's content: a field under the header and sections of results.
pub fn search_page() -> impl IntoElement {
    let store = app_store();
    let nav = nav();
    let search = SearchModel::new(store);
    let found = computed(move || sections(store, search));
    let margin = untracked(crate::theme::metrics).margin;
    view()
        .flex_1()
        .child(view().px(px(margin)).py_2().child(search_field(
            "Search conversations, people and messages",
            move || search.query.get(),
            move |q| search.set_query(q),
        )))
        .child(
            scroll().flex_1().keyboard_dismiss_mode(KeyboardDismissMode::OnDrag).child(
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
            ),
        )
}
