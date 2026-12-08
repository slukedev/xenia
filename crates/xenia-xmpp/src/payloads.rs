//! Stanza payloads xmpp-parsers doesn't have yet, written the same way (xso derives).
//!
//! Parsing is lenient about extra attributes and children, which newer versions of these
//! extensions may add; what we read is checked by the callers.

use jid::Jid;
use xmpp_parsers::{data_forms::DataForm, message::MessagePayload, occupant_id::OccupantId};
use xso::{AsXml, FromXml};

/// XEP-0424 Message Retraction.
pub const NS_RETRACT: &str = "urn:xmpp:message-retract:1";
/// XEP-0425 Moderated Message Retraction.
pub const NS_MODERATE: &str = "urn:xmpp:message-moderate:1";
/// XEP-0461 Message Replies.
pub const NS_REPLY: &str = "urn:xmpp:reply:0";
/// XEP-0428 Fallback Indication.
pub const NS_FALLBACK: &str = "urn:xmpp:fallback:0";
/// XEP-0334 Message Processing Hints.
pub const NS_HINTS: &str = "urn:xmpp:hints";
/// XEP-0249 Direct MUC Invitations.
pub const NS_CONFERENCE: &str = "jabber:x:conference";
/// XEP-0045 owner namespace.
pub const NS_MUC_OWNER: &str = "http://jabber.org/protocol/muc#owner";
/// XEP-0292 vCard4 over XMPP.
pub const NS_VCARD4: &str = "urn:ietf:params:xml:ns:vcard-4.0";
/// The PEP node holding a vCard4.
pub const NODE_VCARD4: &str = "urn:xmpp:vcard4";
/// XEP-0410 MUC Self-Ping.
pub const NS_MUC_SELF_PING: &str = "http://jabber.org/protocol/muc#self-ping-optimization";
/// XEP-0313 extended queries (`before-id`, `after-id`).
pub const NS_MAM_EXTENDED: &str = "urn:xmpp:mam:2#extended";

/// `<retract id='…'/>`: take back a message (XEP-0424), or a moderator's removal (XEP-0425).
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_RETRACT, name = "retract", on_unknown_attribute = Discard, on_unknown_child = Discard)]
pub struct Retract {
    /// The message retracted: its `id` in one-to-one chats, its stanza-id in group chats.
    #[xml(attribute)]
    pub id: String,
    /// Set when a moderator removed it.
    #[xml(child(default))]
    pub moderated: Option<Moderated>,
    #[xml(extract(default, fields(text(type_ = String))))]
    pub reason: Option<String>,
}

impl MessagePayload for Retract {}

/// What an archive keeps instead of a retracted message.
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_RETRACT, name = "retracted", on_unknown_attribute = Discard, on_unknown_child = Discard)]
pub struct Retracted {
    #[xml(attribute(default))]
    pub stamp: Option<String>,
    #[xml(child(default))]
    pub moderated: Option<Moderated>,
}

impl MessagePayload for Retracted {}

/// Who removed a message (XEP-0425).
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_MODERATE, name = "moderated", on_unknown_attribute = Discard, on_unknown_child = Discard)]
pub struct Moderated {
    /// The moderator's occupant address.
    #[xml(attribute(default))]
    pub by: Option<Jid>,
    #[xml(child(default))]
    pub occupant_id: Option<OccupantId>,
}

/// The empty `<retract/>` inside a moderation request.
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_RETRACT, name = "retract")]
pub struct RetractRequest;

/// A moderator's request to remove a message from a room (XEP-0425 §4).
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_MODERATE, name = "moderate")]
pub struct Moderate {
    /// The room's stanza-id of the message.
    #[xml(attribute)]
    pub id: String,
    #[xml(child)]
    pub retract: RetractRequest,
    #[xml(extract(default, fields(text(type_ = String))))]
    pub reason: Option<String>,
}

impl xmpp_parsers::iq::IqSetPayload for Moderate {}

/// `<reply/>` (XEP-0461): which message this one answers.
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_REPLY, name = "reply", on_unknown_attribute = Discard)]
pub struct Reply {
    /// Who wrote the message answered.
    #[xml(attribute(default))]
    pub to: Option<Jid>,
    /// Its `id` in one-to-one chats, its stanza-id in group chats.
    #[xml(attribute)]
    pub id: String,
}

impl MessagePayload for Reply {}

/// A range of the body that only exists for clients without some feature (XEP-0428).
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_FALLBACK, name = "body", on_unknown_attribute = Discard)]
pub struct FallbackRange {
    /// Start, in Unicode code points.
    #[xml(attribute(default))]
    pub start: Option<usize>,
    /// End (exclusive), in Unicode code points.
    #[xml(attribute(default))]
    pub end: Option<usize>,
}

/// `<fallback for='…'/>`: the body (or ranges of it) is there for older clients.
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_FALLBACK, name = "fallback", on_unknown_attribute = Discard, on_unknown_child = Discard)]
pub struct Fallback {
    /// The extension this is the fallback for.
    #[xml(attribute(name = "for", default))]
    pub for_: Option<String>,
    /// No ranges means the whole body.
    #[xml(child(n = ..))]
    pub bodies: Vec<FallbackRange>,
}

impl MessagePayload for Fallback {}

/// `<store/>` (XEP-0334): keep this message in archives even without a body.
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_HINTS, name = "store")]
pub struct StoreHint;

impl MessagePayload for StoreHint {}

/// `<no-store/>` (XEP-0334): don't archive this (chat states).
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_HINTS, name = "no-store")]
pub struct NoStoreHint;

impl MessagePayload for NoStoreHint {}

/// A direct invitation to a room (XEP-0249).
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_CONFERENCE, name = "x", on_unknown_attribute = Discard, on_unknown_child = Discard)]
pub struct DirectInvite {
    #[xml(attribute)]
    pub jid: Jid,
    #[xml(attribute(default))]
    pub password: Option<String>,
    #[xml(attribute(default))]
    pub reason: Option<String>,
}

impl MessagePayload for DirectInvite {}

/// The owner's view of a room (XEP-0045 §10): its configuration form.
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_MUC_OWNER, name = "query", on_unknown_child = Discard)]
pub struct MucOwner {
    #[xml(child(default))]
    pub form: Option<DataForm>,
}

impl xmpp_parsers::iq::IqGetPayload for MucOwner {}
impl xmpp_parsers::iq::IqSetPayload for MucOwner {}
impl xmpp_parsers::iq::IqResultPayload for MucOwner {}

/// `<text>` inside a vCard4 property.
#[derive(FromXml, AsXml, PartialEq, Debug, Clone, Default)]
#[xml(namespace = NS_VCARD4, name = "text")]
pub struct VCardText {
    #[xml(text)]
    pub value: String,
}

/// `<nickname>` of a vCard4.
#[derive(FromXml, AsXml, PartialEq, Debug, Clone, Default)]
#[xml(namespace = NS_VCARD4, name = "nickname", on_unknown_child = Discard)]
pub struct VCardNickname {
    #[xml(child(default))]
    pub text: Option<VCardText>,
}

/// `<fn>` (formatted name) of a vCard4.
#[derive(FromXml, AsXml, PartialEq, Debug, Clone, Default)]
#[xml(namespace = NS_VCARD4, name = "fn", on_unknown_child = Discard)]
pub struct VCardFormattedName {
    #[xml(child(default))]
    pub text: Option<VCardText>,
}

/// The parts of a vCard4 (XEP-0292) this client reads and writes: the names.
#[derive(FromXml, AsXml, PartialEq, Debug, Clone, Default)]
#[xml(namespace = NS_VCARD4, name = "vcard", on_unknown_attribute = Discard, on_unknown_child = Discard)]
pub struct VCard4 {
    #[xml(child(default))]
    pub fn_: Option<VCardFormattedName>,
    #[xml(child(default))]
    pub nickname: Option<VCardNickname>,
}

impl VCard4 {
    /// The name to show: the nickname, else the formatted name.
    pub fn display_name(&self) -> Option<&str> {
        let nick = self.nickname.as_ref().and_then(|n| n.text.as_ref()).map(|t| t.value.as_str());
        let full = self.fn_.as_ref().and_then(|n| n.text.as_ref()).map(|t| t.value.as_str());
        nick.filter(|n| !n.trim().is_empty()).or(full.filter(|n| !n.trim().is_empty()))
    }
}

/// XEP-0379 pre-authenticated roster subscriptions and XEP-0401 invites.
pub const NS_PARS: &str = "urn:xmpp:pars:0";
/// XEP-0050 ad-hoc commands.
pub const NS_COMMANDS: &str = "http://jabber.org/protocol/commands";

/// `<preauth token='…'/>`: an invite token, before registering or with a subscription request.
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_PARS, name = "preauth", on_unknown_attribute = Discard)]
pub struct Preauth {
    #[xml(attribute)]
    pub token: String,
}

impl xmpp_parsers::iq::IqSetPayload for Preauth {}
impl xmpp_parsers::presence::PresencePayload for Preauth {}

/// An ad-hoc command request or answer (XEP-0050), with its forms as raw payloads.
#[derive(FromXml, AsXml, PartialEq, Debug, Clone)]
#[xml(namespace = NS_COMMANDS, name = "command", on_unknown_attribute = Discard)]
pub struct Command {
    #[xml(attribute)]
    pub node: String,
    #[xml(attribute(default))]
    pub action: Option<String>,
    #[xml(attribute(default))]
    pub sessionid: Option<String>,
    #[xml(attribute(default))]
    pub status: Option<String>,
    #[xml(element(n = ..))]
    pub payloads: Vec<minidom::Element>,
}

impl xmpp_parsers::iq::IqSetPayload for Command {}
impl xmpp_parsers::iq::IqResultPayload for Command {}

/// Removes the code point ranges a fallback marks from a body (XEP-0428), such as the quoted
/// lines before a reply. Out-of-range or inverted ranges are ignored, and only the first
/// `MAX_FALLBACK_RANGES` count: a message is free to list any number of them.
pub fn strip_fallback(body: &str, ranges: &[(usize, usize)]) -> String {
    let len = body.chars().count();
    let mut valid: Vec<(usize, usize)> =
        ranges.iter().copied().filter(|&(start, end)| start < end && end <= len).take(MAX_FALLBACK_RANGES).collect();
    valid.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(valid.len());
    for (start, end) in valid {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    let mut cuts = merged.into_iter().peekable();
    body.chars()
        .enumerate()
        .filter(|&(i, _)| {
            while cuts.peek().is_some_and(|&(_, end)| end <= i) {
                cuts.next();
            }
            !cuts.peek().is_some_and(|&(start, _)| start <= i)
        })
        .map(|(_, c)| c)
        .collect()
}

const MAX_FALLBACK_RANGES: usize = 8;

#[cfg(test)]
mod tests {
    use minidom::Element;

    use super::*;

    fn parse<T: TryFrom<Element>>(xml: &str) -> Option<T> {
        let element: Element = xml.parse().ok()?;
        T::try_from(element).ok()
    }

    #[test]
    fn retraction_parses_with_moderation() {
        let retract: Retract = parse(
            "<retract xmlns='urn:xmpp:message-retract:1' id='sid1'>\
             <moderated xmlns='urn:xmpp:message-moderate:1' by='room@muc.example/mod'>\
             <occupant-id xmlns='urn:xmpp:occupant-id:0' id='oid'/></moderated>\
             <reason>spam</reason></retract>",
        )
        .expect("parses");
        assert_eq!(retract.id, "sid1");
        assert_eq!(retract.reason.as_deref(), Some("spam"));
        assert_eq!(retract.moderated.and_then(|m| m.occupant_id).map(|o| o.id).as_deref(), Some("oid"));
    }

    #[test]
    fn fallback_ranges_strip_in_one_pass_merged_and_capped() {
        assert_eq!(strip_fallback("> hi\nhello", &[(0, 5)]), "hello");
        assert_eq!(strip_fallback("abcdefgh", &[(4, 6), (0, 2), (1, 3)]), "dgh", "overlapping, out of order");
        assert_eq!(strip_fallback("abc", &[(2, 1), (0, 9)]), "abc", "inverted and out of range");
        let many: Vec<(usize, usize)> = (0..20).map(|i| (i, i + 1)).collect();
        assert_eq!(strip_fallback("abcdefghijklmnopqrst", &many), "ijklmnopqrst", "only the first eight count");
    }

    #[test]
    fn retraction_round_trips() {
        let retract = Retract { id: "x".into(), moderated: None, reason: None };
        let element: Element = retract.clone().into();
        assert_eq!(Retract::try_from(element).ok(), Some(retract));
    }

    #[test]
    fn reply_and_fallback_parse() {
        let reply: Reply = parse("<reply xmlns='urn:xmpp:reply:0' to='a@b/c' id='m1'/>").expect("parses");
        assert_eq!(reply.id, "m1");
        let fallback: Fallback =
            parse("<fallback xmlns='urn:xmpp:fallback:0' for='urn:xmpp:reply:0'><body start='0' end='6'/></fallback>")
                .expect("parses");
        assert_eq!(fallback.for_.as_deref(), Some(NS_REPLY));
        assert_eq!(fallback.bodies[0].end, Some(6));
    }

    #[test]
    fn moderation_request_serializes() {
        let moderate = Moderate { id: "sid".into(), retract: RetractRequest, reason: Some("spam".into()) };
        let element: Element = moderate.into();
        assert!(element.is("moderate", NS_MODERATE));
        assert!(element.has_child("retract", NS_RETRACT));
    }

    #[test]
    fn vcard4_names() {
        let card: VCard4 = parse(
            "<vcard xmlns='urn:ietf:params:xml:ns:vcard-4.0'><fn><text>Maya Smith</text></fn>\
             <nickname><text>maya</text></nickname><note><text>x</text></note></vcard>",
        )
        .expect("parses");
        assert_eq!(card.display_name(), Some("maya"));
    }

    #[test]
    fn fallback_ranges_are_stripped_by_code_point() {
        assert_eq!(strip_fallback("> héllo\nhi", &[(0, 8)]), "hi");
        assert_eq!(strip_fallback("hi", &[(5, 9)]), "hi");
        assert_eq!(strip_fallback("hi", &[(1, 0)]), "hi");
    }
}
