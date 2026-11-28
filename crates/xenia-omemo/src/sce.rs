//! Stanza Content Encryption envelopes (XEP-0420), which OMEMO 2 encrypts instead of a bare
//! body (XEP-0384 §6.1).
//!
//! An envelope carries the protected elements and affixes: random-length padding (`rpad`,
//! required by OMEMO 2), and the sender (`from`) and recipient (`to`) that the receiver
//! checks against the stanza, so a server can neither redirect a message nor turn a group
//! message into a private one.

use rand::rngs::OsRng;
use rand::{CryptoRng, Rng, TryRngCore};
use xmpp_parsers::jid::{BareJid, Jid};
use xmpp_parsers::minidom::Element;

use crate::error::{OmemoError, Result};
use crate::v2::attr_name;

/// The SCE namespace.
pub const NS: &str = "urn:xmpp:sce:1";
const NS_CLIENT: &str = "jabber:client";
/// Up to this many characters of padding; XEP-0420 suggests 0 to 200.
const MAX_PADDING: usize = 200;
const PADDING_CHARACTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// A decrypted envelope.
#[derive(Debug, Clone, PartialEq)]
pub struct Envelope {
    /// The protected elements.
    pub content: Vec<Element>,
    /// The `from` affix: who sent it.
    pub from: Option<Jid>,
    /// The `to` affix: who it was for (the room, for group messages).
    pub to: Option<Jid>,
}

impl Envelope {
    /// An envelope holding just a message body.
    pub fn body(text: &str, from: &BareJid, to: &BareJid) -> Self {
        let body = Element::builder("body", NS_CLIENT).append(text).build();
        Self { content: vec![body], from: Some(Jid::from(from.clone())), to: Some(Jid::from(to.clone())) }
    }

    /// The text of the `<body>` in the content, if any.
    pub fn body_text(&self) -> Option<String> {
        self.content.iter().find(|element| element.is("body", NS_CLIENT)).map(Element::text)
    }

    /// Serializes the envelope with fresh random padding, ready to encrypt.
    pub fn seal(&self) -> Vec<u8> {
        self.seal_with(&mut OsRng.unwrap_err())
    }

    pub(crate) fn seal_with<R: Rng + CryptoRng>(&self, rng: &mut R) -> Vec<u8> {
        let padding: String = (0..rng.random_range(0..=MAX_PADDING))
            .map(|_| char::from(PADDING_CHARACTERS[rng.random_range(0..PADDING_CHARACTERS.len())]))
            .collect();
        let mut envelope = Element::builder("envelope", NS)
            .append(Element::builder("content", NS).append_all(self.content.iter().cloned()).build())
            .append(Element::builder("rpad", NS).append(padding).build());
        if let Some(to) = &self.to {
            envelope = envelope.append(Element::builder("to", NS).attr(attr_name("jid"), to.to_string()).build());
        }
        if let Some(from) = &self.from {
            envelope = envelope.append(Element::builder("from", NS).attr(attr_name("jid"), from.to_string()).build());
        }
        String::from(&envelope.build()).into_bytes()
    }

    /// Parses a decrypted envelope.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|_| OmemoError::Malformed("envelope encoding"))?;
        let element: Element = text.parse().map_err(|_| OmemoError::Malformed("envelope XML"))?;
        if !element.is("envelope", NS) {
            return Err(OmemoError::Malformed("not an SCE envelope"));
        }
        let content = element.get_child("content", NS).ok_or(OmemoError::Malformed("envelope without content"))?;
        let affix = |name: &str| -> Result<Option<Jid>> {
            element
                .get_child(name, NS)
                .map(|affix| {
                    affix.attr("jid").and_then(|jid| Jid::new(jid).ok()).ok_or(OmemoError::Malformed("affix jid"))
                })
                .transpose()
        };
        Ok(Self { content: content.children().cloned().collect(), from: affix("from")?, to: affix("to")? })
    }

    /// Checks the affixes against the stanza: the sender's account, and the account or room
    /// the message was addressed to. A missing `from` is allowed (OMEMO 2 only recommends it);
    /// a missing `to` only outside group chats.
    pub fn check(&self, sender: &BareJid, recipient: &BareJid, group: bool) -> Result<()> {
        if self.from.as_ref().is_some_and(|from| from.to_bare() != *sender) {
            return Err(OmemoError::Malformed("envelope from another sender"));
        }
        match &self.to {
            Some(to) if to.to_bare() != *recipient => Err(OmemoError::Malformed("envelope for another recipient")),
            None if group => Err(OmemoError::Malformed("group message envelope without a recipient")),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jid(text: &str) -> BareJid {
        BareJid::new(text).expect("jid")
    }

    #[test]
    fn a_sealed_envelope_parses_back_and_pads_randomly() {
        let envelope = Envelope::body("Hello <world> & you", &jid("romeo@montague.lit"), &jid("juliet@capulet.lit"));
        let mut rng = OsRng.unwrap_err();
        let lengths: std::collections::BTreeSet<usize> = (0..8).map(|_| envelope.seal_with(&mut rng).len()).collect();
        assert!(lengths.len() > 1, "padding varies");
        let parsed = Envelope::parse(&envelope.seal_with(&mut rng)).expect("parses");
        assert_eq!(parsed.body_text().as_deref(), Some("Hello <world> & you"));
        parsed.check(&jid("romeo@montague.lit"), &jid("juliet@capulet.lit"), false).expect("checks");
    }

    // XEP-0420 v0.4.1, example 1, as OMEMO 2 senders produce it.
    #[test]
    fn reads_the_xep_example_and_checks_its_affixes() {
        let xml = "<envelope xmlns='urn:xmpp:sce:1'><content><body xmlns='jabber:client'>Have you seen that new movie?</body></content>\
            <rpad>7He2GE</rpad><time stamp='2004-01-25T05:05:00.0-0500'/>\
            <to jid='missioncontrol@houston.gov'/><from jid='ellen@bigvessel.space/1111'/></envelope>";
        let parsed = Envelope::parse(xml.as_bytes()).expect("parses");
        assert_eq!(parsed.body_text().as_deref(), Some("Have you seen that new movie?"));
        let ellen = jid("ellen@bigvessel.space");
        let houston = jid("missioncontrol@houston.gov");
        parsed.check(&ellen, &houston, true).expect("affixes match");
        assert!(parsed.check(&jid("mallory@evil.example"), &houston, false).is_err());
        assert!(parsed.check(&ellen, &jid("room@chat.example"), true).is_err());
        let bare = Envelope { to: None, ..parsed };
        assert!(bare.check(&ellen, &houston, false).is_ok());
        assert!(bare.check(&ellen, &houston, true).is_err());
    }
}
