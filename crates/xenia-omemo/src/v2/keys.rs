//! Identity keys in OMEMO 2's form.
//!
//! OMEMO 2 sends identity keys as Ed25519 public keys and signs with Ed25519; the key
//! agreement uses their Curve25519 (X25519) form. Our identity is the X25519 key pair
//! libsignal made for OMEMO 0.3, so both versions share one identity and one fingerprint,
//! as Gajim does. Its Ed25519 form is `a·B` for the X25519 scalar `a`, the key libsignal's
//! XEdDSA signs with: with the sign bit it stores in the signature cleared, an XEdDSA
//! signature is a plain Ed25519 signature under that key.

use curve25519_dalek::edwards::EdwardsPoint;
use curve25519_dalek::scalar::{Scalar, clamp_integer};
use ed25519_dalek::{Signature, VerifyingKey};
use libsignal_protocol::IdentityKeyPair;
use rand::{CryptoRng, Rng};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::error::{OmemoError, Result};

pub(crate) const KEY_LEN: usize = 32;
pub(crate) const SIGNATURE_LEN: usize = 64;

/// A remote device's identity key, checked to be a usable Ed25519 point.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct RemoteIdentity {
    pub ed25519: [u8; KEY_LEN],
    pub curve25519: [u8; KEY_LEN],
}

impl RemoteIdentity {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let bytes: [u8; KEY_LEN] = bytes.try_into().map_err(|_| OmemoError::Malformed("identity key length"))?;
        let key = VerifyingKey::from_bytes(&bytes).map_err(|_| OmemoError::Malformed("identity key"))?;
        if key.is_weak() {
            return Err(OmemoError::Malformed("weak identity key"));
        }
        Ok(Self { ed25519: bytes, curve25519: key.to_montgomery().to_bytes() })
    }

    /// Checks an Ed25519 signature by this identity.
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> bool {
        let Ok(signature) = <[u8; SIGNATURE_LEN]>::try_from(signature) else { return false };
        let Ok(key) = VerifyingKey::from_bytes(&self.ed25519) else { return false };
        key.verify_strict(message, &Signature::from_bytes(&signature)).is_ok()
    }
}

/// Our identity, in the forms OMEMO 2 needs.
pub(crate) struct OwnIdentity {
    pub ed25519: [u8; KEY_LEN],
    secret: StaticSecret,
}

impl OwnIdentity {
    pub fn new(pair: &IdentityKeyPair) -> Result<Self> {
        let private: Zeroizing<[u8; KEY_LEN]> = Zeroizing::new(
            pair.private_key()
                .serialize()
                .as_slice()
                .try_into()
                .map_err(|_| OmemoError::CorruptStore("identity key length"))?,
        );
        let scalar = Scalar::from_bytes_mod_order(clamp_integer(*private));
        let ed25519 = EdwardsPoint::mul_base(&scalar).compress().to_bytes();
        Ok(Self { ed25519, secret: StaticSecret::from(*private) })
    }

    pub fn agree(&self, public: &[u8; KEY_LEN]) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        agree(&self.secret, public)
    }
}

/// Signs `message` as OMEMO 2 wants it: an Ed25519 signature under [`OwnIdentity::ed25519`],
/// computed by libsignal's XEdDSA, and checked before it is used.
pub(crate) fn sign<R: Rng + CryptoRng>(
    pair: &IdentityKeyPair,
    own: &OwnIdentity,
    message: &[u8],
    rng: &mut R,
) -> Result<[u8; SIGNATURE_LEN]> {
    let signature = pair
        .private_key()
        .calculate_signature(message, rng)
        .map_err(|error| OmemoError::Protocol(error.to_string()))?;
    let mut signature: [u8; SIGNATURE_LEN] =
        (*signature).try_into().map_err(|_| OmemoError::Protocol("signature length".to_owned()))?;
    // libsignal keeps the Ed25519 key's sign bit in the top bit of `s`, which is always 0 in
    // a valid signature.
    signature[SIGNATURE_LEN - 1] &= 0x7F;
    let check = RemoteIdentity { ed25519: own.ed25519, curve25519: [0; KEY_LEN] };
    if !check.verify(message, &signature) {
        return Err(OmemoError::Protocol("own OMEMO 2 signature does not verify".to_owned()));
    }
    Ok(signature)
}

/// A fresh X25519 key pair.
pub(crate) fn generate<R: Rng + CryptoRng>(rng: &mut R) -> (Zeroizing<[u8; KEY_LEN]>, [u8; KEY_LEN]) {
    let mut private = Zeroizing::new([0u8; KEY_LEN]);
    rng.fill_bytes(private.as_mut());
    *private = clamp_integer(*private);
    let public = PublicKey::from(&StaticSecret::from(*private)).to_bytes();
    (private, public)
}

pub(crate) fn public_of(private: &[u8; KEY_LEN]) -> [u8; KEY_LEN] {
    PublicKey::from(&StaticSecret::from(*private)).to_bytes()
}

/// X25519 between a private and a public key. A result of all zeros means the public key
/// was a low-order point chosen to make the secret predictable; it is refused.
pub(crate) fn dh(private: &[u8; KEY_LEN], public: &[u8; KEY_LEN]) -> Result<Zeroizing<[u8; KEY_LEN]>> {
    agree(&StaticSecret::from(*private), public)
}

fn agree(secret: &StaticSecret, public: &[u8; KEY_LEN]) -> Result<Zeroizing<[u8; KEY_LEN]>> {
    let shared = secret.diffie_hellman(&PublicKey::from(*public));
    if !shared.was_contributory() {
        return Err(OmemoError::Malformed("low-order public key"));
    }
    Ok(Zeroizing::new(shared.to_bytes()))
}

pub(crate) fn key(bytes: &[u8], what: &'static str) -> Result<[u8; KEY_LEN]> {
    bytes.try_into().map_err(|_| OmemoError::Malformed(what))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::TryRngCore;
    use rand::rngs::OsRng;

    #[test]
    fn our_ed25519_key_converts_back_to_our_curve25519_key() {
        let mut rng = OsRng.unwrap_err();
        for _ in 0..16 {
            let pair = IdentityKeyPair::generate(&mut rng);
            let own = OwnIdentity::new(&pair).expect("own identity");
            let remote = RemoteIdentity::parse(&own.ed25519).expect("valid point");
            assert_eq!(&remote.curve25519[..], pair.identity_key().public_key().public_key_bytes());
        }
    }

    #[test]
    fn libsignal_signatures_verify_as_ed25519_whatever_the_sign_bit() {
        let mut rng = OsRng.unwrap_err();
        let mut signs = [false, false];
        while !(signs[0] && signs[1]) {
            let pair = IdentityKeyPair::generate(&mut rng);
            let own = OwnIdentity::new(&pair).expect("own identity");
            signs[usize::from(own.ed25519[31] >> 7)] = true;
            let signature = sign(&pair, &own, b"spk", &mut rng).expect("signs");
            let remote = RemoteIdentity::parse(&own.ed25519).expect("valid point");
            assert!(remote.verify(b"spk", &signature));
            assert!(!remote.verify(b"spl", &signature));
        }
    }

    #[test]
    fn low_order_keys_are_refused() {
        let identity = [1u8; KEY_LEN];
        assert!(
            RemoteIdentity::parse(&{
                let mut point = [0u8; KEY_LEN];
                point[0] = 1;
                point
            })
            .is_err()
        );
        assert!(dh(&identity, &[0u8; KEY_LEN]).is_err());
    }
}
