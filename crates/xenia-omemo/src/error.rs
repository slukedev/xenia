use xmpp_parsers::jid::BareJid;

use crate::encrypt::SkippedDevice;

/// Everything that can go wrong in the OMEMO engine.
///
/// No variant carries key material or plaintext, so errors are safe to log.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OmemoError {
    /// The SQLite store failed.
    #[error("OMEMO store error: {0}")]
    Storage(#[from] rusqlite::Error),

    /// The store holds the keys of another account.
    #[error("the OMEMO store belongs to {stored}, not {requested}")]
    AccountMismatch {
        /// The account the store was created for.
        stored: String,
        /// The account it was opened for.
        requested: BareJid,
    },

    /// The store was written by a newer version of this crate.
    #[error("the OMEMO store has schema version {0}, newer than this build understands")]
    UnsupportedSchema(i64),

    /// The store contents could not be decoded.
    #[error("the OMEMO store is corrupt: {0}")]
    CorruptStore(&'static str),

    /// The engine thread has stopped (after [`crate::Omemo::close`] or a crash).
    #[error("the OMEMO engine has shut down")]
    Closed,

    /// The engine thread could not be started.
    #[error("could not start the OMEMO engine thread: {0}")]
    Spawn(#[source] std::io::Error),

    /// An `<encrypted>` element or bundle is not well formed.
    #[error("malformed OMEMO data: {0}")]
    Malformed(&'static str),

    /// An `<encrypted>` element exceeds a size limit.
    #[error("OMEMO element too large: {0}")]
    TooLarge(&'static str),

    /// The message carries no key for this device.
    #[error("the message is not encrypted for this device")]
    NotForThisDevice,

    /// The message was already decrypted once (a duplicate delivery or a replay).
    #[error("the message was already decrypted")]
    Duplicate,

    /// The session with this device cannot decrypt the message (OMEMO 0.3), or there is no
    /// session to decrypt it with (OMEMO 2).
    ///
    /// Call [`crate::Omemo::rebuild`] and send the key-transport element it returns, so the
    /// sender starts over with a fresh session.
    #[error("the session with device {device_id} of {jid} is broken")]
    BrokenSession {
        /// The sender's account.
        jid: BareJid,
        /// The sender's device.
        device_id: u32,
    },

    /// An OMEMO 2 key element did not decrypt with the session or key exchange it names:
    /// it was altered, or the two sessions went out of step.
    ///
    /// OMEMO 2 forbids answering a decryption error with a new session on its own
    /// (XEP-0384 §8); offer the user [`crate::Omemo::rebuild`] instead.
    #[error("device {device_id} of {jid} sent a key that does not decrypt")]
    Undecryptable {
        /// The sender's account.
        jid: BareJid,
        /// The sender's device.
        device_id: u32,
    },

    /// A device presented an identity key other than the one stored for it.
    #[error("device {device_id} of {jid} presented a different identity key")]
    IdentityChanged {
        /// The account.
        jid: BareJid,
        /// The device.
        device_id: u32,
    },

    /// An OMEMO 0.3 message from a device that has sent OMEMO 2 before. It is refused: OMEMO
    /// 0.3 lacks OMEMO 2's protections (the SCE envelope), and an honest client only falls
    /// back if someone made it believe we lost OMEMO 2.
    #[error("device {device_id} of {jid} speaks OMEMO 2 but sent OMEMO 0.3")]
    Downgrade {
        /// The account.
        jid: BareJid,
        /// The device.
        device_id: u32,
    },
    /// The account's devices started more sessions with us than
    /// [`crate::OmemoConfig::max_new_sessions_per_account`] allows for now; this one was
    /// refused unread.
    #[error("{jid} started too many OMEMO sessions; try again later")]
    RateLimited {
        /// The account.
        jid: BareJid,
    },
    /// The payload did not authenticate: it, its IV or its tag was altered.
    #[error("the message payload failed authentication")]
    PayloadAuthentication,

    /// Not a single device of a recipient can receive the message, so it was not
    /// encrypted. `skipped` says why for each of that recipient's devices.
    #[error("none of the devices of {jid} can receive the message")]
    NoUsableDevices {
        /// The recipient nobody could encrypt for.
        jid: BareJid,
        /// Why each of the recipient's devices was left out.
        skipped: Vec<SkippedDevice>,
    },

    /// There was no device to encrypt for at all.
    #[error("there is no device to encrypt for")]
    NoRecipients,

    /// No identity is known for this device yet.
    #[error("no identity is known for device {device_id} of {jid}")]
    UnknownDevice {
        /// The account.
        jid: BareJid,
        /// The device.
        device_id: u32,
    },

    /// The fingerprint the user compared is not the device's.
    #[error("the fingerprint does not match device {device_id} of {jid}")]
    FingerprintMismatch {
        /// The account.
        jid: BareJid,
        /// The device.
        device_id: u32,
    },

    /// A text is not a valid fingerprint.
    #[error("not an OMEMO fingerprint")]
    InvalidFingerprint,

    /// libsignal reported an error this crate has no more specific variant for.
    #[error("Signal protocol error: {0}")]
    Protocol(String),
}

/// Shorthand for results of this crate.
pub type Result<T, E = OmemoError> = std::result::Result<T, E>;
