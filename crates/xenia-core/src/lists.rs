//! The conversation lists, worked out whole in the core for every way the app shows them: all
//! accounts together, each account on its own, each category, each already filtered, sorted and
//! counted. The app only draws what arrives (see `Messenger` and `MessengerListener`).
//!
//! The rules themselves (what's unread, what a filter shows, what's archived) are the ones in
//! `rooms::rules`; this only applies them to every list at once.

use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{
    ids::{AccountId, ConversationRef},
    models::{ArchiveSummary, ConversationSummary, ListFilter, Scope},
    organize::Category,
    rooms::rules,
    text::normalize_for_search,
};

/// What the lists show: the filter menu's choices and the search field's text.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ListQuery {
    pub filter: ListFilter,
    /// Only chats, only rooms, or (`None`) both.
    pub kind: Option<Scope>,
    /// Find-as-you-type text; blank shows everything.
    pub text: String,
}

impl Default for ListQuery {
    fn default() -> Self {
        Self { filter: ListFilter::All, kind: None, text: String::new() }
    }
}

impl ListQuery {
    /// The plain list: no filter and no text, where pins and the Archived row show.
    fn is_plain(&self) -> bool {
        self.filter == ListFilter::All && self.text.trim().is_empty()
    }
}

/// Conversations that want attention, for badges. The same whatever the filter shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, uniffi::Record)]
pub struct UnreadCounts {
    /// Chats and rooms together.
    pub total: u32,
    pub chats: u32,
    pub rooms: u32,
}

/// One list, ready to draw top to bottom: pins, then rows.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConversationList {
    /// Equal fingerprints mean equal lists: a list whose fingerprint didn't change needn't be
    /// assigned again.
    pub fingerprint: u64,
    /// Pinned conversations, above the list in their arranged order (at most `MAX_PINS`). Only
    /// in the plain list: filtering or finding lists every match as a row.
    pub pins: Vec<ConversationSummary>,
    /// Invitations first, then newest activity first, without the pins.
    pub rows: Vec<ConversationSummary>,
    /// The Archived screen: archived conversations of the chosen kind.
    pub archived: Vec<ConversationSummary>,
    pub archive: ArchiveSummary,
    /// The Archived row shows: the plain list, with something archived.
    pub shows_archive_row: bool,
    pub unread: UnreadCounts,
}

/// One account's list, for its page when organized by account.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AccountList {
    pub account_id: AccountId,
    /// Its first full list has arrived: empty now really means no conversations.
    pub is_loaded: bool,
    pub list: ConversationList,
}

/// One category's list: its accounts' conversations together.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CategoryList {
    pub category_id: String,
    pub list: ConversationList,
}

/// Every list the app shows, as of one moment.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ListState {
    /// Goes up by one with every state sent; never repeats in a process.
    pub revision: u64,
    /// Every account's first full list has arrived.
    pub is_loaded: bool,
    /// The query these lists answer.
    pub query: ListQuery,
    /// All accounts in one list.
    pub together: ConversationList,
    /// Each account's own, in the accounts' order.
    pub accounts: Vec<AccountList>,
    /// Each category's, in the categories' order.
    pub categories: Vec<CategoryList>,
}

impl ListState {
    /// The same lists, whatever the revision.
    pub(crate) fn same_lists(&self, other: &Self) -> bool {
        self.is_loaded == other.is_loaded
            && self.query == other.query
            && self.together.fingerprint == other.together.fingerprint
            && self.accounts.len() == other.accounts.len()
            && self.accounts.iter().zip(&other.accounts).all(|(a, b)| {
                a.account_id == b.account_id && a.is_loaded == b.is_loaded && a.list.fingerprint == b.list.fingerprint
            })
            && self.categories.len() == other.categories.len()
            && self
                .categories
                .iter()
                .zip(&other.categories)
                .all(|(a, b)| a.category_id == b.category_id && a.list.fingerprint == b.list.fingerprint)
    }
}

/// A conversation's summary, with the number that stands for it in a `ListShape`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SlotSummary {
    pub slot: u32,
    pub summary: ConversationSummary,
}

/// A `ConversationList` whose conversations are slots: the summaries themselves arrive once,
/// in a `ListChange`, and again only when they change.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ListShape {
    pub fingerprint: u64,
    pub pins: Vec<u32>,
    pub rows: Vec<u32>,
    pub archived: Vec<u32>,
    pub archive: ArchiveSummary,
    pub shows_archive_row: bool,
    pub unread: UnreadCounts,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AccountShape {
    pub account_id: AccountId,
    pub is_loaded: bool,
    pub list: ListShape,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CategoryShape {
    pub category_id: String,
    pub list: ListShape,
}

/// The lists as of one moment, as what changed since the change before: a `ListState` once
/// applied to the summaries already received (see `ListMirror`). Every change is sent, in order.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ListChange {
    pub revision: u64,
    pub is_loaded: bool,
    pub query: ListQuery,
    /// Summaries new or changed since the last change, each once however many lists show it.
    pub summaries: Vec<SlotSummary>,
    /// Slots no list shows any more.
    pub removed: Vec<u32>,
    pub together: ListShape,
    pub accounts: Vec<AccountShape>,
    pub categories: Vec<CategoryShape>,
}

/// The sending side of `ListChange`s: which summary each slot holds, as last sent.
#[derive(Default)]
pub(crate) struct Slots {
    /// By account, then conversation.
    sent: HashMap<AccountId, HashMap<String, Sent>>,
    last_slot: u32,
}

struct Sent {
    slot: u32,
    version: Option<u64>,
    /// The revision of the last change that showed it.
    shown: u64,
}

impl Slots {
    /// `state` as a change against the states sent before it.
    pub(crate) fn change(&mut self, state: &ListState) -> ListChange {
        let mut summaries = Vec::new();
        let together = self.shape(&state.together, state.revision, &mut summaries);
        let accounts = state
            .accounts
            .iter()
            .map(|a| AccountShape {
                account_id: a.account_id.clone(),
                is_loaded: a.is_loaded,
                list: self.shape(&a.list, state.revision, &mut summaries),
            })
            .collect();
        let categories = state
            .categories
            .iter()
            .map(|c| CategoryShape {
                category_id: c.category_id.clone(),
                list: self.shape(&c.list, state.revision, &mut summaries),
            })
            .collect();
        let mut removed = Vec::new();
        for rooms in self.sent.values_mut() {
            rooms.retain(|_, sent| {
                let shown = sent.shown == state.revision;
                if !shown {
                    removed.push(sent.slot);
                }
                shown
            });
        }
        self.sent.retain(|_, rooms| !rooms.is_empty());
        ListChange {
            revision: state.revision,
            is_loaded: state.is_loaded,
            query: state.query.clone(),
            summaries,
            removed,
            together,
            accounts,
            categories,
        }
    }

    fn shape(&mut self, list: &ConversationList, revision: u64, summaries: &mut Vec<SlotSummary>) -> ListShape {
        ListShape {
            fingerprint: list.fingerprint,
            pins: self.slots(&list.pins, revision, summaries),
            rows: self.slots(&list.rows, revision, summaries),
            archived: self.slots(&list.archived, revision, summaries),
            archive: list.archive,
            shows_archive_row: list.shows_archive_row,
            unread: list.unread,
        }
    }

    fn slots(&mut self, rows: &[ConversationSummary], revision: u64, summaries: &mut Vec<SlotSummary>) -> Vec<u32> {
        rows.iter()
            .map(|summary| {
                if !self.sent.contains_key(&summary.account_id) {
                    self.sent.insert(summary.account_id.clone(), HashMap::new());
                }
                let rooms = self.sent.get_mut(&summary.account_id).expect("just inserted");
                if !rooms.contains_key(summary.id.as_str()) {
                    self.last_slot += 1;
                    rooms.insert(summary.id.clone(), Sent { slot: self.last_slot, version: None, shown: 0 });
                }
                let sent = rooms.get_mut(summary.id.as_str()).expect("just inserted");
                if sent.version != Some(summary.version) {
                    sent.version = Some(summary.version);
                    summaries.push(SlotSummary { slot: sent.slot, summary: summary.clone() });
                }
                sent.shown = revision;
                sent.slot
            })
            .collect()
    }
}

/// The receiving side: `ListChange`s applied in order give the `ListState`s they stand for.
#[derive(Default)]
pub struct ListMirror {
    summaries: HashMap<u32, ConversationSummary>,
}

impl ListMirror {
    pub fn apply(&mut self, change: ListChange) -> ListState {
        for removed in &change.removed {
            self.summaries.remove(removed);
        }
        for SlotSummary { slot, summary } in change.summaries {
            self.summaries.insert(slot, summary);
        }
        let list = |shape: ListShape| {
            let rows = |slots: Vec<u32>| slots.iter().filter_map(|slot| self.summaries.get(slot).cloned()).collect();
            ConversationList {
                fingerprint: shape.fingerprint,
                pins: rows(shape.pins),
                rows: rows(shape.rows),
                archived: rows(shape.archived),
                archive: shape.archive,
                shows_archive_row: shape.shows_archive_row,
                unread: shape.unread,
            }
        };
        ListState {
            revision: change.revision,
            is_loaded: change.is_loaded,
            query: change.query,
            together: list(change.together),
            accounts: change
                .accounts
                .into_iter()
                .map(|a| AccountList { account_id: a.account_id, is_loaded: a.is_loaded, list: list(a.list) })
                .collect(),
            categories: change
                .categories
                .into_iter()
                .map(|c| CategoryList { category_id: c.category_id, list: list(c.list) })
                .collect(),
        }
    }
}

/// Messages shows nine pins at most; more pinned conversations stay in the list.
pub const MAX_PINS: usize = 9;

/// A version no summary has had yet in this process.
pub(crate) fn next_version() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// One account's conversations, as it last reported them.
pub(crate) struct Source<'a> {
    pub account_id: &'a AccountId,
    pub category_id: Option<&'a str>,
    pub conversations: &'a [ConversationSummary],
    pub is_loaded: bool,
}

/// Every list for `query`. `revision` is left at 0 for the caller to number.
pub(crate) fn compute(sources: &[Source<'_>], categories: &[Category], query: &ListQuery) -> ListState {
    let all: Vec<&[ConversationSummary]> = sources.iter().map(|s| s.conversations).collect();
    let together = list_of(&all, query);
    let accounts = sources
        .iter()
        .map(|source| AccountList {
            account_id: source.account_id.clone(),
            is_loaded: source.is_loaded,
            list: list_of(&[source.conversations], query),
        })
        .collect();
    let categories = categories
        .iter()
        .map(|category| {
            let members: Vec<&[ConversationSummary]> = sources
                .iter()
                .filter(|s| s.category_id == Some(category.id.as_str()))
                .map(|s| s.conversations)
                .collect();
            CategoryList { category_id: category.id.clone(), list: list_of(&members, query) }
        })
        .collect();
    ListState {
        revision: 0,
        is_loaded: sources.iter().all(|s| s.is_loaded),
        query: query.clone(),
        together,
        accounts,
        categories,
    }
}

fn list_of(sources: &[&[ConversationSummary]], query: &ListQuery) -> ConversationList {
    let all = merged(sources);
    let kind = query.kind;
    let archived = rules::filter_rooms(&all, kind, ListFilter::Archived, "");
    let archive = rules::archive_summary(&all, kind);
    let mut rows = rules::filter_rooms(&all, kind, query.filter, &query.text);
    let pins = if query.is_plain() { pins(&rows) } else { Vec::new() };
    if !pins.is_empty() {
        rows.retain(|r| !pins.iter().any(|p| p.account_id == r.account_id && p.id == r.id));
    }
    let shows_archive_row = query.is_plain() && archive.count > 0;
    let unread = UnreadCounts {
        total: rules::unread_total(&all, None),
        chats: rules::unread_total(&all, Some(Scope::Chats)),
        rooms: rules::unread_total(&all, Some(Scope::Rooms)),
    };
    let fingerprint = {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for (part, list) in [(0u8, &pins), (1, &rows), (2, &archived)] {
            part.hash(&mut hasher);
            list.len().hash(&mut hasher);
            for summary in list {
                summary.account_id.hash(&mut hasher);
                summary.id.hash(&mut hasher);
                summary.version.hash(&mut hasher);
            }
        }
        (archive.count, archive.unread, shows_archive_row, unread).hash(&mut hasher);
        hasher.finish()
    };
    ConversationList { fingerprint, pins, rows, archived, archive, shows_archive_row, unread }
}

/// Every account's list in one, newest activity first. Each account's own order is kept as it
/// is (it's the network's: recency, with its own tie-breaks), so the lists are merged, not sorted
/// again; at the same moment the earlier account comes first.
fn merged(sources: &[&[ConversationSummary]]) -> Vec<ConversationSummary> {
    match sources {
        [] => Vec::new(),
        [only] => only.to_vec(),
        _ => {
            let mut heads = vec![0usize; sources.len()];
            let mut out = Vec::with_capacity(sources.iter().map(|s| s.len()).sum());
            loop {
                let mut best: Option<(usize, i64)> = None;
                for (index, source) in sources.iter().enumerate() {
                    if let Some(summary) = source.get(heads[index])
                        && best.is_none_or(|(_, newest)| summary.timestamp_ms > newest)
                    {
                        best = Some((index, summary.timestamp_ms));
                    }
                }
                let Some((index, _)) = best else { break };
                out.push(sources[index][heads[index]].clone());
                heads[index] += 1;
            }
            out
        }
    }
}

/// The pins in the order they were arranged: ones given a place first, in that order; newer
/// ones after, by name. Never invitations. In arranged order, never by recency: pins that
/// swapped places with every new message would be hard to find by position, which is the point
/// of pinning.
fn pins(rows: &[ConversationSummary]) -> Vec<ConversationSummary> {
    let mut pins: Vec<&ConversationSummary> = rows.iter().filter(|r| r.is_pinned && !r.is_invite).collect();
    pins.sort_by(|a, b| match (a.pin_order, b.pin_order) {
        (Some(x), Some(y)) if x != y => x.total_cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        _ => normalize_for_search(&a.name).cmp(&normalize_for_search(&b.name)),
    });
    pins.into_iter().take(MAX_PINS).cloned().collect()
}

/// Closer than this, places would soon run out of room between them.
const MINIMUM_GAP: f64 = 1e-6;

/// The places to save so the pins read in `order`, and only those that change. A moved pin
/// takes a place between its new neighbors; when they leave no room, or the pins have no
/// places yet, every pin gets an evenly spaced one.
pub(crate) fn pin_places(
    order: &[ConversationRef],
    current: &HashMap<ConversationRef, f64>,
) -> Vec<(ConversationRef, f64)> {
    let places: Vec<Option<f64>> = order.iter().map(|r| current.get(r).copied()).collect();
    if is_ascending(&places) {
        return Vec::new();
    }
    let count = order.len();
    for index in 0..count {
        let mut others = places.clone();
        others.remove(index);
        if !is_ascending(&others) {
            continue;
        }
        let before = if index > 0 { places[index - 1].unwrap_or(0.0) } else { 0.0 };
        let after = if index + 1 < count { places[index + 1].unwrap_or(1.0) } else { 1.0 };
        if after - before > MINIMUM_GAP {
            return vec![(order[index].clone(), (before + after) / 2.0)];
        }
    }
    order
        .iter()
        .enumerate()
        .filter_map(|(index, r)| {
            let place = (index + 1) as f64 / (count + 1) as f64;
            (current.get(r) != Some(&place)).then(|| (r.clone(), place))
        })
        .collect()
}

/// Every pin has a place, each after the last.
fn is_ascending(places: &[Option<f64>]) -> bool {
    let mut last = f64::NEG_INFINITY;
    places.iter().all(|place| match place {
        Some(place) if *place > last => {
            last = *place;
            true
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rooms::rules::tests::room;

    fn account(n: u8) -> AccountId {
        AccountId::parse(&format!("00000000-0000-4000-8000-0000000000{n:02}")).expect("a UUID")
    }

    fn at(account_n: u8, id: &str, name: &str, direct: bool, timestamp_ms: i64) -> ConversationSummary {
        let mut r = room(id, name, direct);
        r.account_id = account(account_n);
        r.timestamp_ms = timestamp_ms;
        r.version = next_version();
        r
    }

    fn ids(list: &[ConversationSummary]) -> Vec<String> {
        list.iter().map(|r| r.id.clone()).collect()
    }

    fn source<'a>(id: &'a AccountId, rooms: &'a [ConversationSummary]) -> Source<'a> {
        Source { account_id: id, category_id: None, conversations: rooms, is_loaded: true }
    }

    #[test]
    fn one_account_is_its_list_as_it_came() {
        let a = account(1);
        // Out of time order on purpose: the network's order stands.
        let rooms = vec![at(1, "!b", "B", true, 5), at(1, "!a", "A", false, 9)];
        let state = compute(&[source(&a, &rooms)], &[], &ListQuery::default());
        assert_eq!(ids(&state.together.rows), ["!b", "!a"]);
        assert_eq!(state.accounts.len(), 1);
        assert_eq!(state.accounts[0].list, state.together);
    }

    #[test]
    fn accounts_merge_newest_first_keeping_each_ones_order() {
        let (a, b) = (account(1), account(2));
        let first = vec![at(1, "!a1", "A1", true, 30), at(1, "!a2", "A2", true, 10)];
        let second = vec![at(2, "!b1", "B1", true, 20), at(2, "!b2", "B2", true, 10), at(2, "!b3", "B3", true, 5)];
        let state = compute(&[source(&a, &first), source(&b, &second)], &[], &ListQuery::default());
        // A tie goes to the earlier account.
        assert_eq!(ids(&state.together.rows), ["!a1", "!b1", "!a2", "!b2", "!b3"]);
        assert_eq!(ids(&state.accounts[1].list.rows), ["!b1", "!b2", "!b3"]);
    }

    #[test]
    fn invitations_come_first_from_every_account() {
        let (a, b) = (account(1), account(2));
        let first = vec![at(1, "!a", "A", true, 30)];
        let mut invite = at(2, "!inv", "Invite", false, 1);
        invite.is_invite = true;
        let second = vec![invite];
        let state = compute(&[source(&a, &first), source(&b, &second)], &[], &ListQuery::default());
        assert_eq!(ids(&state.together.rows), ["!inv", "!a"]);
    }

    #[test]
    fn the_same_room_in_two_accounts_is_two_conversations() {
        let (a, b) = (account(1), account(2));
        let first = vec![at(1, "!shared:x", "Shared", false, 2)];
        let second = vec![at(2, "!shared:x", "Shared", false, 1)];
        let state = compute(&[source(&a, &first), source(&b, &second)], &[], &ListQuery::default());
        let accounts: Vec<_> = state.together.rows.iter().map(|r| r.account_id.clone()).collect();
        assert_eq!(accounts, [a, b]);
    }

    #[test]
    fn filters_kind_and_text_apply_to_every_list() {
        let a = account(1);
        let mut unread = at(1, "!u", "Design", false, 3);
        unread.is_unread = true;
        let rooms = vec![unread, at(1, "!c", "Maya", true, 2), at(1, "!r", "Book Club", false, 1)];
        let only = |query: ListQuery| ids(&compute(&[source(&a, &rooms)], &[], &query).together.rows);
        assert_eq!(only(ListQuery { kind: Some(Scope::Chats), ..Default::default() }), ["!c"]);
        assert_eq!(only(ListQuery { kind: Some(Scope::Rooms), ..Default::default() }), ["!u", "!r"]);
        assert_eq!(only(ListQuery { filter: ListFilter::Unread, ..Default::default() }), ["!u"]);
        assert_eq!(only(ListQuery { text: "club".into(), ..Default::default() }), ["!r"]);
    }

    #[test]
    fn pins_lead_the_plain_list_in_their_order_and_leave_the_rows() {
        let a = account(1);
        let mut rooms: Vec<ConversationSummary> =
            (0..12).map(|i| at(1, &format!("!{i:02}"), &format!("Room {i:02}"), true, 100 - i)).collect();
        for (i, room) in rooms.iter_mut().enumerate() {
            room.is_pinned = true;
            room.pin_order = (i < 2).then(|| 1.0 - i as f64 / 10.0);
        }
        rooms[11].is_pinned = false;
        let state = compute(&[source(&a, &rooms)], &[], &ListQuery::default());
        let pins = ids(&state.together.pins);
        assert_eq!(pins.len(), MAX_PINS);
        assert_eq!(&pins[..3], ["!01", "!00", "!02"], "placed first by place, then by name");
        // The tenth and eleventh pins don't fit and stay rows, with the unpinned one.
        assert_eq!(ids(&state.together.rows), ["!09", "!10", "!11"]);

        // Filtering lists every match as a row.
        let filtered =
            compute(&[source(&a, &rooms)], &[], &ListQuery { filter: ListFilter::Pinned, ..Default::default() });
        assert!(filtered.together.pins.is_empty());
        assert_eq!(filtered.together.rows.len(), 11);
    }

    #[test]
    fn invitations_and_archived_conversations_are_never_pins() {
        let a = account(1);
        let mut invite = at(1, "!i", "Invite", false, 2);
        invite.is_invite = true;
        invite.is_pinned = true;
        let mut archived = at(1, "!z", "Old", false, 1);
        archived.is_archived = true;
        archived.is_pinned = true;
        let rooms = vec![invite, archived];
        let state = compute(&[source(&a, &rooms)], &[], &ListQuery::default());
        assert!(state.together.pins.is_empty());
        assert_eq!(ids(&state.together.rows), ["!i"]);
        assert_eq!(ids(&state.together.archived), ["!z"]);
    }

    #[test]
    fn archived_conversations_have_their_own_row_and_screen() {
        let a = account(1);
        let mut gone = at(1, "!g", "Bridge bot", true, 3);
        gone.is_archived = true;
        gone.is_unread = true;
        let mut quiet = at(1, "!q", "Old group", false, 2);
        quiet.is_archived = true;
        let rooms = vec![gone, quiet, at(1, "!m", "Maya", true, 1)];
        let plain = compute(&[source(&a, &rooms)], &[], &ListQuery::default()).together;
        assert_eq!(ids(&plain.rows), ["!m"]);
        assert_eq!(plain.archive, ArchiveSummary { count: 2, unread: 1 });
        assert!(plain.shows_archive_row);
        assert_eq!(ids(&plain.archived), ["!g", "!q"]);
        assert_eq!(plain.unread.total, 0, "archived conversations stay out of the badges");

        let chats = compute(&[source(&a, &rooms)], &[], &ListQuery { kind: Some(Scope::Chats), ..Default::default() });
        assert_eq!(chats.together.archive, ArchiveSummary { count: 1, unread: 1 });
        let finding = compute(&[source(&a, &rooms)], &[], &ListQuery { text: "maya".into(), ..Default::default() });
        assert!(!finding.together.shows_archive_row);
        let screen =
            compute(&[source(&a, &rooms)], &[], &ListQuery { filter: ListFilter::Archived, ..Default::default() });
        assert_eq!(ids(&screen.together.rows), ["!g", "!q"]);
    }

    #[test]
    fn unread_counts_add_up_per_account_category_and_overall() {
        let (a, b, c) = (account(1), account(2), account(3));
        let unread = |n, id: &str, direct| {
            let mut r = at(n, id, id, direct, 1);
            r.is_unread = true;
            r
        };
        let first = vec![unread(1, "!a", true), unread(1, "!b", false)];
        let second = vec![unread(2, "!c", true)];
        let third = vec![unread(3, "!d", false), at(3, "!e", "Read", true, 1)];
        let work = Category { id: "work".into(), name: "Work".into(), color: 0, symbol: String::new() };
        let home = Category { id: "home".into(), name: "Home".into(), color: 1, symbol: String::new() };
        let sources = [
            Source { account_id: &a, category_id: Some("work"), conversations: &first, is_loaded: true },
            Source { account_id: &b, category_id: Some("work"), conversations: &second, is_loaded: true },
            Source { account_id: &c, category_id: None, conversations: &third, is_loaded: true },
        ];
        // Counts don't change with the filter.
        let query = ListQuery { filter: ListFilter::Pinned, kind: Some(Scope::Rooms), text: "zzz".into() };
        let state = compute(&sources, &[work, home], &query);
        assert_eq!(state.together.unread, UnreadCounts { total: 4, chats: 2, rooms: 2 });
        assert_eq!(state.accounts[0].list.unread, UnreadCounts { total: 2, chats: 1, rooms: 1 });
        assert_eq!(state.categories[0].list.unread, UnreadCounts { total: 3, chats: 2, rooms: 1 });
        assert_eq!(state.categories[1].category_id, "home");
        assert_eq!(state.categories[1].list.unread, UnreadCounts::default(), "a category with no accounts is empty");
    }

    #[test]
    fn categories_list_only_their_accounts() {
        let (a, b) = (account(1), account(2));
        let first = vec![at(1, "!work", "Standup", false, 2)];
        let second = vec![at(2, "!home", "Mum", true, 3)];
        let work = Category { id: "work".into(), name: "Work".into(), color: 0, symbol: String::new() };
        let sources = [
            Source { account_id: &a, category_id: Some("work"), conversations: &first, is_loaded: true },
            Source { account_id: &b, category_id: None, conversations: &second, is_loaded: true },
        ];
        let state = compute(&sources, &[work], &ListQuery::default());
        assert_eq!(ids(&state.categories[0].list.rows), ["!work"]);
        assert_eq!(ids(&state.together.rows), ["!home", "!work"]);
    }

    #[test]
    fn loaded_only_once_every_account_is() {
        let (a, b) = (account(1), account(2));
        let sources =
            [source(&a, &[]), Source { account_id: &b, category_id: None, conversations: &[], is_loaded: false }];
        let state = compute(&sources, &[], &ListQuery::default());
        assert!(!state.is_loaded);
        assert!(state.accounts[0].is_loaded);
        assert!(compute(&[], &[], &ListQuery::default()).is_loaded, "no accounts: nothing to wait for");
    }

    #[test]
    fn fingerprints_change_with_contents_only() {
        let a = account(1);
        let rooms = vec![at(1, "!a", "A", true, 2), at(1, "!b", "B", true, 1)];
        let one = compute(&[source(&a, &rooms)], &[], &ListQuery::default());
        let again = compute(&[source(&a, &rooms)], &[], &ListQuery::default());
        assert!(one.same_lists(&again));
        let mut changed = rooms.clone();
        changed[1].version = next_version();
        let two = compute(&[source(&a, &changed)], &[], &ListQuery::default());
        assert_ne!(one.together.fingerprint, two.together.fingerprint);
        assert!(!one.same_lists(&two));
        let reordered: Vec<_> = rooms.iter().rev().cloned().collect();
        let three = compute(&[source(&a, &reordered)], &[], &ListQuery::default());
        assert_ne!(one.together.fingerprint, three.together.fingerprint);
    }

    fn pin(n: u8, id: &str) -> ConversationRef {
        ConversationRef::new(&account(n), id)
    }

    #[test]
    fn a_moved_pin_takes_a_place_between_its_neighbors() {
        let current = HashMap::from([(pin(1, "a"), 0.2), (pin(1, "b"), 0.4), (pin(2, "c"), 0.6)]);
        assert!(pin_places(&[pin(1, "a"), pin(1, "b"), pin(2, "c")], &current).is_empty());
        assert_eq!(pin_places(&[pin(2, "c"), pin(1, "a"), pin(1, "b")], &current), [(pin(2, "c"), 0.1)]);
        // The first pin whose move explains the new order is the one that moved.
        let changes = pin_places(&[pin(1, "a"), pin(2, "c"), pin(1, "b")], &current);
        let [(moved, place)] = changes.as_slice() else { panic!("one change") };
        assert_eq!(*moved, pin(2, "c"));
        assert!((place - 0.3).abs() < 1e-9);
        assert_eq!(pin_places(&[pin(1, "b"), pin(2, "c"), pin(1, "a")], &current), [(pin(1, "a"), 0.8)]);
    }

    #[test]
    fn pins_without_places_or_room_between_are_spread_evenly() {
        let none = HashMap::new();
        let order = [pin(1, "a"), pin(1, "b"), pin(1, "c")];
        assert_eq!(pin_places(&order, &none), [(pin(1, "a"), 0.25), (pin(1, "b"), 0.5), (pin(1, "c"), 0.75)]);
        // Neither moved pin fits between its new neighbors.
        let crowded = HashMap::from([(pin(1, "a"), 0.25), (pin(1, "b"), 0.25 + 5e-7), (pin(1, "c"), 1.0 - 5e-7)]);
        let spread = pin_places(&[pin(1, "a"), pin(1, "c"), pin(1, "b")], &crowded);
        assert_eq!(spread, [(pin(1, "c"), 0.5), (pin(1, "b"), 0.75)], "a already sits at 0.25");
    }

    #[test]
    fn list_changes_rebuild_each_state_sending_only_what_changed() {
        let (a, b) = (account(1), account(2));
        let state = |first: &[ConversationSummary], second: &[ConversationSummary], revision| {
            let sources = [source(&a, first), source(&b, second)];
            ListState { revision, ..compute(&sources, &[], &ListQuery::default()) }
        };
        let mut first = vec![at(1, "!a", "Alpha", false, 30), at(1, "!b", "Beta", true, 20)];
        let second = vec![at(2, "!c", "Gamma", false, 10)];
        let (mut slots, mut mirror) = (Slots::default(), ListMirror::default());
        let sent =
            |change: &ListChange| -> Vec<String> { change.summaries.iter().map(|s| s.summary.id.clone()).collect() };

        let one = state(&first, &second, 1);
        let change = slots.change(&one);
        assert_eq!(sent(&change), ["!a", "!b", "!c"], "once each, though two lists show them");
        assert_eq!(mirror.apply(change), one);

        first[1].name = "Beta Team".into();
        first[1].version = next_version();
        let two = state(&first, &second, 2);
        let change = slots.change(&two);
        assert_eq!(sent(&change), ["!b"]);
        assert_eq!(mirror.apply(change), two);

        let three = state(&first[..1], &second, 3);
        let change = slots.change(&three);
        assert!(change.summaries.is_empty());
        assert_eq!(change.removed.len(), 1);
        assert_eq!(mirror.apply(change), three);
    }
}
