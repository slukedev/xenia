//! The Mac app's launch, headless, against the local test server: start, then add an account when
//! none was saved, as `AppModel.start` does with `-XeniaDevSignIn`. The secrets live in a file in
//! the data folder, so several runs at once share them the way copies of the app share the
//! Keychain.
//!
//!   cargo run -p xenia-core --example session_flow -- <data dir> <user> <password> <seconds> [sign-out]
//!
//! An empty password only restores. `sign-out` removes every account at the end.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use xenia_core::*;

#[path = "common/mod.rs"]
mod common;

/// Secrets in a JSON file, read and written on every call.
struct FileSecrets(PathBuf, Mutex<()>);

impl FileSecrets {
    fn read(&self) -> HashMap<String, String> {
        std::fs::read(&self.0).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    fn write(&self, map: &HashMap<String, String>) -> bool {
        std::fs::write(&self.0, serde_json::to_vec(map).unwrap_or_default()).is_ok()
    }
}

impl SecretStore for FileSecrets {
    fn load(&self, key: String) -> Option<String> {
        let _held = self.1.lock().unwrap();
        self.read().get(&key).cloned()
    }
    fn save(&self, key: String, value: String) -> bool {
        let _held = self.1.lock().unwrap();
        let mut map = self.read();
        map.insert(key, value);
        self.write(&map)
    }
    fn delete(&self, key: String) {
        let _held = self.1.lock().unwrap();
        let mut map = self.read();
        map.remove(&key);
        self.write(&map);
    }
}

fn folders(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir.join("data/sessions"))
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default()
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().expect("a data dir"));
    let user = args.next().expect("a user");
    let password = args.next().expect("a password");
    let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(5);
    let sign_out = args.next().as_deref() == Some("sign-out");
    std::fs::create_dir_all(&dir).expect("the data dir");
    let secrets = Arc::new(FileSecrets(dir.join("secrets.json"), Mutex::new(())));
    let (messenger, _heard) = common::messenger(common::config(&dir, "session flow"), secrets);

    messenger.clone().start().await;
    // An empty password stands for launching without a sign-in to fall back on.
    if messenger.accounts().is_empty() && !password.is_empty() {
        let result = messenger.clone().add_account(common::matrix(&user, &password), common::plain()).await;
        println!("add_account: {:?}", result.map(|a| a.address));
    }
    tokio::time::sleep(Duration::from_secs(seconds)).await;
    println!("accounts: {:?}", messenger.accounts().iter().map(|a| a.address.clone()).collect::<Vec<_>>());
    println!("folders: {:?}", folders(&dir));
    if sign_out {
        for account in messenger.accounts() {
            messenger.clone().remove_account(account.id).await.unwrap();
        }
        println!("folders after removing: {:?}", folders(&dir));
    }
}
