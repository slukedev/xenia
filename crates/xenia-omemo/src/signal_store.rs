//! libsignal's store traits over [`Store`].
//!
//! libsignal wants each store as a separate `&mut`, so each trait gets its own small
//! view over the shared connection.

use std::cell::Cell;
use std::fmt;
use std::sync::Mutex;

use async_trait::async_trait;
use libsignal_protocol::{
    Direction, GenericSignedPreKey, IdentityChange, IdentityKey, IdentityKeyPair, IdentityKeyStore, KyberPreKeyId,
    KyberPreKeyRecord, KyberPreKeyStore, PreKeyId, PreKeyRecord, PreKeyStore, ProtocolAddress, SessionRecord,
    SessionStore, SignalProtocolError, SignedPreKeyId, SignedPreKeyRecord, SignedPreKeyStore,
};

use crate::Version;
use crate::error::OmemoError;
use crate::store::{Store, unix_now};
use crate::trust::Trust;

type SignalResult<T> = std::result::Result<T, SignalProtocolError>;

/// Carries a store error through libsignal so it comes out typed on the other side.
/// libsignal requires `UnwindSafe`, which `rusqlite::Error` is not; a `Mutex` is.
#[derive(Debug)]
struct Carried(Mutex<Option<OmemoError>>);

impl fmt::Display for Carried {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OMEMO store failure")
    }
}

impl std::error::Error for Carried {}

fn storage(error: OmemoError) -> SignalProtocolError {
    SignalProtocolError::ApplicationCallbackError("omemo store", Box::new(Carried(Mutex::new(Some(error)))))
}

fn device(address: &ProtocolAddress) -> u32 {
    address.device_id().into()
}

pub(crate) struct Sessions<'a>(pub &'a Store);

#[async_trait(?Send)]
impl SessionStore for Sessions<'_> {
    async fn load_session(&self, address: &ProtocolAddress) -> SignalResult<Option<SessionRecord>> {
        self.0
            .session(address.name(), device(address))
            .map_err(storage)?
            .map(|bytes| SessionRecord::deserialize(&bytes))
            .transpose()
    }

    async fn store_session(&mut self, address: &ProtocolAddress, record: &SessionRecord) -> SignalResult<()> {
        self.0.store_session(address.name(), device(address), &record.serialize()?).map_err(storage)
    }
}

/// Our identity and the identities of remote devices.
///
/// libsignal only learns whether a key is the one already stored for a device; the
/// user's trust decisions are applied by the engine before and after libsignal runs.
pub(crate) struct Identities<'a> {
    pub store: &'a Store,
    pub key_pair: &'a IdentityKeyPair,
    pub registration_id: u32,
}

impl Identities<'_> {
    /// Blind Trust Before Verification: once any device of an account is verified,
    /// devices that show up later need the user's decision.
    pub fn initial_trust(store: &Store, jid: &str) -> Result<Trust, OmemoError> {
        Ok(if store.blind_trust_ended(jid)? { Trust::Undecided } else { Trust::BlindlyTrusted })
    }
}

#[async_trait(?Send)]
impl IdentityKeyStore for Identities<'_> {
    async fn get_identity_key_pair(&self) -> SignalResult<IdentityKeyPair> {
        Ok(*self.key_pair)
    }

    async fn get_local_registration_id(&self) -> SignalResult<u32> {
        Ok(self.registration_id)
    }

    async fn save_identity(
        &mut self,
        address: &ProtocolAddress,
        identity: &IdentityKey,
    ) -> SignalResult<IdentityChange> {
        let (jid, device_id) = (address.name(), device(address));
        match self.store.identity(jid, device_id).map_err(storage)? {
            Some(row) if row.identity_key.as_slice() == identity.serialize().as_ref() => {
                Ok(IdentityChange::NewOrUnchanged)
            }
            // A device id never changes its key in OMEMO; is_trusted_identity refuses
            // this before libsignal gets here, so reaching it means a logic error.
            Some(_) => Err(SignalProtocolError::UntrustedIdentity(address.clone())),
            None => {
                let trust = Identities::initial_trust(self.store, jid).map_err(storage)?;
                self.store
                    .insert_identity(jid, device_id, &identity.serialize(), trust, unix_now())
                    .map_err(storage)?;
                Ok(IdentityChange::NewOrUnchanged)
            }
        }
    }

    async fn is_trusted_identity(
        &self,
        address: &ProtocolAddress,
        identity: &IdentityKey,
        _direction: Direction,
    ) -> SignalResult<bool> {
        Ok(self
            .store
            .identity(address.name(), device(address))
            .map_err(storage)?
            .is_none_or(|row| row.identity_key.as_slice() == identity.serialize().as_ref()))
    }

    async fn get_identity(&self, address: &ProtocolAddress) -> SignalResult<Option<IdentityKey>> {
        self.store
            .identity(address.name(), device(address))
            .map_err(storage)?
            .map(|row| IdentityKey::decode(&row.identity_key))
            .transpose()
    }
}

/// One-time prekeys. libsignal "removes" a prekey as soon as a prekey message has
/// been decrypted with it; it is only marked here, and deleted once the sender's
/// session is confirmed, because the sender may repeat the prekey message until then.
pub(crate) struct PreKeys<'a> {
    pub store: &'a Store,
    pub sender: Option<&'a ProtocolAddress>,
    pub consumed: Cell<bool>,
}

impl<'a> PreKeys<'a> {
    pub fn new(store: &'a Store, sender: Option<&'a ProtocolAddress>) -> Self {
        Self { store, sender, consumed: Cell::new(false) }
    }
}

#[async_trait(?Send)]
impl PreKeyStore for PreKeys<'_> {
    async fn get_pre_key(&self, prekey_id: PreKeyId) -> SignalResult<PreKeyRecord> {
        self.store
            .prekey(prekey_id.into(), Version::V03)
            .map_err(storage)?
            .ok_or(SignalProtocolError::InvalidPreKeyId)
            .and_then(|bytes| PreKeyRecord::deserialize(&bytes))
    }

    async fn save_pre_key(&mut self, prekey_id: PreKeyId, record: &PreKeyRecord) -> SignalResult<()> {
        self.store.insert_prekey(prekey_id.into(), &record.serialize()?, Version::V03).map_err(storage)
    }

    async fn remove_pre_key(&mut self, prekey_id: PreKeyId) -> SignalResult<()> {
        let sender = self.sender.ok_or(SignalProtocolError::InvalidState(
            "remove_pre_key",
            "prekey consumed outside a decryption".to_owned(),
        ))?;
        self.store.mark_prekey_used(prekey_id.into(), sender.name(), device(sender), unix_now()).map_err(storage)?;
        self.consumed.set(true);
        Ok(())
    }
}

pub(crate) struct SignedPreKeys<'a>(pub &'a Store);

#[async_trait(?Send)]
impl SignedPreKeyStore for SignedPreKeys<'_> {
    async fn get_signed_pre_key(&self, signed_prekey_id: SignedPreKeyId) -> SignalResult<SignedPreKeyRecord> {
        self.0
            .signed_prekey(signed_prekey_id.into(), Version::V03)
            .map_err(storage)?
            .ok_or(SignalProtocolError::InvalidSignedPreKeyId)
            .and_then(|bytes| SignedPreKeyRecord::deserialize(&bytes))
    }

    async fn save_signed_pre_key(
        &mut self,
        signed_prekey_id: SignedPreKeyId,
        record: &SignedPreKeyRecord,
    ) -> SignalResult<()> {
        self.0
            .insert_current_signed_prekey(signed_prekey_id.into(), &record.serialize()?, unix_now(), Version::V03)
            .map_err(storage)
    }
}

/// OMEMO 0.3 has no post-quantum prekeys: bundles never carry one, so libsignal
/// never looks one up.
pub(crate) struct NoKyberPreKeys;

#[async_trait(?Send)]
impl KyberPreKeyStore for NoKyberPreKeys {
    async fn get_kyber_pre_key(&self, _: KyberPreKeyId) -> SignalResult<KyberPreKeyRecord> {
        Err(SignalProtocolError::InvalidKyberPreKeyId)
    }

    async fn save_kyber_pre_key(&mut self, _: KyberPreKeyId, _: &KyberPreKeyRecord) -> SignalResult<()> {
        Err(SignalProtocolError::InvalidKyberPreKeyId)
    }

    async fn mark_kyber_pre_key_used(&mut self, _: KyberPreKeyId) -> SignalResult<()> {
        Err(SignalProtocolError::InvalidKyberPreKeyId)
    }
}

/// Gets a store error back out of a libsignal error, or hands the error back.
pub(crate) fn into_store_error(error: SignalProtocolError) -> Result<OmemoError, SignalProtocolError> {
    if let SignalProtocolError::ApplicationCallbackError(_, inner) = &error
        && let Some(carried) = (inner.as_ref() as &(dyn std::error::Error + 'static)).downcast_ref::<Carried>()
        && let Some(store_error) = carried.0.lock().ok().and_then(|mut slot| slot.take())
    {
        return Ok(store_error);
    }
    Err(error)
}
