//! Sharing into Xenia from other apps (Android's share sheet, Open With on the desktops): the
//! core's share session lists the conversations and sends, as the Apple share extension does.
//! What it can't send itself goes to the outbox, which the running Messenger sends at once.

use std::sync::Arc;

use xenia_core::{
    ClientConfig, ConversationRef, SecretStore, ShareOutcome, ShareSession, ShareTarget, SharedItem, open_share_session,
};

use super::bridge::{EngineOptions, SecretsSource};
use super::errors::{ActionError, StartError};
use super::{AppStore, Reply};
use crate::platform;

/// The core's configuration and secret store, as the Messenger has them, for the sessions the
/// core opens beside it (sharing, pushes). Runs on the engine's thread: the keyring may block.
pub(crate) fn extension_context(options: EngineOptions) -> Result<(ClientConfig, Arc<dyn SecretStore>), ActionError> {
    let paths = options.paths.map_err(|e| ActionError::Unavailable(StartError::Storage(e)))?;
    let secrets: Arc<dyn platform::AppSecretStore> = match options.secrets {
        SecretsSource::System => {
            platform::secrets::system_store().map_err(|e| ActionError::Unavailable(StartError::Secrets(e)))?
        }
        SecretsSource::Given(store) => store,
    };
    let secrets: Arc<dyn SecretStore> = secrets;
    Ok((platform::client_config(&paths), secrets))
}

/// An open share session: every signed-in account, without syncing.
#[derive(Clone)]
pub struct Share(Arc<ShareSession>);

impl AppStore {
    /// Opens the accounts for sharing; `None` when none is signed in.
    pub fn open_share(&self) -> Reply<Option<Share>> {
        let options = self.engine_options();
        answer_with(self, async move {
            let (config, secrets) = extension_context(options)?;
            let session = open_share_session(config, secrets).await?;
            Ok(session.map(Share))
        })
    }

    /// Every conversation something can be shared to, newest activity first.
    pub fn share_targets(&self, share: &Share) -> Reply<Vec<ShareTarget>> {
        let session = Arc::clone(&share.0);
        self.request(move |_| async move { session.conversations().await })
    }

    /// Sends `items` to `conversation`, `comment` first. What the session hands off, the
    /// Messenger sends now.
    pub fn send_share(
        &self,
        share: &Share,
        conversation: ConversationRef,
        items: Vec<SharedItem>,
        comment: String,
    ) -> Reply<ShareOutcome> {
        let session = Arc::clone(&share.0);
        self.call(move |m| async move {
            let pending = session.prepare(conversation, items, comment)?;
            let outcome = pending.send().await?;
            if outcome == ShareOutcome::HandedOff {
                m.send_handed_off().await;
            }
            Ok(outcome)
        })
    }
}

/// Runs `work` on the engine's thread, where its errors may be the app's as well as the core's.
pub(crate) fn answer_with<T, Fut>(store: &AppStore, work: Fut) -> Reply<T>
where
    T: Send + 'static,
    Fut: std::future::Future<Output = Result<T, ActionError>> + Send + 'static,
{
    let (answer, reply) = tokio::sync::oneshot::channel();
    drop(store.request(move |_| async move {
        let _ = answer.send(work.await);
    }));
    Reply(reply)
}

/// Conversations whose name or address matches `query`, in the order given.
pub fn filter_targets(targets: &[ShareTarget], query: &str) -> Vec<ShareTarget> {
    if query.trim().is_empty() {
        return targets.to_vec();
    }
    xenia_core::filter_share_targets(targets.to_vec(), query.trim().to_owned())
}
