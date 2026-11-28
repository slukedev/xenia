//! Conversion between `<bundle>` elements and libsignal's prekey bundles.

use libsignal_protocol::{GenericSignedPreKey, IdentityKey, PreKeyBundle, PreKeyRecord, PublicKey, SignedPreKeyRecord};
use rand::Rng;
use xmpp_parsers::legacy_omemo::{
    Bundle, IdentityKey as IdentityKeyElement, PreKeyPublic, Prekeys, SignedPreKeyPublic, SignedPreKeySignature,
};

use crate::error::{OmemoError, Result};

/// A serialized Curve25519 public key: the 0x05 type byte and 32 key bytes.
const PUBLIC_KEY_LEN: usize = 33;
const SIGNATURE_LEN: usize = 64;
/// Bundles carry about 100 prekeys; far more is a peer trying to make us parse junk.
pub(crate) const MAX_BUNDLE_PREKEYS: usize = 1000;

fn public_key(data: &[u8], what: &'static str) -> Result<PublicKey> {
    if data.len() != PUBLIC_KEY_LEN {
        return Err(OmemoError::Malformed(what));
    }
    PublicKey::deserialize(data).map_err(|_| OmemoError::Malformed(what))
}

/// Turns a fetched bundle into the form libsignal builds a session from, picking one
/// of its one-time prekeys at random as XEP-0384 asks.
///
/// The signed prekey's signature is checked by libsignal when the session is built.
pub(crate) fn to_prekey_bundle<R: Rng>(bundle: &Bundle, device_id: u32, rng: &mut R) -> Result<PreKeyBundle> {
    let signed = bundle.signed_pre_key_public.as_ref().ok_or(OmemoError::Malformed("bundle without signed prekey"))?;
    let signed_id = signed.signed_pre_key_id.ok_or(OmemoError::Malformed("signed prekey without id"))?;
    let signed_key = public_key(&signed.data, "signed prekey")?;
    let signature =
        bundle.signed_pre_key_signature.as_ref().ok_or(OmemoError::Malformed("bundle without signature"))?;
    if signature.data.len() != SIGNATURE_LEN {
        return Err(OmemoError::Malformed("signature length"));
    }
    let identity = bundle.identity_key.as_ref().ok_or(OmemoError::Malformed("bundle without identity key"))?;
    let identity = IdentityKey::new(public_key(&identity.data, "identity key")?);

    let prekeys = bundle.prekeys.as_ref().map_or(&[][..], |list| &list.keys);
    if prekeys.len() > MAX_BUNDLE_PREKEYS {
        return Err(OmemoError::TooLarge("bundle prekeys"));
    }
    let one_time = if prekeys.is_empty() {
        None
    } else {
        let chosen = &prekeys[rng.random_range(0..prekeys.len())];
        Some((chosen.pre_key_id.into(), public_key(&chosen.data, "prekey")?))
    };

    PreKeyBundle::new(
        // OMEMO has no registration ids on the wire; libsignal only stores this.
        0,
        device_id.into(),
        one_time,
        signed_id.into(),
        signed_key,
        signature.data.clone(),
        identity,
    )
    .map_err(|error| OmemoError::Protocol(error.to_string()))
}

/// Builds our own `<bundle>` for publishing.
pub(crate) fn own_bundle(
    identity: &IdentityKey,
    signed: &SignedPreKeyRecord,
    prekeys: &[PreKeyRecord],
) -> Result<Bundle> {
    let protocol = |error: libsignal_protocol::SignalProtocolError| OmemoError::Protocol(error.to_string());
    let keys = prekeys
        .iter()
        .map(|record| {
            Ok(PreKeyPublic {
                pre_key_id: record.id().map_err(protocol)?.into(),
                data: record.public_key().map_err(protocol)?.serialize().into_vec(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Bundle {
        signed_pre_key_public: Some(SignedPreKeyPublic {
            signed_pre_key_id: Some(signed.id().map_err(protocol)?.into()),
            data: signed.public_key().map_err(protocol)?.serialize().into_vec(),
        }),
        signed_pre_key_signature: Some(SignedPreKeySignature { data: signed.signature().map_err(protocol)? }),
        identity_key: Some(IdentityKeyElement { data: identity.serialize().into_vec() }),
        prekeys: Some(Prekeys { keys }),
    })
}
