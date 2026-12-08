//! How conversations are marked on every device of the account: pins, their order, and
//! marked-unread. XMPP has no standard place for these, so they live in a private PEP node of
//! our own (`urn:xenia:pins:0`: whitelist access, every item kept, nothing pushed on login),
//! one item per conversation, named by its address:
//!
//! ```xml
//! <item id='team@rooms.example.org'>
//!   <mark xmlns='urn:xenia:pins:0' pinned='true' order='0.25' unread='false'/>
//! </item>
//! ```
//!
//! A change is saved here first and sent when connected; one that couldn't be sent waits
//! (`dirty`) and goes after the next connect, before the server's items replace the rest. Our
//! other devices hear changes as they happen (`+notify`). Clearing a mark retracts its item.

use std::sync::Arc;

use jid::Jid;
use minidom::Element;
use xmpp_parsers::pubsub::event::Item as EventItem;

use crate::{
    XmppAccount,
    account::Inner,
    error::{Result, XmppError},
    models::{ConversationMark, XmppEvent},
    pep::{self, PRIVATE_NODE},
    store,
    util::set_attr,
};

pub(crate) const NODE_MARKS: &str = "urn:xenia:pins:0";
/// The most marks read from the server.
const MAX_MARKS: usize = 1000;

fn to_element(mark: &ConversationMark) -> Element {
    let mut element = Element::bare("mark", NODE_MARKS);
    set_attr(&mut element, "pinned", if mark.pinned { "true" } else { "false" });
    if let Some(order) = mark.pin_order.filter(|_| mark.pinned) {
        set_attr(&mut element, "order", &order.to_string());
    }
    set_attr(&mut element, "unread", if mark.marked_unread { "true" } else { "false" });
    element
}

fn flag(element: &Element, name: &str) -> bool {
    matches!(element.attr(name), Some("true" | "1"))
}

/// A mark from the server. Anything that doesn't name a conversation, or isn't a mark, is
/// ignored; an order outside 0 to 1 counts as none.
pub(crate) fn from_element(id: Option<&str>, element: &Element) -> Option<ConversationMark> {
    if !element.is("mark", NODE_MARKS) {
        return None;
    }
    let conversation = Jid::new(id?).ok()?;
    conversation.node()?;
    let pinned = flag(element, "pinned");
    let pin_order = element
        .attr("order")
        .and_then(|o| o.trim().parse::<f64>().ok())
        .filter(|o| o.is_finite() && (0.0..=1.0).contains(o))
        .filter(|_| pinned);
    Some(ConversationMark { conversation, pinned, pin_order, marked_unread: flag(element, "unread") })
}

/// Sends one mark: published, or retracted when it marks nothing.
async fn push(inner: &Inner, mark: &ConversationMark) -> Result<()> {
    let id = mark.conversation.to_string();
    if mark.is_empty() {
        match pep::retract(inner, NODE_MARKS, &id).await {
            Ok(()) | Err(XmppError::NotFound) => {}
            Err(error) => return Err(error),
        }
    } else {
        pep::publish(inner, NODE_MARKS, Some(&id), to_element(mark), PRIVATE_NODE).await?;
    }
    let sent = mark.clone();
    inner.store.call(move |c| store::mark_settled(c, &sent)).await
}

/// After a connect: what changed here while offline goes first, then the server's marks
/// replace the rest.
pub(crate) async fn sync(inner: &Arc<Inner>) -> Result<()> {
    let waiting: Vec<ConversationMark> =
        inner.store.call(store::marks).await?.into_iter().filter(|m| m.dirty).map(|m| m.mark).collect();
    for mark in &waiting {
        push(inner, mark).await?;
    }
    let remote: Vec<ConversationMark> = match pep::items(inner, None, NODE_MARKS, None, None).await {
        Ok(items) => items.iter().take(MAX_MARKS).filter_map(|(id, el)| from_element(id.as_deref(), el)).collect(),
        // No node yet: nothing marked anywhere.
        Err(XmppError::NotFound) => Vec::new(),
        Err(error) => return Err(error),
    };
    inner.store.transaction(move |c| store::marks_replace(c, &remote)).await?;
    inner.emit(XmppEvent::MarksChanged);
    Ok(())
}

/// Another device of ours changed marks.
pub(crate) async fn on_event(inner: &Inner, published: Vec<EventItem>, retracted: Vec<String>) {
    let changed: Vec<ConversationMark> = published
        .into_iter()
        .take(MAX_MARKS)
        .filter_map(|item| from_element(item.id.as_ref().map(|i| i.0.as_str()), item.payload.as_ref()?))
        .collect();
    let removed: Vec<ConversationMark> = retracted
        .iter()
        .take(MAX_MARKS)
        .filter_map(|id| Jid::new(id).ok())
        .map(|conversation| ConversationMark { conversation, pinned: false, pin_order: None, marked_unread: false })
        .collect();
    let saved = inner
        .store
        .transaction(move |c| {
            for mark in changed.iter().chain(&removed) {
                store::mark_set(c, mark, false)?;
            }
            Ok(())
        })
        .await;
    if saved.is_ok() {
        inner.emit(XmppEvent::MarksChanged);
    }
}

impl XmppAccount {
    /// Every conversation marked on this account (pinned or marked unread), as this device knows.
    pub async fn conversation_marks(&self) -> Result<Vec<ConversationMark>> {
        Ok(self.inner.store.call(store::marks).await?.into_iter().map(|m| m.mark).collect())
    }

    /// Marks a conversation, here and on every device of the account. Saved at once; sent now
    /// when connected, otherwise after the next connect. A failure to send it now isn't an
    /// error: it's sent again then.
    pub async fn set_conversation_mark(&self, mark: ConversationMark) -> Result<()> {
        let mut mark = mark;
        if !mark.pinned {
            mark.pin_order = None;
        }
        let saved = mark.clone();
        let changed = self
            .inner
            .store
            .call(move |c| {
                let key = saved.conversation.to_string();
                let current = store::mark(c, &key)?;
                let unchanged = match &current {
                    Some(row) => row.mark == saved,
                    None => saved.is_empty(),
                };
                if !unchanged {
                    store::mark_set(c, &saved, true)?;
                }
                Ok(!unchanged)
            })
            .await?;
        if !changed {
            return Ok(());
        }
        self.inner.emit(XmppEvent::MarksChanged);
        if self.inner.link.state().is_connected()
            && let Err(error) = push(&self.inner, &mark).await
        {
            tracing::info!(%error, "a conversation mark will be sent after the next connect");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(pinned: bool, order: Option<f64>, unread: bool) -> ConversationMark {
        ConversationMark {
            conversation: Jid::new("team@rooms.example.org").expect("jid"),
            pinned,
            pin_order: order,
            marked_unread: unread,
        }
    }

    #[test]
    fn marks_round_trip() {
        let pinned = mark(true, Some(0.25), true);
        let element = to_element(&pinned);
        assert_eq!(from_element(Some("team@rooms.example.org"), &element), Some(pinned));
        let unread = mark(false, None, true);
        assert_eq!(from_element(Some("team@rooms.example.org"), &to_element(&unread)), Some(unread));
    }

    #[test]
    fn hostile_marks_are_cleaned_or_ignored() {
        let element: Element =
            "<mark xmlns='urn:xenia:pins:0' pinned='true' order='NaN' unread='maybe'/>".parse().expect("xml");
        assert_eq!(from_element(Some("team@rooms.example.org"), &element), Some(mark(true, None, false)));
        let far: Element = "<mark xmlns='urn:xenia:pins:0' pinned='true' order='7'/>".parse().expect("xml");
        assert_eq!(from_element(Some("team@rooms.example.org"), &far).and_then(|m| m.pin_order), None);
        let other: Element = "<conference xmlns='urn:xmpp:bookmarks:1'/>".parse().expect("xml");
        assert_eq!(from_element(Some("team@rooms.example.org"), &other), None);
        let good: Element = "<mark xmlns='urn:xenia:pins:0' pinned='true'/>".parse().expect("xml");
        assert_eq!(from_element(Some("example.org"), &good), None, "a server, not a conversation");
        assert_eq!(from_element(None, &good), None);
    }
}
