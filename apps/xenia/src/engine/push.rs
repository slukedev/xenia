//! Pushes: where this device's pushes go (`Messenger::register_push`, every account), and a
//! pushed message decrypted by the core for its banner. Only builds given a push gateway at
//! compile time (`XENIA_PUSH_GATEWAY`) register; without one, notifications come only while
//! Xenia runs.

use nsh_core::JsonValue;
use xenia_core::{AccountId, NotificationExtension, PushRegistration, PushedMessage, XeniaError, open_push_decoder};

use super::share::{answer_with, extension_context};
use super::{AppStore, Reply};

/// The gateway's notify endpoint this build was given, if it's one Xenia may use: HTTPS, or
/// plain HTTP to this machine in debug builds (the local development gateway).
pub fn gateway() -> Option<&'static str> {
    option_env!("XENIA_PUSH_GATEWAY").filter(|url| valid_gateway(url, cfg!(debug_assertions)))
}

fn valid_gateway(url: &str, debug: bool) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    if url.len() > 512 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some(rest) =
        lower.strip_prefix("https://").or_else(|| if debug { lower.strip_prefix("http://") } else { None })
    else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() || host.contains('@') {
        return false;
    }
    if lower.starts_with("http://") {
        let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
        return matches!(name, "localhost" | "127.0.0.1" | "[::1]");
    }
    true
}

/// The app ID the gateway knows this build by: production tokens for store builds, sandbox
/// ones for builds signed for development, as the Apple app names them.
pub fn app_id(bundle: &str, sandbox: bool) -> String {
    if sandbox { format!("{bundle}.ios.dev") } else { format!("{bundle}.ios") }
}

/// A push token as gateways expect it: lowercase hex.
pub fn token_hex(token: &[u8]) -> String {
    token.iter().map(|b| format!("{b:02x}")).collect()
}

/// What a message push names: never the message itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushedEvent {
    pub account_id: Option<AccountId>,
    pub room_id: String,
    pub event_id: String,
}

/// The event a push's payload names, checked: Matrix room and event IDs of sane length.
pub fn pushed_event(payload: &JsonValue) -> Option<PushedEvent> {
    let field = |key: &str, sigil: char| {
        payload
            .get(key)
            .and_then(JsonValue::as_str)
            .filter(|v| v.starts_with(sigil) && v.len() <= 255 && !v.chars().any(char::is_control))
            .map(str::to_owned)
    };
    Some(PushedEvent {
        account_id: payload.get("account_id").and_then(JsonValue::as_str).and_then(account_id),
        room_id: field("room_id", '!')?,
        event_id: field("event_id", '$')?,
    })
}

/// An account ID as Xenia makes them: a hyphenated UUID, lowercased. Anything else names no
/// account here.
fn account_id(raw: &str) -> Option<AccountId> {
    let raw = raw.trim().to_ascii_lowercase();
    let shaped = raw.len() == 36
        && raw
            .char_indices()
            .all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() });
    shaped.then(|| serde::Deserialize::deserialize(&JsonValue::String(raw)).ok()).flatten()
}

impl AppStore {
    /// Sends this device's pushes to `registration`, from every account, those signed in later
    /// too.
    pub fn register_push(&self, registration: PushRegistration) -> Reply<()> {
        self.call(move |m| async move { m.register_push(registration).await })
    }

    /// The banner for a pushed event, fetched and decrypted by the core in a session of its own
    /// beside the Messenger; `None` when there's nothing to show.
    pub fn describe_push(&self, event: PushedEvent, rooms_notify_for_all: bool) -> Reply<Option<PushedMessage>> {
        let options = self.engine_options();
        answer_with(self, async move {
            let (config, secrets) = extension_context(options)?;
            let Some(decoder) =
                open_push_decoder(config, secrets, NotificationExtension::Service, event.account_id).await?
            else {
                return Ok(None);
            };
            match decoder.describe(event.room_id, event.event_id, rooms_notify_for_all).await {
                Ok(message) => Ok(message),
                Err(XeniaError::NotFound) => Ok(None),
                Err(error) => Err(error.into()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_gateways_ship() {
        assert!(valid_gateway("https://push.example.org/_matrix/push/v1/notify", false));
        assert!(!valid_gateway("http://push.example.org/_matrix/push/v1/notify", false));
        assert!(!valid_gateway("http://localhost:8009/_matrix/push/v1/notify", false));
        assert!(valid_gateway("http://localhost:8009/_matrix/push/v1/notify", true));
        assert!(!valid_gateway("http://push.example.org/notify", true));
        assert!(!valid_gateway("https://user@push.example.org/notify", false));
        assert!(!valid_gateway("https:// push.example.org", false));
        assert!(!valid_gateway("", false));
    }

    #[test]
    fn tokens_are_lowercase_hex() {
        assert_eq!(token_hex(&[0x00, 0xAB, 0x7f]), "00ab7f");
    }

    #[test]
    fn app_ids_follow_the_signing() {
        assert_eq!(app_id("dev.xenia.app", false), "dev.xenia.app.ios");
        assert_eq!(app_id("dev.xenia.app", true), "dev.xenia.app.ios.dev");
    }

    #[test]
    fn a_push_names_a_room_and_an_event_or_nothing() {
        let account = "6F9619FF-8B86-D011-B42D-00C04FC964FF";
        let payload: JsonValue = serde_json::json!({
            "aps": { "alert": { "loc-key": "New Message" } },
            "room_id": "!room:example.org",
            "event_id": "$event",
            "account_id": account,
        });
        let event = pushed_event(&payload);
        assert_eq!(event.as_ref().map(|e| e.room_id.as_str()), Some("!room:example.org"));
        assert_eq!(event.and_then(|e| e.account_id).map(|a| a.to_string()), Some(account.to_ascii_lowercase()));
        assert!(pushed_event(&serde_json::json!({ "room_id": "!r:x" })).is_none());
        assert!(pushed_event(&serde_json::json!({ "room_id": "r", "event_id": "$e" })).is_none());
        let unknown = pushed_event(&serde_json::json!({ "room_id": "!r:x", "event_id": "$e", "account_id": "../x" }));
        assert_eq!(unknown.map(|e| e.account_id), Some(None));
    }
}
