use std::time::Duration;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Tunables. [`OmemoConfig::default`] is what production should use.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OmemoConfig {
    /// How many one-time prekeys the bundle offers.
    pub prekey_count: usize,
    /// Below this many unused prekeys the bundle is refilled to `prekey_count`.
    pub prekey_refill_threshold: usize,
    /// How often the signed prekey is replaced.
    pub signed_prekey_rotation: Duration,
    /// How long a replaced signed prekey still accepts prekey messages. Matches
    /// libsignal, which stops sending prekey messages for a session after 30 days.
    pub signed_prekey_grace: Duration,
    /// How long the record that a one-time prekey was used (by whom, with which ephemeral
    /// key: never the key itself, which is wiped on use) is kept if the sender's session is
    /// never confirmed by a follow-up message, so a replayed key exchange is recognised.
    pub used_prekey_grace: Duration,
    /// The largest payload accepted or produced, in bytes.
    pub max_payload_bytes: usize,
    /// The most `<key>` elements accepted in one message.
    pub max_keys_per_message: usize,
    /// How long after a rebuild [`crate::Omemo::rebuild_session`] declines to rebuild
    /// the same device again, so a burst of broken messages costs one rebuild.
    pub rebuild_cooldown: Duration,
}

impl Default for OmemoConfig {
    fn default() -> Self {
        Self {
            prekey_count: 100,
            prekey_refill_threshold: 25,
            signed_prekey_rotation: 7 * DAY,
            signed_prekey_grace: 30 * DAY,
            used_prekey_grace: 30 * DAY,
            max_payload_bytes: 1 << 20,
            max_keys_per_message: 2000,
            rebuild_cooldown: Duration::from_secs(10 * 60),
        }
    }
}
