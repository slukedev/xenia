//! How far each conversation is read, on every device of the account: Message Displayed
//! Synchronization (XEP-0490). A private PEP node (`urn:xmpp:mds:displayed:0`, set up like the
//! marks node) holds one item per conversation, named by its address, with the stanza-id of the
//! last message read, as the archive that holds the conversation gave it (my server's for
//! one-to-one chats, the room's for group chats):
//!
//! ```xml
//! <item id='team@rooms.example.org'>
//!   <displayed xmlns='urn:xmpp:mds:displayed:0'>
//!     <stanza-id xmlns='urn:xmpp:sid:0' by='team@rooms.example.org' id='28482-98726-73623'/>
//!   </displayed>
//! </item>
//! ```
//!
//! This is the account's own business, so it's published whether or not read receipts and
//! markers go to the people I talk to. Reading saves the position first; it's sent a moment
//! later when connected (a quick run of reads makes one publish per conversation), or after the
//! next connect. Other devices' positions arrive as they publish (`+notify`) and all at once on
//! connect, before the archive catches up, so messages fetched then arrive already read.

use std::{sync::Arc, time::Duration};

use jid::{BareJid, Jid};
use minidom::Element;
use xmpp_parsers::{ns, pubsub::event::Item as EventItem, stanza_id::StanzaId};

use crate::{
    account::Inner,
    error::{Result, XmppError},
    limits::clean_id,
    models::XmppEvent,
    pep::{self, PRIVATE_NODE},
    store::{self, DisplayedRow},
};

pub(crate) const NODE_DISPLAYED: &str = "urn:xmpp:mds:displayed:0";
/// The most positions read from the server.
const MAX_POSITIONS: usize = 1000;
/// How long reads gather before they're sent.
const GATHER: Duration = Duration::from_millis(750);

fn to_element(row: &DisplayedRow) -> Option<Element> {
    let by = Jid::new(&row.by).ok()?;
    Some(
        Element::builder("displayed", NODE_DISPLAYED)
            .append(Element::from(StanzaId { id: row.stanza_id.clone(), by }))
            .build(),
    )
}

/// A position from the server: the conversation, the stanza-id and the archive that gave it.
/// Only my own archive or the room itself can have given it.
fn from_element(id: Option<&str>, element: &Element, me: &BareJid) -> Option<(BareJid, String, BareJid)> {
    if !element.is("displayed", NODE_DISPLAYED) {
        return None;
    }
    let conversation = BareJid::new(id?).ok()?;
    conversation.node()?;
    let stanza_id = element.get_child("stanza-id", ns::SID).and_then(|s| StanzaId::try_from(s.clone()).ok())?;
    if stanza_id.by.resource().is_some() {
        return None;
    }
    let by = stanza_id.by.to_bare();
    if by != *me && by != conversation {
        return None;
    }
    Some((conversation, clean_id(&stanza_id.id)?, by))
}

/// Applies other devices' positions; tells the app when unread counts changed.
async fn apply(inner: &Inner, positions: Vec<(BareJid, String, BareJid)>) -> Result<()> {
    let changed = inner
        .store
        .transaction(move |c| {
            let mut changed = false;
            for (conversation, stanza_id, by) in &positions {
                changed |= store::read_elsewhere(c, conversation.as_str(), stanza_id, by.as_str())?;
            }
            Ok(changed)
        })
        .await?;
    if changed {
        inner.emit(XmppEvent::ConversationsChanged);
    }
    Ok(())
}

async fn push(inner: &Inner, row: &DisplayedRow) -> Result<()> {
    let Some(item) = to_element(row) else { return Ok(()) };
    pep::publish(inner, NODE_DISPLAYED, Some(&row.conversation), item, PRIVATE_NODE).await?;
    let sent = row.clone();
    inner.store.call(move |c| store::displayed_settled(c, &sent)).await
}

/// Sends every position read here that the server doesn't have yet.
async fn flush(inner: &Inner) -> Result<()> {
    for row in inner.store.call(store::displayed_waiting).await? {
        push(inner, &row).await?;
    }
    Ok(())
}

/// After a read here: sends what was read once reads stop coming for a moment.
pub(crate) fn send_soon(inner: &Arc<Inner>) {
    if !inner.link.state().is_connected() {
        return;
    }
    {
        let mut rt = inner.rt();
        if rt.displayed_sending {
            return;
        }
        rt.displayed_sending = true;
    }
    let inner = inner.clone();
    inner.spawner().spawn(async move {
        tokio::time::sleep(GATHER).await;
        inner.rt().displayed_sending = false;
        if let Err(error) = flush(&inner).await {
            tracing::info!(%error, "read positions will be sent after the next connect");
        }
    });
}

/// After a connect: what was read here while offline goes first, then every device's
/// positions apply here.
pub(crate) async fn sync(inner: &Arc<Inner>) -> Result<()> {
    flush(inner).await?;
    let me = inner.me().clone();
    let positions = match pep::items(inner, None, NODE_DISPLAYED, None, None).await {
        Ok(items) => items
            .iter()
            .take(MAX_POSITIONS)
            .filter_map(|(id, element)| from_element(id.as_deref(), element, &me))
            .collect(),
        // No node yet: nothing read anywhere else.
        Err(XmppError::NotFound) => Vec::new(),
        Err(error) => return Err(error),
    };
    apply(inner, positions).await
}

/// Another device of mine read something.
pub(crate) async fn on_event(inner: &Inner, published: Vec<EventItem>) {
    let me = inner.me().clone();
    let positions = published
        .into_iter()
        .take(MAX_POSITIONS)
        .filter_map(|item| from_element(item.id.as_ref().map(|i| i.0.as_str()), item.payload.as_ref()?, &me))
        .collect();
    if let Err(error) = apply(inner, positions).await {
        tracing::debug!(%error, "couldn't apply read positions");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> BareJid {
        BareJid::new("me@example.org").expect("jid")
    }

    fn row(conversation: &str, by: &str) -> DisplayedRow {
        DisplayedRow { conversation: conversation.into(), stanza_id: "28482-98726".into(), by: by.into(), dirty: true }
    }

    #[test]
    fn positions_round_trip() {
        for (conversation, by) in
            [("bob@example.org", "me@example.org"), ("team@rooms.example.org", "team@rooms.example.org")]
        {
            let element = to_element(&row(conversation, by)).expect("element");
            let parsed = from_element(Some(conversation), &element, &me()).expect("parses");
            assert_eq!(parsed.0.as_str(), conversation);
            assert_eq!(parsed.1, "28482-98726");
            assert_eq!(parsed.2.as_str(), by);
        }
    }

    #[test]
    fn the_wire_format_is_the_xeps() {
        let xml = "<displayed xmlns='urn:xmpp:mds:displayed:0'>\
            <stanza-id xmlns='urn:xmpp:sid:0' by='me@example.org' id='abc'/></displayed>";
        let element: Element = xml.parse().expect("xml");
        assert_eq!(
            to_element(&DisplayedRow { stanza_id: "abc".into(), ..row("bob@example.org", "me@example.org") }),
            Some(element)
        );
    }

    #[test]
    fn positions_from_anyone_else_are_ignored() {
        let element = |by: &str| {
            format!("<displayed xmlns='urn:xmpp:mds:displayed:0'><stanza-id xmlns='urn:xmpp:sid:0' by='{by}' id='abc'/></displayed>")
                .parse::<Element>()
                .expect("xml")
        };
        // Another server's archive can't say what I read with Bob.
        assert!(from_element(Some("bob@example.org"), &element("evil.example"), &me()).is_none());
        assert!(from_element(Some("bob@example.org"), &element("me@example.org/phone"), &me()).is_none());
        // Not a conversation, or no item id.
        assert!(from_element(Some("example.org"), &element("me@example.org"), &me()).is_none());
        assert!(from_element(None, &element("me@example.org"), &me()).is_none());
        let other: Element = "<mark xmlns='urn:xenia:pins:0'/>".parse().expect("xml");
        assert!(from_element(Some("bob@example.org"), &other, &me()).is_none());
        let empty: Element = "<displayed xmlns='urn:xmpp:mds:displayed:0'/>".parse().expect("xml");
        assert!(from_element(Some("bob@example.org"), &empty, &me()).is_none());
    }
}
