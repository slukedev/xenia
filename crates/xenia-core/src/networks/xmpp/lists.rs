//! An XMPP account's list: its conversations, contact requests and group invitations as
//! `ConversationSummary`s, rebuilt when the engine says something changed, coalesced like the
//! Matrix list (~24 ms), and handed to the account layer whole, newest activity first.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tokio::sync::{Notify, Semaphore, broadcast::error::RecvError};
use xenia_xmpp::{BareJid, ConversationKind, Jid, XmppAccount, XmppEvent};

use super::{
    convert::{self, SummaryInput},
    state::LocalState,
};
use crate::{
    client::DeviceSettings,
    ids::AccountId,
    models::{ConversationSummary, EncryptionState},
    network::AccountEvents,
    notifications::incoming_message,
    runtime::TaskGuard,
    sync::MutexExt,
};

/// How long to gather changes before publishing.
const COALESCE: Duration = Duration::from_millis(24);
/// Conversations listed at most.
const MAX_CONVERSATIONS: usize = 2000;
/// Encryption states worked out at once (each may ask the server for a device list).
const ENCRYPTION_CHECKS_AT_ONCE: usize = 4;
/// How long one encryption check may take before it's left for the next rebuild.
const ENCRYPTION_CHECK_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Default)]
struct Inner {
    summaries: HashMap<String, ConversationSummary>,
    encryption: HashMap<String, EncryptionState>,
    checking: HashSet<String>,
    /// My nickname in each group.
    nicks: HashMap<String, String>,
    /// The first list went out: later changes may notify.
    published: bool,
    /// Invited rooms' names, looked up once each (None while looking or when the room has none).
    invite_names: HashMap<String, Option<String>>,
}

pub(crate) struct Lists {
    account_id: AccountId,
    account: XmppAccount,
    state: Arc<LocalState>,
    events: Arc<dyn AccountEvents>,
    settings: DeviceSettings,
    snapshot: Arc<Mutex<Arc<Vec<ConversationSummary>>>>,
    inner: Mutex<Inner>,
    dirty: Arc<Notify>,
    checks: Semaphore,
    stopped: AtomicBool,
}

impl Lists {
    pub(crate) fn new(
        account_id: AccountId,
        account: XmppAccount,
        state: Arc<LocalState>,
        events: Arc<dyn AccountEvents>,
        settings: DeviceSettings,
        snapshot: Arc<Mutex<Arc<Vec<ConversationSummary>>>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            account_id,
            account,
            state,
            events,
            settings,
            snapshot,
            inner: Mutex::default(),
            dirty: Arc::new(Notify::new()),
            checks: Semaphore::new(ENCRYPTION_CHECKS_AT_ONCE),
            stopped: AtomicBool::new(false),
        })
    }

    /// Follows the engine's events and publishes the list. The tasks stop with their guards.
    pub(crate) fn start(self: &Arc<Self>) -> Vec<TaskGuard> {
        let mut events = self.account.subscribe();
        let lists = Arc::downgrade(self);
        let listen = TaskGuard::spawn(async move {
            loop {
                let event = events.recv().await;
                let Some(lists) = lists.upgrade() else { return };
                match event {
                    Ok(event) => lists.handle(event),
                    Err(RecvError::Lagged(_)) => lists.refresh(),
                    Err(RecvError::Closed) => return,
                }
            }
        });
        let lists = Arc::downgrade(self);
        let dirty = Arc::clone(&self.dirty);
        let publish = TaskGuard::spawn(async move {
            loop {
                dirty.notified().await;
                tokio::time::sleep(COALESCE).await;
                let Some(strong) = lists.upgrade() else { return };
                if strong.stopped.load(Ordering::Acquire) {
                    return;
                }
                strong.rebuild().await;
            }
        });
        self.refresh();
        vec![listen, publish]
    }

    /// Something changed: rebuild soon.
    pub(crate) fn refresh(&self) {
        self.dirty.notify_one();
    }

    /// Signed out: publish nothing more.
    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }

    /// A conversation's encryption (or a person's devices) changed: work it out again.
    pub(crate) fn forget_encryption(&self, id: &str) {
        let bare = Jid::new(id).map(|j| j.to_bare().to_string()).unwrap_or_else(|_| id.to_owned());
        self.inner.locked().encryption.retain(|key, _| key != id && *key != bare);
        self.refresh();
    }

    /// My nickname in a group, as last listed.
    pub(crate) fn nick_hint(&self, room: &Jid) -> Option<String> {
        self.inner.locked().nicks.get(room.to_string().as_str()).cloned()
    }

    fn handle(&self, event: XmppEvent) {
        match event {
            XmppEvent::RoomJoined { room } => self.forget_encryption(room.as_str()),
            XmppEvent::DevicesChanged { jid } => self.forget_encryption(jid.as_str()),
            XmppEvent::SubscriptionRequest(request) => {
                // Someone I asked to be a contact asks back: that's my yes already.
                let account = self.account.clone();
                crate::runtime::spawn(async move {
                    let asked = account
                        .contact(&request.from)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|c| c.pending_out || matches!(c.subscription, xenia_xmpp::Subscription::To));
                    if asked && let Err(error) = account.accept_subscription(&request.from).await {
                        tracing::info!("Couldn't accept a contact I asked for: {error}");
                    }
                });
                self.refresh();
            }
            XmppEvent::ConversationsChanged
            | XmppEvent::RosterChanged
            | XmppEvent::BookmarksChanged
            | XmppEvent::MarksChanged
            | XmppEvent::RoomInvite { .. }
            | XmppEvent::AvatarChanged { .. }
            | XmppEvent::OccupantsChanged { .. }
            | XmppEvent::RoomLeft { .. }
            | XmppEvent::HistorySynced { .. }
            | XmppEvent::MessagesAdded { .. }
            | XmppEvent::MessagesUpdated { .. }
            | XmppEvent::MessagesRemoved { .. } => self.refresh(),
            XmppEvent::ConnectionChanged(_)
            | XmppEvent::PresenceChanged { .. }
            | XmppEvent::Typing { .. }
            | XmppEvent::BlocklistChanged
            | XmppEvent::ServerDiscovered
            | XmppEvent::Error(_) => {}
        }
    }

    async fn rebuild(self: &Arc<Self>) {
        let conversations = match self.account.conversations(0, MAX_CONVERSATIONS).await {
            Ok(conversations) => conversations,
            Err(error) => {
                tracing::warn!("Couldn't read an XMPP account's conversations: {error}");
                return;
            }
        };
        let roster: HashMap<BareJid, xenia_xmpp::Contact> =
            self.account.roster().await.unwrap_or_default().into_iter().map(|c| (c.jid.clone(), c)).collect();
        let requests = self.account.subscription_requests().await.unwrap_or_default();
        let invites = self.account.room_invitations().await.unwrap_or_default();
        let marks: HashMap<String, xenia_xmpp::ConversationMark> = self
            .account
            .conversation_marks()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|m| (m.conversation.to_string(), m))
            .collect();
        let local = self.state.get();
        let encryption = self.inner.locked().encryption.clone();
        let mut to_check = Vec::new();
        let mut rows: Vec<ConversationSummary> = Vec::with_capacity(conversations.len() + requests.len());
        let mut seen: HashSet<String> = HashSet::new();
        for conversation in &conversations {
            let id = conversation.jid.to_string();
            let bare = conversation.jid.to_bare();
            let contact = roster.get(&bare).filter(|_| conversation.kind == ConversationKind::Chat);
            let state = match encryption.get(&id) {
                Some(state) => *state,
                None => {
                    to_check.push((id.clone(), conversation.jid.clone()));
                    EncryptionState::Unknown
                }
            };
            let is_group = conversation.kind == ConversationKind::Group;
            let occupants = if is_group { self.account.occupants(&bare).len() } else { 0 };
            let mark = marks.get(&id);
            let summary = convert::summary(SummaryInput {
                account_id: &self.account_id,
                conversation,
                fallback_name: contact.and_then(|c| c.nickname.clone()),
                avatar_url: contact.and_then(|c| convert::avatar_handle(&c.jid, c.avatar_hash.as_deref())),
                encryption: state,
                pin: mark.filter(|m| m.pinned).map(|m| m.pin_order),
                marked_unread: mark.is_some_and(|m| m.marked_unread),
                mode: local.modes.get(&id).copied(),
                draft: local.drafts.get(&id).cloned(),
                member_count: occupants as u64,
                is_public: is_group && state == EncryptionState::Unavailable,
                // Only a group's owner renames it for everyone; others rename their bookmark.
                renames_only_for_me: !is_group || !self.account.is_room_owner(&bare),
                join_failed: is_group && self.account.room_join_error(&bare).is_some(),
            });
            seen.insert(id);
            rows.push(summary);
        }
        // Someone asking to be a contact: a row to accept, or the chat they started marked so.
        for request in requests {
            let id = request.from.to_string();
            // Shared already, or someone I asked: accepted on its own (see `handle`).
            let already = roster.get(&request.from).is_some_and(|c| {
                c.subscription.shares_ours() || c.pending_out || c.subscription == xenia_xmpp::Subscription::To
            });
            if already {
                continue;
            }
            match rows.iter_mut().find(|r| r.id == id) {
                Some(row) => {
                    row.is_invite = true;
                    row.inviter_name = request.nickname.clone();
                    row.inviter_id = Some(request.from.to_string());
                }
                None => rows.push(convert::invite_summary(
                    &self.account_id,
                    &Jid::from(request.from.clone()),
                    request.nickname.clone(),
                    Some(request.from.to_string()),
                    false,
                    request.received_ms,
                )),
            }
            seen.insert(id);
        }
        let invite_names = self.inner.locked().invite_names.clone();
        let mut to_name = Vec::new();
        for invite in invites {
            let room = invite.room;
            let id = room.to_string();
            if seen.contains(&id) {
                continue;
            }
            let inviter = roster
                .get(&invite.from)
                .map(xenia_xmpp::Contact::display_name)
                .or_else(|| invite.from.node().map(|n| n.to_string()));
            let mut row = convert::invite_summary(
                &self.account_id,
                &Jid::from(room.clone()),
                inviter,
                Some(invite.from.to_string()),
                true,
                invite.received_ms,
            );
            match invite_names.get(&id) {
                Some(Some(name)) => row.name = name.clone(),
                Some(None) => {}
                None => to_name.push(room),
            }
            rows.push(row);
        }
        rows.sort_by(|a, b| b.timestamp_ms.cmp(&a.timestamp_ms).then_with(|| a.name.cmp(&b.name)));

        let context = self.settings.notification_context.locked().clone();
        let mut announcements = Vec::new();
        {
            let mut inner = self.inner.locked();
            let published = inner.published;
            for row in &mut rows {
                let previous = inner.summaries.get(&row.id);
                row.version = match previous {
                    Some(previous) if previous.same_content(row) => previous.version,
                    _ => crate::lists::next_version(),
                };
                // A chat that wasn't listed a moment ago (a new contact's first message, once
                // their request row is gone) is new since nothing.
                let unseen = previous.is_none().then(|| ConversationSummary {
                    timestamp_ms: 0,
                    mention_count: 0,
                    ..row.clone()
                });
                // Unread counts here settle with the message, so one read on another device
                // before it arrived (caught up from the archive) is never announced.
                if published
                    && row.unread_count > 0
                    && let Some(message) = incoming_message(row, previous.or(unseen.as_ref()), &context, &[])
                {
                    announcements.push((message, row.id.clone()));
                }
            }
            inner.summaries = rows.iter().map(|r| (r.id.clone(), r.clone())).collect();
            inner.nicks = conversations.iter().filter_map(|c| Some((c.jid.to_string(), c.nick.clone()?))).collect();
            inner.published = true;
        }
        let list = Arc::new(rows);
        *self.snapshot.locked() = Arc::clone(&list);
        if self.stopped.load(Ordering::Acquire) {
            return;
        }
        self.events.on_rooms_changed(list, true);
        for (message, id) in announcements {
            let message = self.with_details(message, &id, &conversations, &roster).await;
            self.events.on_incoming_message(message);
        }
        for (id, jid) in to_check {
            self.check_encryption(id, jid);
        }
        for room in to_name {
            self.name_invite(room);
        }
    }

    /// The sender and message of an announcement, from the conversation's newest message.
    async fn with_details(
        &self,
        mut message: crate::notifications::IncomingMessage,
        id: &str,
        conversations: &[xenia_xmpp::Conversation],
        roster: &HashMap<BareJid, xenia_xmpp::Contact>,
    ) -> crate::notifications::IncomingMessage {
        let Some(conversation) = conversations.iter().find(|c| c.jid.to_string() == id) else { return message };
        let Some(last) = &conversation.last_message else { return message };
        let kind = conversation.kind;
        message.event_id = Some(convert::row_id(last.id));
        message.sender_id = Some(convert::sender_id(last, self.account.jid(), kind));
        message.sender_full_name = match kind {
            ConversationKind::Group => last.sender.nick.clone(),
            _ => roster.get(&conversation.jid.to_bare()).map(xenia_xmpp::Contact::display_name),
        };
        if kind == ConversationKind::Chat {
            message.sender_avatar_url = message.avatar_url.clone();
        }
        if last.attachment.is_some() && matches!(message.body, crate::content::Body::Image { .. }) {
            message.picture = Some(convert::file_handle(last.id));
        }
        message
    }

    /// Looks up an invited room's name once; the list shows it when it arrives.
    fn name_invite(self: &Arc<Self>, room: BareJid) {
        let id = room.to_string();
        {
            let mut inner = self.inner.locked();
            if inner.invite_names.contains_key(&id) {
                return;
            }
            inner.invite_names.insert(id.clone(), None);
        }
        let lists = Arc::clone(self);
        crate::runtime::spawn(async move {
            let lookup = tokio::time::timeout(ENCRYPTION_CHECK_TIMEOUT, lists.account.room_name(&room)).await;
            if let Ok(Ok(Some(name))) = lookup {
                lists.inner.locked().invite_names.insert(id, Some(name));
                lists.refresh();
            }
        });
    }

    fn check_encryption(self: &Arc<Self>, id: String, jid: Jid) {
        if !self.inner.locked().checking.insert(id.clone()) {
            return;
        }
        let lists = Arc::clone(self);
        crate::runtime::spawn(async move {
            let state = match lists.checks.acquire().await {
                Ok(_permit) => {
                    tokio::time::timeout(ENCRYPTION_CHECK_TIMEOUT, lists.account.encryption_state(&jid)).await.ok()
                }
                Err(_) => None,
            };
            let mut inner = lists.inner.locked();
            inner.checking.remove(&id);
            if let Some(Ok(state)) = state {
                inner.encryption.insert(id, convert::encryption_state(state));
                drop(inner);
                lists.refresh();
            }
        });
    }
}
