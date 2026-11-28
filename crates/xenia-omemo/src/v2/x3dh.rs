//! X3DH as OMEMO 2 configures it (XEP-0384 §4.3): Curve25519 with Ed25519 identity keys,
//! SHA-256, info "OMEMO X3DH", a one-time prekey in every exchange, and the identity keys
//! in their Ed25519 form as associated data.

use zeroize::Zeroizing;

use super::crypto::{INFO_X3DH, hkdf};
use super::keys::{KEY_LEN, OwnIdentity, RemoteIdentity, dh};
use crate::error::Result;

pub(crate) const ASSOCIATED_DATA_LEN: usize = 2 * KEY_LEN;

/// What a key exchange gives both sides.
pub(crate) struct Agreement {
    pub shared_secret: Zeroizing<[u8; 32]>,
    /// `IK_A || IK_B`, Ed25519 forms, the initiator first.
    pub associated_data: [u8; ASSOCIATED_DATA_LEN],
}

fn derive(dh1: &[u8], dh2: &[u8], dh3: &[u8], dh4: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut input = Zeroizing::new(Vec::with_capacity(5 * KEY_LEN));
    input.extend_from_slice(&[0xFF; KEY_LEN]);
    for part in [dh1, dh2, dh3, dh4] {
        input.extend_from_slice(part);
    }
    hkdf::<32>(&[0u8; 32], &input, INFO_X3DH)
}

fn associated_data(initiator: &[u8; KEY_LEN], responder: &[u8; KEY_LEN]) -> [u8; ASSOCIATED_DATA_LEN] {
    let mut data = [0u8; ASSOCIATED_DATA_LEN];
    data[..KEY_LEN].copy_from_slice(initiator);
    data[KEY_LEN..].copy_from_slice(responder);
    data
}

/// The initiator's side. The caller has checked the signed prekey's signature and picked the
/// one-time prekey; `ephemeral` is fresh.
pub(crate) fn initiate(
    own: &OwnIdentity,
    their_identity: &RemoteIdentity,
    their_signed_prekey: &[u8; KEY_LEN],
    their_prekey: &[u8; KEY_LEN],
    ephemeral: &[u8; KEY_LEN],
) -> Result<Agreement> {
    let dh1 = own.agree(their_signed_prekey)?;
    let dh2 = dh(ephemeral, &their_identity.curve25519)?;
    let dh3 = dh(ephemeral, their_signed_prekey)?;
    let dh4 = dh(ephemeral, their_prekey)?;
    Ok(Agreement {
        shared_secret: derive(&*dh1, &*dh2, &*dh3, &*dh4),
        associated_data: associated_data(&own.ed25519, &their_identity.ed25519),
    })
}

/// The responder's side, from our signed prekey and one-time prekey the exchange names.
pub(crate) fn respond(
    own: &OwnIdentity,
    signed_prekey: &[u8; KEY_LEN],
    prekey: &[u8; KEY_LEN],
    their_identity: &RemoteIdentity,
    their_ephemeral: &[u8; KEY_LEN],
) -> Result<Agreement> {
    let dh1 = dh(signed_prekey, &their_identity.curve25519)?;
    let dh2 = own.agree(their_ephemeral)?;
    let dh3 = dh(signed_prekey, their_ephemeral)?;
    let dh4 = dh(prekey, their_ephemeral)?;
    Ok(Agreement {
        shared_secret: derive(&*dh1, &*dh2, &*dh3, &*dh4),
        associated_data: associated_data(&their_identity.ed25519, &own.ed25519),
    })
}
