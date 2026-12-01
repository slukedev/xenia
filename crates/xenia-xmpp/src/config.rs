//! How an account is set up: where it keeps its files, who it is, and what the host app provides.

use std::{fmt, io, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use futures_util::future::BoxFuture;
use jid::BareJid;
use rustls::client::danger::ServerCertVerifier;

/// One DNS SRV record (RFC 2782).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrvRecord {
    /// The host to connect to, without a trailing dot. `"."` (or empty) means the service is
    /// decidedly not offered.
    pub target: String,
    pub port: u16,
    pub priority: u16,
    pub weight: u16,
}

/// Looks up SRV records. The default uses hickory-resolver with the system's DNS settings; on
/// iOS, where there's no resolv.conf for it to read, the host app supplies one backed by the
/// OS (dnssd's `DNSServiceQueryRecord`, or `nw_resolver`).
pub trait SrvResolver: Send + Sync {
    /// The records for `name`, such as `_xmpps-client._tcp.example.org.`. An error, or no
    /// records, means connecting falls back to the domain itself (ports 5223 and 5222).
    fn lookup_srv<'a>(&'a self, name: &'a str) -> BoxFuture<'a, io::Result<Vec<SrvRecord>>>;
}

/// Where the app keeps secrets (the Keychain on Apple platforms). Mirrors xenia-core's
/// `SecretStore`, so the same platform implementation can back both.
///
/// Calls are synchronous and quick; they happen when connecting and signing out.
pub trait SecretStore: Send + Sync {
    /// The value saved under `key`, if any.
    fn load(&self, key: &str) -> Option<String>;
    /// Saves `value` under `key`, replacing what was there. Returns false if it couldn't.
    fn save(&self, key: &str, value: &str) -> bool;
    /// Removes `key`. Removing something that isn't there is fine.
    fn delete(&self, key: &str);
}

/// How this client introduces itself in service discovery and software version answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserAgent {
    /// The software's name, like "Xenia".
    pub software: String,
    /// Its version, like "1.0".
    pub version: String,
    /// The disco identity type: "phone" for iPhone, "pc" for the Mac.
    pub device: String,
}

impl Default for UserAgent {
    fn default() -> Self {
        Self { software: "Xenia".into(), version: env!("CARGO_PKG_VERSION").into(), device: "phone".into() }
    }
}

/// How the first bytes travel to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// TLS from the first byte (XEP-0368).
    DirectTls,
    /// Plain TCP upgraded with `<starttls/>` before anything else is sent.
    StartTls,
    /// No encryption. Only ever used for a loopback address and only when
    /// [`AccountConfig::allow_plaintext_loopback`] is set: for tests.
    Plaintext,
}

/// A fixed server address instead of the domain's DNS records (an "advanced" setting, or tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerAddress {
    /// A host name or IP address.
    pub host: String,
    pub port: u16,
    pub transport: Transport,
}

/// Which certificates are trusted.
#[derive(Clone, Default)]
pub enum TrustPolicy {
    /// The operating system's trust store and revocation checks (rustls-platform-verifier).
    #[default]
    Platform,
    /// A verifier the host supplies, such as one trusting a test CA.
    Custom(Arc<dyn ServerCertVerifier>),
}

impl fmt::Debug for TrustPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Platform => f.write_str("Platform"),
            Self::Custom(_) => f.write_str("Custom"),
        }
    }
}

/// Timings that matter for responsiveness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// One connection attempt, from DNS to a bound session.
    pub connect: Duration,
    /// How long a request waits for its answer.
    pub request: Duration,
    /// Silence on the stream before we check it's still alive.
    pub keepalive: Duration,
    /// How long that check may take before the connection counts as dead.
    pub dead_after: Duration,
    /// The longest wait between reconnection attempts.
    pub max_backoff: Duration,
    /// How long a message may wait for the server's confirmation, over however many sessions,
    /// before it's marked [`SendState::Failed`](crate::SendState::Failed).
    pub outbox_expiry: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(30),
            request: Duration::from_secs(30),
            keepalive: Duration::from_secs(120),
            dead_after: Duration::from_secs(30),
            max_backoff: Duration::from_secs(300),
            outbox_expiry: Duration::from_secs(24 * 60 * 60),
        }
    }
}

/// Everything an [`XmppAccount`](crate::XmppAccount) needs to open.
#[derive(Clone)]
pub struct AccountConfig {
    /// A folder for this account only: its database and avatar cache live here.
    pub data_dir: PathBuf,
    /// The account's address.
    pub jid: BareJid,
    /// Starts this device's resource, like "xenia-iphone"; a stable random suffix is added.
    pub resource_tag: String,
    pub user_agent: UserAgent,
    /// Where the password lives.
    pub secrets: Arc<dyn SecretStore>,
    pub trust: TrustPolicy,
    /// Connect here instead of looking the domain up in DNS.
    pub server: Option<ServerAddress>,
    /// Lets [`Transport::Plaintext`] and `http://` uploads reach a loopback address. Never set
    /// this outside tests.
    pub allow_plaintext_loopback: bool,
    /// Fixed addresses for HTTP hosts (upload services), like DNS overrides.
    pub http_resolve: Vec<(String, SocketAddr)>,
    pub timeouts: Timeouts,
    /// SRV lookups for finding the server; `None` uses hickory-resolver.
    pub srv_resolver: Option<Arc<dyn SrvResolver>>,
    /// Publishes and uses OMEMO 2 next to OMEMO 0.3 (the default). Off, this device speaks
    /// OMEMO 0.3 only, like Conversations: for testing how others fall back to it.
    pub omemo2: bool,
}

impl fmt::Debug for AccountConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountConfig")
            .field("data_dir", &self.data_dir)
            .field("jid", &self.jid)
            .field("resource_tag", &self.resource_tag)
            .field("user_agent", &self.user_agent)
            .field("trust", &self.trust)
            .field("server", &self.server)
            .field("allow_plaintext_loopback", &self.allow_plaintext_loopback)
            .field("omemo2", &self.omemo2)
            .field("srv_resolver", &self.srv_resolver.as_ref().map(|_| "custom"))
            .finish_non_exhaustive()
    }
}

impl AccountConfig {
    /// A configuration with defaults for everything but the essentials.
    pub fn new(data_dir: impl Into<PathBuf>, jid: BareJid, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            data_dir: data_dir.into(),
            jid,
            resource_tag: "xenia".into(),
            user_agent: UserAgent::default(),
            secrets,
            trust: TrustPolicy::Platform,
            server: None,
            allow_plaintext_loopback: false,
            http_resolve: Vec::new(),
            timeouts: Timeouts::default(),
            srv_resolver: None,
            omemo2: true,
        }
    }

    /// The secret store key holding this account's password.
    pub fn password_key(&self) -> String {
        Self::password_key_for(&self.jid)
    }

    /// The secret store key holding the password of the account at `jid`.
    pub fn password_key_for(jid: &BareJid) -> String {
        format!("xenia.xmpp.{jid}.password")
    }

    /// The secret store key holding a room's password.
    pub fn room_password_key(&self, room: &BareJid) -> String {
        format!("xenia.xmpp.{}.room.{}.password", self.jid, room)
    }

    /// The secret store key holding the password an invitation to a room came with, until the
    /// invitation is answered.
    pub fn invite_password_key(&self, room: &BareJid) -> String {
        format!("xenia.xmpp.{}.invite.{}.password", self.jid, room)
    }
}
