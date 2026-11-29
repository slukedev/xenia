//! Sharing from other apps: the iOS share extension opens every signed-in account without
//! syncing, lists their conversations from the stores, and sends what was shared to one of them.
//!
//! A share extension lives under a tight memory ceiling, and the SDK holds a file in memory (and
//! an encrypted copy of it) while it uploads. Anything too large to send from there is handed to
//! the app instead: copied into an outbox beside the stores, which the app sends through its send
//! queue the next time it starts or comes back. A share that fails partway can be tried again, or
//! handed over, without sending what already went a second time.
//!
//! XMPP accounts hand over too, when the app is running the account's session (see
//! `networks::xmpp::session`): shares, and replies typed into a notification. The app sends
//! them when the account next connects, when the extension tells it (`Messenger::send_handed_off`)
//! or, at the latest, when it next looks at the outbox while connected. Encryption is decided
//! when the app sends, as for anything typed in the app, so an encrypted conversation stays
//! encrypted. The outbox is in the protected data folder, readable by this user only (0700
//! folders, 0600 files).

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use async_trait::async_trait;

use eyeball::SharedObservable;
use matrix_sdk::{
    Client, Room, RoomState, TransmissionProgress,
    attachment::AttachmentConfig,
    ruma::{OwnedRoomId, RoomId, events::room::message::RoomMessageEventContent},
};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::{
    accounts::{AccountLabel, saved_accounts, saved_session},
    error::{Result, XeniaError},
    ids::{AccountId, ConversationRef, Network},
    platform::{ClientConfig, SecretStore},
    rooms::{rules::matches_query, summary::room_name},
    runtime::run,
    session::{Process, Server, build_client, lock_crypto_store},
    sync::MutexExt,
    text::compose_message,
    timeline::{Attachment, AttachmentParts, attachment_parts, message_content},
};

/// The largest file the share extension uploads itself. The SDK keeps the file and its encrypted
/// copy in memory while it uploads, and the extension has about 120 MB in all, most of it taken by
/// the client; anything larger goes to the app.
pub(crate) const EXTENSION_UPLOAD_LIMIT: u64 = 15 * 1024 * 1024;

/// What a text step weighs in the progress, against a file's bytes.
const TEXT_WEIGHT: u64 = 1024;

/// Bumped when the outbox's manifest changes shape; an entry from another version is left for
/// the build that wrote it.
const OUTBOX_VERSION: u32 = 1;

/// A conversation to share to.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShareTarget {
    /// The account it's in, for its label (see `ShareSession::accounts`).
    pub account_id: AccountId,
    pub id: String,
    pub name: String,
    /// An `mxc://` URL: the room's photo, or the other person's for a chat.
    pub avatar_url: Option<String>,
    /// Picks the initials' color: the other person's ID for a chat, the room's otherwise.
    pub avatar_seed: String,
    /// A chat (drawn as a person) rather than a room.
    pub is_direct: bool,
    /// The other person in a one-to-one chat, for the system's share suggestions.
    pub dm_user_id: Option<String>,
    /// The latest activity, for ordering (0 when unknown).
    pub timestamp_ms: i64,
}

/// One thing shared from another app.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SharedItem {
    /// Text or a link.
    Text { text: String },
    /// A photo, video or file, already copied somewhere the core can read.
    File { attachment: Attachment },
}

/// How a share ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShareOutcome {
    /// Everything reached the server.
    Sent,
    /// What was left went to the app, which sends it the next time it opens.
    HandedOff,
}

/// Conversations whose name, address or other person matches `query`, in the order given.
#[uniffi::export]
pub fn filter_share_targets(targets: Vec<ShareTarget>, query: String) -> Vec<ShareTarget> {
    targets
        .into_iter()
        .filter(|t| matches_query(&query, &[&t.name, t.dm_user_id.as_deref().unwrap_or_default()]))
        .collect()
}

/// Whether the share extension can send these itself; if not, it hands them to the app, and the
/// sheet says so before anything is sent.
#[uniffi::export]
pub fn shares_from_extension(items: Vec<SharedItem>) -> bool {
    sends_in_extension(&with_sizes_on_disk(plan(items, "")))
}

/// The sizes the files have on disk, whatever the app guessed.
fn with_sizes_on_disk(steps: Vec<Step>) -> Vec<Step> {
    steps
        .into_iter()
        .map(|step| match step {
            Step::File(mut file) => {
                file.size = std::fs::metadata(&file.path).ok().map(|m| m.len()).or(file.size);
                Step::File(file)
            }
            text => text,
        })
        .collect()
}

/// Newest activity first, then by name, as the share sheet lists them.
pub(crate) fn order_targets(targets: &mut [ShareTarget]) {
    targets.sort_by(|a, b| b.timestamp_ms.cmp(&a.timestamp_ms).then_with(|| a.name.cmp(&b.name)));
}

/// One send in a share, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Text(String),
    File(Attachment),
}

/// What a share sends: the comment and any shared text or links as one message, then each file.
/// A single file with nothing but a comment carries the comment as its caption, the way a photo
/// sent from the composer does.
pub(crate) fn plan(items: Vec<SharedItem>, comment: &str) -> Vec<Step> {
    let comment = comment.trim();
    let mut texts = Vec::new();
    let mut files = Vec::new();
    for item in items {
        match item {
            SharedItem::Text { text } => {
                let text = text.trim();
                // A link often arrives twice: as a URL and as the page's text.
                if !text.is_empty() && !texts.iter().any(|t: &String| t == text) {
                    texts.push(text.to_owned());
                }
            }
            SharedItem::File { mut attachment } => {
                attachment.caption = None;
                files.push(attachment);
            }
        }
    }
    if texts.is_empty() && files.len() == 1 && !comment.is_empty() {
        let mut file = files.remove(0);
        file.caption = Some(comment.to_owned());
        return vec![Step::File(file)];
    }
    let mut message: Vec<&str> = Vec::new();
    if !comment.is_empty() {
        message.push(comment);
    }
    message.extend(texts.iter().map(String::as_str));
    let mut steps = Vec::new();
    if !message.is_empty() {
        steps.push(Step::Text(message.join("\n")));
    }
    steps.extend(files.into_iter().map(Step::File));
    steps
}

/// Whether the extension can send every file itself; otherwise the whole share goes to the app,
/// so its parts arrive in order.
pub(crate) fn sends_in_extension(steps: &[Step]) -> bool {
    steps.iter().all(|s| match s {
        Step::Text(_) => true,
        Step::File(file) => file.size.is_some_and(|size| size <= EXTENSION_UPLOAD_LIMIT),
    })
}

fn weight(step: &Step) -> u64 {
    match step {
        Step::Text(_) => TEXT_WEIGHT,
        Step::File(file) => file.size.unwrap_or(0).max(1),
    }
}

// MARK: The extension's session

/// Every signed-in account, opened by the share extension without syncing. One per extension
/// process.
#[derive(uniffi::Object)]
pub struct ShareSession {
    accounts: Vec<ShareAccount>,
    outbox: PathBuf,
}

struct ShareAccount {
    label: AccountLabel,
    backend: ShareBackend,
}

/// How an account sends: a Matrix client from the stores, or an XMPP account that connects
/// for as long as a share takes.
enum ShareBackend {
    Matrix { client: Client, me: String },
    Xmpp(Arc<crate::networks::xmpp::extension::XmppExtension>),
}

impl Drop for ShareSession {
    fn drop(&mut self) {
        // The stores close on the runtime (see `PushDecoder`).
        let clients: Vec<Client> = self
            .accounts
            .iter()
            .filter_map(|a| match &a.backend {
                ShareBackend::Matrix { client, .. } => Some(client.clone()),
                ShareBackend::Xmpp(_) => None,
            })
            .collect();
        crate::runtime::spawn(async move { drop(clients) });
    }
}

/// Opens every signed-in account for the share extension, or `None` when none is signed in. An
/// account whose stores won't open just now is left out; if none opens, the first failure is
/// the answer.
#[uniffi::export]
pub async fn open_share_session(
    config: ClientConfig,
    secrets: Arc<dyn SecretStore>,
) -> Result<Option<Arc<ShareSession>>> {
    crate::client::init_tracing();
    run(async move {
        let process = Process::ShareExtension;
        let mut accounts = Vec::new();
        let mut first_failure = None;
        for label in saved_accounts(Arc::clone(&secrets)) {
            if label.network == Network::Xmpp {
                let reach = crate::networks::xmpp::session::Reach::default();
                match crate::networks::xmpp::extension::open(&config, &secrets, label.clone(), &reach).await {
                    Ok(Some(xmpp)) => {
                        accounts.push(ShareAccount { label, backend: ShareBackend::Xmpp(Arc::new(xmpp)) })
                    }
                    Ok(None) => {}
                    Err(error) => {
                        warn!("An account couldn't be opened for sharing: {error}");
                        first_failure.get_or_insert(error);
                    }
                }
                continue;
            }
            let Some(stored) = saved_session(secrets.as_ref(), &label.id) else { continue };
            // Never makes keys for a session whose store is gone; the app signs it out.
            if !crate::session::has_crypto_store(&config, &stored.folder).await {
                continue;
            }
            let opened = async {
                let client = build_client(
                    &config,
                    Server::Url(&stored.homeserver_url),
                    &stored.folder,
                    &stored.passphrase,
                    process,
                )
                .await?;
                client.restore_session(stored.session.clone()).await?;
                lock_crypto_store(&client, process).await?;
                let me = client.user_id().ok_or(XeniaError::NotSignedIn)?.to_string();
                Ok::<_, XeniaError>((client, me))
            }
            .await;
            match opened {
                Ok((client, me)) => accounts.push(ShareAccount { label, backend: ShareBackend::Matrix { client, me } }),
                Err(error) => {
                    warn!("An account couldn't be opened for sharing: {error}");
                    first_failure.get_or_insert(error);
                }
            }
        }
        match (accounts.is_empty(), first_failure) {
            (true, Some(error)) => Err(error),
            (true, None) => Ok(None),
            (false, _) => Ok(Some(Arc::new(ShareSession { accounts, outbox: outbox_dir(&config.data_dir) }))),
        }
    })
    .await
}

impl ShareSession {
    fn account(&self, id: &AccountId) -> Result<&ShareAccount> {
        self.accounts.iter().find(|a| a.label.id == *id).ok_or(XeniaError::UnknownAccount)
    }
}

#[uniffi::export]
impl ShareSession {
    /// The accounts the sheet lists conversations from, in the app's order: labels for the
    /// targets when there's more than one.
    pub fn accounts(&self) -> Vec<AccountLabel> {
        self.accounts.iter().map(|a| a.label.clone()).collect()
    }

    /// Every conversation something can be shared to, in every account, newest activity first,
    /// from what the stores already know (the extension doesn't sync).
    pub async fn conversations(self: Arc<Self>) -> Vec<ShareTarget> {
        let this = Arc::clone(&self);
        run(async move {
            let mut targets = Vec::new();
            for account in &this.accounts {
                match &account.backend {
                    ShareBackend::Matrix { client, .. } => {
                        for room in client.joined_rooms() {
                            if room.is_space() || room.is_tombstoned() {
                                continue;
                            }
                            targets.push(target(&account.label.id, &room).await);
                        }
                    }
                    ShareBackend::Xmpp(xmpp) => targets.extend(xmpp.share_targets().await),
                }
            }
            order_targets(&mut targets);
            targets
        })
        .await
    }

    /// A square avatar, `size_px` on a side, from one account's server.
    pub async fn load_avatar(self: Arc<Self>, account_id: AccountId, mxc_url: String, size_px: u32) -> Result<Vec<u8>> {
        match &self.account(&account_id)?.backend {
            ShareBackend::Matrix { client, .. } => {
                let client = client.clone();
                run(async move { crate::media::avatar_bytes(&client, mxc_url, size_px).await }).await
            }
            ShareBackend::Xmpp(xmpp) => {
                let xmpp = Arc::clone(xmpp);
                run(async move { xmpp.load(&mxc_url).await }).await
            }
        }
    }

    /// Gets a share ready to send to a conversation: the comment typed above it, then the items.
    pub fn prepare(
        &self,
        conversation: ConversationRef,
        items: Vec<SharedItem>,
        comment: String,
    ) -> Result<Arc<PendingShare>> {
        let account = self.account(&conversation.account_id)?;
        let steps = with_sizes_on_disk(plan(items, &comment));
        if steps.is_empty() {
            return Err(XeniaError::generic("nothing to share"));
        }
        let total = steps.iter().map(weight).sum();
        let (destination, sends_here) = match &account.backend {
            ShareBackend::Matrix { client, me } => (
                Destination::Matrix {
                    client: client.clone(),
                    me: me.clone(),
                    room_id: RoomId::parse(&conversation.id)?,
                },
                sends_in_extension(&steps),
            ),
            // Uploads stream from the file, so any size goes from here.
            ShareBackend::Xmpp(xmpp) => (Destination::Xmpp { account: Arc::clone(xmpp), id: conversation.id }, true),
        };
        Ok(Arc::new(PendingShare {
            account_id: account.label.id.clone(),
            destination,
            outbox: self.outbox.clone(),
            sends_here,
            steps,
            total,
            state: Mutex::new(ShareState::default()),
            sending: tokio::sync::Mutex::new(()),
        }))
    }
}

async fn target(account_id: &AccountId, room: &Room) -> ShareTarget {
    let is_direct = room.is_direct().await.unwrap_or(false);
    let heroes = if is_direct { room.heroes().await } else { Vec::new() };
    let hero = heroes.first();
    let is_dm = room.compute_is_dm().await.unwrap_or(false);
    ShareTarget {
        account_id: account_id.clone(),
        id: room.room_id().to_string(),
        name: room_name(room, hero.and_then(|h| h.display_name.as_deref())),
        avatar_url: room.avatar_url().or_else(|| hero.and_then(|h| h.avatar_url.clone())).map(|u| u.to_string()),
        avatar_seed: hero.map(|h| h.user_id.to_string()).unwrap_or_else(|| room.room_id().to_string()),
        is_direct,
        dm_user_id: if is_dm { hero.map(|h| h.user_id.to_string()) } else { None },
        timestamp_ms: room.latest_event_timestamp().map(|t| i64::from(t.get())).unwrap_or(0),
    }
}

#[derive(Default)]
struct ShareState {
    /// The first step that hasn't reached the server.
    next: usize,
    /// The weight of the steps already sent.
    done: u64,
    /// The step being uploaded now.
    current: Option<SharedObservable<TransmissionProgress>>,
    handed_off: bool,
}

/// A share on its way to one conversation. Sending again after a failure picks up at the step
/// that failed.
#[derive(uniffi::Object)]
pub struct PendingShare {
    account_id: AccountId,
    destination: Destination,
    outbox: PathBuf,
    steps: Vec<Step>,
    total: u64,
    /// Every file is small enough to upload from the extension.
    sends_here: bool,
    state: Mutex<ShareState>,
    /// Held while sending or handing off, so the two never overlap.
    sending: tokio::sync::Mutex<()>,
}

/// Where a share goes.
enum Destination {
    Matrix { client: Client, me: String, room_id: OwnedRoomId },
    Xmpp { account: Arc<crate::networks::xmpp::extension::XmppExtension>, id: String },
}

impl Drop for PendingShare {
    fn drop(&mut self) {
        if let Destination::Matrix { client, .. } = &self.destination {
            let client = client.clone();
            crate::runtime::spawn(async move { drop(client) });
        }
    }
}

#[uniffi::export]
impl PendingShare {
    /// Nothing has reached the server yet, so the share can still be changed or dropped.
    pub fn nothing_sent(&self) -> bool {
        self.state.locked().next == 0
    }

    /// How far the share has got, from 0 to 1.
    pub fn progress(&self) -> f64 {
        let state = self.state.locked();
        let mut done = state.done as f64;
        if let (Some(current), Some(step)) = (&state.current, self.steps.get(state.next)) {
            let p = current.get();
            if p.total > 0 {
                done += weight(step) as f64 * (p.current as f64 / p.total as f64).min(1.0);
            }
        }
        if self.total == 0 { 0.0 } else { (done / self.total as f64).min(1.0) }
    }

    /// Sends what hasn't been sent yet, and returns once the server has all of it. A share too
    /// large for the extension is handed to the app instead, and so is one to an XMPP account
    /// the app is running (`HandedOff`): post the Darwin notification `dev.xenia.outbox` then,
    /// so a running app sends it at once (see `Messenger::send_handed_off`).
    pub async fn send(self: Arc<Self>) -> Result<ShareOutcome> {
        let this = Arc::clone(&self);
        run(async move {
            let _sending = this.sending.lock().await;
            if this.state.locked().handed_off {
                return Ok(ShareOutcome::HandedOff);
            }
            if !this.sends_here {
                this.write_to_outbox().await?;
                return Ok(ShareOutcome::HandedOff);
            }
            let (client, room_id) = match &this.destination {
                Destination::Matrix { client, room_id, .. } => (client, room_id),
                Destination::Xmpp { account, id } => {
                    let start = this.state.locked().next.min(this.steps.len());
                    let progress = |sent: usize| {
                        let mut state = this.state.locked();
                        state.next = start + sent;
                        state.done = this.steps[..state.next].iter().map(weight).sum();
                    };
                    return match account.send(id, &this.steps[start..], &progress).await? {
                        crate::networks::xmpp::extension::Delivery::Sent => Ok(ShareOutcome::Sent),
                        // The app is running the account: it sends the rest.
                        crate::networks::xmpp::extension::Delivery::AppHasSession => {
                            this.write_to_outbox().await?;
                            Ok(ShareOutcome::HandedOff)
                        }
                        // Tried again from the sheet, or handed to the app with `hand_off`.
                        crate::networks::xmpp::extension::Delivery::Unreachable => Err(XeniaError::ServerUnreachable),
                    };
                }
            };
            let room = client.get_room(room_id).ok_or(XeniaError::NotFound)?;
            if room.state() != RoomState::Joined {
                return Err(XeniaError::NotFound);
            }
            loop {
                let next = this.state.locked().next;
                let Some(step) = this.steps.get(next) else { return Ok(ShareOutcome::Sent) };
                let progress = SharedObservable::new(TransmissionProgress::default());
                this.state.locked().current = Some(progress.clone());
                let result = send_step(&room, step, progress).await;
                let mut state = this.state.locked();
                state.current = None;
                result?;
                state.next += 1;
                state.done += weight(step);
            }
        })
        .await
    }

    /// Hands what hasn't been sent yet to the app, which sends it the next time it opens.
    pub async fn hand_off(self: Arc<Self>) -> Result<()> {
        let this = Arc::clone(&self);
        run(async move {
            let _sending = this.sending.lock().await;
            this.write_to_outbox().await
        })
        .await
    }
}

impl PendingShare {
    async fn write_to_outbox(&self) -> Result<()> {
        let remaining = {
            let state = self.state.locked();
            if state.handed_off {
                return Ok(());
            }
            self.steps[state.next.min(self.steps.len())..].to_vec()
        };
        if !remaining.is_empty() {
            let (me, conversation) = match &self.destination {
                Destination::Matrix { me, room_id, .. } => (me.clone(), room_id.to_string()),
                Destination::Xmpp { account, id } => (account.me().to_string(), id.clone()),
            };
            write_entry(&self.outbox, &self.account_id, &me, &conversation, &remaining).await?;
        }
        self.state.locked().handed_off = true;
        Ok(())
    }
}

async fn send_step(room: &Room, step: &Step, progress: SharedObservable<TransmissionProgress>) -> Result<()> {
    match step {
        Step::Text(text) => {
            let message = compose_message(text.clone(), Vec::new());
            room.send(RoomMessageEventContent::from(message_content(&message))).await?;
        }
        Step::File(file) => {
            let data = tokio::fs::read(&file.path).await?;
            let (mime, config) = sdk_attachment(file).await;
            room.send_attachment(file.filename.clone(), &mime, data, config)
                .with_send_progress_observable(progress)
                .await?;
        }
    }
    Ok(())
}

async fn sdk_attachment(file: &Attachment) -> (mime::Mime, AttachmentConfig) {
    let AttachmentParts { mime, info, caption, thumbnail } = attachment_parts(file).await;
    (mime, AttachmentConfig { info: Some(info), caption, thumbnail, ..Default::default() })
}

// MARK: The outbox

/// Beside the stores, in the app group, where both processes can reach it.
pub(crate) fn outbox_dir(data_dir: &str) -> PathBuf {
    Path::new(data_dir).join("outbox")
}

/// An entry still being written starts with this, so the app never reads half of one.
const PARTIAL_PREFIX: &str = ".partial-";
const MANIFEST: &str = "manifest.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    /// The account that shared it, which alone sends it. Entries written before Xenia had
    /// accounts have none: they're the account whose `user_id` matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_id: Option<AccountId>,
    user_id: String,
    room_id: String,
    steps: Vec<StoredStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StoredStep {
    Text {
        text: String,
    },
    File {
        /// The file's name inside the entry's folder.
        file: String,
        filename: String,
        mimetype: String,
        size: Option<u64>,
        width: Option<u32>,
        height: Option<u32>,
        duration_ms: Option<u64>,
        blurhash: Option<String>,
        caption: Option<String>,
        thumbnail: Option<String>,
    },
}

impl StoredStep {
    fn into_step(self, folder: &Path) -> Step {
        match self {
            StoredStep::Text { text } => Step::Text(text),
            StoredStep::File {
                file,
                filename,
                mimetype,
                size,
                width,
                height,
                duration_ms,
                blurhash,
                caption,
                thumbnail,
            } => Step::File(Attachment {
                path: folder.join(file).to_string_lossy().into_owned(),
                filename,
                mimetype,
                size,
                width,
                height,
                duration_ms,
                blurhash,
                caption,
                thumbnail_path: thumbnail.map(|t| folder.join(t).to_string_lossy().into_owned()),
            }),
        }
    }
}

/// Readable by this user only: what's in the outbox may be meant for an encrypted conversation.
#[cfg(unix)]
async fn private(path: &Path, folder: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if folder { 0o700 } else { 0o600 };
    tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).await
}

#[cfg(not(unix))]
async fn private(_path: &Path, _folder: bool) -> std::io::Result<()> {
    Ok(())
}

/// Copies the steps' files into a new outbox entry and writes its manifest, then makes it visible
/// to the app in one rename.
pub(crate) async fn write_entry(
    outbox: &Path,
    account_id: &AccountId,
    user_id: &str,
    room_id: &str,
    steps: &[Step],
) -> Result<()> {
    let name = format!("{:013}-{}", chrono::Utc::now().timestamp_millis(), uuid::Uuid::new_v4().simple());
    let partial = outbox.join(format!("{PARTIAL_PREFIX}{name}"));
    tokio::fs::create_dir_all(&partial).await?;
    let result = async {
        private(outbox, true).await?;
        private(&partial, true).await?;
        let mut stored = Vec::new();
        for (index, step) in steps.iter().enumerate() {
            stored.push(match step {
                Step::Text(text) => StoredStep::Text { text: text.clone() },
                Step::File(file) => {
                    let copied = format!("{index}-file");
                    tokio::fs::copy(&file.path, partial.join(&copied)).await?;
                    private(&partial.join(&copied), false).await?;
                    let thumbnail = match &file.thumbnail_path {
                        Some(path) => {
                            let name = format!("{index}-thumbnail");
                            // A poster frame that can't be copied is left out, as when sending.
                            match tokio::fs::copy(path, partial.join(&name)).await {
                                Ok(_) => {
                                    private(&partial.join(&name), false).await?;
                                    Some(name)
                                }
                                Err(_) => None,
                            }
                        }
                        None => None,
                    };
                    StoredStep::File {
                        file: copied,
                        filename: file.filename.clone(),
                        mimetype: file.mimetype.clone(),
                        size: file.size,
                        width: file.width,
                        height: file.height,
                        duration_ms: file.duration_ms,
                        blurhash: file.blurhash.clone(),
                        caption: file.caption.clone(),
                        thumbnail,
                    }
                }
            });
        }
        let manifest = Manifest {
            version: OUTBOX_VERSION,
            account_id: Some(account_id.clone()),
            user_id: user_id.to_owned(),
            room_id: room_id.to_owned(),
            steps: stored,
        };
        let json = serde_json::to_vec(&manifest).map_err(XeniaError::generic)?;
        tokio::fs::write(partial.join(MANIFEST), json).await?;
        private(&partial.join(MANIFEST), false).await?;
        tokio::fs::rename(&partial, outbox.join(&name)).await?;
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_dir_all(&partial).await;
    }
    result
}

/// The entries ready to send, oldest first. Ones still being written are skipped; ones abandoned
/// halfway (the extension was stopped) are removed after a day.
async fn ready_entries(outbox: &Path) -> Vec<PathBuf> {
    let Ok(mut read) = tokio::fs::read_dir(outbox).await else { return Vec::new() };
    let mut entries = Vec::new();
    while let Ok(Some(entry)) = read.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(PARTIAL_PREFIX) {
            let stale = entry
                .metadata()
                .await
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(24 * 60 * 60));
            if stale {
                let _ = tokio::fs::remove_dir_all(entry.path()).await;
            }
            continue;
        }
        if name.starts_with('.') {
            continue;
        }
        entries.push(entry.path());
    }
    entries.sort();
    entries
}

/// What an account should do with an outbox entry.
#[derive(Debug, PartialEq, Eq)]
enum EntryFate {
    Send,
    /// Unreadable: nothing in it will ever be sent.
    Discard,
    /// Another account's, or from another version of Xenia: left for it.
    Keep,
}

fn belongs_to(manifest: &Manifest, account: &AccountId, me: &str) -> bool {
    match &manifest.account_id {
        Some(owner) => owner == account,
        None => manifest.user_id == me,
    }
}

fn fate(manifest: Option<&Manifest>, account: &AccountId, me: &str) -> EntryFate {
    match manifest {
        None => EntryFate::Discard,
        Some(m) if m.version != OUTBOX_VERSION => EntryFate::Keep,
        Some(m) if belongs_to(m, account, me) => EntryFate::Send,
        Some(_) => EntryFate::Keep,
    }
}

async fn read_manifest(folder: &Path) -> Option<Manifest> {
    tokio::fs::read(folder.join(MANIFEST)).await.ok().and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

/// Removes what an account handed over and never sent, when the account goes: nobody else
/// would ever send it.
pub(crate) async fn discard_handed_off(data_dir: &str, account: &AccountId, me: &str) {
    for folder in ready_entries(&outbox_dir(data_dir)).await {
        if read_manifest(&folder).await.is_some_and(|m| m.version == OUTBOX_VERSION && belongs_to(&m, account, me)) {
            let _ = tokio::fs::remove_dir_all(&folder).await;
        }
    }
}

/// Accounts draining the outbox now, so each drains it once at a time.
static DRAINING: std::sync::Mutex<Vec<AccountId>> = std::sync::Mutex::new(Vec::new());

/// Where one account's handed-over entries go out.
#[async_trait]
pub(crate) trait Outgoing: Send + Sync {
    /// The conversation is still there to send to; an entry for one that's gone is dropped.
    async fn has_conversation(&self, id: &str) -> bool;
    /// Queues one step in the account's own send queue, from which it retries like any message.
    async fn queue(&self, id: &str, step: &Step) -> Result<()>;
}

struct MatrixOutgoing<'a>(&'a Client);

#[async_trait]
impl Outgoing for MatrixOutgoing<'_> {
    async fn has_conversation(&self, id: &str) -> bool {
        RoomId::parse(id).ok().and_then(|id| self.0.get_room(&id)).is_some_and(|r| r.state() == RoomState::Joined)
    }

    async fn queue(&self, id: &str, step: &Step) -> Result<()> {
        let room = self.0.get_room(&RoomId::parse(id)?).ok_or(XeniaError::NotFound)?;
        queue_step(&room, step).await
    }
}

/// Queues everything the share extension handed over for one Matrix account, in order, through
/// the send queue (so each appears in its conversation at once and retries like any message),
/// and removes each entry once queued. Run by the app when an account starts and when it comes
/// back. Other accounts' entries are left for them.
pub(crate) async fn send_handed_off(client: Client, data_dir: String, account: AccountId, me: String) {
    drain_handed_off(&MatrixOutgoing(&client), &data_dir, &account, &me).await;
}

/// Queues one account's handed-over entries through `out`, oldest first, once at a time.
/// Returns whether some of the account's entries are still waiting (they couldn't be sent).
pub(crate) async fn drain_handed_off(out: &dyn Outgoing, data_dir: &str, account: &AccountId, me: &str) -> bool {
    {
        let mut draining = DRAINING.locked();
        if draining.contains(account) {
            return false;
        }
        draining.push(account.clone());
    }
    let left = drain(out, data_dir, account, me).await;
    DRAINING.locked().retain(|a| a != account);
    left
}

/// When the outbox last changed (an entry arrived or went), for noticing new entries cheaply.
pub(crate) async fn outbox_changed_at(data_dir: &str) -> Option<std::time::SystemTime> {
    tokio::fs::metadata(outbox_dir(data_dir)).await.ok()?.modified().ok()
}

async fn drain(out: &dyn Outgoing, data_dir: &str, account: &AccountId, me: &str) -> bool {
    let outbox = outbox_dir(data_dir);
    for folder in ready_entries(&outbox).await {
        let manifest_path = folder.join(MANIFEST);
        let manifest = read_manifest(&folder).await;
        match fate(manifest.as_ref(), account, me) {
            EntryFate::Keep => continue,
            EntryFate::Discard => {
                let _ = tokio::fs::remove_dir_all(&folder).await;
                continue;
            }
            EntryFate::Send => {}
        }
        let Some(mut manifest) = manifest else { continue };
        if !out.has_conversation(&manifest.room_id).await {
            info!("Dropped a shared item for a conversation that's gone");
            let _ = tokio::fs::remove_dir_all(&folder).await;
            continue;
        }
        let mut stopped = false;
        while !manifest.steps.is_empty() {
            let step = manifest.steps[0].clone().into_step(&folder);
            if let Err(error) = out.queue(&manifest.room_id, &step).await {
                warn!("Couldn't queue a shared item, trying again later: {error}");
                stopped = true;
                break;
            }
            manifest.steps.remove(0);
            // What's queued is the send queue's now: an interruption here mustn't send it twice.
            if let Ok(json) = serde_json::to_vec(&manifest) {
                let _ = tokio::fs::write(&manifest_path, json).await;
            }
        }
        if stopped {
            return true;
        }
        let _ = tokio::fs::remove_dir_all(&folder).await;
    }
    false
}

async fn queue_step(room: &Room, step: &Step) -> Result<()> {
    let queue = room.send_queue();
    match step {
        Step::Text(text) => {
            let message = compose_message(text.clone(), Vec::new());
            let content = RoomMessageEventContent::from(message_content(&message));
            queue.send(content.into()).await.map_err(XeniaError::generic)?;
        }
        Step::File(file) => {
            let data = tokio::fs::read(&file.path).await?;
            let (mime, config) = sdk_attachment(file).await;
            queue.send_attachment(file.filename.clone(), mime, data, config).await.map_err(XeniaError::generic)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, size: Option<u64>) -> Attachment {
        Attachment {
            path: format!("/tmp/{name}"),
            filename: name.into(),
            mimetype: "image/jpeg".into(),
            size,
            width: None,
            height: None,
            duration_ms: None,
            blurhash: None,
            caption: Some("left over".into()),
            thumbnail_path: None,
        }
    }

    fn text(text: &str) -> SharedItem {
        SharedItem::Text { text: text.into() }
    }

    fn account(n: u8) -> AccountId {
        AccountId::parse(&format!("00000000-0000-4000-8000-00000000000{n}")).expect("a UUID")
    }

    fn target(id: &str, name: &str, timestamp_ms: i64) -> ShareTarget {
        ShareTarget {
            account_id: account(1),
            id: id.into(),
            name: name.into(),
            avatar_url: None,
            avatar_seed: id.into(),
            is_direct: false,
            dm_user_id: None,
            timestamp_ms,
        }
    }

    #[test]
    fn a_lone_file_takes_the_comment_as_its_caption() {
        let steps = plan(vec![SharedItem::File { attachment: file("a.jpg", Some(5)) }], "  Look  ");
        let mut expected = file("a.jpg", Some(5));
        expected.caption = Some("Look".into());
        assert_eq!(steps, vec![Step::File(expected)]);
    }

    #[test]
    fn text_goes_first_as_one_message_without_repeats() {
        let url = "https://example.org/a";
        let steps = plan(
            vec![
                text(url),
                SharedItem::File { attachment: file("a.jpg", Some(5)) },
                text(&format!(" {url} ")),
                text("  "),
            ],
            "Look",
        );
        let mut bare = file("a.jpg", Some(5));
        bare.caption = None;
        assert_eq!(steps, vec![Step::Text(format!("Look\n{url}")), Step::File(bare)]);
    }

    #[test]
    fn several_files_keep_the_comment_as_its_own_message() {
        let steps = plan(
            vec![
                SharedItem::File { attachment: file("a.jpg", Some(5)) },
                SharedItem::File { attachment: file("b.jpg", Some(5)) },
            ],
            "Two",
        );
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0], Step::Text("Two".into()));
        assert!(steps[1..].iter().all(|s| matches!(s, Step::File(f) if f.caption.is_none())));
        assert!(plan(vec![text(" ")], " ").is_empty());
    }

    #[test]
    fn large_or_unknown_files_go_to_the_app() {
        let small = Step::File(file("a.jpg", Some(EXTENSION_UPLOAD_LIMIT)));
        let large = Step::File(file("b.mov", Some(EXTENSION_UPLOAD_LIMIT + 1)));
        let unknown = Step::File(file("c.bin", None));
        assert!(sends_in_extension(&[Step::Text("hi".into()), small.clone()]));
        assert!(!sends_in_extension(&[small.clone(), large]));
        assert!(!sends_in_extension(&[small, unknown]));
    }

    #[test]
    fn targets_are_newest_first_and_found_by_name() {
        let mut targets = vec![target("!b", "Book club", 10), target("!a", "Alex", 30), target("!c", "Camp", 10)];
        order_targets(&mut targets);
        let names: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Alex", "Book club", "Camp"]);
        let found = filter_share_targets(targets.clone(), "club bo".into());
        assert_eq!(found.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["!b"]);
        assert_eq!(filter_share_targets(targets, " ".into()).len(), 3);
    }

    #[test]
    fn entries_belong_to_their_account_and_version() {
        let manifest = Manifest {
            version: OUTBOX_VERSION,
            account_id: Some(account(1)),
            user_id: "@me:x".into(),
            room_id: "!a:x".into(),
            steps: vec![],
        };
        assert_eq!(fate(Some(&manifest), &account(1), "@me:x"), EntryFate::Send);
        // Another account's waits for it, even one signed in as the same person.
        assert_eq!(fate(Some(&manifest), &account(2), "@me:x"), EntryFate::Keep);
        assert_eq!(fate(None, &account(1), "@me:x"), EntryFate::Discard);
        let newer = Manifest { version: OUTBOX_VERSION + 1, ..manifest.clone() };
        assert_eq!(fate(Some(&newer), &account(1), "@me:x"), EntryFate::Keep);
        // Written before accounts: the account signed in as its person sends it.
        let legacy = Manifest { account_id: None, ..manifest };
        assert_eq!(fate(Some(&legacy), &account(2), "@me:x"), EntryFate::Send);
        assert_eq!(fate(Some(&legacy), &account(1), "@other:x"), EntryFate::Keep);
    }

    #[tokio::test]
    async fn an_account_going_takes_only_its_own_entries() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_string_lossy().into_owned();
        let outbox = outbox_dir(&data);
        let steps = vec![Step::Text("hi".into())];
        write_entry(&outbox, &account(1), "@me:x", "!a:x", &steps).await.unwrap();
        write_entry(&outbox, &account(2), "@you:y", "!b:y", &steps).await.unwrap();
        discard_handed_off(&data, &account(1), "@me:x").await;
        let left = ready_entries(&outbox).await;
        assert_eq!(left.len(), 1);
        assert_eq!(read_manifest(&left[0]).await.and_then(|m| m.account_id), Some(account(2)));
    }

    #[tokio::test]
    async fn an_entry_appears_whole_with_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.jpg");
        std::fs::write(&source, b"jpeg").unwrap();
        let mut photo = file("photo.jpg", Some(4));
        photo.path = source.to_string_lossy().into_owned();
        photo.thumbnail_path = Some(dir.path().join("missing.jpg").to_string_lossy().into_owned());
        let outbox = dir.path().join("outbox");
        let steps = vec![Step::Text("Look".into()), Step::File(photo.clone())];
        write_entry(&outbox, &account(1), "@me:x", "!a:x", &steps).await.unwrap();

        // A half-written entry from a stopped extension is never read.
        std::fs::create_dir_all(outbox.join(format!("{PARTIAL_PREFIX}0-x"))).unwrap();
        let entries = ready_entries(&outbox).await;
        assert_eq!(entries.len(), 1);
        let folder = &entries[0];
        let manifest: Manifest = serde_json::from_slice(&std::fs::read(folder.join(MANIFEST)).unwrap()).unwrap();
        assert_eq!(manifest.room_id, "!a:x");
        let read: Vec<Step> = manifest.steps.into_iter().map(|s| s.into_step(folder)).collect();
        assert_eq!(read[0], Step::Text("Look".into()));
        let Step::File(copied) = &read[1] else { panic!("expected a file") };
        assert_eq!(std::fs::read(&copied.path).unwrap(), b"jpeg");
        assert_eq!(copied.filename, "photo.jpg");
        assert_eq!(copied.caption, photo.caption);
        // The poster frame couldn't be copied, so it's left out rather than failing the share.
        assert_eq!(copied.thumbnail_path, None);
    }

    /// Records what it was asked to send; fails on a step whose text is "fail".
    #[derive(Default)]
    struct Recorder {
        sent: Mutex<Vec<(String, String)>>,
        gone: Vec<String>,
    }

    #[async_trait]
    impl Outgoing for Recorder {
        async fn has_conversation(&self, id: &str) -> bool {
            !self.gone.iter().any(|g| g == id)
        }

        async fn queue(&self, id: &str, step: &Step) -> Result<()> {
            let Step::Text(text) = step else { return Err(XeniaError::Unsupported) };
            if text == "fail" {
                return Err(XeniaError::ServerUnreachable);
            }
            self.sent.locked().push((id.to_owned(), text.clone()));
            Ok(())
        }
    }

    #[tokio::test]
    async fn the_app_sends_its_accounts_entries_in_order_and_keeps_what_failed() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_string_lossy().into_owned();
        let outbox = outbox_dir(&data);
        let me = "me@x.org";
        let texts = |t: &[&str]| t.iter().map(|t| Step::Text((*t).into())).collect::<Vec<_>>();
        let entries = [
            (account(1), me, "bob@x.org", texts(&["one", "two"])),
            (account(2), "other@x.org", "carol@x.org", texts(&["theirs"])),
            (account(1), me, "gone@x.org", texts(&["lost"])),
            (account(1), me, "bob@x.org", texts(&["three", "fail", "four"])),
        ];
        for (owner, user, conversation, steps) in &entries {
            write_entry(&outbox, owner, user, conversation, steps).await.unwrap();
            // Entries are ordered by the millisecond they were written in.
            tokio::time::sleep(std::time::Duration::from_millis(3)).await;
        }
        let before = outbox_changed_at(&data).await;
        assert!(before.is_some());

        let out = Recorder { gone: vec!["gone@x.org".into()], ..Recorder::default() };
        assert!(drain_handed_off(&out, &data, &account(1), me).await, "something is left to retry");
        let sent: Vec<String> = out.sent.locked().iter().map(|(_, t)| t.clone()).collect();
        assert_eq!(sent, ["one", "two", "three"]);
        // Left: the other account's entry, and what failed (without what already went).
        let left = ready_entries(&outbox).await;
        assert_eq!(left.len(), 2);
        let kept = read_manifest(&left[1]).await.expect("manifest");
        assert_eq!(kept.steps.len(), 2, "{kept:?}");
        assert!(matches!(&kept.steps[0], StoredStep::Text { text } if text == "fail"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_outbox_is_readable_by_this_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.jpg");
        std::fs::write(&source, b"jpeg").unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut photo = file("photo.jpg", Some(4));
        photo.path = source.to_string_lossy().into_owned();
        let outbox = dir.path().join("outbox");
        write_entry(&outbox, &account(1), "me@x.org", "bob@x.org", &[Step::Text("secret".into()), Step::File(photo)])
            .await
            .unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&outbox), 0o700);
        let entry = &ready_entries(&outbox).await[0];
        assert_eq!(mode(entry), 0o700);
        for file in std::fs::read_dir(entry).unwrap() {
            assert_eq!(mode(&file.unwrap().path()), 0o600);
        }
    }
}
