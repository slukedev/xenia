//! Xenia's XMPP engine: one account's connection, roster, chats, group chats, files and local
//! history, on tokio-xmpp and xmpp-parsers.
//!
//! Open an [`XmppAccount`] from an [`AccountConfig`], give it a password
//! ([`XmppAccount::set_password`], stored in the host's [`SecretStore`]), [`connect`] and listen
//! to [`XmppEvent`]s. Reads (conversations, timelines, roster) come from the account's SQLite
//! database; actions are async methods. Nothing blocks the async runtime.
//!
//! [`connect`]: XmppAccount::connect

mod account;
mod aesgcm;
mod caps;
mod chat;
pub mod config;
mod connection;
mod contacts;
mod disco;
mod displayed;
pub mod error;
mod files;
mod handler;
pub mod limits;
mod mam;
mod marks;
pub mod models;
mod muc;
mod nesting;
pub mod omemo;
pub mod payloads;
mod pep;
pub mod push;
mod register;
mod store;
#[cfg(feature = "testkit")]
pub mod testkit;
mod tls;
mod transport;
mod upload;
pub mod uri;
mod util;

pub use account::XmppAccount;
pub use chat::SendOptions;
pub use config::{
    AccountConfig, SecretStore, ServerAddress, SrvRecord, SrvResolver, Timeouts, Transport, TrustPolicy, UserAgent,
};
pub use error::{Result, XmppError};
pub use jid::{BareJid, FullJid, Jid};
pub use mam::ArchiveSearch;
pub use models::*;
pub use muc::RoomOptions;
pub use omemo::OmemoVersion;
pub use push::{ApnsRegistration, PushNode};
pub use uri::{UriError, XmppUri, parse_uri};

#[cfg(test)]
mod tests {
    /// tokio-xmpp logs every stanza through `log` at trace level. The `release_max_level_info`
    /// feature this crate turns on removes those records from release builds at compile time,
    /// whatever logger the app installs. (Debug builds keep them for development.)
    #[test]
    fn raw_stanza_logs_are_compiled_out_of_release_builds() {
        let release = !cfg!(debug_assertions);
        assert!(!release || log::STATIC_MAX_LEVEL <= log::LevelFilter::Info);
    }
}
