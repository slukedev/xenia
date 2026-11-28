//! Types for sending: the bundle source the XMPP layer provides, and the outcome.

use async_trait::async_trait;
use xmpp_parsers::jid::BareJid;
use xmpp_parsers::legacy_omemo::{Bundle, Encrypted};

use crate::trust::Fingerprint;

/// The error type a [`BundleFetcher`] reports. Its text ends up in
/// [`SkipReason::FetchFailed`], so it must not contain secrets.
pub type FetchError = Box<dyn std::error::Error + Send + Sync>;

/// Fetches `<bundle>` elements over XMPP (PEP node
/// `eu.siacs.conversations.axolotl.bundles:<device id>`). Implemented by the XMPP layer.
#[async_trait]
pub trait BundleFetcher: Send + Sync {
    /// The device's published bundle, `Ok(None)` if it has none (`item-not-found`).
    async fn fetch_bundle(&self, jid: &BareJid, device_id: u32) -> Result<Option<Bundle>, FetchError>;
}

/// An account and one of its devices.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceAddress {
    /// The account.
    pub jid: BareJid,
    /// The OMEMO device id.
    pub device_id: u32,
}

/// Why a device was left out of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SkipReason {
    /// The user distrusted the device.
    Distrusted,
    /// The device is new and the user has verified another device of the account, so
    /// the user has to decide on it first (see [`crate::Omemo::trust_device`]).
    Undecided {
        /// What to show the user.
        fingerprint: Fingerprint,
    },
    /// The device has no bundle published.
    BundleUnavailable,
    /// Fetching the bundle failed.
    FetchFailed(String),
    /// The bundle is malformed or its signature does not verify.
    InvalidBundle(String),
    /// The bundle's identity key differs from the one stored for the device.
    IdentityChanged,
    /// The stored session could not encrypt; it will be rebuilt on the next message.
    BrokenSession,
}

/// A device that will not be able to read a message, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedDevice {
    /// The device.
    pub device: DeviceAddress,
    /// Why.
    pub reason: SkipReason,
}

/// An encrypted message, ready to be put into a `<message>`.
#[derive(Debug, Clone)]
pub struct EncryptOutcome {
    /// The `<encrypted>` element.
    pub encrypted: Encrypted,
    /// The devices that can read it.
    pub recipients: Vec<DeviceAddress>,
    /// The devices that cannot, and why.
    pub skipped: Vec<SkippedDevice>,
}

impl EncryptOutcome {
    /// New devices waiting for the user's decision, to surface in the UI.
    pub fn undecided(&self) -> impl Iterator<Item = (&DeviceAddress, &Fingerprint)> {
        self.skipped.iter().filter_map(|skipped| match &skipped.reason {
            SkipReason::Undecided { fingerprint } => Some((&skipped.device, fingerprint)),
            _ => None,
        })
    }
}
