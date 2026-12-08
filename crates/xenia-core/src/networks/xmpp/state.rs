//! What this device keeps about an XMPP account beyond xenia-xmpp's database: notification
//! modes, drafts, whether receipts go out, and the push registration. They live in the
//! account's folder (`state.json`, written whole or not at all), where the extensions read the
//! modes and the receipts setting too.
//!
//! Modes and drafts stay on this device on purpose: a conversation muted on the phone may well
//! ring on the Mac, and a half-written message belongs to the device it was typed on (the app
//! may sync drafts itself). Pins, their order and marked-unread follow the account to its other
//! devices through xenia-xmpp's private PEP node instead; pins this file held before that are
//! moved there once (`pins`).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::{Deserialize, Serialize};

use crate::{models::NotificationMode, sync::MutexExt};

const FILE: &str = "state.json";

/// Where this device's pushes are registered for the account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PushState {
    /// The app server (`push.example.org`).
    pub app_server: String,
    /// Where it publishes for this device.
    pub service: String,
    pub node: String,
    /// The device token registered, so a new one registers again.
    pub token: String,
    pub device_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Saved {
    /// Pins from before they synced across devices, waiting to move to the engine's marks.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pins: BTreeMap<String, Option<f64>>,
    #[serde(default)]
    pub modes: BTreeMap<String, NotificationMode>,
    #[serde(default)]
    pub drafts: BTreeMap<String, String>,
    /// Receipts and read markers go out (the app's "Send read receipts"), so the extensions
    /// follow it too. `None`: on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_receipts: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push: Option<PushState>,
    /// The app server looked for and not found, so launches don't ask every time. Older
    /// versions kept only the domain (`no_push_on`, now ignored): those servers are asked again
    /// once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_push: Option<NoPush>,
}

/// A server found to have no push app server, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NoPush {
    /// The server's domain.
    pub domain: String,
    /// Unix seconds.
    pub checked_at: i64,
    /// The device token of that time: a new one asks again.
    pub token: String,
}

/// The state, in memory and on disk.
pub(crate) struct LocalState {
    path: PathBuf,
    saved: Mutex<Saved>,
    /// Held while writing, so the newest state is the one on disk.
    writes: tokio::sync::Mutex<()>,
}

impl LocalState {
    /// Reads the state (an empty one when there's none or it's damaged).
    pub(crate) async fn open(folder: &Path) -> Self {
        let path = folder.join(FILE);
        let read = path.clone();
        let saved = tokio::task::spawn_blocking(move || {
            std::fs::read(&read).ok().and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok())
        })
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
        Self { path, saved: Mutex::new(saved), writes: tokio::sync::Mutex::new(()) }
    }

    pub(crate) fn get(&self) -> Saved {
        self.saved.locked().clone()
    }

    /// Changes the state and saves it. Returns whether anything changed.
    pub(crate) async fn change(&self, change: impl FnOnce(&mut Saved)) -> bool {
        let _held = self.writes.lock().await;
        let snapshot = {
            let mut saved = self.saved.locked();
            let before = saved.clone();
            change(&mut saved);
            if *saved == before {
                return false;
            }
            saved.clone()
        };
        let path = self.path.clone();
        let written = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let bytes = serde_json::to_vec(&snapshot).map_err(std::io::Error::other)?;
            let partial = path.with_extension("json.partial");
            std::fs::write(&partial, bytes)?;
            std::fs::rename(&partial, &path)
        })
        .await;
        if !matches!(written, Ok(Ok(()))) {
            tracing::warn!("Couldn't save an XMPP account's settings on this device");
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn state_survives_reopening_and_damage() {
        let dir = tempfile::tempdir().expect("dir");
        let state = LocalState::open(dir.path()).await;
        assert!(
            state
                .change(|s| {
                    s.pins.insert("a@x.org".into(), Some(0.5));
                })
                .await
        );
        assert!(
            !state
                .change(|s| {
                    s.pins.insert("a@x.org".into(), Some(0.5));
                })
                .await,
            "no change, no write"
        );
        state
            .change(|s| {
                s.modes.insert("room@x.org".into(), NotificationMode::Mute);
            })
            .await;
        let again = LocalState::open(dir.path()).await.get();
        assert_eq!(again.pins.get("a@x.org"), Some(&Some(0.5)));
        assert_eq!(again.modes.get("room@x.org"), Some(&NotificationMode::Mute));
        std::fs::write(dir.path().join(FILE), b"{not json").expect("damage");
        assert_eq!(LocalState::open(dir.path()).await.get(), Saved::default());
    }

    #[test]
    fn an_older_no_push_entry_is_dropped_and_the_rest_kept() {
        let old = br#"{"modes":{},"drafts":{"a@x.org":"hi"},"no_push_on":"x.org"}"#;
        let saved: Saved = serde_json::from_slice(old).expect("reads");
        assert_eq!(saved.no_push, None, "asked again once");
        assert_eq!(saved.drafts.get("a@x.org").map(String::as_str), Some("hi"));
    }
}
