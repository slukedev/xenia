//! The conversation lists: every account together, a category, one account, or the archive.
//! Rows are a virtualized `list` keyed by conversation; skeleton rows in the real rows' shape
//! show until the first lists arrive, so an empty state never flashes before load.

pub mod actions;
mod chrome;
pub mod copy;
mod pins;

use std::collections::HashMap;
use std::rc::Rc;

use nsh_core::prelude::*;
use xenia_core::{AccountId, AccountState, ConversationRef, ConversationSummary, ListFilter, SendState, UnreadKind};

pub use chrome::{
    category_bar, compose_button, connection_subtitle, filter_chips, filter_menu, list_title, mark_all_read,
};

use crate::engine::{AppStore, AvatarSource, ListSource, ShownConversation, app_store};
use crate::shell::{Nav, Page, nav};
use crate::theme::{Platform, Role, metrics, person_index, platform};
use crate::ui::{
    AccountBadge, AvatarKind, AvatarSize, ButtonVariant, ConversationRowData, Icon, PreviewLead, Size, UnreadMark,
    avatar, badged_avatar, button, context_menu, conversation_row, conversation_row_skeleton, list_link_row,
};
use actions::{Abilities, Target, reference};

use crate::screens::conversation::Request;

/// One row of a list.
#[derive(Clone)]
enum Entry {
    Skeleton(usize),
    Archive {
        count: u32,
        unread: u32,
    },
    /// Shared with the next rebuild while the conversation is unchanged.
    Conversation(Rc<RowEntry>),
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Entry::Skeleton(a), Entry::Skeleton(b)) => a == b,
            (Entry::Archive { count: a, unread: b }, Entry::Archive { count: c, unread: d }) => a == c && b == d,
            (Entry::Conversation(a), Entry::Conversation(b)) => Rc::ptr_eq(a, b) || a == b,
            _ => false,
        }
    }
}

#[derive(Clone, PartialEq)]
struct RowEntry {
    /// The list's key for it, made once.
    key: SharedString,
    target: Target,
    /// Some row of the list is unread: every row keeps the mark's column.
    reserve: bool,
    badge: Option<AccountBadge>,
    account_title: Option<String>,
}

impl Entry {
    fn key(&self) -> SharedString {
        match self {
            Entry::Skeleton(i) => format!("skeleton:{i}").into(),
            Entry::Archive { .. } => "archive".into(),
            Entry::Conversation(row) => row.key.clone(),
        }
    }
}

/// The rows of the last build, by conversation: a rebuild reuses each one whose conversation,
/// account and marks are unchanged, so a list change costs a comparison per row, not a copy.
type RowCache = HashMap<ConversationRef, Rc<RowEntry>>;

/// How many stand-in rows show while loading.
const SKELETONS: usize = 10;

/// The rows `page` shows (the archive's with `archive`), as drawn: what was archived or left a
/// moment ago has left already.
fn entries(store: AppStore, page: &Page, archive: bool, pin_rows: bool, cache: &mut RowCache) -> Vec<Entry> {
    let view = store.list(&page.source);
    if !view.is_loaded {
        cache.clear();
        return (0..SKELETONS).map(Entry::Skeleton).collect();
    }
    let list = &view.list;
    let badges = store.has_several_accounts() && !matches!(page.source, ListSource::Account(_));
    let shown = |s: &ConversationSummary| -> Option<ShownConversation> {
        let gone = store.pending(&reference(s)).is_some_and(|p| p.is_leaving || p.is_archived.is_some());
        (page.kind.is_none_or(|k| s.scope == k) && !gone).then(|| store.shown(s))
    };
    fn pick<'a>(
        rows: &'a [ConversationSummary],
        shown: &impl Fn(&ConversationSummary) -> Option<ShownConversation>,
    ) -> Vec<(&'a ConversationSummary, ShownConversation)> {
        rows.iter().filter_map(|s| shown(s).map(|v| (s, v))).collect()
    }
    let (pins, rows) = if archive {
        (Vec::new(), pick(&list.archived, &shown))
    } else {
        (if pin_rows { pick(&list.pins, &shown) } else { Vec::new() }, pick(&list.rows, &shown))
    };
    let reserve = pins.iter().chain(&rows).any(|(_, v)| v.is_unread);
    // What each account adds to its rows, looked up once per build.
    let mut accounts: HashMap<AccountId, (Abilities, Option<AccountBadge>, Option<String>)> = HashMap::new();
    let mut account = |id: &AccountId| {
        accounts
            .entry(id.clone())
            .or_insert_with(|| {
                let info = store.account(id);
                let can = info.as_ref().map(|a| Abilities::from(&a.capabilities)).unwrap_or_default();
                let marked = info.filter(|_| badges);
                let badge = marked
                    .as_ref()
                    .map(|a| AccountBadge { icon: Icon::from_symbol(&a.symbol), color: a.color as usize });
                (can, badge, marked.map(|a| a.title))
            })
            .clone()
    };
    let mut fresh = RowCache::with_capacity(pins.len() + rows.len());
    let mut row = |(summary, shown): (&ConversationSummary, ShownConversation)| {
        let r = reference(summary);
        let (can, badge, account_title) = account(&summary.account_id);
        let reused = cache.remove(&r).filter(|old| {
            old.reserve == reserve
                && old.target.shown == shown
                && old.target.can == can
                && old.badge == badge
                && old.account_title == account_title
                && old.target.summary == *summary
        });
        let entry = reused.unwrap_or_else(|| {
            Rc::new(RowEntry {
                key: format!("c:{}|{}", summary.account_id, summary.id).into(),
                target: Target { summary: summary.clone(), shown, can },
                reserve,
                badge,
                account_title,
            })
        });
        fresh.insert(r, Rc::clone(&entry));
        Entry::Conversation(entry)
    };
    let mut out: Vec<Entry> = pins.into_iter().map(&mut row).collect();
    if !archive && list.shows_archive_row && page.kind.is_none() {
        out.push(Entry::Archive { count: list.archive.count, unread: list.archive.unread });
    }
    out.extend(rows.into_iter().map(&mut row));
    *cache = fresh;
    out
}

/// A list of conversations. `page` says which; `archive` shows its archived ones; `compact`
/// pushes the conversation instead of selecting it beside the list. `header` goes above the
/// rows and scrolls with them.
pub fn conversation_list(
    page: impl Fn() -> Page + 'static,
    archive: bool,
    compact: bool,
    header: Option<AnyElement>,
) -> impl IntoElement {
    conversation_list_with(page, archive, compact, header, None)
}

/// [`conversation_list`] with `footer` under the rows (GNOME's message results while it
/// searches).
pub fn conversation_list_with(
    page: impl Fn() -> Page + 'static,
    archive: bool,
    compact: bool,
    header: Option<AnyElement>,
    footer: Option<AnyElement>,
) -> impl IntoElement {
    let store = app_store();
    let nav = nav();
    let page = Rc::new(page);
    let source = page.clone();
    let cache: Stored<RowCache> = stored(RowCache::new());
    let grid = !archive && pins::as_grid();
    let rows = computed(move || cache.with(|c| entries(store, &source(), archive, !grid, c)));
    let pinned = page.clone();
    let notices = page.clone();
    let empty_page = page.clone();
    let row_height = untracked(metrics).conversation_row;
    virtual_list(
        move || rows.with(Vec::len),
        move |at: Position| {
            let entry = computed(move || rows.with(|e| e.get(at.index()).cloned()));
            dynamic(move || {
                let entry = entry.get();
                untracked(move || match entry {
                    None => view().into_element(),
                    Some(Entry::Skeleton(i)) => conversation_row_skeleton(i).into_element(),
                    Some(Entry::Archive { count, unread }) => {
                        let detail = (unread > 0).then(|| SharedString::from(unread.to_string()));
                        list_link_row(Icon::Archive, "Archived", detail, copy::archived(count, unread), move || {
                            if compact {
                                nav.push(crate::shell::Route::Archive(nav.page.get_untracked().source));
                            } else {
                                nav.archive.set(true);
                            }
                        })
                        .into_element()
                    }
                    Some(Entry::Conversation(row)) => row_element(store, nav, (*row).clone(), compact),
                })
            })
        },
    )
    .keys(move || rows.with(|e| e.iter().map(Entry::key).collect::<Vec<_>>()))
    .estimated_item_size(Points(row_height))
    .header(
        view()
            .child(header)
            .child(chrome::notices(move || notices().source))
            .child((!archive).then(|| chrome::category_bar(page.clone())))
            .child(grid.then(|| pins::grid(store, nav, pinned, compact))),
    )
    .empty({
        // Every conversation pinned: the grid shows them, and the list isn't empty.
        let pinned_page = empty_page.clone();
        let only_pins = move || grid && !store.list(&pinned_page().source).list.pins.is_empty();
        view().flex_1().child(when(
            move || !only_pins(),
            move || {
                let empty_page = empty_page.clone();
                chrome::placeholder(move || empty_page(), archive)
            },
        ))
    })
    .footer(view().child(footer))
    .content_padding_bottom(Points(96.0))
    .flex_1()
    .test_id(if archive { "archive-list" } else { "conversation-list" })
}

fn row_element(store: AppStore, nav: Nav, row: RowEntry, compact: bool) -> AnyElement {
    let t = row.target;
    let summary = &t.summary;
    let conversation = t.reference();
    let p = untracked(platform);
    let (mut preview, mut preview_icon) = copy::row_preview(summary);
    let mut preview_lead = None;
    if let Some(draft) = summary.draft.as_ref().filter(|d| !d.trim().is_empty()) {
        preview_lead = Some(PreviewLead { text: "Draft".into(), tone: Role::Destructive });
        preview = draft.clone();
        preview_icon = None;
    } else if summary.last_send_state == Some(SendState::Failed) {
        preview_lead = Some(PreviewLead { text: "Not Delivered".into(), tone: Role::Destructive });
    }
    let unread = match (t.shown.is_unread, t.shown.unread_kind) {
        (_, UnreadKind::Mention) => UnreadMark::Mention,
        (true, _) => UnreadMark::Unread,
        _ => UnreadMark::None,
    };
    let room = (!summary.is_dm && !summary.is_direct).then_some(summary.is_public);
    let time = crate::theme::dates::list_time(summary.timestamp_ms, untracked(crate::theme::DateStyle::current));
    let label = accessibility_label(&t, row.account_title.as_deref(), room, &preview, &time);
    let mut face = avatar(summary.name.clone())
        .kind(if room.is_some() { AvatarKind::Room } else { AvatarKind::Person })
        .source(AvatarSource::of_conversation(summary));
    if room.is_some() {
        face = face.color(person_index(&summary.avatar_seed));
    }
    let footer = summary.is_invite.then(|| {
        let (accept, decline) = (t.clone(), t.clone());
        view()
            .flex_row()
            .gap_2()
            .child(
                button()
                    .label("Accept")
                    .variant(ButtonVariant::Primary)
                    .control_size(Size::Small)
                    .on_press(move || actions::answer_invite(store, nav, &accept, true)),
            )
            .child(
                button()
                    .label("Decline")
                    .variant(ButtonVariant::Secondary)
                    .control_size(Size::Small)
                    .on_press(move || actions::answer_invite(store, nav, &decline, false)),
            )
            .into_element()
    });
    let data = ConversationRowData {
        name: summary.name.clone().into(),
        preview: preview.into(),
        preview_lead,
        preview_icon,
        time: time.into(),
        unread,
        muted: t.shown.is_muted,
        pinned: t.shown.is_pinned && p != Platform::Ios,
        room,
        reserve_mark: row.reserve,
        avatar: badged_avatar(face, AvatarSize::Row, row.badge),
        footer,
        accessibility_label: label.into(),
    };
    let (leading, trailing) = actions::swipes(store, nav, &t);
    let selected_ref = conversation.clone();
    let selected = move || !compact && nav.selected.with(|s| s.as_ref() == Some(&selected_ref));
    let open = conversation.clone();
    let element = conversation_row(
        data,
        selected,
        move || {
            nav.open(open.clone(), compact);
            // The list keeps the keyboard after a click, as a Mac's sidebar list does: the arrows walk it.
            if !compact {
                nav.list_focus.update(|n| *n += 1);
            }
        },
        leading,
        trailing,
    );
    let menu = actions::menu(store, nav, &t);
    if summary.is_invite || !is_desktop() {
        return context_menu(element, menu).into_element();
    }
    // Files dropped on a row open it with them waiting in its composer, as on the Mac.
    let target = conversation.clone();
    let dropped = view().on_file_drop(move |e: &FileDropEvent| {
        if e.files.is_empty() && e.uris.is_empty() {
            return;
        }
        nav.request.set(Some(Request::Files { conversation: target.clone(), drop: e.clone() }));
        nav.open(target.clone(), compact);
    });
    context_menu(dropped.child(element), menu).into_element()
}

/// What screen readers say for a row: who, where, what's new, the latest message and when.
fn accessibility_label(t: &Target, account: Option<&str>, room: Option<bool>, preview: &str, time: &str) -> String {
    let mut parts = vec![t.summary.name.clone()];
    if let Some(account) = account {
        parts.push(format!("in {account}"));
    }
    match t.shown.unread_kind {
        UnreadKind::Mention => parts.push("Mentions you".into()),
        _ if t.shown.is_unread => parts.push("Unread".into()),
        _ => {}
    }
    match room {
        Some(true) => parts.push("Public room".into()),
        Some(false) => parts.push("Room".into()),
        None => {}
    }
    if t.shown.is_pinned {
        parts.push("Pinned".into());
    }
    if t.shown.is_muted {
        parts.push("Muted".into());
    }
    parts.push(preview.to_owned());
    if !time.is_empty() {
        parts.push(time.to_owned());
    }
    parts.join(", ")
}

/// The accounts a page draws from that need signing in again.
fn signed_out(store: AppStore, source: &ListSource) -> Vec<xenia_core::AccountInfo> {
    store.accounts_in(source).into_iter().filter(|a| matches!(a.state, AccountState::SignedOut { .. })).collect()
}

/// Whether the list shows every conversation (no filter, no kind).
fn is_plain_filter(store: AppStore, page: &Page) -> bool {
    let query = store.query();
    query.filter == ListFilter::All && (page.kind.is_some() || query.kind.is_none())
}

/// The order Next and Previous Conversation walk: the rows as the list for `page` shows them.
pub fn order(store: AppStore, page: &Page) -> Vec<xenia_core::ConversationRef> {
    order_of(store, page, false)
}

/// [`order`] for the archive's list.
pub fn archive_order(store: AppStore, page: &Page) -> Vec<xenia_core::ConversationRef> {
    order_of(store, page, true)
}

fn order_of(store: AppStore, page: &Page, archive: bool) -> Vec<xenia_core::ConversationRef> {
    entries(store, page, archive, true, &mut RowCache::new())
        .into_iter()
        .filter_map(|e| match e {
            Entry::Conversation(row) => Some(row.target.reference()),
            _ => None,
        })
        .collect()
}
