//! XMPP accounts in the app's extensions: the notification extensions and the share sheet.
//!
//! An extension opens the account's database without connecting. To fetch what a push woke it
//! for, or to send, it connects for a moment, and only while it holds the account's session
//! lock (see `session.rs`): the app lets go of it whenever it's paused. When the app holds it
//! (it's running and in front) the extension gives up at once and the push shows its generic
//! words; the app has the message and announces it itself. What it would have sent goes to the
//! share outbox for the app instead (`Delivery::AppHasSession`), which sends it encrypted as
//! the conversation is (see `share.rs`).
//!
//! Fetching connects (the engine catches up on the archive from its last cursor, bounded by
//! `MAX_MAM_PAGES`, and decrypts OMEMO as messages arrive), waits for the catch-up to finish or
//! a short deadline, disconnects cleanly, and words what arrived with the same
//! `IncomingMessage` records the app uses. Messages another device has already read (its read
//! positions are fetched before the archive) aren't announced.

use std::{path::PathBuf, sync::Arc, time::Duration};

use tokio::sync::broadcast::error::RecvError;
use xenia_xmpp::{BareJid, ConversationKind, Jid, Message, MessageId, SendOptions, XmppAccount, XmppEvent};

use super::{
    convert,
    session::{self, Reach, SessionLock},
    state::LocalState,
};
use crate::{
    accounts::AccountLabel,
    content::Body,
    error::{Result, XeniaError},
    models::NotificationMode,
    notifications::{IncomingMessage, effective_mode, mode_notifies},
    platform::{ClientConfig, SecretStore},
    push::{NotificationLine, PushedMessage},
    share::ShareTarget,
    text::first_name,
};

/// How long an extension waits for the app to let go of the account.
const LOCK_WAIT: Duration = Duration::from_secs(2);
/// How long connecting may take in an extension.
const CONNECT_WAIT: Duration = Duration::from_secs(10);
/// How long the archive catch-up may take before the extension shows what it has.
const CATCH_UP_WAIT: Duration = Duration::from_secs(8);
/// After catching up, live offline messages still trickle in for a moment.
const SETTLE: Duration = Duration::from_millis(400);
/// Notifications one wake-up shows at most.
const MAX_ANNOUNCED: usize = 8;
/// How long a sent message may wait for the server's confirmation before disconnecting.
const SEND_WAIT: Duration = Duration::from_secs(10);

/// What a push wake-up fetched.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FetchedMessages {
    /// What arrived, oldest first, worded as the app's notifications are.
    pub messages: Vec<PushedMessage>,
    /// The account couldn't be fetched just now (the app holds it, or the server didn't answer
    /// in time): show the push's own generic words.
    pub gave_up: bool,
}

/// How a send from an extension went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// The server has it.
    Sent,
    /// The app is running the account's session: nothing was sent, and the app should get it.
    AppHasSession,
    /// The server couldn't be reached from here: nothing was sent.
    Unreachable,
}

/// An XMPP account opened by an extension.
pub(crate) struct XmppExtension {
    pub label: AccountLabel,
    account: XmppAccount,
    folder: PathBuf,
    media: PathBuf,
    /// The share outbox, for what the app sends instead.
    outbox: PathBuf,
}

impl Drop for XmppExtension {
    fn drop(&mut self) {
        // The engine's stores close on the runtime.
        let account = self.account.clone();
        crate::runtime::spawn(async move { drop(account) });
    }
}

/// Opens an XMPP account's stores for an extension, or `None` when it isn't signed in here.
pub(crate) async fn open(
    config: &ClientConfig,
    secrets: &Arc<dyn SecretStore>,
    label: AccountLabel,
    reach: &Reach,
) -> Result<Option<XmppExtension>> {
    let Some(jid) = session::saved(secrets.as_ref(), &label.id).and_then(|s| s.jid()) else { return Ok(None) };
    let engine = session::account_config(config, secrets, &label.id, jid, reach);
    let folder = engine.data_dir.clone();
    let account = XmppAccount::open(engine).await.map_err(convert::error)?;
    // The app's "Send read receipts", as it last saved it for the account.
    account.set_send_receipts(LocalState::open(&folder).await.get().send_receipts.unwrap_or(true));
    Ok(Some(XmppExtension {
        media: session::media_folder(config, &label.id),
        outbox: crate::share::outbox_dir(&config.data_dir),
        label,
        account,
        folder,
    }))
}

/// Why an extension isn't connected.
enum NotConnected {
    /// The app holds the account's session.
    AppHasSession,
    /// The server couldn't be reached in time.
    Unreachable,
}

/// The session, connected while the lock is held.
struct Connected<'a> {
    account: &'a XmppAccount,
    _lock: SessionLock,
}

impl Connected<'_> {
    async fn close(self) {
        self.account.disconnect().await;
    }
}

impl XmppExtension {
    pub(crate) fn me(&self) -> &BareJid {
        self.account.jid()
    }

    #[cfg(test)]
    pub(crate) fn sends_receipts(&self) -> bool {
        self.account.sends_receipts()
    }

    /// Takes the account and connects, unless the app holds it or the server can't be reached
    /// in time.
    async fn connect(&self) -> std::result::Result<Connected<'_>, NotConnected> {
        let lock = SessionLock::acquire(&self.folder, LOCK_WAIT).await.ok_or(NotConnected::AppHasSession)?;
        match tokio::time::timeout(CONNECT_WAIT, self.account.connect()).await {
            Ok(Ok(())) => Ok(Connected { account: &self.account, _lock: lock }),
            Ok(Err(error)) => {
                tracing::info!("An extension couldn't connect an XMPP account: {error}");
                self.account.disconnect().await;
                Err(NotConnected::Unreachable)
            }
            Err(_) => {
                self.account.disconnect().await;
                Err(NotConnected::Unreachable)
            }
        }
    }

    /// Connects briefly, catches up and words what arrived.
    pub(crate) async fn fetch(&self, rooms_notify_for_all: bool) -> FetchedMessages {
        let mut events = self.account.subscribe();
        let Ok(session) = self.connect().await else {
            return FetchedMessages { messages: Vec::new(), gave_up: true };
        };
        let me = self.me().clone();
        let mut arrived: Vec<Message> = Vec::new();
        let mut synced = false;
        let deadline = tokio::time::Instant::now() + CATCH_UP_WAIT;
        let mut settle_until: Option<tokio::time::Instant> = None;
        loop {
            let until = settle_until.unwrap_or(deadline).min(deadline);
            match tokio::time::timeout_at(until, events.recv()).await {
                Ok(Ok(XmppEvent::MessagesAdded { messages, .. })) => arrived.extend(messages),
                Ok(Ok(XmppEvent::HistorySynced { archive })) if archive == me => {
                    synced = true;
                    settle_until = Some(tokio::time::Instant::now() + SETTLE);
                }
                Ok(Ok(_)) => {}
                Ok(Err(RecvError::Lagged(_))) => {}
                Ok(Err(RecvError::Closed)) | Err(_) => break,
            }
        }
        session.close().await;
        let state = LocalState::open(&self.folder).await.get();
        let mut out = Vec::new();
        arrived.sort_by_key(|m| m.id);
        arrived.dedup_by_key(|m| m.id);
        for message in arrived.iter().filter(|m| !m.is_outgoing && m.retraction.is_none()) {
            let Ok(Some(conversation)) = self.account.conversation(&message.conversation).await else { continue };
            if message.timestamp_ms <= conversation.last_read_ms {
                // Read on another device meanwhile.
                continue;
            }
            let id = conversation.jid.to_string();
            let mode: Option<NotificationMode> = state.modes.get(&id).copied();
            out.push(self.pushed(message, &conversation, mode, rooms_notify_for_all).await);
        }
        let skip = out.len().saturating_sub(MAX_ANNOUNCED);
        let messages = out.into_iter().skip(skip).collect();
        FetchedMessages { messages, gave_up: !synced && arrived.is_empty() }
    }

    async fn pushed(
        &self,
        message: &Message,
        conversation: &xenia_xmpp::Conversation,
        mode: Option<NotificationMode>,
        rooms_notify_for_all: bool,
    ) -> PushedMessage {
        let kind = conversation.kind;
        let is_direct = kind != ConversationKind::Group;
        let contact = match kind {
            ConversationKind::Chat => self.account.contact(&conversation.jid.to_bare()).await.ok().flatten(),
            _ => None,
        };
        let room_name = convert::conversation_name(conversation, contact.as_ref().and_then(|c| c.nickname.as_deref()));
        let is_ping = !is_direct && convert::mentions_me(message, conversation.nick.as_deref());
        let is_quiet = !mode_notifies(effective_mode(mode, is_direct, false, rooms_notify_for_all), is_ping);
        let body = convert::body_of(message);
        let avatar = contact.as_ref().and_then(|c| convert::avatar_handle(&c.jid, c.avatar_hash.as_deref()));
        let sender_full_name = match kind {
            ConversationKind::Group => message.sender.nick.clone(),
            _ => Some(room_name.clone()),
        };
        let incoming = IncomingMessage {
            account_id: self.label.id.clone(),
            room_id: conversation.jid.to_string(),
            room_name,
            is_direct,
            sender_name: (!is_direct).then(|| first_name(message.sender.nick.as_deref().unwrap_or_default())),
            picture: matches!(body, Body::Image { .. }).then(|| convert::file_handle(message.id)),
            body,
            is_ping,
            timestamp_ms: message.timestamp_ms,
            avatar_url: avatar.clone(),
            avatar_seed: conversation.jid.to_string(),
            sender_id: Some(convert::sender_id(message, self.me(), kind)),
            sender_full_name,
            sender_avatar_url: if is_direct { avatar } else { None },
            event_id: Some(convert::row_id(message.id)),
        };
        PushedMessage { message: incoming, is_quiet }
    }

    /// The conversation's latest messages from the database, oldest first.
    pub(crate) async fn recent(&self, id: &str, limit: u32) -> Result<Vec<NotificationLine>> {
        let jid = Jid::new(id).map_err(|_| XeniaError::NotFound)?;
        let kind = self.account.conversation(&jid).await.map_err(convert::error)?.ok_or(XeniaError::NotFound)?.kind;
        let page = self.account.messages(&jid, None, limit.clamp(1, 50) as usize).await.map_err(convert::error)?;
        Ok(page
            .messages
            .iter()
            .filter(|m| m.retraction.is_none())
            .map(|m| NotificationLine {
                event_id: convert::row_id(m.id),
                sender_id: convert::sender_id(m, self.me(), kind),
                sender_name: m
                    .sender
                    .nick
                    .clone()
                    .or_else(|| m.sender.jid.as_ref().and_then(|j| j.node().map(|n| n.to_string())))
                    .unwrap_or_default(),
                is_you: m.is_outgoing,
                body: convert::body_of(m),
                timestamp_ms: m.timestamp_ms,
                picture: m.attachment.is_some().then(|| convert::file_handle(m.id)),
            })
            .collect())
    }

    /// A file or avatar for a notification.
    pub(crate) async fn load(&self, handle: &str) -> Result<Vec<u8>> {
        if let Some(jid) = convert::parse_avatar_handle(handle) {
            return self
                .account
                .avatar(&jid)
                .await
                .map_err(convert::error)?
                .map(|a| a.bytes)
                .ok_or(XeniaError::NotFound);
        }
        let path = super::download(&self.account, handle, &self.media, super::MAX_DOWNLOAD_BYTES).await?;
        tokio::fs::read(&path).await.map_err(XeniaError::from)
    }

    /// A photo's thumbnail for a notification, scaled down here like the app's (a notification
    /// extension has little memory for a whole photo).
    pub(crate) async fn thumbnail(&self, handle: &str, width_px: u32, height_px: u32) -> Result<Vec<u8>> {
        if convert::parse_avatar_handle(handle).is_some() {
            return self.load(handle).await;
        }
        let asked = super::Thumbnail { width_px, height_px, force: false };
        super::thumbnail(&self.account, handle, &self.media, asked).await
    }

    /// Sends text, and files after it, connected for as long as it takes. The conversation stays
    /// as read or unread as it was. When the app is running the account, nothing is sent here
    /// (`Delivery::AppHasSession`): the caller hands it to the app.
    pub(crate) async fn send(
        &self,
        id: &str,
        steps: &[crate::share::Step],
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<Delivery> {
        let jid = Jid::new(id).map_err(|_| XeniaError::NotFound)?;
        let session = match self.connect().await {
            Ok(session) => session,
            Err(NotConnected::AppHasSession) => return Ok(Delivery::AppHasSession),
            Err(NotConnected::Unreachable) => return Ok(Delivery::Unreachable),
        };
        let mut outcome = Ok(());
        for (index, step) in steps.iter().enumerate() {
            match send_step(&self.account, &jid, step).await {
                Ok(id) => {
                    self.wait_until_sent(id).await;
                    progress(index + 1);
                }
                Err(error) => {
                    outcome = Err(error);
                    break;
                }
            }
        }
        session.close().await;
        outcome.map(|()| Delivery::Sent)
    }

    /// Sends a reply typed into a notification, or hands it to the app when the app is running
    /// the account or the server can't be reached from here: the app sends it later. (A reply
    /// that failed once connected isn't handed over: the engine may already have it queued.)
    pub(crate) async fn reply(&self, id: &str, text: String) -> Result<()> {
        let steps = [crate::share::Step::Text(text)];
        match self.send(id, &steps, &|_| {}).await? {
            Delivery::Sent => Ok(()),
            Delivery::AppHasSession | Delivery::Unreachable => self.hand_off(id, &steps).await,
        }
    }

    /// Leaves steps in the outbox for the app.
    pub(crate) async fn hand_off(&self, id: &str, steps: &[crate::share::Step]) -> Result<()> {
        crate::share::write_entry(&self.outbox, &self.label.id, self.me().as_str(), id, steps).await
    }

    /// Waits (briefly) for the server to confirm a message, so disconnecting doesn't leave it
    /// for the app to send later. It's in the outbox either way.
    async fn wait_until_sent(&self, id: xenia_xmpp::MessageId) {
        let deadline = tokio::time::Instant::now() + SEND_WAIT;
        while tokio::time::Instant::now() < deadline {
            match self.account.message(id).await {
                Ok(Some(m))
                    if matches!(m.send_state, Some(xenia_xmpp::SendState::Acked | xenia_xmpp::SendState::Sent)) =>
                {
                    return;
                }
                Ok(Some(m)) if m.send_state == Some(xenia_xmpp::SendState::Failed) => return,
                _ => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }

    /// The conversations something can be shared to, from the database.
    pub(crate) async fn share_targets(&self) -> Vec<ShareTarget> {
        let conversations = self.account.conversations(0, 500).await.unwrap_or_default();
        let roster: std::collections::HashMap<BareJid, xenia_xmpp::Contact> =
            self.account.roster().await.unwrap_or_default().into_iter().map(|c| (c.jid.clone(), c)).collect();
        conversations
            .iter()
            .filter(|c| !c.archived)
            .map(|c| {
                let contact = roster.get(&c.jid.to_bare()).filter(|_| c.kind == ConversationKind::Chat);
                let is_direct = c.kind != ConversationKind::Group;
                ShareTarget {
                    account_id: self.label.id.clone(),
                    id: c.jid.to_string(),
                    name: convert::conversation_name(c, contact.and_then(|k| k.nickname.as_deref())),
                    avatar_url: contact.and_then(|k| convert::avatar_handle(&k.jid, k.avatar_hash.as_deref())),
                    avatar_seed: c.jid.to_string(),
                    is_direct,
                    dm_user_id: (c.kind == ConversationKind::Chat).then(|| c.jid.to_string()),
                    timestamp_ms: c.last_activity_ms,
                }
            })
            .collect()
    }
}

/// Sends one step of a share as the conversation is: a file goes up encrypted (AES-GCM, its key
/// in the OMEMO message) when the conversation is encrypted. Returns the message's id.
pub(crate) async fn send_step(account: &XmppAccount, jid: &Jid, step: &crate::share::Step) -> Result<MessageId> {
    let sent = match step {
        crate::share::Step::Text(text) => account.send_message(jid, text, SendOptions::default()).await,
        crate::share::Step::File(file) => {
            let encrypted = account.encryption_state(jid).await.map_err(convert::error)?.is_on();
            let path = std::path::Path::new(&file.path);
            let attachment = if encrypted {
                account.upload_file_encrypted(path, &file.filename, &file.mimetype).await
            } else {
                account.upload_file(path, &file.filename, &file.mimetype).await
            }
            .map_err(convert::error)?;
            let caption = file.caption.clone().unwrap_or_default();
            account.send_message(jid, &caption, SendOptions { reply_to: None, attachment: Some(attachment) }).await
        }
    };
    sent.map(|record| record.id).map_err(|e| convert::error_for(account.jid(), e))
}
