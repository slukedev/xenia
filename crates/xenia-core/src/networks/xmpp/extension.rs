//! XMPP accounts in the app's extensions: the notification extensions and the share sheet.
//!
//! An extension opens the account's database without connecting. To fetch what a push woke it
//! for, or to send, it connects for a moment, and only while it holds the account's session
//! lock (see `session.rs`): the app lets go of it whenever it's paused. When the app holds it
//! (it's running and in front) the extension gives up at once and the push shows its generic
//! words; the app has the message and announces it itself.
//!
//! Fetching connects (the engine catches up on the archive from its last cursor, bounded by
//! `MAX_MAM_PAGES`, and decrypts OMEMO as messages arrive), waits for the catch-up to finish or
//! a short deadline, disconnects cleanly, and words what arrived with the same
//! `IncomingMessage` records the app uses.

use std::{path::PathBuf, sync::Arc, time::Duration};

use tokio::sync::broadcast::error::RecvError;
use xenia_xmpp::{BareJid, ConversationKind, Jid, Message, SendOptions, XmppAccount, XmppEvent};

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

/// An XMPP account opened by an extension.
pub(crate) struct XmppExtension {
    pub label: AccountLabel,
    account: XmppAccount,
    folder: PathBuf,
    media: PathBuf,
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
    Ok(Some(XmppExtension { media: session::media_folder(config, &label.id), label, account, folder }))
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

    /// Takes the account and connects, or `None` when the app holds it or the server can't be
    /// reached in time.
    async fn connect(&self) -> Option<Connected<'_>> {
        let lock = SessionLock::acquire(&self.folder, LOCK_WAIT).await?;
        match tokio::time::timeout(CONNECT_WAIT, self.account.connect()).await {
            Ok(Ok(())) => Some(Connected { account: &self.account, _lock: lock }),
            Ok(Err(error)) => {
                tracing::info!("An extension couldn't connect an XMPP account: {error}");
                self.account.disconnect().await;
                None
            }
            Err(_) => {
                self.account.disconnect().await;
                None
            }
        }
    }

    /// Connects briefly, catches up and words what arrived.
    pub(crate) async fn fetch(&self, rooms_notify_for_all: bool) -> FetchedMessages {
        let mut events = self.account.subscribe();
        let Some(session) = self.connect().await else {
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
            if conversation.unread_count == 0 {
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
        let path = super::download(&self.account, handle, &self.media).await?;
        tokio::fs::read(&path).await.map_err(XeniaError::from)
    }

    /// Sends text, and files after it, connected for as long as it takes. The conversation stays
    /// as read or unread as it was.
    pub(crate) async fn send(
        &self,
        id: &str,
        steps: &[crate::share::Step],
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<()> {
        let jid = Jid::new(id).map_err(|_| XeniaError::NotFound)?;
        let session = self.connect().await.ok_or(XeniaError::ServerUnreachable)?;
        let outcome = self.send_steps(&jid, steps, progress).await;
        session.close().await;
        outcome
    }

    async fn send_steps(
        &self,
        jid: &Jid,
        steps: &[crate::share::Step],
        progress: &(dyn Fn(usize) + Send + Sync),
    ) -> Result<()> {
        let me = self.me().clone();
        let encrypted =
            self.account.encryption_state(jid).await.map_err(convert::error)? == xenia_xmpp::EncryptionState::On;
        for (index, step) in steps.iter().enumerate() {
            let sent = match step {
                crate::share::Step::Text(text) => self.account.send_message(jid, text, SendOptions::default()).await,
                crate::share::Step::File(file) => {
                    let path = std::path::Path::new(&file.path);
                    let attachment = if encrypted {
                        self.account.upload_file_encrypted(path, &file.filename, &file.mimetype).await
                    } else {
                        self.account.upload_file(path, &file.filename, &file.mimetype).await
                    }
                    .map_err(convert::error)?;
                    let caption = file.caption.clone().unwrap_or_default();
                    self.account
                        .send_message(jid, &caption, SendOptions { reply_to: None, attachment: Some(attachment) })
                        .await
                }
            };
            let record = sent.map_err(|e| convert::error_for(&me, e))?;
            self.wait_until_sent(record.id).await;
            progress(index + 1);
        }
        Ok(())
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
