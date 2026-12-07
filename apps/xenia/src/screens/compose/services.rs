//! What New Message asks of the core, behind a trait so tests answer with fakes (slow ones, to
//! prove a stale answer is dropped). The app's answers come from the store, on the engine thread.

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use xenia_core::{AccountId, ConversationRef, Person, compose_message};

use crate::engine::{ActionError, AppStore};

/// An answer awaited on the UI thread.
pub type Pending<T> = Pin<Box<dyn Future<Output = Result<T, ActionError>>>>;

pub trait ComposeServices {
    /// People in `account`'s server directory matching `term`.
    fn search_people(&self, account: AccountId, term: String) -> Pending<Vec<Person>>;
    /// The conversation with exactly these people, if there is one (from what's on the device).
    fn find_conversation(&self, account: AccountId, people: Vec<String>) -> Pending<Option<ConversationRef>>;
    /// The name and picture of someone typed in by address.
    fn profile(&self, account: AccountId, address: String) -> Pending<Person>;
    /// One person's chat, or a group when `name` is given or there are several people, and then
    /// `message` in it. The conversation, and whether the message went.
    fn start(
        &self,
        account: AccountId,
        people: Vec<String>,
        name: Option<String>,
        message: Option<String>,
    ) -> Pending<(ConversationRef, bool)>;
    /// `message` in a conversation there is.
    fn send(&self, conversation: ConversationRef, message: String) -> Pending<()>;
}

/// The app's: everything through the store.
pub struct StoreServices(pub AppStore);

impl ComposeServices for StoreServices {
    fn search_people(&self, account: AccountId, term: String) -> Pending<Vec<Person>> {
        let id = account.clone();
        Box::pin(self.0.call_for(account, move |m| async move { m.search_people(id, term).await }))
    }

    fn find_conversation(&self, account: AccountId, people: Vec<String>) -> Pending<Option<ConversationRef>> {
        Box::pin(self.0.request(move |m| async move { m.find_conversation(account, people).await }))
    }

    fn profile(&self, account: AccountId, address: String) -> Pending<Person> {
        let id = account.clone();
        Box::pin(self.0.call_for(account, move |m| async move { m.profile(id, address).await }))
    }

    fn start(
        &self,
        account: AccountId,
        people: Vec<String>,
        name: Option<String>,
        message: Option<String>,
    ) -> Pending<(ConversationRef, bool)> {
        let id = account.clone();
        Box::pin(self.0.call_for(account, move |m| async move {
            let first = message.map(|text| compose_message(text, Vec::new()));
            m.start_conversation(id, people, name, first).await.map(|s| (s.conversation, s.sent))
        }))
    }

    fn send(&self, conversation: ConversationRef, message: String) -> Pending<()> {
        let account = conversation.account_id.clone();
        Box::pin(self.0.call_for(account, move |m| async move {
            m.send_message(conversation, compose_message(message, Vec::new())).await
        }))
    }
}

/// Shared by the screen's tasks.
pub type Services = Rc<dyn ComposeServices>;
