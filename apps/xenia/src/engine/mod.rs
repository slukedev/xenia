//! The bridge between the UI and `xenia-core`: one `Messenger` for the app's life on a thread of
//! its own, an [`AppStore`] of signals on the UI thread, and actions that return at once.
//! See `ARCHITECTURE.md`.

mod accounts;
mod bridge;
pub mod conversation_prefs;
mod details;
mod errors;
mod lifecycle;
mod lists;
mod media;
mod notifications;
pub mod push;
mod request;
pub mod settings_extra;
pub mod share;
mod store;

pub use accounts::{AppearanceChoice, Preferences, VerifyTarget, Verifying, XmppCheck};
pub use bridge::{Bridge, EngineOptions, SecretsSource};
pub use details::ThreadFeed;
pub use errors::{ActionError, EngineStatus, StartError};
pub use lifecycle::follow_lifecycle;
pub use lists::{
    Directory, DirectoryChanges, ListMirror, ListSource, ListView, Lists, PendingChange, Shared, empty_list, is_plain,
    plain_query,
};
pub use media::{AvatarSource, decode_avatar};
pub(crate) use media::{ByteLru, DecodeSlot};
pub use request::{Latest, Reply, Ticket, spawn_in};
pub use store::{AppStore, Numbered, Phase, ShownConversation, VerificationRequest, app_store};

use crate::platform::{StoragePaths, secrets};

/// The options of the app as it ships: the platform's secret store and folders. Reads NSH's data
/// directory, so call it on the UI thread.
pub fn system_options() -> EngineOptions {
    EngineOptions { paths: StoragePaths::for_app(nsh_core::prelude::data_dir()), secrets: SecretsSource::System }
}

/// Options for a test or preview: secrets in memory, files under `dir`.
pub fn ephemeral_options(dir: &std::path::Path) -> EngineOptions {
    EngineOptions {
        paths: Ok(StoragePaths { data: dir.join("stores"), cache: dir.join("cache") }),
        secrets: SecretsSource::Given(std::sync::Arc::new(secrets::MemorySecrets::new())),
    }
}
