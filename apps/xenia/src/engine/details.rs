//! The store's calls for a conversation's details and the account's security: renaming,
//! people, blocking, encryption, threads and mentions, and managing devices (Matrix).

use std::sync::Arc;

use nsh_core::prelude::*;
use tokio::sync::mpsc;
use xenia_core::{
    AccountId, ConversationRef, MatrixAccount, MentionHit, Messenger, PersonTrust, ThreadList, ThreadListListener,
    ThreadListUpdate, XeniaError,
};

use super::{ActionError, AppStore, Reply};

fn matrix(messenger: &Arc<Messenger>, account: AccountId) -> Result<Arc<MatrixAccount>, XeniaError> {
    messenger.matrix(account).ok_or(XeniaError::Unsupported)
}

/// A room's threads as the core follows them, newest activity first.
#[derive(Clone, Copy)]
pub struct ThreadFeed {
    update: Signal<Option<ThreadListUpdate>>,
    failed: Signal<Option<ActionError>>,
    list: Stored<Option<Arc<ThreadList>>>,
    store: AppStore,
}

struct ForwardThreads(mpsc::UnboundedSender<ThreadListUpdate>);

impl ThreadListListener for ForwardThreads {
    fn on_update(&self, update: ThreadListUpdate) {
        let _ = self.0.send(update);
    }
}

impl ThreadFeed {
    /// The latest list; `None` until the core first answers.
    pub fn update(&self) -> Option<ThreadListUpdate> {
        self.update.get()
    }

    /// Why it couldn't open.
    pub fn failed(&self) -> Option<ActionError> {
        self.failed.get()
    }

    /// Asks for the next page, unless one is loading or there is none.
    pub fn load_more(&self) {
        let more = self.update.with_untracked(|u| u.as_ref().is_some_and(|u| !u.is_loading && !u.is_at_end));
        let Some(list) = self.list.with(|l| l.clone()).filter(|_| more) else { return };
        drop(self.store.request(move |_| async move { list.load_more().await }));
    }
}

impl AppStore {
    // MARK: A conversation's details

    pub fn rename_conversation(&self, conversation: ConversationRef, name: String) -> Reply<()> {
        self.call_for(conversation.account_id.clone(), move |m| async move {
            m.set_conversation_name(conversation, name).await
        })
    }

    pub fn set_conversation_topic(&self, conversation: ConversationRef, topic: String) -> Reply<()> {
        self.call_for(conversation.account_id.clone(), move |m| async move {
            m.set_conversation_topic(conversation, topic).await
        })
    }

    /// Invites people by their addresses on the conversation's network.
    pub fn invite(&self, conversation: ConversationRef, people: Vec<String>) -> Reply<()> {
        self.call_for(conversation.account_id.clone(), move |m| async move { m.invite(conversation, people).await })
    }

    /// Whether someone is blocked, as this device last heard (never asks the server).
    pub fn is_blocked(&self, account: AccountId, user_id: String) -> Reply<bool> {
        self.request(move |m| async move { m.blocked_user_ids(account).await.contains(&user_id) })
    }

    pub fn set_blocked(&self, account: AccountId, user_id: String, blocked: bool) -> Reply<()> {
        self.call_for(account.clone(), move |m| async move {
            if blocked { m.block(account, user_id).await } else { m.unblock(account, user_id).await }
        })
    }

    /// Whether I've verified someone (Matrix); `Unknown` elsewhere.
    pub fn person_trust(&self, account: AccountId, user_id: String) -> Reply<PersonTrust> {
        self.request(move |m| async move {
            match m.matrix(account) {
                Some(matrix) => matrix.person_trust(user_id).await,
                None => PersonTrust::Unknown,
            }
        })
    }

    /// Turns encryption on or off for one conversation, where the network lets people choose.
    pub fn set_conversation_encryption(&self, conversation: ConversationRef, on: bool) -> Reply<()> {
        self.call_for(conversation.account_id.clone(), move |m| async move {
            m.set_conversation_encryption(conversation, on).await
        })
    }

    /// Messages here that mention me, newest first.
    pub fn mentions(&self, conversation: ConversationRef, limit: u32) -> Reply<Vec<MentionHit>> {
        self.call_for(conversation.account_id.clone(), move |m| async move { m.mentions(conversation, limit).await })
    }

    /// Follows a room's threads (Matrix) for as long as the caller's owner lives.
    pub fn thread_feed(&self, conversation: ConversationRef) -> ThreadFeed {
        let feed = ThreadFeed { update: signal(None), failed: signal(None), list: stored(None), store: *self };
        let (sender, mut updates) = mpsc::unbounded_channel();
        let listener: Arc<dyn ThreadListListener> = Arc::new(ForwardThreads(sender));
        let account = conversation.account_id.clone();
        let reply = self.call_for(account.clone(), move |m| async move {
            matrix(&m, account)?.thread_list(conversation.id, listener).await
        });
        let (update, failed, list) = (feed.update, feed.failed, feed.list);
        spawn(async move {
            match reply.await {
                Ok(opened) => {
                    list.replace(Some(opened));
                }
                Err(error) => failed.set(Some(error)),
            }
        });
        spawn(async move {
            while let Some(next) = updates.recv().await {
                update.set(Some(next));
            }
        });
        feed
    }

    // MARK: Devices (Matrix)

    pub fn rename_session(&self, account: AccountId, device: String, name: String) -> Reply<()> {
        self.call_for(account.clone(), move |m| async move { matrix(&m, account)?.rename_session(device, name).await })
    }

    /// New keys that make this device the verified one; answers with the new recovery key.
    pub fn reset_encryption(&self, account: AccountId, password: String) -> Reply<String> {
        self.call_for(account.clone(), move |m| async move {
            matrix(&m, account)?.reset_encryption_identity(password).await
        })
    }
}
