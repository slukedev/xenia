//! Types for sending: the bundle source the XMPP layer provides, and the outcome.

use async_trait::async_trait;
use xmpp_parsers::jid::BareJid;
use xmpp_parsers::legacy_omemo::{Bundle, Encrypted};

use crate::Version;
use crate::trust::Fingerprint;
use crate::v2;

/// The error type a [`BundleFetcher`] reports. Its text ends up in
/// [`SkipReason::FetchFailed`], so it must not contain secrets.
pub type FetchError = Box<dyn std::error::Error + Send + Sync>;

/// Fetches bundles over XMPP. Implemented by the XMPP layer.
#[async_trait]
pub trait BundleFetcher: Send + Sync {
    /// The device's OMEMO 0.3 bundle (PEP node
    /// `eu.siacs.conversations.axolotl.bundles:<device id>`), `Ok(None)` if it has none
    /// (`item-not-found`).
    async fn fetch_bundle(&self, jid: &BareJid, device_id: u32) -> Result<Option<Bundle>, FetchError>;

    /// The device's OMEMO 2 bundle (item `<device id>` of [`v2::BUNDLES_NODE`]), `Ok(None)`
    /// if it has none. Fetchers that only know OMEMO 0.3 find none.
    async fn fetch_bundle_v2(&self, _jid: &BareJid, _device_id: u32) -> Result<Option<v2::Bundle>, FetchError> {
        Ok(None)
    }
}

/// Who a message is for: each account's device ids, by the OMEMO version to use for them.
/// Our own account may be listed, for our other devices; this device is left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recipients {
    /// Devices that get OMEMO 0.3.
    pub v03: Vec<(BareJid, Vec<u32>)>,
    /// Devices that get OMEMO 2.
    pub v2: Vec<(BareJid, Vec<u32>)>,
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
    /// The device was to get OMEMO 0.3 but speaks OMEMO 2: it is, or was, in its account's
    /// OMEMO 2 device list, or sent OMEMO 2. It never gets OMEMO 0.3 again, or a server that
    /// edits device lists could take OMEMO 2's protections away.
    SpeaksOmemo2,
}

/// A device that will not be able to read a message, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedDevice {
    /// The device.
    pub device: DeviceAddress,
    /// The version it was to get.
    pub version: Version,
    /// Why.
    pub reason: SkipReason,
}

/// An encrypted message in one version, ready to be put into a `<message>`.
#[derive(Debug, Clone)]
pub struct EncryptOutcome<E = Encrypted> {
    /// The `<encrypted>` element.
    pub encrypted: E,
    /// The devices that can read it.
    pub recipients: Vec<DeviceAddress>,
    /// The devices that cannot, and why.
    pub skipped: Vec<SkippedDevice>,
}

impl<E> EncryptOutcome<E> {
    /// New devices waiting for the user's decision, to surface in the UI.
    pub fn undecided(&self) -> impl Iterator<Item = (&DeviceAddress, &Fingerprint)> {
        undecided(&self.skipped)
    }
}

/// An encrypted message for [`Recipients`]: an `<encrypted>` element for each version some
/// device gets, all of which go into the same `<message>`.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// The OMEMO 0.3 element, if any device gets OMEMO 0.3.
    pub v03: Option<Encrypted>,
    /// The OMEMO 2 element, if any device gets OMEMO 2.
    pub v2: Option<v2::Encrypted>,
    /// The devices that can read it, and in which version.
    pub recipients: Vec<(DeviceAddress, Version)>,
    /// The devices that cannot, and why.
    pub skipped: Vec<SkippedDevice>,
}

impl Outcome {
    /// New devices waiting for the user's decision, to surface in the UI.
    pub fn undecided(&self) -> impl Iterator<Item = (&DeviceAddress, &Fingerprint)> {
        undecided(&self.skipped)
    }
}

fn undecided(skipped: &[SkippedDevice]) -> impl Iterator<Item = (&DeviceAddress, &Fingerprint)> {
    skipped.iter().filter_map(|skipped| match &skipped.reason {
        SkipReason::Undecided { fingerprint } => Some((&skipped.device, fingerprint)),
        _ => None,
    })
}
