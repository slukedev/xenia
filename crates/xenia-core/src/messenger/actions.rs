//! What a person does, sent to the account it's for. Shared by the list's menus and swipes, the
//! Mac menu bar and the info screens, so every door does the same thing.

use std::{collections::HashMap, sync::Arc};

use tracing::warn;

use super::Messenger;
use crate::{
    account::StorageUsage,
    error::{Result, XeniaError},
    ids::{AccountId, ConversationRef},
    lists::pin_places,
    media::LinkPreview,
    mentions::MentionHit,
    models::{Member, NotificationMode, Person, RoomPowers, Scope},
    network::{EncryptionIdentity, IdentityTrust, NetworkAccount, PushTarget, SearchArea},
    push::PushRegistration,
    rooms::rules,
    runtime::run,
    search::{MessageSearch, SearchFilters, SearchScope},
    sync::MutexExt,
    text::ComposedMessage,
    timeline::{TimelineController, TimelineFocus, TimelineListener},
};

impl Messenger {
    /// Runs `action` on the account's engine, on the core's runtime.
    async fn on_account<T, F, Fut>(&self, account: &AccountId, action: F) -> Result<T>
    where
        F: FnOnce(Arc<dyn NetworkAccount>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T>> + Send + 'static,
        T: Send + 'static,
    {
        let engine = self.engine(account)?;
        run(action(engine)).await
    }
}

/// A conversation New Message opened or made, and whether its first message went.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct StartedConversation {
    pub conversation: ConversationRef,
    pub sent: bool,
}

#[uniffi::export]
impl Messenger {
    // MARK: Conversations

    /// Marks a conversation read (and clears a manual unread flag).
    pub async fn mark_read(&self, conversation: ConversationRef) -> Result<()> {
        self.on_account(&conversation.account_id, |e| async move { e.mark_read(conversation.id).await }).await
    }

    /// Flags a conversation unread (or clears the flag, which marks it read).
    pub async fn set_marked_unread(&self, conversation: ConversationRef, unread: bool) -> Result<()> {
        self.on_account(
            &conversation.account_id,
            move |e| async move { e.set_marked_unread(conversation.id, unread).await },
        )
        .await
    }

    /// Marks every unread conversation read in these accounts (every account when empty), only
    /// chats or rooms when `kind` says so, leaving Archived as it is. One that fails doesn't stop
    /// the others.
    pub async fn mark_all_read(&self, accounts: Vec<AccountId>, kind: Option<Scope>) {
        let engines: Vec<_> = self
            .signed_in_engines()
            .into_iter()
            .filter(|(id, _)| accounts.is_empty() || accounts.contains(id))
            .map(|(_, engine)| engine)
            .collect();
        run(async move {
            for engine in engines {
                let unread: Vec<String> = engine
                    .conversations()
                    .iter()
                    .filter(|r| !r.is_invite && rules::counts_toward_badge(r) && kind.is_none_or(|k| r.scope == k))
                    .map(|r| r.id.clone())
                    .collect();
                for id in unread {
                    if let Err(error) = engine.mark_read(id).await {
                        warn!("Couldn't mark a conversation read: {error}");
                    }
                }
            }
        })
        .await
    }

    /// Pins a conversation above the list, or unpins it.
    pub async fn set_pinned(&self, conversation: ConversationRef, pinned: bool) -> Result<()> {
        self.on_account(&conversation.account_id, move |e| async move { e.set_pinned(conversation.id, pinned).await })
            .await
    }

    /// Saves the pins' order after one was dragged: `order` is the pins as they now read. Only
    /// the places that change are saved, each in its own account, so every device shows the
    /// same order.
    pub async fn arrange_pins(&self, order: Vec<ConversationRef>) -> Result<()> {
        let current: HashMap<ConversationRef, f64> = self
            .signed_in_engines()
            .iter()
            .flat_map(|(_, engine)| {
                engine.conversations().iter().filter_map(|r| Some((r.reference(), r.pin_order?))).collect::<Vec<_>>()
            })
            .collect();
        let changes = pin_places(&order, &current);
        for (conversation, place) in changes {
            self.on_account(
                &conversation.account_id,
                move |e| async move { e.set_pin_order(conversation.id, place).await },
            )
            .await?;
        }
        Ok(())
    }

    /// Archives a conversation or brings it back. It stays archived as messages arrive.
    pub async fn set_archived(&self, conversation: ConversationRef, archived: bool) -> Result<()> {
        self.on_account(
            &conversation.account_id,
            move |e| async move { e.set_archived(conversation.id, archived).await },
        )
        .await
    }

    pub async fn set_notification_mode(&self, conversation: ConversationRef, mode: NotificationMode) -> Result<()> {
        self.on_account(&conversation.account_id, move |e| async move {
            e.set_notification_mode(conversation.id, mode).await
        })
        .await
    }

    pub async fn leave(&self, conversation: ConversationRef) -> Result<()> {
        self.on_account(&conversation.account_id, |e| async move { e.leave(conversation.id).await }).await
    }

    pub async fn accept_invite(&self, conversation: ConversationRef) -> Result<()> {
        self.on_account(&conversation.account_id, |e| async move { e.accept_invite(conversation.id).await }).await
    }

    pub async fn decline_invite(&self, conversation: ConversationRef) -> Result<()> {
        self.on_account(&conversation.account_id, |e| async move { e.decline_invite(conversation.id).await }).await
    }

    /// Invites people (by their addresses on the account's network).
    pub async fn invite(&self, conversation: ConversationRef, user_ids: Vec<String>) -> Result<()> {
        self.on_account(&conversation.account_id, move |e| async move { e.invite(conversation.id, user_ids).await })
            .await
    }

    pub async fn set_conversation_name(&self, conversation: ConversationRef, name: String) -> Result<()> {
        self.on_account(&conversation.account_id, move |e| async move { e.set_name(conversation.id, name).await }).await
    }

    pub async fn set_conversation_topic(&self, conversation: ConversationRef, topic: String) -> Result<()> {
        self.on_account(&conversation.account_id, move |e| async move { e.set_topic(conversation.id, topic).await })
            .await
    }

    /// Joined and invited members, sorted by name.
    pub async fn members(&self, conversation: ConversationRef) -> Result<Vec<Member>> {
        self.on_account(&conversation.account_id, |e| async move { e.members(conversation.id).await }).await
    }

    /// What I may change in the conversation; `None` where the network has no such rules or
    /// they couldn't be read.
    pub async fn my_powers(&self, conversation: ConversationRef) -> Option<RoomPowers> {
        self.on_account(&conversation.account_id, |e| async move { Ok(e.my_powers(conversation.id).await) })
            .await
            .ok()
            .flatten()
    }

    /// Unsent text for a conversation or one of its threads.
    pub async fn load_draft(&self, conversation: ConversationRef, thread_root: Option<String>) -> Option<String> {
        self.on_account(&conversation.account_id, move |e| async move {
            Ok(e.load_draft(conversation.id, thread_root).await)
        })
        .await
        .ok()
        .flatten()
    }

    /// Keeps unsent text; empty text clears the draft.
    pub async fn save_draft(&self, conversation: ConversationRef, thread_root: Option<String>, text: String) {
        let saved = self
            .on_account(&conversation.account_id, move |e| async move {
                e.save_draft(conversation.id, thread_root, text).await;
                Ok(())
            })
            .await;
        if let Err(error) = saved {
            warn!("Couldn't save a draft: {error}");
        }
    }

    /// Sends a message without opening the conversation (a reply from a notification).
    pub async fn send_message(&self, conversation: ConversationRef, message: ComposedMessage) -> Result<()> {
        self.on_account(
            &conversation.account_id,
            move |e| async move { e.send_message(conversation.id, message).await },
        )
        .await
    }

    /// Opens a conversation, a thread or a moment in its past. The first screenful loads right
    /// away; updates arrive on `listener` until the controller is dropped.
    pub async fn timeline(
        &self,
        conversation: ConversationRef,
        focus: TimelineFocus,
        listener: Arc<dyn TimelineListener>,
    ) -> Result<Arc<TimelineController>> {
        let account = conversation.account_id.clone();
        self.on_account(&account, move |e| async move {
            let engine = e.timeline(conversation.id.clone(), focus, listener).await?;
            Ok(TimelineController::new(conversation, engine))
        })
        .await
    }

    /// Messages in a conversation that mention me, newest first, at most `limit`.
    pub async fn mentions(&self, conversation: ConversationRef, limit: u32) -> Result<Vec<MentionHit>> {
        self.on_account(&conversation.account_id, move |e| async move { e.mentions(conversation.id, limit).await })
            .await
    }

    /// Turns end-to-end encryption on or off for one conversation, where the network lets
    /// people choose (`AccountCapabilities::encryption_toggle`).
    pub async fn set_conversation_encryption(&self, conversation: ConversationRef, enabled: bool) -> Result<()> {
        self.on_account(
            &conversation.account_id,
            move |e| async move { e.set_encryption(conversation.id, enabled).await },
        )
        .await
    }

    /// The devices and keys that can read a conversation, mine included, for checking
    /// fingerprints (`AccountCapabilities::device_trust`).
    pub async fn encryption_identities(&self, conversation: ConversationRef) -> Result<Vec<EncryptionIdentity>> {
        self.on_account(&conversation.account_id, |e| async move { e.encryption_identities(conversation.id).await })
            .await
    }

    // MARK: Starting conversations

    /// Joins a group by its address. Returns it.
    pub async fn join(&self, account_id: AccountId, address: String) -> Result<ConversationRef> {
        let account = account_id.clone();
        self.on_account(&account_id, move |e| async move { Ok(ConversationRef::new(&account, e.join(address).await?)) })
            .await
    }

    /// Opens the existing chat with someone, or starts one (encrypted where the network can).
    pub async fn start_direct_chat(&self, account_id: AccountId, user_id: String) -> Result<ConversationRef> {
        let account = account_id.clone();
        self.on_account(&account_id, move |e| async move {
            Ok(ConversationRef::new(&account, e.start_direct_chat(user_id).await?))
        })
        .await
    }

    /// New Message in one call: one person without a group `name` gets their chat (the one
    /// there is, or a new one), anyone else a new group. `first_message` then goes in it. When
    /// the conversation is there but the message didn't go (`sent` is false), send it again with
    /// `send_message`, so a retry never makes a second group.
    pub async fn start_conversation(
        &self,
        account_id: AccountId,
        user_ids: Vec<String>,
        name: Option<String>,
        first_message: Option<ComposedMessage>,
    ) -> Result<StartedConversation> {
        let conversation = match (user_ids.as_slice(), name) {
            ([], _) => return Err(XeniaError::NotFound),
            ([one], None) => self.start_direct_chat(account_id, one.clone()).await?,
            (_, name) => self.create_group(account_id, name.unwrap_or_default(), user_ids).await?,
        };
        let sent = match first_message {
            Some(message) => self.send_message(conversation.clone(), message).await.is_ok(),
            None => true,
        };
        Ok(StartedConversation { conversation, sent })
    }

    /// Creates a private group with a name and people.
    pub async fn create_group(
        &self,
        account_id: AccountId,
        name: String,
        user_ids: Vec<String>,
    ) -> Result<ConversationRef> {
        let account = account_id.clone();
        self.on_account(&account_id, move |e| async move {
            Ok(ConversationRef::new(&account, e.create_group(name, user_ids).await?))
        })
        .await
    }

    // MARK: People and profile

    /// People in the server's directory.
    pub async fn search_people(&self, account_id: AccountId, query: String) -> Result<Vec<Person>> {
        self.on_account(&account_id, |e| async move { e.search_people(query).await }).await
    }

    /// Someone's profile, by their address typed in full.
    pub async fn profile(&self, account_id: AccountId, user_id: String) -> Result<Person> {
        self.on_account(&account_id, |e| async move { e.profile(user_id).await }).await
    }

    pub async fn set_display_name(&self, account_id: AccountId, name: String) -> Result<()> {
        self.on_account(&account_id, |e| async move { e.set_display_name(name).await }).await
    }

    /// Uploads a new profile photo (JPEG or PNG bytes) and uses it.
    pub async fn set_avatar(&self, account_id: AccountId, data: Vec<u8>, mimetype: String) -> Result<()> {
        self.on_account(&account_id, |e| async move { e.set_avatar(data, mimetype).await }).await
    }

    pub async fn remove_avatar(&self, account_id: AccountId) -> Result<()> {
        self.on_account(&account_id, |e| async move { e.remove_avatar().await }).await
    }

    /// People I've blocked: their messages and invitations don't reach me.
    pub async fn blocked_people(&self, account_id: AccountId) -> Result<Vec<Person>> {
        self.on_account(&account_id, |e| async move { e.blocked_people().await }).await
    }

    /// The people blocked, as this device last heard: quick, and never asks the server.
    pub async fn blocked_user_ids(&self, account_id: AccountId) -> Vec<String> {
        self.on_account(&account_id, |e| async move { Ok(e.blocked_user_ids().await) }).await.unwrap_or_default()
    }

    pub async fn block(&self, account_id: AccountId, user_id: String) -> Result<()> {
        self.on_account(&account_id, |e| async move { e.block(user_id).await }).await
    }

    pub async fn unblock(&self, account_id: AccountId, user_id: String) -> Result<()> {
        self.on_account(&account_id, |e| async move { e.unblock(user_id).await }).await
    }

    /// Trusts or distrusts one of someone's devices, after comparing its fingerprint.
    pub async fn set_identity_trust(
        &self,
        account_id: AccountId,
        owner: String,
        device_id: String,
        trust: IdentityTrust,
    ) -> Result<()> {
        self.on_account(&account_id, move |e| async move { e.set_identity_trust(owner, device_id, trust).await }).await
    }

    // MARK: Media

    /// A square avatar, `size_px` on a side (ask for 2x or 3x the point size).
    pub async fn load_avatar(&self, account_id: AccountId, url: String, size_px: u32) -> Result<Vec<u8>> {
        self.on_account(&account_id, move |e| async move { e.load_avatar(url, size_px).await }).await
    }

    /// A photo scaled to fit. Encrypted photos can't be scaled by the server, so they come whole.
    /// One sent in a chat by someone who isn't a contact fails with `FromStranger` until it's
    /// asked for again with `force` (the person tapped it).
    #[uniffi::method(default(force = false))]
    pub async fn load_thumbnail(
        &self,
        account_id: AccountId,
        source: String,
        width_px: u32,
        height_px: u32,
        force: bool,
    ) -> Result<Vec<u8>> {
        self.on_account(&account_id, move |e| async move { e.load_thumbnail(source, width_px, height_px, force).await })
            .await
    }

    /// The whole file behind a message, decrypted.
    pub async fn load_media(&self, account_id: AccountId, source: String) -> Result<Vec<u8>> {
        self.on_account(&account_id, |e| async move { e.load_media(source).await }).await
    }

    /// Saves the file behind a message under its own name in the account's files folder, for
    /// Quick Look, sharing and dragging out. Returns its path.
    pub async fn save_media(&self, account_id: AccountId, source: String, filename: String) -> Result<String> {
        self.on_account(&account_id, move |e| async move { e.save_media(source, filename).await }).await
    }

    /// The largest file the account's server takes, in bytes, when it says: a bigger one is
    /// refused, so the composer says so before it's sent.
    pub async fn upload_limit(&self, account_id: AccountId) -> Option<u64> {
        self.on_account(&account_id, |e| async move { Ok(e.upload_limit().await) }).await.ok().flatten()
    }

    /// What a link shows, read by the account's server so the site never sees this device.
    pub async fn link_preview(&self, account_id: AccountId, url: String) -> Result<Option<LinkPreview>> {
        self.on_account(&account_id, |e| async move { e.link_preview(url).await }).await
    }

    // MARK: Search

    /// Starts a message search: words, filters, or both, in the accounts or the conversation
    /// `scope` names. Ask for batches with `next_batch`. Filters without words only work in one
    /// conversation, where its history can be walked.
    pub async fn search_messages(
        &self,
        query: String,
        scope: SearchScope,
        filters: SearchFilters,
    ) -> Result<Arc<MessageSearch>> {
        let parts: Vec<(Arc<dyn NetworkAccount>, SearchArea)> = match scope {
            SearchScope::Conversation { conversation } => {
                vec![(self.engine(&conversation.account_id)?, SearchArea::Conversation { id: conversation.id })]
            }
            SearchScope::Accounts { accounts, kind } => self
                .signed_in_engines()
                .into_iter()
                .filter(|(id, engine)| {
                    (accounts.is_empty() || accounts.contains(id)) && engine.capabilities().message_search
                })
                .map(|(_, engine)| (engine, SearchArea::Everywhere { kind }))
                .collect(),
        };
        run(async move {
            let mut engines = Vec::with_capacity(parts.len());
            let mut failure = None;
            for (engine, area) in parts {
                match engine.search(query.clone(), area, filters.clone()).await {
                    Ok(search) => engines.push(search),
                    Err(error) => {
                        warn!("An account's search couldn't start: {error}");
                        failure.get_or_insert(error);
                    }
                }
            }
            match failure {
                Some(error) if engines.is_empty() => Err(error),
                _ => Ok(MessageSearch::new(engines)),
            }
        })
        .await
    }

    // MARK: Push

    /// Registers (or refreshes) this device's pushes with every signed-in account, and with
    /// accounts signed in later. Safe to call on every launch: servers replace a pusher with
    /// the same key and app ID. One account failing doesn't stop the others, and the device
    /// counts as registered while any account registered; a failure is returned only when
    /// every account failed.
    pub async fn register_push(self: Arc<Self>, registration: PushRegistration) -> Result<()> {
        *self.push.locked() = Some(registration.clone());
        let me = Arc::clone(&self);
        run(async move { me.register_all(registration).await }).await
    }

    /// Stops pushes to this device from every account (notifications turned off).
    pub async fn unregister_push(&self, push_key: String, app_id: String) -> Result<()> {
        *self.push.locked() = None;
        let engines = self.signed_in_engines();
        run(async move {
            let mut first = Ok(());
            // Every account, including one whose server had no push: it may have registered
            // since, and knows best whether it has anything to remove.
            for (_, engine) in engines {
                if let Err(error) = engine.unregister_push(push_key.clone(), app_id.clone()).await {
                    warn!("Couldn't stop an account's pushes: {error}");
                    if first.is_ok() {
                        first = Err(error);
                    }
                }
            }
            first
        })
        .await
    }

    // MARK: Storage

    /// How much space every account's caches take on this device.
    pub async fn storage_usage(&self) -> StorageUsage {
        let engines = self.signed_in_engines();
        run(async move {
            let sizes = futures_util::future::join_all(engines.iter().map(|(_, e)| e.storage_bytes())).await;
            StorageUsage { media_bytes: sizes.into_iter().sum() }
        })
        .await
    }

    /// Removes every account's downloaded photos and files. Messages, keys and settings stay.
    pub async fn clear_media_cache(&self) -> Result<()> {
        let engines = self.signed_in_engines();
        run(async move {
            let mut first = Ok(());
            for (_, engine) in engines {
                if let Err(error) = engine.clear_media_cache().await
                    && first.is_ok()
                {
                    first = Err(error);
                }
            }
            first
        })
        .await
    }
}

impl Messenger {
    /// Hands the registration to every signed-in account at once. `Ok` when at least one
    /// account registered, or there are none: one flaky server (an XMPP push component that's
    /// away) mustn't make the app think the device has no pushes. Every failure is logged; the
    /// first is returned only when every account failed.
    pub(crate) async fn register_all(&self, registration: PushRegistration) -> Result<()> {
        // Every account learns the token, even one whose server had no push so far: each
        // engine finds out itself whether its server can push now.
        let engines = self.signed_in_engines();
        // The badge counts one account's unread conversations: right only while it's the only
        // one that pushes.
        let sets_badge = engines.iter().filter(|(_, engine)| engine.capabilities().push).count() == 1;
        // Together, so a slow server (an XMPP one searching for its app server) holds up no
        // other account.
        let results = futures_util::future::join_all(engines.into_iter().map(|(account_id, engine)| {
            let target = PushTarget { registration: registration.clone(), account_id, sets_badge };
            async move { engine.register_push(target).await }
        }))
        .await;
        let mut registered = results.is_empty();
        let mut first = None;
        for result in results {
            match result {
                Ok(()) => registered = true,
                Err(error) => {
                    warn!("Couldn't register an account for push: {error}");
                    first.get_or_insert(error);
                }
            }
        }
        match first {
            Some(error) if !registered => Err(error),
            _ => Ok(()),
        }
    }
}
