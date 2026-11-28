//! Types and checks for receiving.

use std::fmt;

use xmpp_parsers::legacy_omemo::Encrypted;
use xmpp_parsers::minidom::Element;

use crate::config::OmemoConfig;
use crate::error::{OmemoError, Result};
use crate::payload::{IV_LEN, LEGACY_IV_LEN};
use crate::trust::{Fingerprint, Trust};

/// A Signal message for one device is a few hundred bytes; this is generous.
const MAX_KEY_ELEMENT_BYTES: usize = 4096;

/// A decrypted message.
#[derive(Clone, PartialEq, Eq)]
pub struct Decrypted {
    /// The message text, or `None` for a key-transport element (no payload), which
    /// only moves the session forward and must not be shown.
    pub plaintext: Option<Vec<u8>>,
    /// The sending device.
    pub sender_device: u32,
    /// The sending device's identity fingerprint.
    pub fingerprint: Fingerprint,
    /// How far the user trusts the sending device. Messages from untrusted devices
    /// are still decrypted; show them as such.
    pub trust: Trust,
    /// The message started a new session (it was a prekey message).
    pub new_session: bool,
    /// One of our one-time prekeys was used up: publish [`crate::Omemo::own_bundle`]
    /// again so no one else uses it.
    pub republish_bundle: bool,
}

impl fmt::Debug for Decrypted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decrypted")
            .field("plaintext", &self.plaintext.as_ref().map(|text| format!("<{} bytes>", text.len())))
            .field("sender_device", &self.sender_device)
            .field("fingerprint", &self.fingerprint)
            .field("trust", &self.trust)
            .field("new_session", &self.new_session)
            .field("republish_bundle", &self.republish_bundle)
            .finish()
    }
}

/// Parses an `<encrypted xmlns='eu.siacs.conversations.axolotl'>` element and checks
/// it against the size limits.
pub fn parse_encrypted(element: Element, config: &OmemoConfig) -> Result<Encrypted> {
    let encrypted = Encrypted::try_from(element).map_err(|_| OmemoError::Malformed("encrypted element"))?;
    check_limits(&encrypted, config)?;
    Ok(encrypted)
}

pub(crate) fn check_limits(encrypted: &Encrypted, config: &OmemoConfig) -> Result<()> {
    let header = &encrypted.header;
    if header.keys.len() > config.max_keys_per_message {
        return Err(OmemoError::TooLarge("too many keys"));
    }
    if header.keys.iter().any(|key| key.data.len() > MAX_KEY_ELEMENT_BYTES) {
        return Err(OmemoError::TooLarge("key element"));
    }
    if !matches!(header.iv.data.len(), IV_LEN | LEGACY_IV_LEN) {
        return Err(OmemoError::Malformed("IV length"));
    }
    if let Some(payload) = &encrypted.payload
        && payload.data.len() > config.max_payload_bytes
    {
        return Err(OmemoError::TooLarge("payload"));
    }
    Ok(())
}
