//! OMEMO 2's protobuf messages (XEP-0384 §4.4), and how a session is stored.
//!
//! The wire messages are proto2 with every field required, as python-twomemo defines them;
//! `required` makes prost write zero values too and refuse messages missing a field.

#![allow(missing_docs)]

use prost::Message;

#[derive(Clone, PartialEq, Message)]
pub(crate) struct OmemoMessage {
    #[prost(uint32, required, tag = "1")]
    pub n: u32,
    #[prost(uint32, required, tag = "2")]
    pub pn: u32,
    #[prost(bytes = "vec", required, tag = "3")]
    pub dh_pub: Vec<u8>,
    #[prost(bytes = "vec", optional, tag = "4")]
    pub ciphertext: Option<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct OmemoAuthenticatedMessage {
    #[prost(bytes = "vec", required, tag = "1")]
    pub mac: Vec<u8>,
    #[prost(bytes = "vec", required, tag = "2")]
    pub message: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct OmemoKeyExchange {
    #[prost(uint32, required, tag = "1")]
    pub pk_id: u32,
    #[prost(uint32, required, tag = "2")]
    pub spk_id: u32,
    #[prost(bytes = "vec", required, tag = "3")]
    pub ik: Vec<u8>,
    #[prost(bytes = "vec", required, tag = "4")]
    pub ek: Vec<u8>,
    #[prost(message, required, tag = "5")]
    pub message: OmemoAuthenticatedMessage,
}

/// A Double Ratchet session as stored. Not a wire format: only this crate reads it.
#[derive(Clone, PartialEq, Message)]
pub(crate) struct StoredSession {
    #[prost(bytes = "vec", tag = "1")]
    pub root_key: Vec<u8>,
    #[prost(bytes = "vec", tag = "2")]
    pub own_ratchet_private: Vec<u8>,
    #[prost(bytes = "vec", tag = "3")]
    pub other_ratchet_public: Vec<u8>,
    #[prost(bytes = "vec", tag = "4")]
    pub sending_chain_key: Vec<u8>,
    #[prost(uint32, tag = "5")]
    pub sending_n: u32,
    #[prost(uint32, tag = "6")]
    pub previous_sending_n: u32,
    #[prost(bytes = "vec", optional, tag = "7")]
    pub receiving_chain_key: Option<Vec<u8>>,
    #[prost(uint32, tag = "8")]
    pub receiving_n: u32,
    #[prost(message, repeated, tag = "9")]
    pub skipped: Vec<SkippedKey>,
    #[prost(bytes = "vec", tag = "10")]
    pub associated_data: Vec<u8>,
    /// We started the session with the other device's bundle.
    #[prost(bool, tag = "11")]
    pub active: bool,
    /// A message arrived on the session, so the other device has it.
    #[prost(bool, tag = "12")]
    pub confirmed: bool,
    #[prost(message, optional, tag = "13")]
    pub key_exchange: Option<StoredKeyExchange>,
    #[prost(bytes = "vec", repeated, tag = "14")]
    pub past_ratchet_keys: Vec<Vec<u8>>,
}

#[derive(Clone, PartialEq, Message)]
pub(crate) struct SkippedKey {
    #[prost(bytes = "vec", tag = "1")]
    pub ratchet_public: Vec<u8>,
    #[prost(uint32, tag = "2")]
    pub n: u32,
    #[prost(bytes = "vec", tag = "3")]
    pub message_key: Vec<u8>,
}

/// The key exchange that built a session: resent until the session is confirmed when we
/// built it, compared against repeats when the other device did.
#[derive(Clone, PartialEq, Message)]
pub(crate) struct StoredKeyExchange {
    #[prost(uint32, tag = "1")]
    pub pk_id: u32,
    #[prost(uint32, tag = "2")]
    pub spk_id: u32,
    #[prost(bytes = "vec", tag = "3")]
    pub ik: Vec<u8>,
    #[prost(bytes = "vec", tag = "4")]
    pub ek: Vec<u8>,
}
