//! What only the platform provides: the secret store, the folders, and how this device names
//! itself to servers.

pub mod paths;
pub mod secrets;

pub use paths::{APP_ID, PathsError, StoragePaths};
pub use secrets::{AppSecretStore, KeyringSecrets, MemorySecrets, SecretsError, UnavailableSecrets};

/// The server the Matrix sign-in starts with.
pub const DEFAULT_SERVER: &str = "matrix.org";

/// The platform's name in this device's session name and user agent.
pub fn platform_name() -> &'static str {
    if cfg!(target_os = "ios") {
        "iPhone"
    } else if cfg!(target_os = "macos") {
        "Mac"
    } else if cfg!(target_os = "android") {
        "Android"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else {
        "Linux"
    }
}

/// The core's configuration for these folders.
pub fn client_config(paths: &StoragePaths) -> xenia_core::ClientConfig {
    xenia_core::ClientConfig {
        data_dir: paths.data.to_string_lossy().into_owned(),
        cache_dir: paths.cache.to_string_lossy().into_owned(),
        device_name: format!("Xenia on {}", platform_name()),
        user_agent: format!("Xenia/{} ({})", env!("CARGO_PKG_VERSION"), platform_name()),
        default_server: DEFAULT_SERVER.to_owned(),
        srv_resolver: None,
        index_dir: None,
    }
}
