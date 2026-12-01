//! From xenia-xmpp's records to the view records every network hands the app. Pure functions,
//! unit tested: the list rows, timeline rows, previews, media handles, encryption and errors.

use std::collections::HashMap;

use xenia_xmpp::{
    BareJid, Conversation, ConversationKind, DeviceTrust, EncryptionError, Jid, Message, OmemoDevice, OmemoVersion,
    SendState as Wire, XmppError,
};

use crate::{
    content::{Body, mentions_word, one_line},
    error::XeniaError,
    ids::AccountId,
    models::{
        ConversationSummary, EncryptionProtocol, EncryptionState, NotificationMode, PreviewSender, RoomPreview,
        SendState,
    },
    network::{EncryptionIdentity, IdentityTrust},
    rooms::rules::{UnreadFacts, is_unread, scope_of, unread_kind},
    text::{first_name, is_jumbo_emoji, parse_styling, plain_text},
    timeline::{
        MediaInfo, MessageContent, Reaction, Reader, ReplyPreview, ReplyState, RunPosition, SenderTrust, TextKind,
        TimelineMessage,
    },
};

// MARK: Errors

/// What an engine failure means for the person.
pub(crate) fn error(error: XmppError) -> XeniaError {
    match error {
        XmppError::InvalidCredentials => XeniaError::InvalidCredentials,
        XmppError::AccountDisabled => XeniaError::UserDeactivated,
        XmppError::ServerUnreachable { .. } | XmppError::Timeout | XmppError::NotConnected => {
            XeniaError::ServerUnreachable
        }
        XmppError::CertificateInvalid { .. } => XeniaError::CertificateInvalid,
        XmppError::InsecureServer { .. } => XeniaError::InsecureServer,
        XmppError::NotFound => XeniaError::NotFound,
        XmppError::Forbidden { message } => XeniaError::Forbidden { message },
        XmppError::PasswordRequired => XeniaError::PasswordRequired,
        XmppError::TooLarge { max_bytes: Some(max_bytes) } => XeniaError::FileTooLarge { max_bytes },
        XmppError::TooLarge { max_bytes: None } => XeniaError::TooLarge,
        XmppError::RateLimited => XeniaError::RateLimited,
        XmppError::Unsupported { feature } if feature.starts_with("urn:xmpp:http:upload") => {
            XeniaError::FilesUnavailable
        }
        XmppError::Unsupported { .. } => XeniaError::Unsupported,
        XmppError::RegistrationClosed { .. } => XeniaError::RegistrationClosed,
        XmppError::UsernameTaken => XeniaError::UsernameTaken,
        XmppError::InvalidUsername { .. } => XeniaError::InvalidUsername,
        XmppError::WeakPassword { .. } => XeniaError::WeakPassword,
        XmppError::InviteInvalid => XeniaError::InviteInvalid,
        XmppError::Encryption(EncryptionError::UndecidedDevices { devices }) => XeniaError::UndecidedDevices {
            identities: devices
                .into_iter()
                .map(|d| EncryptionIdentity {
                    owner: d.jid.to_string(),
                    device_id: d.device_id.to_string(),
                    fingerprint: d.fingerprint.to_string(),
                    trust: IdentityTrust::NeedsDecision,
                    is_mine: false,
                    is_active: true,
                })
                .collect(),
        },
        XmppError::Encryption(EncryptionError::Engine { message }) => XeniaError::Generic { message },
        XmppError::Encryption(_) => XeniaError::EncryptionFailed,
        XmppError::NicknameConflict => XeniaError::Forbidden { message: "nickname in use".into() },
        XmppError::InvalidInput { message } => XeniaError::Generic { message },
        XmppError::Storage { message } | XmppError::Other { message } => XeniaError::Generic { message },
    }
}

/// `UndecidedDevices` from the engine, with whose devices are mine.
pub(crate) fn error_for(me: &BareJid, failure: XmppError) -> XeniaError {
    match error(failure) {
        XeniaError::UndecidedDevices { mut identities } => {
            for identity in &mut identities {
                identity.is_mine = identity.owner == me.as_str();
            }
            XeniaError::UndecidedDevices { identities }
        }
        other => other,
    }
}

// MARK: Encryption

pub(crate) fn encryption_state(state: xenia_xmpp::EncryptionState) -> EncryptionState {
    match state {
        xenia_xmpp::EncryptionState::On { version: OmemoVersion::V03 } => {
            EncryptionState::Encrypted { protocol: EncryptionProtocol::Omemo }
        }
        xenia_xmpp::EncryptionState::On { version: OmemoVersion::V2 } => {
            EncryptionState::Encrypted { protocol: EncryptionProtocol::Omemo2 }
        }
        xenia_xmpp::EncryptionState::Off => EncryptionState::NotEncrypted,
        xenia_xmpp::EncryptionState::Unavailable => EncryptionState::Unavailable,
    }
}

pub(crate) fn identity_trust(trust: Option<DeviceTrust>) -> IdentityTrust {
    match trust {
        // Never used yet: it gets blind trust, unless the owner has a verified device, when the
        // engine asks for a decision on first use.
        None | Some(DeviceTrust::BlindlyTrusted) => IdentityTrust::Undecided,
        Some(DeviceTrust::Verified) => IdentityTrust::Verified,
        Some(DeviceTrust::Distrusted) => IdentityTrust::Distrusted,
        Some(DeviceTrust::Undecided) => IdentityTrust::NeedsDecision,
    }
}

/// A device for the encryption screen; one whose bundle couldn't be read has no fingerprint and
/// isn't shown.
pub(crate) fn identity(owner: &BareJid, device: &OmemoDevice, is_mine: bool) -> Option<EncryptionIdentity> {
    Some(EncryptionIdentity {
        owner: owner.to_string(),
        device_id: device.device_id.to_string(),
        fingerprint: grouped(&device.fingerprint.as_ref()?.to_string()),
        trust: identity_trust(device.trust),
        is_mine,
        is_active: device.active,
    })
}

/// A fingerprint in groups of eight for reading aloud, as Conversations shows them.
pub(crate) fn grouped(fingerprint: &str) -> String {
    let clean: String = fingerprint.chars().filter(char::is_ascii_hexdigit).collect::<String>().to_uppercase();
    clean.as_bytes().chunks(8).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ")
}

// MARK: Handles

const FILE_PREFIX: &str = "xmpp-file:";
const AVATAR_PREFIX: &str = "xmpp-avatar:";

/// The handle the app loads a message's file with: the message, never the file's address (an
/// encrypted file's key is in its address).
pub(crate) fn file_handle(id: xenia_xmpp::MessageId) -> String {
    format!("{FILE_PREFIX}{}", id.0)
}

pub(crate) fn parse_file_handle(handle: &str) -> Option<xenia_xmpp::MessageId> {
    handle.strip_prefix(FILE_PREFIX)?.parse().ok().map(xenia_xmpp::MessageId)
}

/// The handle of someone's avatar. The hash makes a new photo a new handle, so caches refresh.
pub(crate) fn avatar_handle(jid: &BareJid, hash: Option<&str>) -> Option<String> {
    hash.map(|hash| format!("{AVATAR_PREFIX}{jid}#{hash}"))
}

pub(crate) fn parse_avatar_handle(handle: &str) -> Option<BareJid> {
    let rest = handle.strip_prefix(AVATAR_PREFIX)?;
    BareJid::new(rest.split('#').next()?).ok()
}

const ARCHIVE_PREFIX: &str = "xmpp-archive:";

/// The event ID of a message the server's search found and this device doesn't have yet: its
/// archive id, which a timeline opened on it pages back to.
pub(crate) fn archive_handle(archive_id: &str) -> String {
    format!("{ARCHIVE_PREFIX}{archive_id}")
}

pub(crate) fn parse_archive_handle(handle: &str) -> Option<&str> {
    handle.strip_prefix(ARCHIVE_PREFIX).filter(|id| !id.is_empty())
}

const UPLOAD_PREFIX: &str = "xmpp-upload:";

/// The handle of a file of mine still on its way: its copy in the media folder, by key.
pub(crate) fn upload_handle(key: &str) -> String {
    format!("{UPLOAD_PREFIX}{key}")
}

/// The key of an upload handle: a file name in the media folder, so nothing but hex.
pub(crate) fn parse_upload_handle(handle: &str) -> Option<&str> {
    handle.strip_prefix(UPLOAD_PREFIX).filter(|key| is_upload_key(key))
}

/// The row ID of a file of mine still on its way.
pub(crate) fn upload_row_id(key: &str) -> String {
    format!("u{key}")
}

pub(crate) fn parse_upload_row(row: &str) -> Option<&str> {
    row.strip_prefix('u').filter(|key| is_upload_key(key))
}

pub(crate) fn is_upload_key(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The row ID (and event ID) of a message.
pub(crate) fn row_id(id: xenia_xmpp::MessageId) -> String {
    format!("m{}", id.0)
}

pub(crate) fn parse_row_id(row: &str) -> Option<xenia_xmpp::MessageId> {
    row.strip_prefix('m')?.parse().ok().map(xenia_xmpp::MessageId)
}

// MARK: Messages

/// A message's attachment as what it is: photo, video, audio or other file.
enum FileKind {
    Image,
    Video,
    Audio,
    File,
}

fn file_kind(mime: Option<&str>, name: &str) -> FileKind {
    let mime =
        mime.map(str::to_owned).unwrap_or_else(|| mime_guess::from_path(name).first_or_octet_stream().to_string());
    match mime.split('/').next().unwrap_or_default() {
        "image" => FileKind::Image,
        "video" => FileKind::Video,
        "audio" => FileKind::Audio,
        _ => FileKind::File,
    }
}

fn file_name(message: &Message) -> String {
    let attachment = message.attachment.as_ref();
    attachment
        .and_then(|a| a.name.clone())
        .or_else(|| {
            let url = &attachment?.url;
            let path = url.split(['#', '?']).next()?;
            path.rsplit('/').next().filter(|n| !n.is_empty()).map(xenia_xmpp::limits::sanitize_file_name)
        })
        .unwrap_or_else(|| "file".into())
}

/// The words beside a file: the body, unless it's only the file's address (XEP-0066 senders
/// often put it there).
fn caption(message: &Message) -> Option<String> {
    let body = message.body.as_deref()?.trim();
    let url = message.attachment.as_ref().map(|a| a.url.as_str());
    (!body.is_empty() && Some(body) != url).then(|| body.to_owned())
}

fn emote(body: &str) -> Option<&str> {
    body.strip_prefix("/me ").map(str::trim_start)
}

/// Whether a message's file is a photo.
pub(crate) fn is_image(message: &Message) -> bool {
    message
        .attachment
        .as_ref()
        .is_some_and(|a| matches!(file_kind(a.mime.as_deref(), &file_name(message)), FileKind::Image))
}

/// What a message says, for previews, quotes and notifications.
pub(crate) fn body_of(message: &Message) -> Body {
    if message.retraction.is_some() {
        return Body::Deleted;
    }
    if message.encryption.is_some_and(|e| e.failed) {
        return Body::Encrypted;
    }
    if message.attachment.is_some() {
        let caption = caption(message).map(|c| one_line(&c));
        let name = file_name(message);
        let mime = message.attachment.as_ref().and_then(|a| a.mime.clone());
        return match file_kind(mime.as_deref(), &name) {
            FileKind::Image => Body::Image { caption },
            FileKind::Video => Body::Video { caption },
            FileKind::Audio => Body::Audio { caption },
            FileKind::File => Body::File { name, caption },
        };
    }
    match message.body.as_deref() {
        Some(body) => match emote(body) {
            Some(rest) => Body::Emote { text: one_line(rest) },
            None => Body::Text { text: one_line(&plain_text(&parse_styling(body))) },
        },
        None => Body::Unsupported,
    }
}

/// The message as the timeline draws it.
pub(crate) fn content_of(message: &Message) -> MessageContent {
    if message.retraction.is_some() {
        return MessageContent::Deleted;
    }
    match message.encryption {
        Some(e) if e.failed && e.retrying => return MessageContent::Encrypted,
        Some(e) if e.failed => return MessageContent::Undecryptable,
        _ => {}
    }
    if let Some(attachment) = &message.attachment {
        let filename = file_name(message);
        let source = file_handle(message.id);
        let caption = caption(message);
        let media = MediaInfo {
            source: source.clone(),
            thumbnail: None,
            width: 0,
            height: 0,
            blurhash: None,
            mimetype: attachment.mime.clone(),
            size: attachment.size,
            filename: filename.clone(),
        };
        return match file_kind(attachment.mime.as_deref(), &filename) {
            FileKind::Image => MessageContent::Image { media, caption },
            FileKind::Video => {
                let is_gif = attachment.mime.as_deref() == Some("image/gif");
                MessageContent::Video { media, duration_ms: None, caption, is_gif }
            }
            FileKind::Audio => MessageContent::Audio {
                source,
                filename,
                duration_ms: None,
                size: attachment.size,
                mimetype: attachment.mime.clone(),
                is_voice: false,
                caption,
            },
            FileKind::File => MessageContent::File {
                source,
                filename,
                size: attachment.size,
                mimetype: attachment.mime.clone(),
                caption,
            },
        };
    }
    let Some(body) = message.body.as_deref() else { return MessageContent::Unsupported };
    let (text, kind) = match emote(body) {
        Some(rest) => (rest, TextKind::Emote),
        None => (body, TextKind::Normal),
    };
    let blocks = parse_styling(text);
    let plain = plain_text(&blocks);
    let is_jumbo = kind == TextKind::Normal && is_jumbo_emoji(&plain);
    MessageContent::Text { blocks, plain, kind, is_jumbo }
}

pub(crate) fn send_state(state: Option<Wire>) -> SendState {
    match state {
        Some(Wire::Pending) => SendState::Sending,
        Some(Wire::Failed) => SendState::Failed,
        Some(Wire::Sent | Wire::Acked) | None => SendState::Sent,
    }
}

/// Who wrote a message, as the rows name people: me by my address; in rooms the room's stable
/// id for the sender (or the nickname); elsewhere the sender's address.
pub(crate) fn sender_id(message: &Message, me: &BareJid, kind: ConversationKind) -> String {
    if message.is_outgoing {
        return me.to_string();
    }
    match kind {
        ConversationKind::Group => match (&message.sender.occupant_id, &message.sender.nick) {
            (Some(occupant), _) => format!("occupant:{occupant}"),
            (None, Some(nick)) => nick.clone(),
            (None, None) => message.conversation.to_string(),
        },
        ConversationKind::Private => message.conversation.to_string(),
        ConversationKind::Chat => message
            .sender
            .jid
            .as_ref()
            .map(|j| j.to_string())
            .unwrap_or_else(|| message.conversation.to_bare().to_string()),
    }
}

/// What the rows need about the conversation and the people in it.
pub(crate) struct RowContext<'a> {
    pub me: &'a BareJid,
    /// My nickname in a room, for mentions.
    pub my_nick: Option<&'a str>,
    pub kind: ConversationKind,
    /// Names by sender ID (contacts' roster names; nicknames in rooms).
    pub names: &'a HashMap<String, String>,
    /// Avatar handles by sender ID.
    pub avatars: &'a HashMap<String, String>,
    /// The messages loaded, to quote replies from.
    pub loaded: &'a HashMap<xenia_xmpp::MessageId, Message>,
    /// The trust store's current word on the devices messages came from, by owner and device.
    /// A device missing here keeps the trust it had when its message arrived.
    pub device_trust: &'a DeviceTrustMap,
    /// The conversation is end-to-end encrypted: someone's unencrypted message stands out.
    pub encrypted: bool,
}

/// Each account's devices I've exchanged keys with, and how far I trust each.
pub(crate) type DeviceTrustMap = HashMap<BareJid, HashMap<u32, DeviceTrust>>;

impl RowContext<'_> {
    fn name(&self, sender_id: &str, message: Option<&Message>) -> String {
        if let Some(name) = self.names.get(sender_id) {
            return name.clone();
        }
        if let Some(nick) = message.and_then(|m| m.sender.nick.clone()) {
            return nick;
        }
        BareJid::new(sender_id)
            .ok()
            .and_then(|j| j.node().map(|n| n.to_string()))
            .unwrap_or_else(|| sender_id.trim_start_matches("occupant:").to_owned())
    }

    fn reader(&self, id: &str) -> Reader {
        Reader { user_id: id.to_owned(), name: self.name(id, None), avatar_url: self.avatars.get(id).cloned() }
    }
}

/// Whose OMEMO device a message came from: mine for what I sent (from another device), else the
/// sender's real address, when known.
pub(crate) fn device_owner(message: &Message, me: &BareJid) -> Option<BareJid> {
    if message.is_outgoing { Some(me.clone()) } else { message.sender.jid.clone() }
}

/// How far I trust the device a message came from: as the trust store says now, or as it said
/// when the message arrived.
pub(crate) fn sender_trust(message: &Message, me: &BareJid, current: &DeviceTrustMap) -> SenderTrust {
    let Some(encryption) = message.encryption.filter(|e| !e.failed) else { return SenderTrust::NotApplicable };
    let Some(device) = encryption.sender_device else { return SenderTrust::NotApplicable };
    let now = device_owner(message, me).and_then(|owner| current.get(&owner)?.get(&device).copied());
    match now.or(encryption.sender_trust) {
        Some(DeviceTrust::Verified) => SenderTrust::Verified,
        Some(DeviceTrust::BlindlyTrusted) => SenderTrust::Trusted,
        Some(DeviceTrust::Undecided) => SenderTrust::Unverified,
        Some(DeviceTrust::Distrusted) => SenderTrust::Untrusted,
        None => SenderTrust::Unknown,
    }
}

/// Whether a message mentions me: in rooms, my nickname as a word.
pub(crate) fn mentions_me(message: &Message, my_nick: Option<&str>) -> bool {
    !message.is_outgoing && message.body.as_deref().zip(my_nick).is_some_and(|(body, nick)| mentions_word(body, nick))
}

/// A file of mine still uploading, or that failed to.
pub(crate) struct UploadRow<'a> {
    pub key: &'a str,
    pub conversation: &'a Jid,
    pub name: &'a str,
    pub mime: &'a str,
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub blurhash: Option<&'a str>,
    pub caption: Option<&'a str>,
    pub reply_to: Option<xenia_xmpp::MessageId>,
    pub timestamp_ms: i64,
    pub failed: bool,
}

/// A file on its way as a row of mine, shown from its local copy: sending, or failed with
/// Retry and Delete.
pub(crate) fn upload_message(upload: &UploadRow<'_>, cx: &RowContext<'_>) -> TimelineMessage {
    let message = Message {
        id: xenia_xmpp::MessageId(0),
        conversation: upload.conversation.clone(),
        is_outgoing: true,
        sender: xenia_xmpp::Sender { jid: Some(cx.me.clone()), nick: cx.my_nick.map(str::to_owned), occupant_id: None },
        body: upload.caption.map(str::to_owned),
        attachment: Some(xenia_xmpp::Attachment {
            url: String::new(),
            name: Some(upload.name.to_owned()),
            mime: Some(upload.mime.to_owned()),
            size: Some(upload.size),
            description: None,
        }),
        timestamp_ms: upload.timestamp_ms,
        is_edited: false,
        retraction: None,
        reply_to: upload.reply_to.map(|id| xenia_xmpp::ReplyRef { id: String::new(), to: None, message: Some(id) }),
        reactions: Vec::new(),
        send_state: Some(if upload.failed { Wire::Failed } else { Wire::Pending }),
        delivered: false,
        displayed: false,
        encrypted: cx.encrypted,
        encryption: None,
        message_id: None,
        origin_id: None,
        stanza_id: None,
    };
    let mut row = timeline_message(&message, cx);
    row.id = upload_row_id(upload.key);
    row.event_id = None;
    row.sender_trust = SenderTrust::NotApplicable;
    (row.can_edit, row.can_reply, row.can_forward, row.can_redact) = (false, false, false, true);
    let source = upload_handle(upload.key);
    match &mut row.content {
        MessageContent::Image { media, .. } | MessageContent::Video { media, .. } => {
            media.source = source;
            media.width = upload.width.unwrap_or_default();
            media.height = upload.height.unwrap_or_default();
            media.blurhash = upload.blurhash.map(str::to_owned);
        }
        MessageContent::Audio { source: file, .. } | MessageContent::File { source: file, .. } => *file = source,
        _ => {}
    }
    row
}

/// A message as a timeline row, before layout.
pub(crate) fn timeline_message(message: &Message, cx: &RowContext<'_>) -> TimelineMessage {
    let author = sender_id(message, cx.me, cx.kind);
    let is_own = message.is_outgoing;
    let retracted = message.retraction.is_some();
    let state = if is_own { send_state(message.send_state) } else { SendState::Sent };
    let is_text = message.attachment.is_none() && message.body.is_some();
    let reactions = message
        .reactions
        .iter()
        .map(|r| Reaction {
            key: r.emoji.clone(),
            count: r.count,
            is_mine: r.includes_me,
            sender_names: r.senders.iter().filter(|s| s.as_str() != cx.me.as_str()).map(|s| cx.name(s, None)).collect(),
        })
        .collect();
    let reply = message.reply_to.as_ref().map(|reply| {
        let original = reply.message.and_then(|id| cx.loaded.get(&id));
        match original {
            Some(original) => {
                let sender = sender_id(original, cx.me, cx.kind);
                ReplyPreview {
                    event_id: row_id(original.id),
                    sender_name: Some(cx.name(&sender, Some(original))),
                    sender_id: Some(sender),
                    is_own: original.is_outgoing,
                    body: Some(body_of(original)),
                    state: ReplyState::Ready,
                }
            }
            None => ReplyPreview {
                event_id: reply.message.map(row_id).unwrap_or_else(|| reply.id.clone()),
                sender_id: reply.to.clone(),
                sender_name: reply.to.as_deref().map(|to| cx.name(to, None)),
                is_own: false,
                body: None,
                // Known here but not loaded yet: the timeline fetches it.
                state: if reply.message.is_some() { ReplyState::Loading } else { ReplyState::Unavailable },
            },
        }
    });
    let read_by = if is_own && message.displayed && cx.kind != ConversationKind::Group {
        vec![cx.reader(message.conversation.to_bare().as_str())]
    } else {
        Vec::new()
    };
    let sent = state == SendState::Sent;
    TimelineMessage {
        id: row_id(message.id),
        event_id: Some(row_id(message.id)),
        sender_name: cx.name(&author, Some(message)),
        sender_avatar_url: cx.avatars.get(&author).cloned(),
        sender_id: author,
        is_own,
        timestamp_ms: message.timestamp_ms,
        content: content_of(message),
        is_edited: message.is_edited && !retracted,
        mentions_me: mentions_me(message, cx.my_nick),
        send_state: state,
        sender_trust: if retracted {
            SenderTrust::NotApplicable
        } else if cx.encrypted && !message.is_outgoing && message.encryption.is_none() {
            SenderTrust::NotEncrypted
        } else {
            sender_trust(message, cx.me, cx.device_trust)
        },
        reactions,
        reply,
        thread: None,
        read_by,
        can_edit: is_own && !retracted && is_text && state != SendState::Failed,
        can_reply: !retracted && state != SendState::Failed,
        can_forward: !retracted && sent && (message.body.is_some() || message.attachment.is_some()),
        can_redact: is_own && !retracted,
        is_pinned: false,
        run: RunPosition { is_first: true, is_last: true },
        show_sender: false,
        delivery: None,
        seen: None,
        is_highlighted: false,
    }
}

// MARK: The list

/// What a conversation's list row needs besides the conversation.
pub(crate) struct SummaryInput<'a> {
    pub account_id: &'a AccountId,
    pub conversation: &'a Conversation,
    /// The contact's name or the room's, when the conversation has none.
    pub fallback_name: Option<String>,
    pub avatar_url: Option<String>,
    pub encryption: EncryptionState,
    /// Pinned (with its place), synced across the account's devices.
    pub pin: Option<Option<f64>>,
    /// Marked unread, synced across the account's devices.
    pub marked_unread: bool,
    /// This device's choices.
    pub mode: Option<NotificationMode>,
    pub draft: Option<String>,
    pub member_count: u64,
    /// A group anyone can join, or one that hides real addresses.
    pub is_public: bool,
    /// See `ConversationSummary::renames_only_for_me`.
    pub renames_only_for_me: bool,
    pub join_failed: bool,
}

/// The display name of a conversation.
pub(crate) fn conversation_name(conversation: &Conversation, fallback: Option<&str>) -> String {
    let named = conversation.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned);
    named
        .or_else(|| fallback.map(str::to_owned))
        .or_else(|| match conversation.kind {
            ConversationKind::Private => conversation.jid.resource().map(|r| r.to_string()),
            _ => conversation.jid.node().map(|n| n.to_string()),
        })
        .unwrap_or_else(|| conversation.jid.to_string())
}

pub(crate) fn summary(input: SummaryInput<'_>) -> ConversationSummary {
    let conversation = input.conversation;
    let id = conversation.jid.to_string();
    let is_direct = conversation.kind != ConversationKind::Group;
    let is_group = !is_direct;
    let name = conversation_name(conversation, input.fallback_name.as_deref());
    let my_nick = conversation.nick.as_deref();
    let last = conversation.last_message.as_ref();
    let mentions = last.is_some_and(|m| is_group && mentions_me(m, my_nick)) && conversation.unread_count > 0;
    let mode = input.mode;
    let is_muted = mode == Some(NotificationMode::Mute);
    let facts = UnreadFacts {
        is_invite: false,
        is_marked_unread: input.marked_unread,
        mention_count: u64::from(mentions),
        unread_count: u64::from(conversation.unread_count),
        is_muted,
    };
    let preview = match last {
        None => RoomPreview::Empty { is_encrypted: input.encryption.is_encrypted() },
        Some(message) => {
            let sender = match (message.is_outgoing, is_group) {
                (true, true) => Some(PreviewSender::You),
                (true, false) => None,
                (false, true) => {
                    let nick = message.sender.nick.clone().unwrap_or_default();
                    Some(PreviewSender::Other { first_name: first_name(&nick) })
                }
                (false, false) => None,
            };
            RoomPreview::Message {
                sender,
                body: body_of(message),
                mentions_me: is_group && mentions_me(message, my_nick),
                is_own: message.is_outgoing,
            }
        }
    };
    let last_send_state =
        last.filter(|m| m.is_outgoing).map(|m| send_state(m.send_state)).filter(|s| *s != SendState::Sent);
    let dm_user_id = (conversation.kind == ConversationKind::Chat).then(|| id.clone());
    ConversationSummary {
        account_id: input.account_id.clone(),
        version: 0,
        name,
        avatar_url: input.avatar_url,
        avatar_seed: id.clone(),
        dm_user_id,
        scope: scope_of(is_direct),
        is_direct,
        is_dm: is_direct,
        encryption: input.encryption,
        is_pinned: input.pin.is_some(),
        pin_order: input.pin.flatten(),
        is_low_priority: false,
        is_archived: conversation.archived,
        is_invite: false,
        is_public: is_group && input.is_public,
        inviter_name: None,
        topic: conversation.subject.clone().filter(|s| !s.trim().is_empty()),
        alias: is_group.then(|| id.clone()),
        member_count: if is_direct { 2 } else { input.member_count },
        unread_count: facts.unread_count,
        mention_count: facts.mention_count,
        is_marked_unread: input.marked_unread,
        is_muted,
        notification_mode: mode.unwrap_or(NotificationMode::AllMessages),
        has_own_notification_mode: mode.is_some(),
        is_unread: is_unread(&facts),
        unread_kind: unread_kind(&facts),
        pinned_event_ids: Vec::new(),
        preview,
        timestamp_ms: conversation.last_activity_ms,
        draft: input.draft.filter(|d| !d.trim().is_empty()),
        last_send_state,
        renames_only_for_me: input.renames_only_for_me,
        inviter_id: None,
        has_threads: false,
        join_failed: input.join_failed,
        id,
    }
}

/// Someone asking to be a contact, or an invitation to a room, as a row to accept or decline.
pub(crate) fn invite_summary(
    account_id: &AccountId,
    id: &Jid,
    inviter: Option<String>,
    inviter_id: Option<String>,
    is_room: bool,
    timestamp_ms: i64,
) -> ConversationSummary {
    let facts =
        UnreadFacts { is_invite: true, is_marked_unread: false, mention_count: 0, unread_count: 0, is_muted: false };
    let name = if is_room {
        id.node().map(|n| n.to_string()).unwrap_or_else(|| id.to_string())
    } else {
        inviter.clone().unwrap_or_else(|| id.to_string())
    };
    ConversationSummary {
        account_id: account_id.clone(),
        id: id.to_string(),
        version: 0,
        name,
        avatar_url: None,
        avatar_seed: id.to_string(),
        dm_user_id: (!is_room).then(|| id.to_string()),
        scope: scope_of(!is_room),
        is_direct: !is_room,
        is_dm: !is_room,
        encryption: EncryptionState::Unknown,
        is_pinned: false,
        pin_order: None,
        is_low_priority: false,
        is_archived: false,
        is_invite: true,
        is_public: false,
        inviter_name: inviter.clone(),
        topic: None,
        alias: is_room.then(|| id.to_string()),
        member_count: 0,
        unread_count: 0,
        mention_count: 0,
        is_marked_unread: false,
        is_muted: false,
        notification_mode: NotificationMode::AllMessages,
        has_own_notification_mode: false,
        is_unread: is_unread(&facts),
        unread_kind: unread_kind(&facts),
        pinned_event_ids: Vec::new(),
        preview: RoomPreview::Invite { inviter },
        timestamp_ms,
        draft: None,
        last_send_state: None,
        renames_only_for_me: !is_room,
        inviter_id,
        has_threads: false,
        join_failed: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xenia_xmpp::{
        Attachment, MessageEncryption, MessageId, ReactionSummary, ReplyRef, Retraction, Sender, UndecidedDevice,
    };

    fn me() -> BareJid {
        BareJid::new("me@example.org").expect("jid")
    }

    fn bob() -> BareJid {
        BareJid::new("bob@example.org").expect("jid")
    }

    pub(crate) fn message(id: i64, body: &str, outgoing: bool) -> Message {
        Message {
            id: MessageId(id),
            conversation: Jid::from(bob()),
            is_outgoing: outgoing,
            sender: Sender { jid: Some(if outgoing { me() } else { bob() }), nick: None, occupant_id: None },
            body: Some(body.to_owned()),
            attachment: None,
            timestamp_ms: 1_000 * id,
            is_edited: false,
            retraction: None,
            reply_to: None,
            reactions: Vec::new(),
            send_state: outgoing.then_some(Wire::Acked),
            delivered: false,
            displayed: false,
            encrypted: true,
            encryption: None,
            message_id: Some(format!("w{id}")),
            origin_id: None,
            stanza_id: None,
        }
    }

    fn conversation(last: Option<Message>, unread: u32) -> Conversation {
        Conversation {
            jid: Jid::from(bob()),
            kind: ConversationKind::Chat,
            name: Some("Bob Builder".into()),
            last_message: last,
            unread_count: unread,
            last_read_ms: 0,
            last_activity_ms: 5_000,
            subject: None,
            nick: None,
            joined: false,
            archived: false,
        }
    }

    fn input<'a>(account: &'a AccountId, _me: &'a BareJid, conversation: &'a Conversation) -> SummaryInput<'a> {
        SummaryInput {
            account_id: account,
            conversation,
            fallback_name: None,
            avatar_url: None,
            encryption: EncryptionState::Encrypted { protocol: EncryptionProtocol::Omemo },
            pin: None,
            marked_unread: false,
            mode: None,
            draft: None,
            member_count: 0,
            is_public: false,
            renames_only_for_me: true,
            join_failed: false,
        }
    }

    #[test]
    fn a_chat_is_a_direct_conversation_named_by_the_roster() {
        let account = AccountId::new_random();
        let me = me();
        let chat = conversation(Some(message(1, "*hi* there", false)), 2);
        let summary = summary(input(&account, &me, &chat));
        assert_eq!(summary.id, "bob@example.org");
        assert_eq!(summary.name, "Bob Builder");
        assert!(summary.is_direct && summary.is_dm);
        assert_eq!(summary.scope, crate::models::Scope::Chats);
        assert_eq!(summary.dm_user_id.as_deref(), Some("bob@example.org"));
        assert!(summary.is_unread);
        assert_eq!(summary.unread_count, 2);
        assert_eq!(
            summary.preview,
            RoomPreview::Message {
                sender: None,
                body: Body::Text { text: "hi there".into() },
                mentions_me: false,
                is_own: false
            }
        );
    }

    #[test]
    fn muted_chats_stay_quiet_and_pins_and_drafts_come_from_this_device() {
        let account = AccountId::new_random();
        let me = me();
        let chat = conversation(Some(message(1, "x", false)), 1);
        let mut row = input(&account, &me, &chat);
        row.mode = Some(NotificationMode::Mute);
        row.pin = Some(Some(0.25));
        row.draft = Some("unsent".into());
        let summary = summary(row);
        assert!(summary.is_muted && !summary.is_unread);
        assert!(summary.is_pinned);
        assert_eq!(summary.pin_order, Some(0.25));
        assert_eq!(summary.draft.as_deref(), Some("unsent"));
        assert!(summary.has_own_notification_mode);
    }

    #[test]
    fn a_conversation_marked_unread_counts_as_unread_with_nothing_new() {
        let account = AccountId::new_random();
        let me = me();
        let chat = conversation(Some(message(1, "x", false)), 0);
        let mut row = input(&account, &me, &chat);
        row.marked_unread = true;
        let summary = summary(row);
        assert!(summary.is_marked_unread && summary.is_unread);
        assert_eq!(summary.unread_count, 0);
        assert!(summary.renames_only_for_me);
    }

    #[test]
    fn a_room_mention_counts_and_previews_name_the_sender() {
        let account = AccountId::new_random();
        let me = me();
        let room = BareJid::new("team@rooms.example.org").expect("room");
        let mut last = message(3, "ping luke about it", false);
        last.conversation = Jid::from(room.clone());
        last.sender = Sender { jid: None, nick: Some("Maya Okafor".into()), occupant_id: Some("o1".into()) };
        let mut group = conversation(Some(last), 1);
        group.jid = Jid::from(room);
        group.kind = ConversationKind::Group;
        group.name = None;
        group.nick = Some("luke".into());
        let summary = summary(input(&account, &me, &group));
        assert_eq!(summary.name, "team");
        assert_eq!(summary.scope, crate::models::Scope::Rooms);
        assert_eq!(summary.mention_count, 1);
        assert_eq!(summary.unread_kind, crate::models::UnreadKind::Mention);
        let RoomPreview::Message { sender, mentions_me, .. } = summary.preview else { panic!("a message preview") };
        assert_eq!(sender, Some(PreviewSender::Other { first_name: "Maya".into() }));
        assert!(mentions_me);
    }

    #[test]
    fn my_failed_message_shows_in_the_list() {
        let account = AccountId::new_random();
        let me = me();
        let mut last = message(1, "x", true);
        last.send_state = Some(Wire::Failed);
        let chat = conversation(Some(last), 0);
        assert_eq!(summary(input(&account, &me, &chat)).last_send_state, Some(SendState::Failed));
    }

    fn rows(message: &Message) -> TimelineMessage {
        let me = me();
        let names = HashMap::from([("bob@example.org".to_owned(), "Bob".to_owned())]);
        let empty = HashMap::new();
        let loaded = HashMap::new();
        let cx = RowContext {
            me: &me,
            my_nick: None,
            kind: ConversationKind::Chat,
            names: &names,
            avatars: &empty,
            loaded: &loaded,
            device_trust: &DeviceTrustMap::new(),
            encrypted: false,
        };
        timeline_message(message, &cx)
    }

    #[test]
    fn a_message_becomes_a_styled_row() {
        let row = rows(&message(7, "_so_ *good*", false));
        assert_eq!(row.id, "m7");
        assert_eq!(row.sender_name, "Bob");
        let MessageContent::Text { blocks, plain, .. } = row.content else { panic!("text") };
        assert_eq!(plain, "so good");
        assert!(blocks[0].spans().iter().any(|s| s.bold && s.text == "good"));
        assert!(!row.can_edit && row.can_reply && !row.can_redact);
    }

    #[test]
    fn my_read_message_carries_its_reader_and_can_be_changed() {
        let mut mine = message(2, "hello", true);
        mine.displayed = true;
        let row = rows(&mine);
        assert!(row.is_own && row.can_edit && row.can_redact);
        assert_eq!(row.read_by.len(), 1);
        assert_eq!(row.read_by[0].name, "Bob");
    }

    #[test]
    fn retracted_and_undecryptable_messages() {
        let mut gone = message(3, "secret", true);
        gone.retraction = Some(Retraction { by_moderator: false, reason: None });
        let row = rows(&gone);
        assert_eq!(row.content, MessageContent::Deleted);
        assert!(!row.can_edit && !row.can_redact && !row.can_forward);
        assert_eq!(body_of(&gone), Body::Deleted);
        let mut broken = message(4, "placeholder", false);
        broken.encryption =
            Some(MessageEncryption { sender_device: Some(1), sender_trust: None, failed: true, retrying: true });
        assert_eq!(rows(&broken).content, MessageContent::Encrypted, "may still decrypt");
        assert_eq!(body_of(&broken), Body::Encrypted);
        broken.encryption =
            Some(MessageEncryption { sender_device: None, sender_trust: None, failed: true, retrying: false });
        assert_eq!(rows(&broken).content, MessageContent::Undecryptable, "never will here");
        assert_eq!(body_of(&broken), Body::Encrypted);
    }

    #[test]
    fn the_sending_device_trust_follows_the_trust_store() {
        let me = me();
        let none = DeviceTrustMap::new();
        let from = |device: Option<u32>, trust: Option<DeviceTrust>| {
            let mut m = message(1, "hi", false);
            m.encryption =
                Some(MessageEncryption { sender_device: device, sender_trust: trust, failed: false, retrying: false });
            m
        };
        let plain = message(1, "hi", false);
        assert_eq!(sender_trust(&Message { encrypted: false, ..plain }, &me, &none), SenderTrust::NotApplicable);
        // Sent from this device, or not decrypted: nothing to say.
        assert_eq!(sender_trust(&from(None, None), &me, &none), SenderTrust::NotApplicable);
        let mut broken = from(Some(7), None);
        broken.encryption.as_mut().expect("details").failed = true;
        assert_eq!(sender_trust(&broken, &me, &none), SenderTrust::NotApplicable);

        // What it was when it arrived, while the store has nothing newer.
        let cases = [
            (DeviceTrust::BlindlyTrusted, SenderTrust::Trusted),
            (DeviceTrust::Verified, SenderTrust::Verified),
            (DeviceTrust::Undecided, SenderTrust::Unverified),
            (DeviceTrust::Distrusted, SenderTrust::Untrusted),
        ];
        for (arrived, shown) in cases {
            assert_eq!(sender_trust(&from(Some(7), Some(arrived)), &me, &none), shown);
        }
        assert_eq!(sender_trust(&from(Some(7), None), &me, &none), SenderTrust::Unknown);

        // Deciding later changes old messages too, by the sender's device.
        let decided = DeviceTrustMap::from([(bob(), HashMap::from([(7, DeviceTrust::Distrusted)]))]);
        assert_eq!(sender_trust(&from(Some(7), Some(DeviceTrust::Undecided)), &me, &decided), SenderTrust::Untrusted);
        assert_eq!(sender_trust(&from(Some(8), Some(DeviceTrust::Undecided)), &me, &decided), SenderTrust::Unverified);
        // My own messages from another device of mine are looked up under my address.
        let mut mine = from(Some(7), Some(DeviceTrust::BlindlyTrusted));
        mine.is_outgoing = true;
        assert_eq!(sender_trust(&mine, &me, &decided), SenderTrust::Trusted);
        let mine_decided = DeviceTrustMap::from([(me.clone(), HashMap::from([(7, DeviceTrust::Verified)]))]);
        assert_eq!(sender_trust(&mine, &me, &mine_decided), SenderTrust::Verified);
        assert_eq!(rows(&from(Some(7), Some(DeviceTrust::Undecided))).sender_trust, SenderTrust::Unverified);
    }

    #[test]
    fn files_get_handles_not_addresses() {
        let mut photo = message(5, "aesgcm://up.example.org/a.jpg#key", false);
        photo.attachment = Some(Attachment {
            url: "aesgcm://up.example.org/a.jpg#key".into(),
            name: Some("a.jpg".into()),
            mime: Some("image/jpeg".into()),
            size: Some(10),
            description: None,
        });
        let MessageContent::Image { media, caption } = rows(&photo).content else { panic!("an image") };
        assert_eq!(media.source, "xmpp-file:5");
        assert!(!media.source.contains("key"));
        assert_eq!(caption, None, "the address isn't a caption");
        assert_eq!(parse_file_handle(&media.source), Some(MessageId(5)));
        assert_eq!(body_of(&photo), Body::Image { caption: None });
        let mut doc = photo.clone();
        doc.attachment.as_mut().expect("file").mime = None;
        doc.attachment.as_mut().expect("file").name = Some("notes.pdf".into());
        doc.body = Some("for Monday".into());
        assert_eq!(body_of(&doc), Body::File { name: "notes.pdf".into(), caption: Some("for Monday".into()) });
    }

    #[test]
    fn reactions_and_replies() {
        let original = message(1, "lunch?", true);
        let mut answer = message(2, "yes", false);
        answer.reply_to = Some(ReplyRef { id: "w1".into(), to: None, message: Some(MessageId(1)) });
        answer.reactions = vec![ReactionSummary {
            emoji: "👍".into(),
            count: 2,
            senders: vec!["me@example.org".into(), "bob@example.org".into()],
            includes_me: true,
        }];
        let me = me();
        let names = HashMap::from([("bob@example.org".to_owned(), "Bob".to_owned())]);
        let empty = HashMap::new();
        let loaded = HashMap::from([(MessageId(1), original)]);
        let cx = RowContext {
            me: &me,
            my_nick: None,
            kind: ConversationKind::Chat,
            names: &names,
            avatars: &empty,
            loaded: &loaded,
            device_trust: &DeviceTrustMap::new(),
            encrypted: false,
        };
        let row = timeline_message(&answer, &cx);
        let reply = row.reply.expect("a reply");
        assert_eq!(reply.state, ReplyState::Ready);
        assert!(reply.is_own);
        assert_eq!(reply.event_id, "m1");
        assert_eq!(reply.body, Some(Body::Text { text: "lunch?".into() }));
        assert_eq!(row.reactions[0].sender_names, vec!["Bob".to_owned()]);
        assert!(row.reactions[0].is_mine);
    }

    #[test]
    fn emotes_read_as_actions() {
        let row = rows(&message(1, "/me waves", false));
        let MessageContent::Text { kind, plain, .. } = row.content else { panic!("text") };
        assert_eq!((kind, plain.as_str()), (TextKind::Emote, "waves"));
    }

    #[test]
    fn engine_errors_keep_their_meaning() {
        assert_eq!(error(XmppError::InvalidCredentials), XeniaError::InvalidCredentials);
        assert_eq!(error(XmppError::UsernameTaken), XeniaError::UsernameTaken);
        assert_eq!(error(XmppError::WeakPassword { message: String::new() }), XeniaError::WeakPassword);
        assert_eq!(error(XmppError::RegistrationClosed { message: String::new() }), XeniaError::RegistrationClosed);
        assert_eq!(error(XmppError::InviteInvalid), XeniaError::InviteInvalid);
        assert_eq!(error(XmppError::InvalidUsername { message: String::new() }), XeniaError::InvalidUsername);
        assert_eq!(error(XmppError::CertificateInvalid { message: String::new() }), XeniaError::CertificateInvalid);
        assert_eq!(error(XmppError::Timeout), XeniaError::ServerUnreachable);
        assert_eq!(
            error(XmppError::Encryption(EncryptionError::NoDevices { jid: bob() })),
            XeniaError::EncryptionFailed
        );
    }

    #[test]
    fn undecided_devices_carry_their_fingerprints() {
        let fingerprint = xenia_xmpp::Fingerprint::from_bytes([0xab; 32]);
        let failure = XmppError::Encryption(EncryptionError::UndecidedDevices {
            devices: vec![
                UndecidedDevice { jid: bob(), device_id: 42, fingerprint },
                UndecidedDevice { jid: me(), device_id: 7, fingerprint },
            ],
        });
        let XeniaError::UndecidedDevices { identities } = error_for(&me(), failure) else { panic!("undecided") };
        assert_eq!(identities.len(), 2);
        assert_eq!(identities[0].owner, "bob@example.org");
        assert_eq!(identities[0].device_id, "42");
        assert_eq!(identities[0].trust, IdentityTrust::NeedsDecision);
        assert!(!identities[0].is_mine && identities[1].is_mine);
        assert!(!identities[0].fingerprint.is_empty());
    }

    #[test]
    fn fingerprints_read_in_groups() {
        assert_eq!(grouped("05abcdef0123456789"), "05ABCDEF 01234567 89");
    }

    #[test]
    fn handles_round_trip_and_refuse_others() {
        let jid = bob();
        let avatar = avatar_handle(&jid, Some("abc")).expect("handle");
        assert_eq!(parse_avatar_handle(&avatar), Some(jid));
        assert_eq!(avatar_handle(&bob(), None), None);
        assert_eq!(parse_file_handle("mxc://x/y"), None);
        assert_eq!(parse_row_id("m12"), Some(MessageId(12)));
        assert_eq!(parse_row_id("header:m12"), None);
    }

    #[test]
    fn encryption_states_map_one_to_one() {
        assert_eq!(
            encryption_state(xenia_xmpp::EncryptionState::On { version: OmemoVersion::V03 }),
            EncryptionState::Encrypted { protocol: EncryptionProtocol::Omemo }
        );
        assert_eq!(
            encryption_state(xenia_xmpp::EncryptionState::On { version: OmemoVersion::V2 }),
            EncryptionState::Encrypted { protocol: EncryptionProtocol::Omemo2 }
        );
        assert_eq!(encryption_state(xenia_xmpp::EncryptionState::Off), EncryptionState::NotEncrypted);
        assert_eq!(encryption_state(xenia_xmpp::EncryptionState::Unavailable), EncryptionState::Unavailable);
        assert_eq!(identity_trust(Some(DeviceTrust::Undecided)), IdentityTrust::NeedsDecision);
        assert_eq!(identity_trust(Some(DeviceTrust::BlindlyTrusted)), IdentityTrust::Undecided);
    }

    #[test]
    fn invitations_are_rows_to_accept() {
        let account = AccountId::new_random();
        let row = invite_summary(&account, &Jid::from(bob()), Some("Bob".into()), Some(bob().to_string()), false, 9);
        assert!(row.is_invite && row.is_unread && row.is_direct);
        assert_eq!(row.preview, RoomPreview::Invite { inviter: Some("Bob".into()) });
    }

    #[test]
    fn upload_refusals_say_what_the_server_takes() {
        assert_eq!(
            error(XmppError::TooLarge { max_bytes: Some(5_000_000) }),
            XeniaError::FileTooLarge { max_bytes: 5_000_000 }
        );
        assert_eq!(error(XmppError::TooLarge { max_bytes: None }), XeniaError::TooLarge);
        let no_service = XmppError::Unsupported { feature: "urn:xmpp:http:upload:0".into() };
        assert_eq!(error(no_service), XeniaError::FilesUnavailable);
        assert_eq!(error(XmppError::Unsupported { feature: "urn:xmpp:mam:2".into() }), XeniaError::Unsupported);
    }
}
