//! The conversation lists: every account together, a category, one account, or the archive.
//! Rows are a virtualized `list` keyed by conversation; skeleton rows in the real rows' shape
//! show until the first lists arrive, so an empty state never flashes before load.

pub mod actions;
mod chrome;
pub mod copy;

use std::rc::Rc;

use nsh_core::prelude::*;
use xenia_core::{AccountState, ConversationSummary, ListFilter, SendState, UnreadKind};

pub use chrome::{category_bar, compose_button, filter_chips, filter_menu, find_field, list_title, mark_all_read};

use crate::engine::{AppStore, AvatarSource, ListSource, app_store};
use crate::shell::{Nav, Page, nav};
use crate::theme::{Platform, Role, metrics, person_index, platform};
use crate::ui::{
    AccountBadge, AvatarKind, AvatarSize, ButtonVariant, ConversationRowData, Icon, PreviewLead, Size, UnreadMark,
    avatar, badged_avatar, button, context_menu, conversation_row, conversation_row_skeleton, list_link_row,
};
use actions::{Target, reference};

/// One row of a list.
#[derive(Clone, PartialEq)]
enum Entry {
    Skeleton(usize),
    Archive { count: u32, unread: u32 },
    Conversation(Box<RowEntry>),
}

#[derive(Clone, PartialEq)]
struct RowEntry {
    target: Target,
    /// Some row of the list is unread: every row keeps the mark's column.
    reserve: bool,
    badge: Option<AccountBadge>,
    account_title: Option<String>,
}

impl Entry {
    fn key(&self) -> String {
        match self {
            Entry::Skeleton(i) => format!("skeleton:{i}"),
            Entry::Archive { .. } => "archive".into(),
            Entry::Conversation(row) => format!("c:{}|{}", row.target.summary.account_id, row.target.summary.id),
        }
    }
}

/// How many stand-in rows show while loading.
const SKELETONS: usize = 10;

/// The rows `page` shows (the archive's with `archive`), as drawn: what was archived or left a
/// moment ago has left already.
fn entries(store: AppStore, page: &Page, archive: bool) -> Vec<Entry> {
    let view = store.list(&page.source);
    if !view.is_loaded {
        return (0..SKELETONS).map(Entry::Skeleton).collect();
    }
    let list = &view.list;
    let badges = store.has_several_accounts() && !matches!(page.source, ListSource::Account(_));
    let keep = |s: &&ConversationSummary| {
        page.kind.is_none_or(|k| s.scope == k)
            && !store.pending(&reference(s)).is_some_and(|p| p.is_leaving || p.is_archived.is_some())
    };
    let targets = |rows: &[ConversationSummary]| -> Vec<Target> {
        rows.iter().filter(keep).map(|s| Target::of(store, s.clone())).collect()
    };
    let (pins, rows) =
        if archive { (Vec::new(), targets(&list.archived)) } else { (targets(&list.pins), targets(&list.rows)) };
    let reserve = pins.iter().chain(&rows).any(|t| t.shown.is_unread);
    let row = |target: Target| {
        let account = badges.then(|| store.account(&target.summary.account_id)).flatten();
        Entry::Conversation(Box::new(RowEntry {
            badge: account
                .as_ref()
                .map(|a| AccountBadge { icon: Icon::from_symbol(&a.symbol), color: a.color as usize }),
            account_title: account.map(|a| a.title),
            target,
            reserve,
        }))
    };
    let mut out: Vec<Entry> = pins.into_iter().map(row).collect();
    if !archive && list.shows_archive_row && page.kind.is_none() {
        out.push(Entry::Archive { count: list.archive.count, unread: list.archive.unread });
    }
    out.extend(rows.into_iter().map(row));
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
    let store = app_store();
    let nav = nav();
    let page = Rc::new(page);
    let source = page.clone();
    let rows = computed(move || entries(store, &source(), archive));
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
                    Some(Entry::Conversation(row)) => row_element(store, nav, *row, compact),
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
            .child((!archive).then(|| chrome::category_bar(page.clone()))),
    )
    .empty(chrome::placeholder(move || empty_page(), archive))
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
    let time = copy::list_time(summary.timestamp_ms, untracked(locale_settings).hour_cycle.twelve_hour());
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
    let element = conversation_row(data, selected, move || nav.open(open.clone(), compact), leading, trailing);
    context_menu(element, actions::menu(store, nav, &t)).into_element()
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
    entries(store, page, false)
        .into_iter()
        .filter_map(|e| match e {
            Entry::Conversation(row) => Some(row.target.reference()),
            _ => None,
        })
        .collect()
}
