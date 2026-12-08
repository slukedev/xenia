//! The Matrix engine (`MatrixAccount` and the modules around it) as a `NetworkAccount`.

use std::sync::Arc;

use async_trait::async_trait;

use crate::{
    client::MatrixAccount,
    error::{Result, XeniaError},
    ids::Network,
    media::LinkPreview,
    mentions::MentionHit,
    messenger::AccountCredentials,
    models::{ConversationSummary, EncryptionProtocol, Member, NotificationMode, Person, RoomPowers},
    network::{AccountCapabilities, NetworkAccount, PushTarget, SearchArea, SearchEngine, TimelineEngine},
    search::SearchFilters,
    text::ComposedMessage,
    timeline::{TimelineFocus, TimelineListener},
};

/// Everything Matrix does here.
pub(crate) const CAPABILITIES: AccountCapabilities = AccountCapabilities {
    direct_chats: true,
    groups: true,
    join_by_address: true,
    invites: true,
    group_settings: true,
    pins: true,
    archive: true,
    marked_unread: true,
    notification_modes: true,
    drafts: true,
    replies: true,
    edits: true,
    deletes: true,
    reactions: true,
    attachments: true,
    forwarding: true,
    message_pins: true,
    reports: true,
    permalinks: true,
    read_receipts: true,
    read_receipt_details: true,
    typing: true,
    link_previews: true,
    mentions_list: true,
    message_search: true,
    filtered_search: true,
    people_search: true,
    blocking: true,
    display_name: true,
    profile_photo: true,
    encryption: Some(EncryptionProtocol::Megolm),
    // Matrix encryption, once on, stays on; devices are trusted by verifying, not one by one.
    encryption_toggle: false,
    device_trust: false,
    verification: true,
    key_backup: true,
    sessions: true,
    public_directory: true,
    threads: true,
    polls: true,
    notification_keywords: true,
    matrix_links: true,
    push: true,
    group_service_available: true,
};

pub(crate) struct MatrixNetwork {
    account: Arc<MatrixAccount>,
}

impl MatrixNetwork {
    pub(crate) fn new(account: Arc<MatrixAccount>) -> Self {
        Self { account }
    }
}

#[async_trait]
impl NetworkAccount for MatrixNetwork {
    fn network(&self) -> Network {
        Network::Matrix
    }

    fn capabilities(&self) -> AccountCapabilities {
        CAPABILITIES
    }

    async fn sign_in(&self, credentials: AccountCredentials) -> Result<()> {
        match credentials {
            AccountCredentials::Matrix { server, username, password } => {
                Arc::clone(&self.account).sign_in(server, username, password).await.map(|_| ())
            }
            _ => Err(XeniaError::Unsupported),
        }
    }

    async fn restore(&self) {
        Arc::clone(&self.account).restore().await;
    }

    async fn sign_out(&self) {
        Arc::clone(&self.account).sign_out().await;
    }

    async fn pause(&self) {
        self.account.pause().await;
    }

    async fn resume(&self) {
        self.account.resume().await;
    }

    async fn send_handed_off(&self) {
        self.account.send_handed_off().await;
    }

    fn conversations(&self) -> Arc<Vec<ConversationSummary>> {
        self.account.room_snapshot()
    }

    async fn storage_bytes(&self) -> u64 {
        self.account.storage_usage().await.media_bytes
    }

    async fn upload_limit(&self) -> Option<u64> {
        self.account.upload_limit().await
    }

    async fn clear_media_cache(&self) -> Result<()> {
        self.account.clear_media_cache().await
    }

    async fn mark_read(&self, id: String) -> Result<()> {
        self.account.mark_read(id).await
    }

    async fn set_marked_unread(&self, id: String, unread: bool) -> Result<()> {
        self.account.set_marked_unread(id, unread).await
    }

    async fn set_pinned(&self, id: String, pinned: bool) -> Result<()> {
        self.account.set_favourite(id, pinned).await
    }

    async fn set_pin_order(&self, id: String, order: f64) -> Result<()> {
        self.account.set_favourite_order(id, order).await
    }

    async fn set_archived(&self, id: String, archived: bool) -> Result<()> {
        self.account.set_archived(id, archived).await
    }

    async fn set_notification_mode(&self, id: String, mode: NotificationMode) -> Result<()> {
        self.account.set_notification_mode(id, mode).await
    }

    async fn leave(&self, id: String) -> Result<()> {
        self.account.leave(id).await
    }

    async fn accept_invite(&self, id: String) -> Result<()> {
        self.account.accept_invite(id).await
    }

    async fn decline_invite(&self, id: String) -> Result<()> {
        self.account.decline_invite(id).await
    }

    async fn join(&self, address: String) -> Result<String> {
        self.account.join(address).await
    }

    async fn start_direct_chat(&self, user_id: String) -> Result<String> {
        self.account.start_direct_chat(user_id).await
    }

    async fn create_group(&self, name: String, user_ids: Vec<String>) -> Result<String> {
        self.account.create_group(name, user_ids).await
    }

    async fn invite(&self, id: String, user_ids: Vec<String>) -> Result<()> {
        self.account.invite(id, user_ids).await
    }

    async fn set_name(&self, id: String, name: String) -> Result<()> {
        self.account.set_room_name(id, name).await
    }

    async fn set_topic(&self, id: String, topic: String) -> Result<()> {
        self.account.set_room_topic(id, topic).await
    }

    async fn members(&self, id: String) -> Result<Vec<Member>> {
        self.account.members(id).await
    }

    async fn known_members(&self, id: String) -> Option<Vec<Member>> {
        self.account.known_members(id).await
    }

    async fn my_powers(&self, id: String) -> Option<RoomPowers> {
        self.account.my_powers(id).await.ok()
    }

    async fn load_draft(&self, id: String, thread_root: Option<String>) -> Option<String> {
        self.account.load_draft(id, thread_root).await
    }

    async fn save_draft(&self, id: String, thread_root: Option<String>, text: String) {
        self.account.save_draft(id, thread_root, text).await;
    }

    async fn send_message(&self, id: String, message: ComposedMessage) -> Result<()> {
        self.account.send_message(id, message).await
    }

    async fn timeline(
        &self,
        id: String,
        focus: TimelineFocus,
        listener: Arc<dyn TimelineListener>,
    ) -> Result<Arc<dyn TimelineEngine>> {
        let timeline: Arc<dyn TimelineEngine> = self.account.timeline(id, focus, listener).await?;
        Ok(timeline)
    }

    async fn search(&self, query: String, area: SearchArea, filters: SearchFilters) -> Result<Arc<dyn SearchEngine>> {
        let search: Arc<dyn SearchEngine> = self.account.search_messages(query, area, filters).await?;
        Ok(search)
    }

    async fn mentions(&self, id: String, limit: u32) -> Result<Vec<MentionHit>> {
        self.account.mentions(id, limit).await
    }

    async fn search_people(&self, query: String) -> Result<Vec<Person>> {
        self.account.search_people(query).await
    }

    async fn profile(&self, user_id: String) -> Result<Person> {
        self.account.profile(user_id).await
    }

    async fn set_display_name(&self, name: String) -> Result<()> {
        self.account.set_display_name(name).await
    }

    async fn set_avatar(&self, data: Vec<u8>, mimetype: String) -> Result<()> {
        self.account.set_avatar(data, mimetype).await
    }

    async fn remove_avatar(&self) -> Result<()> {
        self.account.remove_avatar().await
    }

    async fn blocked_people(&self) -> Result<Vec<Person>> {
        self.account.blocked_people().await
    }

    async fn blocked_user_ids(&self) -> Vec<String> {
        self.account.blocked_user_ids().await
    }

    async fn block(&self, user_id: String) -> Result<()> {
        self.account.block(user_id).await
    }

    async fn unblock(&self, user_id: String) -> Result<()> {
        self.account.unblock(user_id).await
    }

    async fn load_avatar(&self, url: String, size_px: u32) -> Result<Vec<u8>> {
        self.account.load_avatar(url, size_px).await
    }

    async fn load_thumbnail(&self, source: String, width_px: u32, height_px: u32, _force: bool) -> Result<Vec<u8>> {
        self.account.load_thumbnail(source, width_px, height_px).await
    }

    async fn load_media(&self, source: String) -> Result<Vec<u8>> {
        self.account.load_media(source).await
    }

    async fn save_media(&self, source: String, filename: String) -> Result<String> {
        self.account.save_media(source, filename).await
    }

    async fn link_preview(&self, url: String) -> Result<Option<LinkPreview>> {
        self.account.link_preview(url).await
    }

    async fn register_push(&self, target: PushTarget) -> Result<()> {
        self.account.register_pusher(target).await
    }

    async fn unregister_push(&self, push_key: String, app_id: String) -> Result<()> {
        self.account.unregister_pusher(push_key, app_id).await
    }

    fn matrix(&self) -> Option<Arc<MatrixAccount>> {
        Some(Arc::clone(&self.account))
    }
}
