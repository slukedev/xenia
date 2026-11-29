//! Which rooms have threads, so a conversation shows its Threads button from the first frame.
//! Learned as thread replies arrive and as timelines show thread roots, and kept in the
//! account's state store across launches.

use std::{collections::HashSet, sync::RwLock};

use matrix_sdk::{
    Client,
    ruma::{events::AnySyncTimelineEvent, serde::Raw},
};

use crate::sync::RwLockExt;

const KEY: &[u8] = b"xenia.threaded_rooms.v1";

#[derive(Default)]
pub(crate) struct ThreadedRooms {
    rooms: RwLock<HashSet<String>>,
    /// Held from reading the set to saving it, so an older copy never lands after a newer one.
    saving: tokio::sync::Mutex<()>,
}

impl ThreadedRooms {
    pub(crate) async fn load(client: &Client) -> Self {
        let saved = client.state_store().get_custom_value(KEY).await.ok().flatten();
        let rooms = saved.and_then(|bytes| serde_json::from_slice::<HashSet<String>>(&bytes).ok()).unwrap_or_default();
        Self { rooms: RwLock::new(rooms), saving: tokio::sync::Mutex::default() }
    }

    pub(crate) fn contains(&self, room_id: &str) -> bool {
        self.rooms.read_now().contains(room_id)
    }

    /// Remembers a room with threads, saving it when it's new. Returns whether it was.
    pub(crate) async fn learn(&self, client: &Client, room_id: &str) -> bool {
        if !self.rooms.write_now().insert(room_id.to_owned()) {
            return false;
        }
        let _saving = self.saving.lock().await;
        let bytes = serde_json::to_vec(&*self.rooms.read_now()).unwrap_or_default();
        if let Err(error) = client.state_store().set_custom_value_no_read(KEY, bytes).await {
            tracing::warn!("Couldn't save which rooms have threads: {error}");
        }
        true
    }
}

/// Whether an event is a reply in a thread. The relation stays readable in encrypted events.
pub(crate) fn is_thread_reply(event: &Raw<AnySyncTimelineEvent>) -> bool {
    #[derive(serde::Deserialize)]
    struct Relation {
        rel_type: Option<String>,
    }
    #[derive(serde::Deserialize)]
    struct Content {
        #[serde(rename = "m.relates_to")]
        relates_to: Option<Relation>,
    }
    event
        .get_field::<Content>("content")
        .ok()
        .flatten()
        .and_then(|c| c.relates_to)
        .and_then(|r| r.rel_type)
        .is_some_and(|rel| rel == "m.thread")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(json: serde_json::Value) -> Raw<AnySyncTimelineEvent> {
        Raw::new(&json).expect("serializes").cast_unchecked()
    }

    #[test]
    fn a_thread_reply_is_recognized_even_when_encrypted() {
        let reply = raw(serde_json::json!({
            "type": "m.room.encrypted",
            "content": { "ciphertext": "x", "m.relates_to": { "rel_type": "m.thread", "event_id": "$root" } },
        }));
        assert!(is_thread_reply(&reply));
    }

    #[test]
    fn a_plain_reply_or_message_is_not_a_thread_reply() {
        let quoted = raw(serde_json::json!({
            "type": "m.room.message",
            "content": { "body": "hi", "m.relates_to": { "m.in_reply_to": { "event_id": "$x" } } },
        }));
        let plain = raw(serde_json::json!({ "type": "m.room.message", "content": { "body": "hi" } }));
        assert!(!is_thread_reply(&quoted));
        assert!(!is_thread_reply(&plain));
    }

    #[tokio::test]
    async fn rooms_with_threads_are_kept_in_the_store() {
        let server = crate::account::tests::MockServer::start(|_, _| (404, "{}".to_owned()));
        let client = crate::account::tests::signed_in(&server);
        let rooms = ThreadedRooms::load(&client).await;
        assert!(rooms.learn(&client, "!a:x").await, "new");
        assert!(!rooms.learn(&client, "!a:x").await, "known");
        let again = ThreadedRooms::load(&client).await;
        assert!(again.contains("!a:x"));
        assert!(!again.contains("!b:x"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn rooms_learned_at_once_are_all_kept() {
        let server = crate::account::tests::MockServer::start(|_, _| (404, "{}".to_owned()));
        let client = crate::account::tests::signed_in(&server);
        let rooms = std::sync::Arc::new(ThreadedRooms::load(&client).await);
        let ids: Vec<String> = (0..64).map(|i| format!("!{i}:x")).collect();
        let learning = ids.iter().cloned().map(|id| {
            let (rooms, client) = (std::sync::Arc::clone(&rooms), client.clone());
            tokio::spawn(async move { rooms.learn(&client, &id).await })
        });
        for learned in futures_util::future::join_all(learning).await {
            assert!(learned.expect("learned"));
        }
        let again = ThreadedRooms::load(&client).await;
        assert!(ids.iter().all(|id| again.contains(id)), "the last save has every room");
    }
}
