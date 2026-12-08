//! The core's list changes turned back into whole lists, worked out where the core calls (off the
//! UI thread) so the UI thread only assigns. Plain Rust: no NSH here.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use xenia_core::{
    AccountId, ConversationList, ConversationRef, ConversationSummary, ListChange, ListFilter, ListQuery, ListShape,
};

/// A value shared by reference: two are equal only when they are the same allocation, so a
/// signal holding one wakes its readers when a new value arrives without comparing contents on
/// the UI thread.
#[derive(Debug, Default)]
pub struct Shared<T>(pub Arc<T>);

impl<T> Shared<T> {
    pub fn new(value: T) -> Self {
        Self(Arc::new(value))
    }
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> std::ops::Deref for Shared<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

/// Which of the core's lists a screen shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ListSource {
    /// Every account together.
    Together,
    /// One category's accounts together.
    Category(String),
    /// One account.
    Account(AccountId),
}

/// One list as drawn, with whether its first full load has arrived (empty then really means no
/// conversations). Lists whose fingerprint didn't change keep their allocation.
#[derive(Debug, Clone, PartialEq)]
pub struct ListView {
    pub list: Shared<ConversationList>,
    pub is_loaded: bool,
}

impl ListView {
    pub fn empty(is_loaded: bool) -> Self {
        Self { list: Shared::new(empty_list()), is_loaded }
    }
}

/// Every list as of one state from the core.
#[derive(Debug, Clone, PartialEq)]
pub struct Lists {
    /// Goes up with every state the core sends.
    pub revision: u64,
    pub is_loaded: bool,
    /// The query these lists answer.
    pub query: ListQuery,
    pub together: ListView,
    pub accounts: Vec<(AccountId, ListView)>,
    pub categories: Vec<(String, ListView)>,
}

impl Default for Lists {
    fn default() -> Self {
        Self {
            revision: 0,
            is_loaded: false,
            query: plain_query(),
            together: ListView::empty(false),
            accounts: Vec::new(),
            categories: Vec::new(),
        }
    }
}

impl Lists {
    /// The list `source` draws, or an empty loaded one for a source that isn't there.
    pub fn get(&self, source: &ListSource) -> ListView {
        match source {
            ListSource::Together => self.together.clone(),
            ListSource::Account(id) => {
                self.accounts.iter().find(|(a, _)| a == id).map_or_else(|| ListView::empty(true), |(_, l)| l.clone())
            }
            ListSource::Category(id) => self
                .categories
                .iter()
                .find(|(c, _)| c == id)
                .map_or_else(|| ListView::empty(self.is_loaded), |(_, l)| l.clone()),
        }
    }
}

/// No filter and no text: the lists hold every conversation, with pins and the Archived row.
pub fn plain_query() -> ListQuery {
    ListQuery { filter: ListFilter::All, kind: None, text: String::new() }
}

pub fn is_plain(query: &ListQuery) -> bool {
    query.filter == ListFilter::All && query.kind.is_none() && query.text.trim().is_empty()
}

pub fn empty_list() -> ConversationList {
    ConversationList {
        fingerprint: 0,
        pins: Vec::new(),
        rows: Vec::new(),
        archived: Vec::new(),
        archive: xenia_core::ArchiveSummary { count: 0, unread: 0 },
        shows_archive_row: false,
        unread: xenia_core::UnreadCounts::default(),
    }
}

pub fn reference(summary: &ConversationSummary) -> ConversationRef {
    ConversationRef { account_id: summary.account_id.clone(), id: summary.id.clone() }
}

/// Applies the core's `ListChange`s in order. A list whose fingerprint didn't change is the one
/// from before, the same allocation.
#[derive(Default)]
pub struct ListMirror {
    summaries: HashMap<u32, ConversationSummary>,
    last: Option<Lists>,
}

impl ListMirror {
    pub fn apply(&mut self, change: ListChange) -> Lists {
        for slot in &change.removed {
            self.summaries.remove(slot);
        }
        for item in change.summaries {
            self.summaries.insert(item.slot, item.summary);
        }
        let last = self.last.take();
        let before_account =
            |id: &AccountId| last.as_ref().and_then(|l| l.accounts.iter().find(|(a, _)| a == id)).map(|(_, l)| l);
        let before_category =
            |id: &str| last.as_ref().and_then(|l| l.categories.iter().find(|(c, _)| c == id)).map(|(_, l)| l);
        let lists = Lists {
            revision: change.revision,
            is_loaded: change.is_loaded,
            query: change.query,
            together: self.view(change.together, change.is_loaded, last.as_ref().map(|l| &l.together)),
            accounts: change
                .accounts
                .into_iter()
                .map(|a| {
                    let view = self.view(a.list, a.is_loaded, before_account(&a.account_id));
                    (a.account_id, view)
                })
                .collect(),
            categories: change
                .categories
                .into_iter()
                .map(|c| {
                    let view = self.view(c.list, change.is_loaded, before_category(&c.category_id));
                    (c.category_id, view)
                })
                .collect(),
        };
        self.last = Some(lists.clone());
        lists
    }

    fn view(&self, shape: ListShape, is_loaded: bool, before: Option<&ListView>) -> ListView {
        if let Some(before) = before.filter(|b| b.list.fingerprint == shape.fingerprint) {
            return ListView { list: before.list.clone(), is_loaded };
        }
        let rows = |slots: Vec<u32>| slots.iter().filter_map(|slot| self.summaries.get(slot).cloned()).collect();
        let list = ConversationList {
            fingerprint: shape.fingerprint,
            pins: rows(shape.pins),
            rows: rows(shape.rows),
            archived: rows(shape.archived),
            archive: shape.archive,
            shows_archive_row: shape.shows_archive_row,
            unread: shape.unread,
        };
        ListView { list: Shared::new(list), is_loaded }
    }
}

/// Every conversation the lists have shown, by reference, so the app looks one up without
/// searching. While a filter is on, what's known stays and is only updated: an open conversation
/// still needs its name. The plain lists hold everything, so they replace it.
#[derive(Debug, Clone, Default)]
pub struct Directory {
    pub by_ref: HashMap<ConversationRef, ConversationSummary>,
    /// The plain list this was made from: the same one again changes nothing.
    plain_fingerprint: Option<u64>,
}

/// What a new directory changed against the one before.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectoryChanges {
    pub changed: HashSet<ConversationRef>,
    /// Read here or elsewhere since the last lists: their notifications go.
    pub now_read: HashSet<ConversationRef>,
    pub removed: HashSet<ConversationRef>,
}

impl DirectoryChanges {
    /// These changes followed by `later`.
    pub fn merge(&mut self, later: DirectoryChanges, now: &Directory) {
        self.changed.extend(later.changed);
        self.now_read.extend(later.now_read);
        self.removed.extend(later.removed);
        self.removed.retain(|r| !now.by_ref.contains_key(r));
    }
}

impl Directory {
    /// The directory after `lists`, and what changed.
    pub fn updated(&self, lists: &Lists) -> Option<(Directory, DirectoryChanges)> {
        let together = &lists.together.list;
        let plain = is_plain(&lists.query);
        if plain && self.plain_fingerprint == Some(together.fingerprint) {
            return None;
        }
        let incoming = together.pins.iter().chain(&together.rows).chain(&together.archived);
        let mut next = Directory::default();
        if plain {
            next.plain_fingerprint = Some(together.fingerprint);
            next.by_ref = incoming.map(|s| (reference(s), s.clone())).collect();
        } else {
            let mut merged = self.by_ref.clone();
            for summary in incoming {
                merged.insert(reference(summary), summary.clone());
            }
            // Accounts removed meanwhile take their conversations with them, filter or not.
            let accounts: HashSet<&AccountId> = lists.accounts.iter().map(|(id, _)| id).collect();
            merged.retain(|r, _| accounts.contains(&r.account_id));
            next.by_ref = merged;
        }
        let mut changes = DirectoryChanges::default();
        for (r, summary) in &next.by_ref {
            let old = self.by_ref.get(r);
            if old.map(|o| o.version) != Some(summary.version) {
                changes.changed.insert(r.clone());
            }
            if old.is_some_and(|o| o.is_unread) && !summary.is_unread {
                changes.now_read.insert(r.clone());
            }
        }
        changes.removed = self.by_ref.keys().filter(|r| !next.by_ref.contains_key(*r)).cloned().collect();
        Some((next, changes))
    }

    /// Every known conversation, newest activity first.
    pub fn newest_first(&self) -> Vec<ConversationSummary> {
        let mut all: Vec<_> = self.by_ref.values().cloned().collect();
        all.sort_by_key(|c| std::cmp::Reverse(c.timestamp_ms));
        all
    }
}

/// A change made to a conversation that the core hasn't confirmed yet, shown meanwhile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingChange {
    pub is_unread: Option<bool>,
    pub is_pinned: Option<bool>,
    pub is_muted: Option<bool>,
    /// Archived or unarchived: it leaves the list it's in now.
    pub is_archived: Option<bool>,
    /// Left: it leaves every list.
    pub is_leaving: bool,
}

impl PendingChange {
    /// Hidden from the list it's in until the core's lists move it.
    pub fn is_hidden(&self) -> bool {
        self.is_archived.is_some() || self.is_leaving
    }

    /// Already true of the conversation as the core last listed it.
    pub fn is_shown_in(&self, summary: Option<&ConversationSummary>) -> bool {
        let Some(summary) = summary else { return self.is_leaving };
        if self.is_leaving {
            return false;
        }
        self.is_unread.is_none_or(|v| summary.is_unread == v)
            && self.is_pinned.is_none_or(|v| summary.is_pinned == v)
            && self.is_muted.is_none_or(|v| summary.is_muted == v)
            && self.is_archived.is_none_or(|v| summary.is_archived == v)
    }

    /// `self` followed by `later`.
    pub fn merged(mut self, later: &PendingChange) -> Self {
        self.is_unread = later.is_unread.or(self.is_unread);
        self.is_pinned = later.is_pinned.or(self.is_pinned);
        self.is_muted = later.is_muted.or(self.is_muted);
        self.is_archived = later.is_archived.or(self.is_archived);
        self.is_leaving |= later.is_leaving;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_change_wins_and_leaving_stays() {
        let first =
            PendingChange { is_unread: Some(false), is_pinned: Some(true), is_leaving: true, ..Default::default() };
        let later = PendingChange { is_unread: Some(true), ..Default::default() };
        let merged = first.merged(&later);
        assert_eq!(merged.is_unread, Some(true));
        assert_eq!(merged.is_pinned, Some(true));
        assert!(merged.is_leaving);
        assert!(merged.is_hidden());
    }

    #[test]
    fn leaving_is_shown_once_the_conversation_is_gone() {
        let leaving = PendingChange { is_leaving: true, ..Default::default() };
        assert!(leaving.is_shown_in(None));
        let pinning = PendingChange { is_pinned: Some(true), ..Default::default() };
        assert!(!pinning.is_shown_in(None));
    }

    #[test]
    fn shared_values_compare_by_identity() {
        let one = Shared::new(vec![1]);
        assert!(one == one.clone());
        assert!(one != Shared::new(vec![1]));
    }

    #[test]
    fn the_plain_query_is_plain() {
        assert!(is_plain(&plain_query()));
        let filtered = ListQuery { filter: ListFilter::Unread, ..plain_query() };
        assert!(!is_plain(&filtered));
    }

    fn change(revision: u64, fingerprint: u64) -> ListChange {
        ListChange {
            revision,
            is_loaded: true,
            query: plain_query(),
            summaries: Vec::new(),
            removed: Vec::new(),
            together: xenia_core::ListShape {
                fingerprint,
                pins: Vec::new(),
                rows: Vec::new(),
                archived: Vec::new(),
                archive: xenia_core::ArchiveSummary { count: 0, unread: 0 },
                shows_archive_row: false,
                unread: Default::default(),
            },
            accounts: Vec::new(),
            categories: Vec::new(),
        }
    }

    #[test]
    fn an_unchanged_list_keeps_its_value() {
        let mut mirror = ListMirror::default();
        let first = mirror.apply(change(1, 7));
        let same = mirror.apply(change(2, 7));
        let changed = mirror.apply(change(3, 8));
        assert_eq!(same.revision, 2);
        assert!(first.together.list == same.together.list, "same fingerprint, same value");
        assert!(same.together.list != changed.together.list);
    }
}
