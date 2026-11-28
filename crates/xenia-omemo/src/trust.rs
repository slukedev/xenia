use std::fmt;
use std::str::FromStr;

use libsignal_protocol::IdentityKey;

use crate::error::OmemoError;

/// How far the user trusts a device's identity key.
///
/// New devices follow Blind Trust Before Verification: they are
/// [`Trust::BlindlyTrusted`] until the user verifies any device of that account, and
/// [`Trust::Undecided`] from then on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trust {
    /// Seen after the user verified another device of the account: the user has to
    /// decide. Messages are not encrypted for it in the meantime.
    Undecided,
    /// Trusted without verification (BTBV, or accepted by the user).
    BlindlyTrusted,
    /// The user compared the fingerprint.
    Verified,
    /// The user rejected the device. Messages are never encrypted for it.
    Distrusted,
}

impl Trust {
    /// Whether messages are encrypted for a device with this trust.
    pub fn is_trusted(self) -> bool {
        matches!(self, Self::BlindlyTrusted | Self::Verified)
    }

    pub(crate) fn to_db(self) -> i64 {
        match self {
            Self::Undecided => 0,
            Self::BlindlyTrusted => 1,
            Self::Verified => 2,
            Self::Distrusted => 3,
        }
    }

    pub(crate) fn from_db(value: i64) -> Result<Self, OmemoError> {
        Ok(match value {
            0 => Self::Undecided,
            1 => Self::BlindlyTrusted,
            2 => Self::Verified,
            3 => Self::Distrusted,
            _ => return Err(OmemoError::CorruptStore("unknown trust value")),
        })
    }
}

/// A device's identity fingerprint: its Curve25519 identity public key.
///
/// Displays the way Conversations shows it: 64 lowercase hex digits in eight groups of
/// eight, separated by spaces.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    /// The fingerprint of an identity key.
    pub(crate) fn of(identity: &IdentityKey) -> Self {
        let mut bytes = [0u8; 32];
        // The key bytes come without the 0x05 type prefix and are always 32 bytes long.
        bytes.copy_from_slice(identity.public_key().public_key_bytes());
        Self(bytes)
    }

    /// The fingerprint of an OMEMO 2 identity key, given in Ed25519 form: its Curve25519
    /// form, the same as the device's OMEMO 0.3 fingerprint, as XEP-0384 recommends showing
    /// it. `None` if the bytes are not a usable key.
    pub fn of_ed25519(key: &[u8; 32]) -> Option<Self> {
        crate::v2::keys::RemoteIdentity::parse(key).ok().map(|identity| Self(identity.curve25519))
    }

    /// A fingerprint from its 32 key bytes, as a scanned code or another device carries it.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The raw 32 key bytes.
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The 64 hex digits without spaces.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, group) in self.0.chunks(4).enumerate() {
            if index > 0 {
                f.write_str(" ")?;
            }
            for byte in group {
                write!(f, "{byte:02x}")?;
            }
        }
        Ok(())
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({self})")
    }
}

/// Parses what users paste or scan: any case, any whitespace, with or without the
/// `05` key type prefix that Gajim and `xmpp:` URIs show.
impl FromStr for Fingerprint {
    type Err = OmemoError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let digits: Vec<u8> = text.bytes().filter(|byte| !byte.is_ascii_whitespace()).collect();
        let digits = match digits.len() {
            64 => &digits[..],
            66 if digits.starts_with(b"05") => &digits[2..],
            _ => return Err(OmemoError::InvalidFingerprint),
        };
        let mut bytes = [0u8; 32];
        for (byte, pair) in bytes.iter_mut().zip(digits.chunks(2)) {
            let high = hex_value(pair[0]).ok_or(OmemoError::InvalidFingerprint)?;
            let low = hex_value(pair[1]).ok_or(OmemoError::InvalidFingerprint)?;
            *byte = (high << 4) | low;
        }
        Ok(Self(bytes))
    }
}

fn hex_value(digit: u8) -> Option<u8> {
    char::from(digit).to_digit(16).and_then(|value| u8::try_from(value).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    // The identity key from the bundle example in XEP-0384 v0.3 test data
    // (BQFd2p/Oq97vAAdLKA09DlcSg0x1xWn260p1jaeyIhAZ), decoded independently.
    const KEY: [u8; 33] = [
        0x05, 0x01, 0x5d, 0xda, 0x9f, 0xce, 0xab, 0xde, 0xef, 0x00, 0x07, 0x4b, 0x28, 0x0d, 0x3d, 0x0e, 0x57, 0x12,
        0x83, 0x4c, 0x75, 0xc5, 0x69, 0xf6, 0xeb, 0x4a, 0x75, 0x8d, 0xa7, 0xb2, 0x22, 0x10, 0x19,
    ];
    const CONVERSATIONS: &str = "015dda9f ceabdeef 00074b28 0d3d0e57 12834c75 c569f6eb 4a758da7 b2221019";

    fn fingerprint() -> Fingerprint {
        Fingerprint::of(&IdentityKey::decode(&KEY).expect("valid key"))
    }

    #[test]
    fn display_matches_conversations_grouping() {
        assert_eq!(fingerprint().to_string(), CONVERSATIONS);
    }

    #[test]
    fn hex_has_no_type_prefix_and_no_spaces() {
        assert_eq!(fingerprint().to_hex(), CONVERSATIONS.replace(' ', ""));
    }

    #[test]
    fn parses_gajim_style_uppercase_with_prefix() {
        let gajim = format!("05{}", CONVERSATIONS.replace(' ', "").to_uppercase());
        assert_eq!(gajim.parse::<Fingerprint>().expect("parses"), fingerprint());
    }

    #[test]
    fn parses_its_own_display_form() {
        assert_eq!(CONVERSATIONS.parse::<Fingerprint>().expect("parses"), fingerprint());
    }

    #[test]
    fn rejects_wrong_length_and_non_hex() {
        assert!("015dda9f".parse::<Fingerprint>().is_err());
        let not_hex = CONVERSATIONS.replace('f', "g");
        assert!(not_hex.parse::<Fingerprint>().is_err());
        let wrong_prefix = format!("06{}", CONVERSATIONS.replace(' ', ""));
        assert!(wrong_prefix.parse::<Fingerprint>().is_err());
    }

    #[test]
    fn trust_round_trips_through_the_database_encoding() {
        for trust in [Trust::Undecided, Trust::BlindlyTrusted, Trust::Verified, Trust::Distrusted] {
            assert_eq!(Trust::from_db(trust.to_db()).expect("known"), trust);
        }
        assert!(Trust::from_db(9).is_err());
    }
}
