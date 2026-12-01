//! An open XMPP conversation as rows: its messages from the local database (older pages from
//! the server's archive when those run out), mirrored from the engine's events, rebuilt and laid
//! out on the core's runtime with the same rules as Matrix timelines (`timeline::layout`), and
//! published coalesced (~12 ms), so a page of history is one redraw.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use tokio::sync::{Notify, broadcast::error::RecvError};
use xenia_xmpp::{BareJid, ChatState, ConversationKind, Jid, Message, MessageId, SendOptions, XmppAccount, XmppEvent};

use super::{
    Live,
    convert::{self, RowContext, error_for, parse_row_id},
};
use crate::{
    error::{Result, XeniaError},
    ids::AccountId,
    models::EncryptionState,
    network::TimelineEngine,
    runtime::TaskGuard,
    sync::MutexExt,
    text::{ComposedMessage, EditableText},
    timeline::{
        Attachment, Reader, TimelineFocus, TimelineListener, TimelineRow, TimelineUpdate,
        layout::{Raw, lay_out, mark_seen},
        rows::People,
    },
};

/// Messages read from the database per page.
const PAGE: usize = 50;
/// How long to gather changes before publishing.
const COALESCE: Duration = Duration::from_millis(12);
/// "Typing" is sent again after this long while someone keeps typing.
const TYPING_REFRESH: Duration = Duration::from_secs(5);
/// Pages walked back at most to find a message a search jumped to.
const MAX_JUMP_PAGES: usize = 40;
const READ_MARKER_ID: &str = "read-marker";
const START_ID: &str = "start";

#[derive(Default)]
struct State {
    /// The row a search jumped to, once found (a server's search names it by its archive id).
    focus_row: Option<String>,
    messages: BTreeMap<MessageId, Message>,
    /// Messages quoted by replies, from outside what's loaded.
    quoted: HashMap<MessageId, Message>,
    requested: HashSet<MessageId>,
    /// Older messages exist in the database before the oldest loaded.
    more_here: bool,
    /// The archive has nothing older either.
    at_start: bool,
    ready: bool,
    loading_older: bool,
    expanded: HashSet<String>,
    /// Where "New Messages" sits: before this message, as it was when the conversation opened.
    marker_before: Option<MessageId>,
    encryption: Option<EncryptionState>,
    names: HashMap<String, String>,
    avatars: HashMap<String, String>,
    typing: Vec<String>,
    /// The trust store's word on the devices loaded messages came from, by owner.
    device_trust: convert::DeviceTrustMap,
    /// Owners whose devices' trust is being read, or has been.
    trust_read: HashSet<BareJid>,
    /// Files of mine on their way, in the order they were sent.
    uploads: Vec<Upload>,
}

/// Where files on their way are copied, with what they're for beside each: the media folder's
/// `uploads`, as `<key>` and `<key>.json`. Kept across launches, so a file the app was closed on
/// shows again, failed, until it's sent again or deleted.
const UPLOADS: &str = "uploads";

/// The copy of a file on its way.
pub(crate) fn upload_path(media: &Path, key: &str) -> PathBuf {
    media.join(UPLOADS).join(key)
}

fn upload_note(media: &Path, key: &str) -> PathBuf {
    media.join(UPLOADS).join(format!("{key}.json"))
}

/// Keys of the files an open conversation in this process has on their way: never collected
/// or shown twice.
static HELD_UPLOADS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn hold_upload(key: &str) -> bool {
    HELD_UPLOADS.locked().insert(key.to_owned())
}

fn release_upload(key: &str) {
    HELD_UPLOADS.locked().remove(key);
}

/// What's kept beside a file on its way.
#[derive(serde::Serialize, serde::Deserialize)]
struct UploadNote {
    conversation: String,
    name: String,
    mime: String,
    size: u64,
    width: Option<u32>,
    height: Option<u32>,
    blurhash: Option<String>,
    caption: Option<String>,
    reply_to: Option<i64>,
    timestamp_ms: i64,
}

/// A file of mine on its way: shown as sending while it uploads, kept to try again if that
/// fails, from a copy in the uploads folder named by its key.
struct Upload {
    key: String,
    path: PathBuf,
    name: String,
    mime: String,
    size: u64,
    width: Option<u32>,
    height: Option<u32>,
    blurhash: Option<String>,
    caption: Option<String>,
    reply_to: Option<MessageId>,
    timestamp_ms: i64,
    failed: bool,
    task: Option<tokio::task::AbortHandle>,
}

/// Failures sending a file again won't fix: the file goes, and the app says why.
fn is_final(error: &XeniaError) -> bool {
    matches!(
        error,
        XeniaError::FilesUnavailable
            | XeniaError::FileTooLarge { .. }
            | XeniaError::TooLarge
            | XeniaError::UndecidedDevices { .. }
    )
}

struct Shared {
    account: XmppAccount,
    live: Arc<Live>,
    jid: Jid,
    kind: ConversationKind,
    focus: TimelineFocus,
    listener: Arc<dyn TimelineListener>,
    media: PathBuf,
    state: Mutex<State>,
    dirty: Arc<Notify>,
    paginating: AtomicBool,
    typing_sent: Mutex<Option<Instant>>,
    last_marked: Mutex<Option<MessageId>>,
}

/// The XMPP engine's open conversation, behind a `TimelineController`.
pub(crate) struct XmppTimeline {
    shared: Arc<Shared>,
    _tasks: Vec<TaskGuard>,
}

impl XmppTimeline {
    pub(crate) async fn open(
        _account_id: AccountId,
        live: Arc<Live>,
        jid: Jid,
        kind: ConversationKind,
        focus: TimelineFocus,
        listener: Arc<dyn TimelineListener>,
        media: PathBuf,
    ) -> Result<Arc<Self>> {
        let account = live.account.clone();
        let conversation = account.conversation(&jid).await.map_err(convert::error)?;
        if conversation.is_none() && kind == ConversationKind::Chat {
            account.open_chat(&jid.to_bare()).await.map_err(convert::error)?;
        }
        let unread = conversation.as_ref().map(|c| c.unread_count as usize).unwrap_or(0);
        let shared = Arc::new(Shared {
            account,
            live,
            jid,
            kind,
            focus,
            listener,
            media,
            state: Mutex::default(),
            dirty: Arc::new(Notify::new()),
            paginating: AtomicBool::new(false),
            typing_sent: Mutex::default(),
            last_marked: Mutex::default(),
        });
        // Subscribed before the first page is read, so nothing that arrives meanwhile is missed.
        let events = shared.account.subscribe();
        shared.load_first_page(unread).await?;
        shared.restore_uploads().await;
        shared.learn_names().await;
        let tasks = vec![shared.listen(events), shared.publisher()];
        shared.refresh_encryption();
        shared.publish_now();
        Ok(Arc::new(Self { shared, _tasks: tasks }))
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // What's left stays on disk for the next time the conversation opens.
        for upload in &self.state.locked().uploads {
            release_upload(&upload.key);
        }
    }
}

impl Shared {
    fn is_group(&self) -> bool {
        self.kind == ConversationKind::Group
    }

    fn is_mine(&self, conversation: &Jid) -> bool {
        *conversation == self.jid
    }

    async fn load_first_page(&self, unread: usize) -> Result<()> {
        let page = self.account.messages(&self.jid, None, PAGE.max(unread + 1)).await.map_err(convert::error)?;
        {
            let mut state = self.state.locked();
            state.more_here = page.has_more_before;
            // "New Messages" goes above the oldest of the unread ones from others.
            if unread > 0 {
                state.marker_before =
                    page.messages.iter().rev().filter(|m| !m.is_outgoing).take(unread).last().map(|m| m.id);
            }
            for message in page.messages {
                state.messages.insert(message.id, message);
            }
            state.ready = true;
        }
        if let TimelineFocus::Event { event_id } = &self.focus {
            // A row of this device's, or a message the server's search found by its archive id.
            let found = |state: &State| match (parse_row_id(event_id), convert::parse_archive_handle(event_id)) {
                (Some(target), _) => state.messages.contains_key(&target).then(|| event_id.clone()),
                (None, Some(archive_id)) => state
                    .messages
                    .values()
                    .find(|m| m.stanza_id.as_deref() == Some(archive_id))
                    .map(|m| convert::row_id(m.id)),
                (None, None) => None,
            };
            for _ in 0..MAX_JUMP_PAGES {
                let reached = {
                    let mut state = self.state.locked();
                    let row = found(&state);
                    let reached = row.is_some();
                    state.focus_row = row;
                    reached
                };
                if reached || !self.load_page_before().await {
                    break;
                }
            }
        }
        Ok(())
    }

    /// One more page from the database, or from the archive when the database has no more.
    /// Returns whether anything older arrived.
    async fn load_page_before(&self) -> bool {
        let (oldest, more_here) = {
            let state = self.state.locked();
            (state.messages.keys().next().copied(), state.more_here)
        };
        if !more_here {
            match self.account.load_older(&self.jid).await {
                Ok(0) => {
                    self.state.locked().at_start = true;
                    return false;
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::info!("Couldn't load older XMPP history: {error}");
                    return false;
                }
            }
        }
        let Ok(page) = self.account.messages(&self.jid, oldest, PAGE).await else { return false };
        let mut state = self.state.locked();
        state.more_here = page.has_more_before;
        let before = state.messages.len();
        for message in page.messages {
            state.messages.insert(message.id, message);
        }
        state.messages.len() > before
    }

    /// Names and photos of the people here.
    async fn learn_names(&self) {
        let mut names = HashMap::new();
        let mut avatars = HashMap::new();
        match self.kind {
            ConversationKind::Chat => {
                let bare = self.jid.to_bare();
                if let Ok(Some(contact)) = self.account.contact(&bare).await {
                    names.insert(bare.to_string(), contact.display_name());
                    if let Some(handle) = convert::avatar_handle(&bare, contact.avatar_hash.as_deref()) {
                        avatars.insert(bare.to_string(), handle);
                    }
                }
            }
            ConversationKind::Group => {
                for occupant in self.account.occupants(&self.jid.to_bare()) {
                    if let Some(id) = &occupant.occupant_id {
                        names.insert(format!("occupant:{id}"), occupant.nick.clone());
                    }
                    names.insert(occupant.nick.clone(), occupant.nick.clone());
                }
            }
            ConversationKind::Private => {
                if let Some(nick) = self.jid.resource() {
                    names.insert(self.jid.to_string(), nick.to_string());
                }
            }
        }
        let me = self.account.jid().clone();
        let my_name = self.account.fetch_nickname(&me).await.ok().flatten();
        names.insert(me.to_string(), my_name.unwrap_or_else(|| me.node().map(|n| n.to_string()).unwrap_or_default()));
        let mut state = self.state.locked();
        state.names.extend(names);
        state.avatars = avatars;
    }

    fn refresh_encryption(self: &Arc<Self>) {
        let shared = Arc::clone(self);
        crate::runtime::spawn(async move {
            if let Ok(state) = shared.account.encryption_state(&shared.jid).await {
                let state = convert::encryption_state(state);
                let changed = shared.state.locked().encryption.replace(state) != Some(state);
                if changed {
                    shared.dirty.notify_one();
                }
            }
        });
    }

    /// Reads how far each owner's devices are trusted now, then redraws if that changed what a
    /// row shows.
    fn read_trust(self: &Arc<Self>, owners: Vec<BareJid>) {
        self.state.locked().trust_read.extend(owners.iter().cloned());
        let shared = Arc::clone(self);
        crate::runtime::spawn(async move {
            let mut changed = false;
            for owner in owners {
                let Ok(trust) = shared.account.known_device_trust(&owner).await else { continue };
                let mut state = shared.state.locked();
                if state.device_trust.get(&owner) != Some(&trust) {
                    state.device_trust.insert(owner, trust);
                    changed = true;
                }
            }
            if changed {
                shared.dirty.notify_one();
            }
        });
    }

    fn listen(self: &Arc<Self>, mut events: tokio::sync::broadcast::Receiver<XmppEvent>) -> TaskGuard {
        let shared = Arc::downgrade(self);
        TaskGuard::spawn(async move {
            loop {
                let event = events.recv().await;
                let Some(shared) = shared.upgrade() else { return };
                match event {
                    Ok(event) => shared.handle(event).await,
                    Err(RecvError::Lagged(_)) => shared.reload().await,
                    Err(RecvError::Closed) => return,
                }
            }
        })
    }

    async fn handle(self: &Arc<Self>, event: XmppEvent) {
        match event {
            XmppEvent::MessagesAdded { conversation, messages }
            | XmppEvent::MessagesUpdated { conversation, messages }
                if self.is_mine(&conversation) =>
            {
                let mut state = self.state.locked();
                for message in messages {
                    state.quoted.remove(&message.id);
                    state.messages.insert(message.id, message);
                }
                drop(state);
                self.dirty.notify_one();
            }
            XmppEvent::MessagesRemoved { conversation, ids } if self.is_mine(&conversation) => {
                let mut state = self.state.locked();
                for id in ids {
                    state.messages.remove(&id);
                }
                drop(state);
                self.dirty.notify_one();
            }
            XmppEvent::Typing { conversation, from, state } if conversation.to_bare() == self.jid.to_bare() => {
                let people = {
                    let mut current = self.state.locked();
                    current.typing.retain(|f| *f != from);
                    if state == ChatState::Composing {
                        current.typing.push(from);
                    }
                    current
                        .typing
                        .iter()
                        .map(|f| {
                            let name = current.names.get(f).cloned().unwrap_or_else(|| {
                                BareJid::new(f).ok().and_then(|j| j.node().map(|n| n.to_string())).unwrap_or(f.clone())
                            });
                            Reader { user_id: f.clone(), name, avatar_url: current.avatars.get(f).cloned() }
                        })
                        .collect()
                };
                self.listener.on_typing(people);
            }
            XmppEvent::DevicesChanged { jid } => {
                self.refresh_encryption();
                if self.state.locked().trust_read.contains(&jid) {
                    self.read_trust(vec![jid]);
                }
            }
            XmppEvent::RoomJoined { room } if room == self.jid.to_bare() => {
                self.refresh_encryption();
                self.learn_names().await;
                self.dirty.notify_one();
            }
            XmppEvent::OccupantsChanged { room } if room == self.jid.to_bare() => {
                self.learn_names().await;
                self.dirty.notify_one();
            }
            XmppEvent::RosterChanged | XmppEvent::AvatarChanged { .. } => {
                self.learn_names().await;
                self.dirty.notify_one();
            }
            _ => {}
        }
    }

    /// After missing events: read what's loaded again.
    async fn reload(&self) {
        let oldest = self.state.locked().messages.keys().next().copied();
        let Ok(page) = self.account.messages(&self.jid, None, PAGE).await else { return };
        let mut state = self.state.locked();
        if let Some(oldest) = oldest {
            state.messages.retain(|id, _| *id >= oldest);
        }
        for message in page.messages {
            state.messages.insert(message.id, message);
        }
        drop(state);
        self.dirty.notify_one();
    }

    fn publisher(self: &Arc<Self>) -> TaskGuard {
        let shared = Arc::downgrade(self);
        let dirty = Arc::clone(&self.dirty);
        TaskGuard::spawn(async move {
            loop {
                dirty.notified().await;
                tokio::time::sleep(COALESCE).await;
                let Some(strong) = shared.upgrade() else { return };
                strong.publish_now();
            }
        })
    }

    fn publish_now(self: &Arc<Self>) {
        let me = self.account.jid().clone();
        let (update, missing, unread_trust) = {
            let state = self.state.locked();
            let mut loaded: HashMap<MessageId, Message> = state.quoted.clone();
            for (id, message) in &state.messages {
                loaded.insert(*id, message.clone());
            }
            let my_nick = if self.is_group() {
                self.live.lists.nick_hint(&self.jid).or_else(|| me.node().map(|n| n.to_string()))
            } else {
                None
            };
            let cx = RowContext {
                me: &me,
                my_nick: my_nick.as_deref(),
                kind: self.kind,
                names: &state.names,
                avatars: &state.avatars,
                loaded: &loaded,
                device_trust: &state.device_trust,
                encrypted: matches!(state.encryption, Some(EncryptionState::Encrypted { .. })),
            };
            let mut raw = Vec::with_capacity(state.messages.len() + 2);
            if state.at_start {
                raw.push(Raw::Start { id: START_ID.into() });
            }
            let mut missing = Vec::new();
            let mut unread_trust = HashSet::new();
            let mut read_up_to: HashMap<String, String> = HashMap::new();
            let other = self.jid.to_bare().to_string();
            for message in state.messages.values() {
                if state.marker_before == Some(message.id) {
                    raw.push(Raw::ReadMarker { id: READ_MARKER_ID.into() });
                }
                if let Some(reply) = &message.reply_to
                    && let Some(target) = reply.message
                    && !loaded.contains_key(&target)
                    && !state.requested.contains(&target)
                {
                    missing.push(target);
                }
                if message.encryption.is_some_and(|e| e.sender_device.is_some())
                    && let Some(owner) = convert::device_owner(message, &me)
                    && !state.trust_read.contains(&owner)
                {
                    unread_trust.insert(owner);
                }
                if self.kind == ConversationKind::Chat && (!message.is_outgoing || message.displayed) {
                    read_up_to.insert(other.clone(), convert::row_id(message.id));
                }
                raw.push(Raw::Message(Box::new(convert::timeline_message(message, &cx))));
            }
            for upload in &state.uploads {
                let row = convert::UploadRow {
                    key: &upload.key,
                    conversation: &self.jid,
                    name: &upload.name,
                    mime: &upload.mime,
                    size: upload.size,
                    width: upload.width,
                    height: upload.height,
                    blurhash: upload.blurhash.as_deref(),
                    caption: upload.caption.as_deref(),
                    reply_to: upload.reply_to,
                    timestamp_ms: upload.timestamp_ms,
                    failed: upload.failed,
                };
                raw.push(Raw::Message(Box::new(convert::upload_message(&row, &cx))));
            }
            let mut rows = lay_out(raw, self.is_group(), &state.expanded, me.as_str());
            if self.kind == ConversationKind::Chat {
                let people = People {
                    names: state
                        .names
                        .iter()
                        .map(|(k, v)| (k.clone(), (v.clone(), state.avatars.get(k).cloned())))
                        .collect(),
                };
                mark_seen(&mut rows, &read_up_to, 2, &people, me.as_str());
            }
            let focused_row_id = match &self.focus {
                TimelineFocus::Event { event_id } => rows.iter_mut().find_map(|row| match row {
                    TimelineRow::Message { message } if message.id == *state.focus_row.as_ref().unwrap_or(event_id) => {
                        message.is_highlighted = true;
                        Some(message.id.clone())
                    }
                    _ => None,
                }),
                _ => None,
            };
            let update = TimelineUpdate {
                rows,
                is_ready: state.ready,
                is_loading_older: state.loading_older,
                is_at_start: state.at_start,
                history_starts_at_join: false,
                is_at_end: true,
                focused_row_id,
                encryption: state.encryption.unwrap_or(EncryptionState::Unknown),
            };
            (update, missing, unread_trust)
        };
        if !missing.is_empty() {
            self.fetch_quoted(missing);
        }
        if !unread_trust.is_empty() {
            self.read_trust(unread_trust.into_iter().collect());
        }
        self.listener.on_update(update);
    }

    /// Loads messages that replies quote, then redraws.
    fn fetch_quoted(self: &Arc<Self>, ids: Vec<MessageId>) {
        {
            let mut state = self.state.locked();
            state.requested.extend(ids.iter().copied());
        }
        let shared = Arc::clone(self);
        crate::runtime::spawn(async move {
            let mut found = false;
            for id in ids {
                if let Ok(Some(message)) = shared.account.message(id).await {
                    shared.state.locked().quoted.insert(id, message);
                    found = true;
                }
            }
            if found {
                shared.dirty.notify_one();
            }
        });
    }

    fn message(&self, row_id: &str) -> Result<Message> {
        let id = parse_row_id(row_id).ok_or(XeniaError::NotFound)?;
        self.state.locked().messages.get(&id).cloned().ok_or(XeniaError::NotFound)
    }

    fn fail(&self, error: xenia_xmpp::XmppError) -> XeniaError {
        error_for(self.account.jid(), error)
    }

    /// Shows this conversation's files that were on their way when the app last closed, failed,
    /// and removes what no file on its way owns any more: copies without a note, notes without
    /// a copy, half-written notes.
    async fn restore_uploads(&self) {
        let folder = self.media.join(UPLOADS);
        let Ok(mut entries) = tokio::fs::read_dir(&folder).await else { return };
        let (mut copies, mut notes) = (HashSet::new(), Vec::new());
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            match name.strip_suffix(".json") {
                Some(key) if convert::is_upload_key(key) => notes.push(key.to_owned()),
                None if convert::is_upload_key(&name) => {
                    copies.insert(name);
                }
                _ => {
                    let writing = name.strip_suffix(".tmp").is_some_and(|key| HELD_UPLOADS.locked().contains(key));
                    if !writing {
                        let _ = tokio::fs::remove_file(entry.path()).await;
                    }
                }
            }
        }
        let mut restored = Vec::new();
        for key in &notes {
            let note = tokio::fs::read(upload_note(&self.media, key)).await.ok();
            let note = note.and_then(|bytes| serde_json::from_slice::<UploadNote>(&bytes).ok());
            match note {
                Some(_) if HELD_UPLOADS.locked().contains(key) => {}
                Some(note) if copies.contains(key) => {
                    if note.conversation == self.jid.to_string() && hold_upload(key) {
                        restored.push((key.clone(), note));
                    }
                }
                _ => {
                    let _ = tokio::fs::remove_file(upload_note(&self.media, key)).await;
                }
            }
        }
        for key in copies.iter().filter(|key| !notes.contains(key)) {
            if !HELD_UPLOADS.locked().contains(key) {
                let _ = tokio::fs::remove_file(upload_path(&self.media, key)).await;
            }
        }
        if restored.is_empty() {
            return;
        }
        restored.sort_by_key(|(_, note)| note.timestamp_ms);
        let mut state = self.state.locked();
        for (key, note) in restored {
            state.uploads.push(Upload {
                path: upload_path(&self.media, &key),
                key,
                name: note.name,
                mime: note.mime,
                size: note.size,
                width: note.width,
                height: note.height,
                blurhash: note.blurhash,
                caption: note.caption,
                reply_to: note.reply_to.map(MessageId),
                timestamp_ms: note.timestamp_ms,
                failed: true,
                task: None,
            });
        }
    }

    /// Lets a file on its way go: its copy (unless already moved on), its note, its hold.
    async fn forget_upload(&self, key: &str) {
        let _ = tokio::fs::remove_file(upload_path(&self.media, key)).await;
        let _ = tokio::fs::remove_file(upload_note(&self.media, key)).await;
        release_upload(key);
    }

    /// Refuses a file the server won't take before anything is copied or uploaded.
    fn check_upload(&self, size: u64) -> Result<()> {
        let server = self.account.server_info();
        if server.upload_service.is_none() {
            // Every server lists disco#info once asked: until then, it's only not reachable yet.
            let asked = server.features.iter().any(|f| f == "http://jabber.org/protocol/disco#info");
            return Err(if asked { XeniaError::FilesUnavailable } else { XeniaError::ServerUnreachable });
        }
        match server.upload_max_bytes {
            Some(max_bytes) if size > max_bytes => Err(XeniaError::FileTooLarge { max_bytes }),
            _ => Ok(()),
        }
    }

    /// Uploads a queued file and sends it, showing it as sending meanwhile. A failure worth
    /// trying again leaves the row failed; one that isn't removes it and is returned.
    async fn run_upload(self: &Arc<Self>, key: &str) -> Result<()> {
        let task = {
            let mut state = self.state.locked();
            let upload = state.uploads.iter_mut().find(|u| u.key == key).ok_or(XeniaError::NotFound)?;
            if upload.task.as_ref().is_some_and(|t| !t.is_finished()) {
                return Ok(());
            }
            let shared = Arc::clone(self);
            let owned = key.to_owned();
            let task = crate::runtime::spawn(async move { shared.upload_and_send(&owned).await });
            upload.failed = false;
            upload.task = Some(task.abort_handle());
            task
        };
        self.dirty.notify_one();
        let outcome = match task.await {
            Ok(outcome) => outcome,
            // Deleted while it uploaded.
            Err(error) if error.is_cancelled() => return Ok(()),
            Err(error) => Err(XeniaError::generic(error)),
        };
        let Err(error) = outcome else { return Ok(()) };
        tracing::info!("An XMPP file wasn't sent: {error}");
        let removed = {
            let mut state = self.state.locked();
            let at = state.uploads.iter().position(|u| u.key == key);
            match at {
                Some(at) if is_final(&error) => Some(state.uploads.remove(at)),
                Some(at) => {
                    state.uploads[at].failed = true;
                    state.uploads[at].task = None;
                    None
                }
                None => None,
            }
        };
        self.dirty.notify_one();
        match removed {
            Some(upload) => {
                self.forget_upload(&upload.key).await;
                Err(error)
            }
            None if is_final(&error) => Err(error),
            None => Ok(()),
        }
    }

    async fn upload_and_send(&self, key: &str) -> Result<()> {
        let (path, name, mime, caption, reply_to, size) = {
            let state = self.state.locked();
            let u = state.uploads.iter().find(|u| u.key == key).ok_or(XeniaError::NotFound)?;
            (u.path.clone(), u.name.clone(), u.mime.clone(), u.caption.clone(), u.reply_to, u.size)
        };
        // Right after launch the server may not have said yet that it takes files: that's no
        // reason to give the file up.
        self.check_upload(size)?;
        let encrypted = self.account.encryption_state(&self.jid).await.map_err(convert::error)?.is_on();
        let attachment = if encrypted {
            self.account.upload_file_encrypted(&path, &name, &mime).await
        } else {
            self.account.upload_file(&path, &name, &mime).await
        }
        .map_err(convert::error)?;
        let url = attachment.url.clone();
        let options = SendOptions { reply_to, attachment: Some(attachment) };
        let sent = self
            .account
            .send_message(&self.jid, caption.as_deref().unwrap_or_default(), options)
            .await
            .map_err(|e| self.fail(e))?;
        // Already here: my own photo shows from this copy rather than downloading again.
        let _ = tokio::fs::rename(&path, self.media.join(super::download_name(&url))).await;
        self.forget_upload(key).await;
        {
            let mut state = self.state.locked();
            state.uploads.retain(|u| u.key != key);
            state.messages.insert(sent.id, sent);
        }
        self.dirty.notify_one();
        Ok(())
    }

    /// Stops a file on its way and forgets it.
    async fn cancel_upload(&self, key: &str) -> Result<()> {
        let upload = {
            let mut state = self.state.locked();
            let at = state.uploads.iter().position(|u| u.key == key).ok_or(XeniaError::NotFound)?;
            state.uploads.remove(at)
        };
        if let Some(task) = &upload.task {
            task.abort();
        }
        self.dirty.notify_one();
        self.forget_upload(&upload.key).await;
        Ok(())
    }

    /// Uploads a file (encrypted when the conversation is) and sends it with its caption.
    async fn send_file(
        &self,
        to: &Jid,
        path: &std::path::Path,
        name: &str,
        mime: &str,
        caption: Option<&str>,
        reply_to: Option<MessageId>,
    ) -> Result<()> {
        let encrypted = self.account.encryption_state(to).await.map_err(convert::error)?.is_on();
        let attachment = if encrypted {
            self.account.upload_file_encrypted(path, name, mime).await
        } else {
            self.account.upload_file(path, name, mime).await
        }
        .map_err(convert::error)?;
        let options = SendOptions { reply_to, attachment: Some(attachment) };
        self.account.send_message(to, caption.unwrap_or_default(), options).await.map(|_| ()).map_err(|e| self.fail(e))
    }
}

/// Copies a file on its way into the uploads folder, then writes its note: a note always has its
/// copy.
async fn keep_upload(media: &Path, key: &str, from: &str, note: &UploadNote) -> Result<()> {
    tokio::fs::create_dir_all(media.join(UPLOADS)).await?;
    tokio::fs::copy(from, upload_path(media, key)).await?;
    let bytes = serde_json::to_vec(note).map_err(XeniaError::generic)?;
    let draft = media.join(UPLOADS).join(format!("{key}.tmp"));
    tokio::fs::write(&draft, bytes).await?;
    tokio::fs::rename(&draft, upload_note(media, key)).await?;
    Ok(())
}

fn body_of(message: &ComposedMessage) -> String {
    if message.is_emote { format!("/me {}", message.body.trim()) } else { message.body.trim().to_owned() }
}

#[async_trait]
impl TimelineEngine for XmppTimeline {
    async fn load_older(&self) {
        let shared = &self.shared;
        if shared.paginating.swap(true, Ordering::AcqRel) {
            return;
        }
        if shared.state.locked().at_start {
            shared.paginating.store(false, Ordering::Release);
            return;
        }
        shared.state.locked().loading_older = true;
        shared.publish_now();
        shared.load_page_before().await;
        shared.state.locked().loading_older = false;
        shared.paginating.store(false, Ordering::Release);
        shared.dirty.notify_one();
    }

    async fn load_newer(&self) {
        // Always live: the newest messages are already here.
    }

    async fn send(&self, message: ComposedMessage, reply_to: Option<String>) -> Result<()> {
        let shared = &self.shared;
        let reply_to = reply_to.as_deref().and_then(parse_row_id);
        let options = SendOptions { reply_to, attachment: None };
        let sent = shared.account.send_message(&shared.jid, &body_of(&message), options).await;
        sent.map(|_| ()).map_err(|e| shared.fail(e))
    }

    async fn edit(&self, row_id: String, message: ComposedMessage) -> Result<()> {
        let id = parse_row_id(&row_id).ok_or(XeniaError::NotFound)?;
        self.shared.account.correct_message(id, &body_of(&message)).await.map(|_| ()).map_err(|e| self.shared.fail(e))
    }

    async fn delete(&self, row_id: String) -> Result<()> {
        if let Some(key) = convert::parse_upload_row(&row_id) {
            return self.shared.cancel_upload(key).await;
        }
        let id = parse_row_id(&row_id).ok_or(XeniaError::NotFound)?;
        self.shared.account.retract_message(id).await.map_err(|e| self.shared.fail(e))
    }

    async fn toggle_reaction(&self, row_id: String, key: String) -> Result<()> {
        let message = self.shared.message(&row_id)?;
        let mut mine: Vec<String> =
            message.reactions.iter().filter(|r| r.includes_me).map(|r| r.emoji.clone()).collect();
        if let Some(at) = mine.iter().position(|e| *e == key) {
            mine.remove(at);
        } else {
            mine.push(key);
        }
        self.shared.account.react(message.id, &mine).await.map(|_| ()).map_err(|e| self.shared.fail(e))
    }

    async fn retry(&self, row_id: String) -> Result<()> {
        if let Some(key) = convert::parse_upload_row(&row_id) {
            return self.shared.run_upload(key).await;
        }
        let id = parse_row_id(&row_id).ok_or(XeniaError::NotFound)?;
        self.shared.account.retry_message(id).await.map(|_| ()).map_err(|e| self.shared.fail(e))
    }

    async fn set_pinned(&self, _row_id: String, _pinned: bool) -> Result<()> {
        Err(XeniaError::Unsupported)
    }

    async fn set_typing(&self, typing: bool) {
        let shared = &self.shared;
        let send = {
            let mut sent = shared.typing_sent.locked();
            match (typing, *sent) {
                (true, Some(at)) if at.elapsed() < TYPING_REFRESH => None,
                (true, _) => {
                    *sent = Some(Instant::now());
                    Some(ChatState::Composing)
                }
                (false, Some(_)) => {
                    *sent = None;
                    Some(ChatState::Paused)
                }
                (false, None) => None,
            }
        };
        if let Some(state) = send {
            shared.account.send_chat_state(&shared.jid, state);
        }
    }

    async fn mark_read(&self) {
        let shared = &self.shared;
        let newest = shared.state.locked().messages.values().rev().find(|m| !m.is_outgoing).map(|m| m.id);
        let Some(newest) = newest else { return };
        {
            let mut last = shared.last_marked.locked();
            if last.is_some_and(|l| l >= newest) {
                return;
            }
            *last = Some(newest);
        }
        if let Err(error) = shared.account.mark_read(&shared.jid).await {
            tracing::info!("Couldn't mark an XMPP conversation read: {error}");
            *shared.last_marked.locked() = None;
        }
    }

    async fn send_attachment(&self, attachment: Attachment, reply_to: Option<String>) -> Result<()> {
        let shared = &self.shared;
        let size = tokio::fs::metadata(&attachment.path).await?.len();
        shared.check_upload(size)?;
        // The app removes its file once this returns: what's retried is a copy of its own.
        let key = uuid::Uuid::new_v4().simple().to_string();
        hold_upload(&key);
        let timestamp_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or_default();
        let note = UploadNote {
            conversation: shared.jid.to_string(),
            name: attachment.filename,
            mime: attachment.mimetype,
            size,
            width: attachment.width,
            height: attachment.height,
            blurhash: attachment.blurhash,
            caption: attachment.caption.map(|c| c.trim().to_owned()).filter(|c| !c.is_empty()),
            reply_to: reply_to.as_deref().and_then(parse_row_id).map(|id| id.0),
            timestamp_ms,
        };
        let path = upload_path(&shared.media, &key);
        if let Err(error) = keep_upload(&shared.media, &key, &attachment.path, &note).await {
            shared.forget_upload(&key).await;
            return Err(error);
        }
        shared.state.locked().uploads.push(Upload {
            key: key.clone(),
            path,
            name: note.name,
            mime: note.mime,
            size,
            width: note.width,
            height: note.height,
            blurhash: note.blurhash,
            caption: note.caption,
            reply_to: note.reply_to.map(MessageId),
            timestamp_ms,
            failed: false,
            task: None,
        });
        shared.run_upload(&key).await
    }

    async fn forward(&self, row_id: String, to_id: String) -> Result<()> {
        let shared = &self.shared;
        let message = shared.message(&row_id)?;
        let to = super::jid_of(&to_id)?;
        match &message.attachment {
            // Downloaded and uploaded again: an encrypted file's key must never travel in the
            // clear, and the target may not be encrypted.
            Some(file) => {
                let path = super::download(
                    &shared.account,
                    &convert::file_handle(message.id),
                    &shared.media,
                    super::MAX_DOWNLOAD_BYTES,
                )
                .await?;
                let name = file.name.clone().unwrap_or_else(|| "file".into());
                let mime = file.mime.clone().unwrap_or_else(|| "application/octet-stream".into());
                let caption = message.body.as_deref().filter(|b| *b != file.url);
                shared.send_file(&to, &path, &name, &mime, caption, None).await
            }
            None => {
                let body = message.body.clone().ok_or(XeniaError::NotFound)?;
                shared
                    .account
                    .send_message(&to, &body, SendOptions::default())
                    .await
                    .map(|_| ())
                    .map_err(|e| shared.fail(e))
            }
        }
    }

    fn editable_text(&self, row_id: String) -> Option<EditableText> {
        let message = self.shared.message(&row_id).ok()?;
        if !message.is_outgoing || message.attachment.is_some() || message.retraction.is_some() {
            return None;
        }
        Some(EditableText { text: message.body?, mentions: Vec::new() })
    }

    fn expand_notes(&self, group_id: String) {
        self.shared.state.locked().expanded.insert(group_id);
        self.shared.dirty.notify_one();
    }
}
