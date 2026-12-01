//! What the examples share: secrets in memory, a listener that keeps what it heard, a config.

#![allow(dead_code)]

use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use xenia_core::*;

#[derive(Default)]
pub struct Memory(Mutex<HashMap<String, String>>);

impl SecretStore for Memory {
    fn load(&self, key: String) -> Option<String> {
        self.0.lock().unwrap().get(&key).cloned()
    }
    fn save(&self, key: String, value: String) -> bool {
        self.0.lock().unwrap().insert(key, value);
        true
    }
    fn delete(&self, key: String) {
        self.0.lock().unwrap().remove(&key);
    }
}

/// Keeps the latest accounts and lists, and prints session changes.
#[derive(Default)]
pub struct Heard {
    pub accounts: Mutex<Vec<AccountInfo>>,
    pub lists: Mutex<Option<ListState>>,
    mirror: Mutex<ListMirror>,
}

impl MessengerListener for Heard {
    fn on_accounts_changed(&self, accounts: Vec<AccountInfo>) {
        for account in &accounts {
            println!("account {}: {:?}, {:?}", account.title, account.state, account.connection);
        }
        *self.accounts.lock().unwrap() = accounts;
    }
    fn on_lists_changed(&self, change: ListChange) {
        let state = self.mirror.lock().unwrap().apply(change);
        *self.lists.lock().unwrap() = Some(state);
    }
    fn on_incoming_message(&self, _: IncomingMessage) {}
    fn on_encryption_changed(&self, _: AccountId, _: EncryptionStatus) {}
    fn on_verification_request(&self, _: AccountId, peer: VerificationPeer) {
        println!("verification request from {}", peer.user_id);
    }
}

impl Heard {
    /// Waits for every conversation of a loaded list that matches.
    pub async fn conversations(&self, done: impl Fn(&[ConversationSummary]) -> bool) -> Vec<ConversationSummary> {
        loop {
            if let Some(state) = self.lists.lock().unwrap().as_ref()
                && state.is_loaded
            {
                let all: Vec<ConversationSummary> =
                    state.together.pins.iter().chain(&state.together.rows).cloned().collect();
                if done(&all) {
                    return all;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

pub fn config(dir: &Path, name: &str) -> ClientConfig {
    ClientConfig {
        data_dir: dir.join("data").to_string_lossy().into(),
        cache_dir: dir.join("cache").to_string_lossy().into(),
        device_name: format!("Xenia {name}"),
        user_agent: format!("Xenia/{name}"),
        default_server: "localhost:8008".into(),
        srv_resolver: None,
        index_dir: None,
    }
}

pub fn matrix(user: &str, password: &str) -> AccountCredentials {
    AccountCredentials::Matrix { server: "localhost:8008".into(), username: user.into(), password: password.into() }
}

pub fn plain() -> AccountAppearance {
    AccountAppearance { name: String::new(), color: 0, symbol: String::new() }
}

pub fn messenger(config: ClientConfig, secrets: Arc<dyn SecretStore>) -> (Arc<Messenger>, Arc<Heard>) {
    let heard = Arc::new(Heard::default());
    (Messenger::new(config, secrets, heard.clone()), heard)
}
