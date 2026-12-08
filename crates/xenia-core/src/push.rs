//! Push: telling each account's server where to send this device's pushes, and turning a push (an
//! account, a room and an event, nothing more) into a notification inside the iOS Notification
//! Service Extension, which runs in its own process with the app's stores.
//!
//! Pushes carry only IDs (`event_id_only`), so neither the gateway nor Apple ever sees who wrote
//! what. The extension fetches and decrypts the event itself. Each pusher carries its account's
//! ID (`account_id` in the pusher's data, which the gateway copies into the push), so the
//! extension opens that account and no other.

use std::{sync::Arc, time::Duration};

pub use crate::networks::xmpp::extension::FetchedMessages;
use crate::{
    accounts::{AccountLabel, saved_session},
    client::MatrixAccount,
    content::{Actor, Summary, picture_of, summarize},
    error::{Result, XeniaError},
    ids::{AccountId, Network},
    models::NotificationMode,
    network::PushTarget,
    notifications::{IncomingMessage, effective_mode, mode_notifies},
    platform::{ClientConfig, SecretStore},
    runtime::run,
    session::{Process, Server, build_client, lock_crypto_store},
    text::first_name,
};
use matrix_sdk::{
    Client,
    deserialized_responses::TimelineEvent,
    room::MessagesOptions,
    ruma::{
        EventId, MilliSecondsSinceUnixEpoch, OwnedUserId, RoomId, UInt,
        api::client::push::{Pusher, PusherIds, PusherInit, PusherKind, set_pusher},
        events::room::message::RoomMessageEventContent,
        push::{HttpPusherData, PushFormat},
    },
};
use matrix_sdk_ui::{
    notification_client::{
        NotificationClient, NotificationEvent, NotificationProcessSetup, NotificationStatus, RawNotificationEvent,
    },
    timeline::TimelineItemContent,
};

/// Where this device's pushes go. The same for every account: `Messenger::register_push` gives
/// it to each.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PushRegistration {
    /// The device's push token, as the gateway expects it (APNs: hex).
    pub push_key: String,
    /// Identifies the app to the gateway, like "dev.xenia.matrix.ios".
    pub app_id: String,
    /// The gateway's notify endpoint, like "https://push.example.org/_matrix/push/v1/notify".
    pub gateway_url: String,
    pub app_name: String,
    pub device_name: String,
    /// The language notifications are written in, like "en".
    pub lang: String,
}

/// What Apple is told to show if the extension can't run (it ran out of memory, say): the same
/// words as the extension's own fallback, and permission for the extension to rewrite them.
fn default_payload() -> serde_json::Value {
    serde_json::json!({
        "aps": {
            "mutable-content": 1,
            "alert": { "title": "Xenia", "loc-key": "New Message", "loc-args": [] },
            "sound": "default",
        }
    })
}

/// The pusher's data beyond its URL and format: what the gateway copies into each push (the
/// account, never anything about the message) and whether it may set the badge.
fn pusher_data(target: &PushTarget) -> serde_json::Map<String, serde_json::Value> {
    let data = serde_json::json!({
        "default_payload": default_payload(),
        "account_id": target.account_id.as_str(),
        "sets_badge": target.sets_badge,
    });
    match data {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    }
}

/// The request that sets this account's pusher. It appends: without that the homeserver drops
/// the pushers other users have with the same key and app ID, which are this device's other
/// accounts on the same server.
fn pusher_request(target: &PushTarget) -> set_pusher::v3::Request {
    let registration = target.registration.clone();
    let mut data = HttpPusherData::new(registration.gateway_url.clone());
    data.format = Some(PushFormat::EventIdOnly);
    data.data = pusher_data(target).into_iter().collect();
    let pusher: Pusher = PusherInit {
        ids: PusherIds::new(registration.push_key, registration.app_id),
        kind: PusherKind::Http(data),
        app_display_name: registration.app_name,
        device_display_name: registration.device_name,
        profile_tag: None,
        lang: registration.lang,
    }
    .into();
    let mut request = set_pusher::v3::Request::post(pusher);
    if let set_pusher::v3::PusherAction::Post(post) = &mut request.action {
        post.append = true;
    }
    request
}

/// A pushed message, described for the notification extension.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PushedMessage {
    pub message: IncomingMessage,
    /// The room's mode says this one shouldn't alert (a group set to mentions only, say), though
    /// the homeserver pushed it: the device's own settings narrow what the server sends.
    pub is_quiet: bool,
}

impl MatrixAccount {
    /// Registers (or refreshes) this device's pusher. Safe to call on every launch: the server
    /// replaces this account's pusher with the same key and app ID.
    pub(crate) async fn register_pusher(&self, target: PushTarget) -> Result<()> {
        let core = self.core().await?;
        run(async move {
            core.client.send(pusher_request(&target)).await?;
            Ok(())
        })
        .await
    }

    /// Stops pushes to this device (notifications turned off, or signing out).
    pub(crate) async fn unregister_pusher(&self, push_key: String, app_id: String) -> Result<()> {
        let core = self.core().await?;
        run(async move {
            core.client.pusher().delete(PusherIds::new(push_key, app_id)).await?;
            Ok(())
        })
        .await
    }
}

/// Opens one account's session in a notification extension, without syncing, and describes its
/// pushed events. One per account per extension process; keep them by `account().id` and reuse
/// them across pushes.
///
/// A Matrix account's decoder describes each pushed event (`describe`); an XMPP account's
/// pushes name no message, so its decoder connects for a moment and fetches what's new
/// (`fetch_new_messages`).
#[derive(uniffi::Object)]
pub struct PushDecoder {
    account: AccountLabel,
    backend: Backend,
}

enum Backend {
    Matrix(MatrixDecoder),
    Xmpp(crate::networks::xmpp::extension::XmppExtension),
}

struct MatrixDecoder {
    client: Client,
    /// Taken on drop, to be released on the runtime (see `Drop`).
    notifications: Option<NotificationClient>,
    me: String,
}

impl Drop for MatrixDecoder {
    fn drop(&mut self) {
        // The SDK's stores must be closed on the Tokio runtime, but the app releases this object
        // on its own thread: hand the last references to the runtime to drop there.
        let client = self.client.clone();
        let notifications = self.notifications.take();
        crate::runtime::spawn(async move {
            drop(notifications);
            drop(client);
        });
    }
}

impl PushDecoder {
    fn matrix(&self) -> Result<&MatrixDecoder> {
        match &self.backend {
            Backend::Matrix(matrix) => Ok(matrix),
            Backend::Xmpp(_) => Err(XeniaError::Unsupported),
        }
    }
}

/// How long the extension waits to open a session, and again to describe a push. iOS ends a
/// Notification Service Extension after about 30 seconds and then shows Apple's bare fallback;
/// both steps together must end well before that, leaving time to show the extension's own.
/// Each step has its own: a decoder is kept across pushes, so `describe` can't tell how long
/// ago the push it serves arrived.
const EXTENSION_DEADLINE: Duration = Duration::from_secs(12);
// Opening and describing together, with a few seconds left for the fallback.
const _: () = assert!(EXTENSION_DEADLINE.as_secs() * 2 <= 25);

/// Gives up on `work` with `ServerUnreachable` once the extension's deadline passes.
async fn within_deadline<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(EXTENSION_DEADLINE, work).await.unwrap_or_else(|_| {
        tracing::warn!("A push took too long to open or describe");
        Err(XeniaError::ServerUnreachable)
    })
}

/// Which notification extension is opening the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NotificationExtension {
    /// Turns pushes into notifications.
    Service,
    /// Shows a notification's conversation and sends replies.
    Content,
}

/// The account a push is for: the `account_id` its payload carries, when it carries one.
/// Pushes from pushers registered before Xenia had accounts carry none; they belong to the first
/// Matrix account, the one the migration made.
#[uniffi::export]
pub fn push_account(secrets: Arc<dyn SecretStore>, payload_account_id: Option<String>) -> Option<AccountLabel> {
    let accounts = crate::accounts::saved_accounts(secrets);
    match payload_account_id.as_deref().and_then(AccountId::parse) {
        Some(id) => accounts.into_iter().find(|a| a.id == id),
        None => accounts.into_iter().find(|a| a.network == Network::Matrix),
    }
}

/// Opens one account's session for a notification extension, or `None` when that account isn't
/// signed in here (a push that arrived after removing it). `account_id` is the push's account
/// (see `push_account`); `None` opens the first Matrix account.
#[uniffi::export]
pub async fn open_push_decoder(
    config: ClientConfig,
    secrets: Arc<dyn SecretStore>,
    extension: NotificationExtension,
    account_id: Option<AccountId>,
) -> Result<Option<Arc<PushDecoder>>> {
    crate::client::init_tracing();
    let process = match extension {
        NotificationExtension::Service => Process::NotificationExtension,
        NotificationExtension::Content => Process::NotificationContent,
    };
    run(within_deadline(async move {
        let Some(account) = push_account(Arc::clone(&secrets), account_id.map(|id| id.to_string())) else {
            return Ok(None);
        };
        if account.network == Network::Xmpp {
            let reach = crate::networks::xmpp::session::Reach::default();
            let opened = crate::networks::xmpp::extension::open(&config, &secrets, account.clone(), &reach).await?;
            return Ok(opened.map(|xmpp| Arc::new(PushDecoder { account, backend: Backend::Xmpp(xmpp) })));
        }
        let Some(stored) = saved_session(secrets.as_ref(), &account.id) else { return Ok(None) };
        // Never makes keys for a session whose store is gone; the app signs it out.
        if !crate::session::has_crypto_store(&config, &stored.folder).await {
            return Ok(None);
        }
        let client =
            build_client(&config, Server::Url(&stored.homeserver_url), &stored.folder, &stored.passphrase, process)
                .await?;
        client.restore_session(stored.session).await?;
        lock_crypto_store(&client, process).await?;
        let me = client.user_id().ok_or(XeniaError::NotSignedIn)?.to_string();
        let notifications = match extension {
            NotificationExtension::Service => Some(
                NotificationClient::new(client.clone(), NotificationProcessSetup::MultipleProcesses)
                    .await
                    .map_err(XeniaError::generic)?,
            ),
            NotificationExtension::Content => None,
        };
        Ok(Some(Arc::new(PushDecoder {
            account,
            backend: Backend::Matrix(MatrixDecoder { client, notifications, me }),
        })))
    }))
    .await
}

/// A message in a notification's conversation, for the expanded notification.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NotificationLine {
    pub event_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub is_you: bool,
    pub body: crate::content::Body,
    pub timestamp_ms: i64,
    /// A photo or a video's still, as a handle for `load_thumbnail`.
    pub picture: Option<String>,
}

#[uniffi::export]
impl PushDecoder {
    /// The account this decoder opened.
    pub fn account(&self) -> AccountLabel {
        self.account.clone()
    }

    /// The notification for a pushed event, decrypted, or `None` when there's nothing to show (my
    /// own message, a blocked sender, a deleted message, one the push rules filter out, or a
    /// reaction or edit). A message the room's mode keeps quiet comes back marked `is_quiet`.
    pub async fn describe(
        self: Arc<Self>,
        room_id: String,
        event_id: String,
        rooms_notify_for_all: bool,
    ) -> Result<Option<PushedMessage>> {
        let this = Arc::clone(&self);
        run(within_deadline(async move {
            let room_id = RoomId::parse(&room_id)?;
            let event_id = EventId::parse(&event_id)?;
            let m = this.matrix()?;
            let notifications = m.notifications.as_ref().ok_or(XeniaError::NotSignedIn)?;
            let status = notifications.get_notification(&room_id, &event_id).await.map_err(XeniaError::generic)?;
            let item = match status {
                NotificationStatus::Event(item) => item,
                NotificationStatus::EventNotFound => return Err(XeniaError::NotFound),
                NotificationStatus::EventFilteredOut | NotificationStatus::EventRedacted => return Ok(None),
            };
            let sender = match &item.event {
                NotificationEvent::Timeline(event) => event.sender().to_owned(),
                NotificationEvent::Invite(event) => event.sender.clone(),
            };
            if sender.as_str() == m.me {
                return Ok(None);
            }
            let sender_name = item.sender_display_name.clone().unwrap_or_else(|| sender.to_string());
            let is_direct = item.is_direct_message_room;
            let mut is_ping = item.has_mention.unwrap_or(false);
            let is_public =
                matches!(item.room_join_rule, Some(matrix_sdk::ruma::events::room::join_rules::JoinRule::Public));
            let own_mode = m
                .client
                .notification_settings()
                .await
                .get_user_defined_room_notification_mode(&room_id)
                .await
                .map(NotificationMode::from);
            let room_name = item.room_computed_display_name.clone();
            let (body, picture) = match &item.raw_event {
                // An edit replaces a message already announced.
                RawNotificationEvent::Timeline(raw) if is_edit(raw) => return Ok(None),
                RawNotificationEvent::Timeline(raw) => {
                    let room = notifications.get_room(&room_id).or_else(|| m.client.get_room(&room_id));
                    let content = match room {
                        Some(room) => {
                            TimelineItemContent::from_event(&room, TimelineEvent::from_plaintext(raw.clone())).await
                        }
                        None => None,
                    };
                    let picture = content.as_ref().and_then(picture_of);
                    match content.map(|c| summarize(&c, Actor { name: &sender_name, is_you: false }, &m.me)) {
                        Some(Summary::Message { body, .. }) => (body, picture),
                        // Reactions, edits and state changes don't notify.
                        Some(_) => return Ok(None),
                        None => (crate::content::Body::Encrypted, None),
                    }
                }
                RawNotificationEvent::Invite(_) => (crate::content::Body::Invite, None),
            };
            if !is_ping {
                let keywords: Vec<String> =
                    m.client.notification_settings().await.enabled_keywords().await.into_iter().collect();
                is_ping = crate::notifications::mentions_keyword(body.text(), &keywords);
            }
            let is_quiet =
                !mode_notifies(effective_mode(own_mode, is_direct, is_public, rooms_notify_for_all), is_ping);
            let timestamp_ms = match &item.event {
                NotificationEvent::Timeline(event) => i64::from(event.origin_server_ts().get()),
                NotificationEvent::Invite(_) => chrono::Utc::now().timestamp_millis(),
            };
            let message = IncomingMessage {
                account_id: this.account.id.clone(),
                room_id: room_id.to_string(),
                room_name,
                is_direct,
                sender_name: if is_direct { None } else { Some(first_name(&sender_name)) },
                body,
                is_ping,
                timestamp_ms,
                avatar_url: item.room_avatar_url.clone(),
                avatar_seed: if is_direct { sender.to_string() } else { room_id.to_string() },
                sender_id: Some(sender.to_string()),
                sender_full_name: item.sender_display_name.clone(),
                sender_avatar_url: item.sender_avatar_url.clone(),
                picture,
                event_id: Some(event_id.to_string()),
            };
            Ok(Some(PushedMessage { message, is_quiet }))
        }))
        .await
    }

    /// Conversations flagged unread by hand, other than `except_room_id`, that have no unread
    /// notifications. The server's badge counts only conversations with unread notifications,
    /// so these are what the app's own badge has and a push's doesn't.
    pub fn flagged_unread_rooms(&self, except_room_id: String) -> u32 {
        let Ok(m) = self.matrix() else { return 0 };
        let flagged = m.client.joined_rooms().into_iter().filter(|room| {
            room.room_id().as_str() != except_room_id
                && room.is_marked_unread()
                && room.unread_notification_counts().notification_count == 0
        });
        u32::try_from(flagged.count()).unwrap_or(u32::MAX)
    }

    /// A square avatar, `size_px` on a side. With `max_bytes`, anything larger fails with
    /// `TooLarge` before it's all downloaded.
    #[uniffi::method(default(max_bytes = None))]
    pub async fn load_avatar(
        self: Arc<Self>,
        mxc_url: String,
        size_px: u32,
        max_bytes: Option<u64>,
    ) -> Result<Vec<u8>> {
        let this = Arc::clone(&self);
        run(async move {
            match &this.backend {
                Backend::Matrix(m) => match max_bytes {
                    Some(max) => crate::media::capped_avatar_bytes(&m.client, mxc_url, size_px, max).await,
                    None => crate::media::avatar_bytes(&m.client, mxc_url, size_px).await,
                },
                Backend::Xmpp(x) => x.load(&mxc_url).await,
            }
        })
        .await
    }

    /// A photo scaled to fit (encrypted Matrix ones come whole; XMPP ones are scaled here).
    /// With `max_bytes`, a Matrix photo larger than that fails with `TooLarge` before it's all
    /// downloaded.
    #[uniffi::method(default(max_bytes = None))]
    pub async fn load_thumbnail(
        self: Arc<Self>,
        source: String,
        width_px: u32,
        height_px: u32,
        max_bytes: Option<u64>,
    ) -> Result<Vec<u8>> {
        let this = Arc::clone(&self);
        run(async move {
            match &this.backend {
                Backend::Matrix(m) => match max_bytes {
                    Some(max) => {
                        crate::media::capped_thumbnail_bytes(&m.client, source, width_px, height_px, max).await
                    }
                    None => crate::media::thumbnail_bytes(&m.client, source, width_px, height_px).await,
                },
                Backend::Xmpp(x) => x.thumbnail(&source, width_px, height_px).await,
            }
        })
        .await
    }

    /// For an XMPP account: connects for a moment, catches up on what arrived since the last
    /// time, and words it as notifications. Gives up (`gave_up`) at once when the app is running
    /// the account's session, or when the server can't be reached in a few seconds. Matrix
    /// accounts describe their pushes with `describe` instead.
    pub async fn fetch_new_messages(self: Arc<Self>, rooms_notify_for_all: bool) -> Result<FetchedMessages> {
        let this = Arc::clone(&self);
        run(async move {
            match &this.backend {
                Backend::Xmpp(x) => Ok(x.fetch(rooms_notify_for_all).await),
                Backend::Matrix(_) => Err(XeniaError::Unsupported),
            }
        })
        .await
    }

    /// The conversation's latest messages, oldest first, for the expanded notification. Asks the
    /// server, since the extension doesn't sync.
    pub async fn recent_messages(self: Arc<Self>, room_id: String, limit: u32) -> Result<Vec<NotificationLine>> {
        let this = Arc::clone(&self);
        run(async move {
            if limit == 0 {
                return Ok(Vec::new());
            }
            let m = match &this.backend {
                Backend::Matrix(m) => m,
                Backend::Xmpp(x) => return x.recent(&room_id, limit).await,
            };
            let room_id = RoomId::parse(&room_id)?;
            let room = m.client.get_room(&room_id).ok_or(XeniaError::NotFound)?;
            let mut options = MessagesOptions::backward();
            // Room changes and reactions come in between messages: look further back than shown.
            options.limit = UInt::from(limit.saturating_mul(3).clamp(10, 60));
            let page = room.messages(options).await?;
            let mut lines = Vec::new();
            let mut names: std::collections::HashMap<OwnedUserId, String> = std::collections::HashMap::new();
            for event in page.chunk {
                let Some(event_id) = event.event_id().map(ToOwned::to_owned) else { continue };
                let raw = event.raw();
                let Ok(Some(sender)) = raw.get_field::<OwnedUserId>("sender") else { continue };
                let timestamp_ms = raw
                    .get_field::<MilliSecondsSinceUnixEpoch>("origin_server_ts")
                    .ok()
                    .flatten()
                    .map(|t| i64::from(t.get()))
                    .unwrap_or_default();
                let Some(content) = TimelineItemContent::from_event(&room, event).await else { continue };
                let is_you = sender.as_str() == m.me;
                let name = match names.get(&sender) {
                    Some(name) => name.clone(),
                    None => {
                        let name = room
                            .get_member_no_sync(&sender)
                            .await
                            .ok()
                            .flatten()
                            .and_then(|m| m.display_name().map(str::to_owned))
                            .unwrap_or_else(|| sender.localpart().to_owned());
                        names.insert(sender.clone(), name.clone());
                        name
                    }
                };
                let Summary::Message { body } = summarize(&content, Actor { name: &name, is_you }, &m.me) else {
                    continue;
                };
                lines.push(NotificationLine {
                    event_id: event_id.to_string(),
                    sender_id: sender.to_string(),
                    sender_name: name,
                    is_you,
                    body,
                    timestamp_ms,
                    picture: picture_of(&content),
                });
                if lines.len() >= limit as usize {
                    break;
                }
            }
            lines.reverse();
            Ok(lines)
        })
        .await
    }

    /// Sends a reply typed into a notification. Replying isn't reading: no receipt goes out, and
    /// the conversation stays unread (my own message would otherwise count as reading it).
    ///
    /// For an XMPP account the app is running (or one the server can't be reached for from
    /// here), the reply goes to the outbox and the app sends it; this returns once it's there.
    /// Post the Darwin notification `dev.xenia.outbox` afterwards so a running app sends it at
    /// once (see `Messenger::send_handed_off`).
    pub async fn send_reply(self: Arc<Self>, room_id: String, text: String) -> Result<()> {
        let this = Arc::clone(&self);
        run(async move {
            let m = match &this.backend {
                Backend::Matrix(m) => m,
                Backend::Xmpp(x) => return x.reply(&room_id, text).await,
            };
            let room_id = RoomId::parse(&room_id)?;
            let room = m.client.get_room(&room_id).ok_or(XeniaError::NotFound)?;
            let message = crate::text::compose_message(text, Vec::new());
            room.send(RoomMessageEventContent::from(crate::timeline::message_content(&message))).await?;
            if let Err(error) = room.set_unread_flag(true).await {
                tracing::warn!("Couldn't keep a replied conversation unread: {error}");
            }
            Ok(())
        })
        .await
    }
}

/// A pushed event that edits an earlier message (the SDK turns those into plain messages).
pub(crate) fn is_edit(raw: &matrix_sdk::ruma::serde::Raw<matrix_sdk::ruma::events::AnySyncTimelineEvent>) -> bool {
    #[derive(serde::Deserialize)]
    struct Relation {
        rel_type: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Content {
        #[serde(rename = "m.relates_to")]
        relates_to: Option<Relation>,
    }
    raw.get_field::<Content>("content")
        .ok()
        .flatten()
        .and_then(|c| c.relates_to)
        .and_then(|r| r.rel_type)
        .is_some_and(|t| t == "m.replace")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> PushTarget {
        PushTarget {
            registration: PushRegistration {
                push_key: "ab12".into(),
                app_id: "dev.xenia.matrix.ios".into(),
                gateway_url: "https://gateway/_matrix/push/v1/notify".into(),
                app_name: "Xenia".into(),
                device_name: "iPhone".into(),
                lang: "en".into(),
            },
            account_id: AccountId::new_random(),
            sets_badge: false,
        }
    }

    #[test]
    fn the_pusher_is_appended_so_other_accounts_keep_theirs() {
        let target = target();
        let request = pusher_request(&target);
        // The request's body, as the homeserver gets it.
        let json = serde_json::to_value(&request.action).expect("serializes");
        assert_eq!(json["append"], true, "append false removes other users' pushers with the same key");
        assert_eq!(json["pushkey"], "ab12");
        assert_eq!(json["app_id"], "dev.xenia.matrix.ios");
        assert_eq!(json["data"]["format"], "event_id_only");
        assert_eq!(json["data"]["account_id"], target.account_id.as_str());
    }

    #[tokio::test(start_paused = true)]
    async fn a_push_that_takes_too_long_gives_up() {
        let slow = within_deadline(async {
            tokio::time::sleep(EXTENSION_DEADLINE * 2).await;
            Ok(())
        });
        assert!(matches!(slow.await, Err(XeniaError::ServerUnreachable)));
        assert!(within_deadline(async { Ok(1) }).await.is_ok());
    }
}
