//! Where an XMPP account lives on the device, and who may run its session.
//!
//! - The session secret (`xenia.session.v1.<account id>`) is a small JSON record naming the
//!   address; the password is in the secret store under xenia-xmpp's own key, never on disk.
//! - The account's folder (`<data>/xmpp/<account id>`) holds xenia-xmpp's database, the OMEMO
//!   keys beside it, this adapter's own state (notification modes, drafts, the receipts
//!   setting, push) and the session lock.
//! - The session lock (`session.lock`, an exclusive file lock) is held by whichever process
//!   runs the XMPP session: the app while it's in front, or a notification or share extension
//!   for a few seconds. Two sessions at once would each advance the OMEMO ratchets and archive
//!   cursors behind the other's back.

use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use xenia_xmpp::{AccountConfig, BareJid, ServerAddress, SrvRecord, SrvResolver, Timeouts, TrustPolicy, UserAgent};

use crate::{
    error::{Result, XeniaError},
    ids::AccountId,
    platform::{ClientConfig, SecretStore},
    session::session_key,
};

/// What's saved under the account's session key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredXmpp {
    /// Marks the record as XMPP's, so nothing reads it as a Matrix session.
    pub network: String,
    pub jid: String,
}

impl StoredXmpp {
    pub(crate) fn new(jid: &BareJid) -> Self {
        Self { network: "xmpp".into(), jid: jid.to_string() }
    }

    pub(crate) fn jid(&self) -> Option<BareJid> {
        BareJid::new(&self.jid).ok().filter(|j| j.node().is_some())
    }
}

/// The saved XMPP session of an account, if it has one.
pub(crate) fn saved(secrets: &dyn SecretStore, account: &AccountId) -> Option<StoredXmpp> {
    let raw = secrets.load(session_key(account))?;
    serde_json::from_str::<StoredXmpp>(&raw).ok().filter(|s| s.network == "xmpp" && s.jid().is_some())
}

pub(crate) fn save(secrets: &dyn SecretStore, account: &AccountId, stored: &StoredXmpp) -> Result<()> {
    let raw = serde_json::to_string(stored).map_err(XeniaError::generic)?;
    if secrets.save(session_key(account), raw) {
        Ok(())
    } else {
        Err(XeniaError::generic("the secret store refused the session"))
    }
}

/// The account's folder.
pub(crate) fn folder(config: &ClientConfig, account: &AccountId) -> PathBuf {
    Path::new(&config.data_dir).join("xmpp").join(account.as_str())
}

/// Where downloaded files are kept for showing again (the system may clear it).
pub(crate) fn media_folder(config: &ClientConfig, account: &AccountId) -> PathBuf {
    Path::new(&config.cache_dir).join("xmpp").join(account.as_str()).join("media")
}

/// The app's secret store, as xenia-xmpp asks for it.
pub(crate) struct Secrets(pub Arc<dyn SecretStore>);

impl xenia_xmpp::SecretStore for Secrets {
    fn load(&self, key: &str) -> Option<String> {
        self.0.load(key.to_owned())
    }
    fn save(&self, key: &str, value: &str) -> bool {
        self.0.save(key.to_owned(), value.to_owned())
    }
    fn delete(&self, key: &str) {
        self.0.delete(key.to_owned());
    }
}

/// How long the core waits for the platform's SRV lookup before connecting to the domain.
const SRV_TIMEOUT: Duration = Duration::from_secs(8);
/// The most records taken from one lookup.
const MAX_SRV_RECORDS: usize = 32;

/// The platform's SRV lookups (dnssd on iOS), as xenia-xmpp asks for them.
struct PlatformSrv(Arc<dyn crate::platform::SrvResolver>);

impl SrvResolver for PlatformSrv {
    fn lookup_srv<'a>(&'a self, name: &'a str) -> BoxFuture<'a, io::Result<Vec<SrvRecord>>> {
        Box::pin(async move {
            let found = tokio::time::timeout(SRV_TIMEOUT, self.0.resolve(name.to_owned()))
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the platform's SRV lookup took too long"))?;
            Ok(found.into_iter().filter_map(srv_record).take(MAX_SRV_RECORDS).collect())
        })
    }
}

/// A record from the platform, if its target is a host name (or `.`, "not offered").
fn srv_record(record: crate::platform::SrvRecord) -> Option<SrvRecord> {
    let target = match record.target.trim() {
        "." => ".".to_owned(),
        name => name.trim_end_matches('.').to_owned(),
    };
    let is_name = target == "."
        || (target.len() <= 253
            && !target.is_empty()
            && target.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            }));
    is_name.then_some(SrvRecord { target, port: record.port, priority: record.priority, weight: record.weight })
}

/// What tests change about how accounts reach their server: a fixed address, a test CA, and
/// HTTP host overrides. The apps never set any of it.
#[derive(Clone, Default)]
pub(crate) struct Reach {
    pub trust: Option<TrustPolicy>,
    pub server: Option<ServerAddress>,
    pub http_resolve: Vec<(String, std::net::SocketAddr)>,
    pub timeouts: Option<Timeouts>,
    pub srv_resolver: Option<Arc<dyn SrvResolver>>,
}

/// The engine's configuration for an account.
pub(crate) fn account_config(
    config: &ClientConfig,
    secrets: &Arc<dyn SecretStore>,
    account: &AccountId,
    jid: BareJid,
    reach: &Reach,
) -> AccountConfig {
    let mut out = AccountConfig::new(folder(config, account), jid, Arc::new(Secrets(Arc::clone(secrets))));
    let device = if config.device_name.to_lowercase().contains("mac") { "pc" } else { "phone" };
    out.user_agent =
        UserAgent { software: "Xenia".into(), version: env!("CARGO_PKG_VERSION").into(), device: device.into() };
    out.resource_tag = "xenia".into();
    apply_reach(&mut out, config, reach);
    out
}

/// How the engine finds and trusts servers: the platform's SRV lookups, and what tests change.
pub(crate) fn apply_reach(out: &mut AccountConfig, config: &ClientConfig, reach: &Reach) {
    if let Some(trust) = &reach.trust {
        out.trust = trust.clone();
    }
    out.server = reach.server.clone();
    out.http_resolve = reach.http_resolve.clone();
    if let Some(timeouts) = reach.timeouts {
        out.timeouts = timeouts;
    }
    out.srv_resolver = reach.srv_resolver.clone().or_else(|| {
        config.srv_resolver.as_ref().map(|platform| Arc::new(PlatformSrv(Arc::clone(platform))) as Arc<dyn SrvResolver>)
    });
}

/// The exclusive right to run an account's XMPP session, held until dropped.
#[derive(Debug)]
pub(crate) struct SessionLock {
    _file: File,
}

impl SessionLock {
    /// Takes the lock, waiting up to `wait` for another process to let go. `None` when it
    /// didn't (or the folder can't be written).
    pub(crate) async fn acquire(folder: &Path, wait: Duration) -> Option<Self> {
        let path = folder.join("session.lock");
        let folder = folder.to_owned();
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&folder).ok()?;
            let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path).ok()?;
            let deadline = std::time::Instant::now() + wait;
            loop {
                match file.try_lock() {
                    Ok(()) => return Some(Self { _file: file }),
                    Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => return None,
                }
            }
        })
        .await
        .ok()
        .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_one_holder_at_a_time() {
        let dir = tempfile::tempdir().expect("dir");
        let first = SessionLock::acquire(dir.path(), Duration::ZERO).await.expect("free");
        assert!(SessionLock::acquire(dir.path(), Duration::from_millis(120)).await.is_none(), "held");
        drop(first);
        assert!(SessionLock::acquire(dir.path(), Duration::ZERO).await.is_some(), "free again");
    }

    struct Answers(Vec<crate::platform::SrvRecord>);

    #[async_trait::async_trait]
    impl crate::platform::SrvResolver for Answers {
        async fn resolve(&self, name: String) -> Vec<crate::platform::SrvRecord> {
            assert_eq!(name, "_xmpps-client._tcp.example.org.");
            self.0.clone()
        }
    }

    fn platform(target: &str, port: u16) -> crate::platform::SrvRecord {
        crate::platform::SrvRecord { target: target.into(), port, priority: 0, weight: 0 }
    }

    #[tokio::test]
    async fn the_platforms_srv_records_are_checked_before_use() {
        let resolver = PlatformSrv(Arc::new(Answers(vec![
            platform("xmpp.example.org.", 5223),
            platform(".", 0),
            platform("evil host/../", 5223),
            platform(&format!("{}.org", "a".repeat(70)), 5223),
        ])));
        let found = resolver.lookup_srv("_xmpps-client._tcp.example.org.").await.expect("answers");
        let targets: Vec<&str> = found.iter().map(|r| r.target.as_str()).collect();
        assert_eq!(targets, ["xmpp.example.org", "."]);
        assert_eq!(found[0].port, 5223);
    }

    #[test]
    fn the_platforms_resolver_is_used_unless_a_test_fixes_one() {
        let secrets = crate::accounts::tests::Secrets::with(&[]) as Arc<dyn crate::platform::SecretStore>;
        let mut config = ClientConfig {
            data_dir: "/tmp/x".into(),
            cache_dir: "/tmp/y".into(),
            device_name: "Xenia on iPhone".into(),
            user_agent: "Xenia/test".into(),
            default_server: String::new(),
            srv_resolver: None,
            index_dir: None,
        };
        let id = AccountId::new_random();
        let jid = BareJid::new("luke@example.org").expect("jid");
        let plain = account_config(&config, &secrets, &id, jid.clone(), &Reach::default());
        assert!(plain.srv_resolver.is_none(), "hickory");
        config.srv_resolver = Some(Arc::new(Answers(Vec::new())));
        let platform = account_config(&config, &secrets, &id, jid, &Reach::default());
        assert!(platform.srv_resolver.is_some());
    }

    #[test]
    fn a_matrix_session_is_not_read_as_xmpp() {
        let secrets = crate::accounts::tests::Secrets::with(&[]);
        let id = AccountId::new_random();
        secrets.save(session_key(&id), r#"{"session":{},"homeserver_url":"x"}"#.into());
        assert!(saved(secrets.as_ref(), &id).is_none());
        let jid = BareJid::new("luke@example.org").expect("jid");
        save(secrets.as_ref(), &id, &StoredXmpp::new(&jid)).expect("saves");
        assert_eq!(saved(secrets.as_ref(), &id).and_then(|s| s.jid()), Some(jid));
    }
}
