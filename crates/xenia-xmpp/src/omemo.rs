//! The boundary for end-to-end encryption (OMEMO, XEP-0384). This crate does no cryptography:
//! a provider implements [`EncryptionProvider`] and the engine calls it for messages that carry
//! its payloads, and gives it PEP (XEP-0163) access for device lists and bundles through
//! [`XmppAccount::pep_publish`](crate::XmppAccount::pep_publish),
//! [`XmppAccount::pep_items`](crate::XmppAccount::pep_items) and
//! [`XmppAccount::pep_retract`](crate::XmppAccount::pep_retract).
//!
//! The flow:
//! - Sending with `SendOptions { encrypt: true, .. }`, the engine builds the plaintext payloads
//!   (the `<body/>` and friends) and asks [`EncryptionProvider::encrypt`] for the elements that
//!   replace them (an `<encrypted/>` element). A plain-text body saying the message is encrypted
//!   is added for clients without OMEMO.
//! - Receiving a message with a payload in one of [`EncryptionProvider::namespaces`], the engine
//!   hands that element to [`EncryptionProvider::decrypt`] and reads the returned plaintext
//!   payloads as if they were in the message. Without a provider, or when decryption fails, the
//!   message is stored with its fallback body and `encrypted = true`.
//! - PEP notifications for [`EncryptionProvider::pep_nodes`] (advertised with `+notify` in our
//!   capabilities) go to [`EncryptionProvider::on_pep_event`].

use futures_util::future::BoxFuture;
use jid::{BareJid, Jid};
use minidom::Element;

use crate::error::Result;

/// What decrypting a message gave.
#[derive(Debug, Clone, PartialEq)]
pub struct Decrypted {
    /// Plaintext payloads: a `<body xmlns='jabber:client'/>` and anything else the sender put
    /// inside the envelope (XEP-0420 content).
    pub payloads: Vec<Element>,
    /// The sender's device was trusted.
    pub trusted: bool,
}

/// A PEP item change pushed to us.
#[derive(Debug, Clone, PartialEq)]
pub struct PepEvent {
    pub from: BareJid,
    pub node: String,
    /// Published or updated items: (item id, payload).
    pub items: Vec<(Option<String>, Element)>,
    /// Ids of retracted items.
    pub retracted: Vec<String>,
}

/// An end-to-end encryption implementation (OMEMO), supplied by the host.
pub trait EncryptionProvider: Send + Sync {
    /// Namespaces of the encrypted payloads it reads, like `urn:xmpp:omemo:2`.
    fn namespaces(&self) -> Vec<String>;

    /// PEP nodes it wants notifications for, like `urn:xmpp:omemo:2:devices`.
    fn pep_nodes(&self) -> Vec<String>;

    /// Encrypts `payloads` for the conversation `to` (every device of every recipient; for a
    /// room, the occupants' real addresses in `recipients`). Returns the elements that go into
    /// the message instead.
    fn encrypt<'a>(
        &'a self,
        to: &'a BareJid,
        recipients: &'a [BareJid],
        payloads: Vec<Element>,
    ) -> BoxFuture<'a, Result<Vec<Element>>>;

    /// Decrypts one encrypted element from `from` (the sender's full address when known).
    fn decrypt<'a>(&'a self, from: &'a Jid, encrypted: Element) -> BoxFuture<'a, Result<Decrypted>>;

    /// A PEP change for one of [`pep_nodes`](Self::pep_nodes).
    fn on_pep_event(&self, event: PepEvent);
}
