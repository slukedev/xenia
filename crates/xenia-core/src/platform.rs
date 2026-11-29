//! Services only the platform can provide, implemented by each app.

/// Where the app keeps secrets: the session's access token and the key that encrypts the local
/// database. On Apple platforms this is the Keychain; Android would use the Keystore, Windows the
/// Credential Manager, Linux the Secret Service.
///
/// Calls are synchronous and quick; they happen when signing in, restoring and signing out.
#[uniffi::export(rust, foreign)]
pub trait SecretStore: Send + Sync {
    /// The value saved under `key`, if any.
    fn load(&self, key: String) -> Option<String>;
    /// Saves `value` under `key`, replacing what was there. Returns false if it couldn't.
    fn save(&self, key: String, value: String) -> bool;
    /// Removes `key`. Removing something that isn't there is fine.
    fn delete(&self, key: String);
}

/// One DNS SRV record (RFC 2782), as the platform's resolver found it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SrvRecord {
    /// The host to connect to, with or without the trailing dot. `"."` means the service is
    /// decidedly not offered.
    pub target: String,
    pub port: u16,
    pub priority: u16,
    pub weight: u16,
}

/// Looks up DNS SRV records with the platform's own resolver, for finding XMPP servers
/// (`_xmpps-client._tcp.example.org.`). On iOS there's no resolv.conf for the core's resolver
/// to read, so the app supplies one backed by dnssd. Without one, the core asks the system's
/// configured DNS servers itself.
///
/// Called off the main thread; it should give up after a few seconds by itself (the core also
/// stops waiting after `SRV_TIMEOUT`).
#[uniffi::export(with_foreign)]
#[async_trait::async_trait]
pub trait SrvResolver: Send + Sync {
    /// The records for `name`. Empty when there are none, the lookup failed or timed out: the
    /// core then connects to the domain itself (ports 5223 and 5222).
    async fn resolve(&self, name: String) -> Vec<SrvRecord>;
}

/// Where Xenia keeps its files, and how this device introduces itself.
#[derive(Clone, uniffi::Record)]
pub struct ClientConfig {
    /// A folder for databases that must survive (the session's state and encryption keys).
    pub data_dir: String,
    /// A folder the system may clear (media cache).
    pub cache_dir: String,
    /// Shown in the account's device list, like "Xenia on iPhone".
    pub device_name: String,
    /// The HTTP user agent, like "Xenia/1.0 (iOS 27.0)".
    pub user_agent: String,
    /// The server the sign-in screen starts with, like "matrix.org".
    pub default_server: String,
    /// The platform's DNS SRV lookups, for finding XMPP servers; `None` uses the core's own
    /// resolver.
    #[uniffi(default = None)]
    pub srv_resolver: Option<std::sync::Arc<dyn SrvResolver>>,
    /// A folder only the app opens, outside any shared container, for the message search index:
    /// iOS kills an app suspended while it holds a lock on a file in a shared container, and the
    /// index locks its files as it writes. `None` keeps it beside the stores.
    #[uniffi(default = None)]
    pub index_dir: Option<String>,
}

impl std::fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientConfig")
            .field("data_dir", &self.data_dir)
            .field("cache_dir", &self.cache_dir)
            .field("device_name", &self.device_name)
            .field("user_agent", &self.user_agent)
            .field("default_server", &self.default_server)
            .field("srv_resolver", &self.srv_resolver.as_ref().map(|_| "the platform's"))
            .field("index_dir", &self.index_dir)
            .finish()
    }
}
