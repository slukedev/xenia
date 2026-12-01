//! The open conversation the app holds, whatever its network: every call goes to the account's
//! own engine, on the core's runtime.

use std::sync::Arc;

use super::{Attachment, ReadReceipts};
use crate::{
    error::{Result, XeniaError},
    ids::ConversationRef,
    network::TimelineEngine,
    runtime::run,
    text::{ComposedMessage, EditableText},
};

/// One open conversation, a thread of one, or a moment in its past, from
/// `Messenger::timeline`. Rows arrive on the `TimelineListener` it was opened with until it's
/// dropped. Calls that name a message take its row's ID.
///
/// What a network can't do (polls and reports are Matrix's, for one) fails with
/// `XeniaError::Unsupported`; the account's `AccountCapabilities` say beforehand.
#[derive(uniffi::Object)]
pub struct TimelineController {
    conversation: ConversationRef,
    engine: Arc<dyn TimelineEngine>,
}

impl TimelineController {
    pub(crate) fn new(conversation: ConversationRef, engine: Arc<dyn TimelineEngine>) -> Arc<Self> {
        Arc::new(Self { conversation, engine })
    }

    fn engine(&self) -> Arc<dyn TimelineEngine> {
        Arc::clone(&self.engine)
    }
}

#[uniffi::export]
impl TimelineController {
    /// The conversation this is.
    pub fn conversation(&self) -> ConversationRef {
        self.conversation.clone()
    }

    /// Loads older messages.
    pub async fn load_older(&self) {
        let engine = self.engine();
        run(async move { engine.load_older().await }).await
    }

    /// Loads newer messages (after jumping to a message in the past).
    pub async fn load_newer(&self) {
        let engine = self.engine();
        run(async move { engine.load_newer().await }).await
    }

    /// Sends a message, as a reply when `reply_to` names a row.
    pub async fn send(&self, message: ComposedMessage, reply_to: Option<String>) -> Result<()> {
        let engine = self.engine();
        run(async move { engine.send(message, reply_to).await }).await
    }

    /// Replaces the text of one of my messages.
    pub async fn edit(&self, row_id: String, message: ComposedMessage) -> Result<()> {
        let engine = self.engine();
        run(async move { engine.edit(row_id, message).await }).await
    }

    /// Deletes a message (or cancels one that hasn't sent).
    pub async fn delete(&self, row_id: String) -> Result<()> {
        let engine = self.engine();
        run(async move { engine.delete(row_id).await }).await
    }

    pub async fn toggle_reaction(&self, row_id: String, key: String) -> Result<()> {
        let engine = self.engine();
        run(async move { engine.toggle_reaction(row_id, key).await }).await
    }

    /// Tries a failed message again.
    pub async fn retry(&self, row_id: String) -> Result<()> {
        let engine = self.engine();
        run(async move { engine.retry(row_id).await }).await
    }

    /// Pins a message to the top of the conversation, for everyone in it.
    pub async fn set_pinned(&self, row_id: String, pinned: bool) -> Result<()> {
        let engine = self.engine();
        run(async move { engine.set_pinned(row_id, pinned).await }).await
    }

    /// "Typing" goes on keystrokes (resends are throttled); "stopped" goes once.
    pub async fn set_typing(&self, typing: bool) {
        let engine = self.engine();
        run(async move { engine.set_typing(typing).await }).await
    }

    /// Marks everything shown as read (publicly or privately, per the setting). Cheap to call
    /// often: nothing is sent unless a newer message arrived since the last call.
    pub async fn mark_read(&self) {
        let engine = self.engine();
        run(async move { engine.mark_read().await }).await
    }

    /// Sends a photo, video, audio clip or file.
    pub async fn send_attachment(&self, attachment: Attachment, reply_to: Option<String>) -> Result<()> {
        let engine = self.engine();
        run(async move { engine.send_attachment(attachment, reply_to).await }).await
    }

    /// Sends a copy of a message to another conversation of the same account: its text or file
    /// as it is, without its reply, thread or mentions, so nobody is notified twice.
    pub async fn forward(&self, row_id: String, to: ConversationRef) -> Result<()> {
        if to.account_id != self.conversation.account_id {
            return Err(XeniaError::Unsupported);
        }
        let engine = self.engine();
        run(async move { engine.forward(row_id, to.id).await }).await
    }

    /// Reports a message to the server's administrators.
    pub async fn report(&self, row_id: String, reason: Option<String>) -> Result<()> {
        let engine = self.engine();
        run(async move { engine.report(row_id, reason).await }).await
    }

    /// Who has read a message, with when, and who in the conversation hasn't yet.
    pub async fn read_receipts(&self, row_id: String) -> Result<ReadReceipts> {
        let engine = self.engine();
        run(async move { engine.read_receipts(row_id).await }).await
    }

    /// A link to a message, for sharing it with people in the conversation.
    pub async fn permalink(&self, row_id: String) -> Result<String> {
        let engine = self.engine();
        run(async move { engine.permalink(row_id).await }).await
    }

    /// Votes in a poll: the whole selection, replacing any earlier vote (empty withdraws it).
    pub async fn vote(&self, row_id: String, answer_ids: Vec<String>) -> Result<()> {
        let engine = self.engine();
        run(async move { engine.vote(row_id, answer_ids).await }).await
    }

    /// Ends one of my polls, showing everyone the results.
    pub async fn end_poll(&self, row_id: String) -> Result<()> {
        let engine = self.engine();
        run(async move { engine.end_poll(row_id).await }).await
    }

    /// Starts a poll. `max_selections` above one lets people choose several answers.
    pub async fn create_poll(
        &self,
        question: String,
        answers: Vec<String>,
        max_selections: u32,
        is_disclosed: bool,
    ) -> Result<()> {
        let engine = self.engine();
        run(async move { engine.create_poll(question, answers, max_selections, is_disclosed).await }).await
    }

    /// One of my text messages as the composer should show it for editing, with its formatting
    /// and mentions; `None` for anything that isn't a text message.
    pub fn editable_text(&self, row_id: String) -> Option<EditableText> {
        self.engine.editable_text(row_id)
    }

    /// Unfolds a group of notes.
    pub fn expand_notes(&self, group_id: String) {
        self.engine.expand_notes(group_id);
    }
}
