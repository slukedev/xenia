//! Push notifications (XEP-0357): telling the server which app server to wake us through. The
//! app server itself is the host's business.

use jid::BareJid;
use xmpp_parsers::{
    data_forms::{DataForm, DataFormType, Field},
    push::{Disable, Enable},
};

use crate::{XmppAccount, error::Result, limits::clean_id};

impl XmppAccount {
    /// Registers this device for pushes through `app_server` under `node`. `secret`, when the
    /// app server wants one, travels in the publish options (and so never in our database).
    pub async fn enable_push(&self, app_server: &BareJid, node: &str, secret: Option<&str>) -> Result<()> {
        let node = clean_id(node).ok_or_else(|| crate::XmppError::invalid("push node"))?;
        let form = secret.map(|secret| {
            DataForm::new(
                DataFormType::Submit,
                "http://jabber.org/protocol/pubsub#publish-options",
                vec![Field::text_single("secret", secret)],
            )
        });
        let enable = Enable { jid: app_server.clone(), node: Some(node), form };
        self.inner.link.iq_set(None, enable).await.map(|_| ())
    }

    /// Stops pushes through `app_server` (for `node`, or all of this account's there).
    pub async fn disable_push(&self, app_server: &BareJid, node: Option<&str>) -> Result<()> {
        let disable = Disable { jid: app_server.clone(), node: node.map(str::to_owned) };
        self.inner.link.iq_set(None, disable).await.map(|_| ())
    }
}
