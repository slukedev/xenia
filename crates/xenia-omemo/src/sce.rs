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
use xmpp_parsers::minidom::rxml::{RawEvent, RawReader};
use xmpp_parsers::minidom::tree_builder::TreeBuilder;
use xmpp_parsers::minidom::{Element, Node};

use crate::error::{OmemoError, Result};
use crate::v2::attr_name;

/// The SCE namespace.
pub const NS: &str = "urn:xmpp:sce:1";
const NS_CLIENT: &str = "jabber:client";
/// Up to this many characters of padding; XEP-0420 suggests 0 to 200.
const MAX_PADDING: usize = 200;
/// The largest envelope read. A message body of a few dozen kilobytes, escaped, fits many
/// times over.
pub const MAX_ENVELOPE_BYTES: usize = 256 * 1024;
/// How deep an envelope's elements may nest: the envelope, its content, a protected element
/// and a few levels inside that.
const MAX_DEPTH: usize = 16;
/// How many elements an envelope may hold in all.
const MAX_ELEMENTS: usize = 1024;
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

    /// Parses a decrypted envelope. Envelopes over [`MAX_ENVELOPE_BYTES`], nested deeper than
    /// a few levels or with very many elements are refused before a tree is built, so a hostile
    /// one costs little.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_ENVELOPE_BYTES {
            return Err(OmemoError::TooLarge("envelope"));
        }
        std::str::from_utf8(bytes).map_err(|_| OmemoError::Malformed("envelope encoding"))?;
        let mut element = parse_bounded(bytes)?;
        if !element.is("envelope", NS) {
            return Err(OmemoError::Malformed("not an SCE envelope"));
        }
        let mut content =
            element.remove_child("content", NS).ok_or(OmemoError::Malformed("envelope without content"))?;
        let affix = |name: &str| -> Result<Option<Jid>> {
            element
                .get_child(name, NS)
                .map(|affix| {
                    affix.attr("jid").and_then(|jid| Jid::new(jid).ok()).ok_or(OmemoError::Malformed("affix jid"))
                })
                .transpose()
        };
        let (from, to) = (affix("from")?, affix("to")?);
        let content = content
            .take_nodes()
            .into_iter()
            .filter_map(|node| match node {
                Node::Element(element) => Some(element),
                Node::Text(_) => None,
            })
            .collect();
        Ok(Self { content, from, to })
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

/// Parses XML without ever holding more than [`MAX_DEPTH`] open elements or building more than
/// [`MAX_ELEMENTS`]: minidom's own parser has no such limits, and its trees clone and drop
/// recursively.
fn parse_bounded(bytes: &[u8]) -> Result<Element> {
    let mut reader = RawReader::new(bytes);
    let mut builder = TreeBuilder::new();
    let (mut depth, mut elements) = (0usize, 0usize);
    loop {
        let event = reader.read().map_err(|_| OmemoError::Malformed("envelope XML"))?;
        let Some(event) = event else { return Err(OmemoError::Malformed("envelope XML")) };
        match &event {
            RawEvent::ElementHeadOpen(..) => {
                depth += 1;
                elements += 1;
                if depth > MAX_DEPTH {
                    return Err(OmemoError::TooLarge("envelope nesting"));
                }
                if elements > MAX_ELEMENTS {
                    return Err(OmemoError::TooLarge("envelope elements"));
                }
            }
            RawEvent::ElementFoot(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
        builder.process_event(event).map_err(|_| OmemoError::Malformed("envelope XML"))?;
        if let Some(root) = builder.root.take() {
            return Ok(root);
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

    fn wrapped(content: &str) -> Vec<u8> {
        format!("<envelope xmlns='urn:xmpp:sce:1'><content>{content}</content><rpad/></envelope>").into_bytes()
    }

    // Tens of thousands of nested elements fit in a payload OMEMO accepts; minidom would build
    // them, and cloning or dropping the tree would overflow the stack.
    #[test]
    fn deeply_nested_envelopes_are_refused_without_building_them() {
        let nested = |depth| wrapped(&format!("{}{}", "<a>".repeat(depth), "</a>".repeat(depth)));
        let hostile = nested(20_000);
        assert!(hostile.len() < MAX_ENVELOPE_BYTES);
        assert!(matches!(Envelope::parse(&hostile), Err(OmemoError::TooLarge(_))));
        let shallow = nested(10);
        assert_eq!(Envelope::parse(&shallow).expect("parses").content.len(), 1);
    }

    #[test]
    fn envelopes_with_too_many_elements_or_bytes_are_refused() {
        let many = wrapped(&"<a xmlns='urn:x'/>".repeat(MAX_ELEMENTS));
        assert!(matches!(Envelope::parse(&many), Err(OmemoError::TooLarge(_))));
        let big = wrapped(&format!("<body xmlns='jabber:client'>{}</body>", "x".repeat(MAX_ENVELOPE_BYTES)));
        assert!(matches!(Envelope::parse(&big), Err(OmemoError::TooLarge(_))));
        let fine = wrapped(&format!("<body xmlns='jabber:client'>{}</body>", "&amp;".repeat(32 * 1024)));
        assert_eq!(Envelope::parse(&fine).expect("parses").body_text().map(|b| b.len()), Some(32 * 1024));
    }
}
