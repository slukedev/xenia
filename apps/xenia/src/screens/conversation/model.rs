//! An open conversation's timeline: the core's controller on the engine thread, its updates
//! prepared off the UI thread, and the newest preparation applied to signals here. Every action
//! goes through a [`Backend`], so tests and previews can stand in for the core.

use std::rc::Rc;
use std::sync::Arc;

use nsh_core::prelude::*;
use tokio::sync::{mpsc, oneshot, watch};
use xenia_core::{
    AccountId, Attachment, ComposedMessage, ConversationRef, EditableText, LinkPreview, ReadReceipts, Reader,
    TimelineController, TimelineFocus, TimelineListener, TimelineUpdate,
};

use super::prep::{self, Prepared, Previous};
use crate::engine::{ActionError, AppStore, Reply, Shared, StartError};
use crate::theme::DateStyle;

/// What the timeline's listener hands the screen.
pub enum Feed {
    Update(TimelineUpdate),
    Typing(Vec<Reader>),
}

/// The actions an open conversation takes. Replies come back on the UI thread.
pub trait Backend {
    fn load_older(&self);
    fn send(&self, message: ComposedMessage, reply_to: Option<String>) -> Reply<()>;
    fn send_attachment(&self, attachment: Attachment, reply_to: Option<String>) -> Reply<()>;
    fn edit(&self, row_id: String, message: ComposedMessage) -> Reply<()>;
    fn delete(&self, row_id: String) -> Reply<()>;
    fn toggle_reaction(&self, row_id: String, key: String) -> Reply<()>;
    fn retry(&self, row_id: String) -> Reply<()>;
    fn set_pinned(&self, row_id: String, pinned: bool) -> Reply<()>;
    fn editable_text(&self, row_id: String) -> Reply<Option<EditableText>>;
    fn expand_notes(&self, group_id: String);
    fn set_typing(&self, typing: bool);
    fn mark_read(&self);
    fn forward(&self, row_id: String, to: ConversationRef) -> Reply<()>;
    fn permalink(&self, row_id: String) -> Reply<String>;
    fn read_receipts(&self, row_id: String) -> Reply<ReadReceipts>;
    /// The whole selection, replacing an earlier vote; empty withdraws it.
    fn vote(&self, row_id: String, answer_ids: Vec<String>) -> Reply<()>;
    fn end_poll(&self, row_id: String) -> Reply<()>;
    fn create_poll(&self, question: String, answers: Vec<String>, max_selections: u32, disclosed: bool) -> Reply<()>;
    fn report(&self, row_id: String, reason: Option<String>) -> Reply<()>;
    /// A link's card, read by the account's server; `None` when the page has nothing to show.
    fn link_preview(&self, url: String) -> Reply<Option<LinkPreview>>;
    /// Blocks `user_id` on this conversation's account.
    fn block(&self, user_id: String) -> Reply<()>;
}

/// A reply that is already there.
pub fn ready<T>(answer: Result<T, ActionError>) -> Reply<T> {
    let (tx, rx) = oneshot::channel();
    let _ = tx.send(answer);
    Reply(rx)
}

/// The core's timeline listener: hands everything to the screen's channel.
struct Listener(mpsc::UnboundedSender<Feed>);

impl TimelineListener for Listener {
    fn on_update(&self, update: TimelineUpdate) {
        let _ = self.0.send(Feed::Update(update));
    }

    fn on_typing(&self, people: Vec<Reader>) {
        let _ = self.0.send(Feed::Typing(people));
    }
}

/// The real backend: the core's controller, once it opened, on the engine's thread. Actions
/// taken before it opened wait for it.
pub struct CoreBackend {
    store: AppStore,
    account: AccountId,
    controller: watch::Receiver<Option<Arc<TimelineController>>>,
}

impl CoreBackend {
    /// Opens `conversation`'s live timeline; updates go to `feed`. `on_failed` runs on the UI
    /// thread if it couldn't open.
    pub fn open(
        store: AppStore,
        conversation: ConversationRef,
        feed: mpsc::UnboundedSender<Feed>,
        on_failed: impl FnOnce(ActionError) + 'static,
    ) -> Rc<Self> {
        Self::open_focus(store, conversation, TimelineFocus::Live, feed, on_failed)
    }

    /// [`Self::open`] at `focus`: a thread, or around one event.
    pub fn open_focus(
        store: AppStore,
        conversation: ConversationRef,
        focus: TimelineFocus,
        feed: mpsc::UnboundedSender<Feed>,
        on_failed: impl FnOnce(ActionError) + 'static,
    ) -> Rc<Self> {
        let (tx, rx) = watch::channel(None);
        let account = conversation.account_id.clone();
        let reply = store.call_for(account.clone(), move |m| async move {
            let controller = m.timeline(conversation, focus, Arc::new(Listener(feed))).await?;
            let _ = tx.send(Some(Arc::clone(&controller)));
            Ok(())
        });
        spawn(async move {
            if let Err(error) = reply.await {
                on_failed(error);
            }
        });
        Rc::new(Self { store, account, controller: rx })
    }

    /// Runs `work` with the controller on the engine thread, once it is there.
    fn with<T, F, Fut>(&self, work: F) -> Reply<T>
    where
        T: Send + 'static,
        F: FnOnce(Arc<TimelineController>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, xenia_core::XeniaError>> + Send + 'static,
    {
        let mut controller = self.controller.clone();
        let (tx, rx) = oneshot::channel();
        let reply = self.store.request(move |_| async move {
            let found = controller.wait_for(Option::is_some).await.ok().and_then(|c| c.clone());
            match found {
                Some(c) => work(c).await.map_err(ActionError::from),
                None => Err(ActionError::Unavailable(StartError::Stopped)),
            }
        });
        // Only hands the answer on, so it ends by itself; tied to no owner, an action taken
        // from a menu or sheet that closes at once still hears back.
        drop(crate::engine::spawn_in(Owner::detached(), async move {
            let answer = reply.await.and_then(|r| r);
            let _ = tx.send(answer);
        }));
        Reply(rx)
    }

    fn post<F, Fut>(&self, work: F)
    where
        F: FnOnce(Arc<TimelineController>) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        drop(self.with(move |c| async move {
            work(c).await;
            Ok(())
        }));
    }
}

impl Backend for CoreBackend {
    fn load_older(&self) {
        self.post(|c| async move { c.load_older().await });
    }

    fn send(&self, message: ComposedMessage, reply_to: Option<String>) -> Reply<()> {
        self.with(move |c| async move { c.send(message, reply_to).await })
    }

    fn send_attachment(&self, attachment: Attachment, reply_to: Option<String>) -> Reply<()> {
        self.with(move |c| async move { c.send_attachment(attachment, reply_to).await })
    }

    fn edit(&self, row_id: String, message: ComposedMessage) -> Reply<()> {
        self.with(move |c| async move { c.edit(row_id, message).await })
    }

    fn delete(&self, row_id: String) -> Reply<()> {
        self.with(move |c| async move { c.delete(row_id).await })
    }

    fn toggle_reaction(&self, row_id: String, key: String) -> Reply<()> {
        self.with(move |c| async move { c.toggle_reaction(row_id, key).await })
    }

    fn retry(&self, row_id: String) -> Reply<()> {
        self.with(move |c| async move { c.retry(row_id).await })
    }

    fn set_pinned(&self, row_id: String, pinned: bool) -> Reply<()> {
        self.with(move |c| async move { c.set_pinned(row_id, pinned).await })
    }

    fn editable_text(&self, row_id: String) -> Reply<Option<EditableText>> {
        self.with(move |c| async move { Ok(c.editable_text(row_id)) })
    }

    fn expand_notes(&self, group_id: String) {
        self.post(move |c| async move { c.expand_notes(group_id) });
    }

    fn set_typing(&self, typing: bool) {
        self.post(move |c| async move { c.set_typing(typing).await });
    }

    fn mark_read(&self) {
        self.post(|c| async move { c.mark_read().await });
    }

    fn forward(&self, row_id: String, to: ConversationRef) -> Reply<()> {
        self.with(move |c| async move { c.forward(row_id, to).await })
    }

    fn permalink(&self, row_id: String) -> Reply<String> {
        self.with(move |c| async move { c.permalink(row_id).await })
    }

    fn read_receipts(&self, row_id: String) -> Reply<ReadReceipts> {
        self.with(move |c| async move { c.read_receipts(row_id).await })
    }

    fn vote(&self, row_id: String, answer_ids: Vec<String>) -> Reply<()> {
        self.with(move |c| async move { c.vote(row_id, answer_ids).await })
    }

    fn end_poll(&self, row_id: String) -> Reply<()> {
        self.with(move |c| async move { c.end_poll(row_id).await })
    }

    fn create_poll(&self, question: String, answers: Vec<String>, max_selections: u32, disclosed: bool) -> Reply<()> {
        self.with(move |c| async move { c.create_poll(question, answers, max_selections, disclosed).await })
    }

    fn report(&self, row_id: String, reason: Option<String>) -> Reply<()> {
        self.with(move |c| async move { c.report(row_id, reason).await })
    }

    fn link_preview(&self, url: String) -> Reply<Option<LinkPreview>> {
        let account = self.account.clone();
        self.store.call_for(account.clone(), move |m| async move { m.link_preview(account, url).await })
    }

    fn block(&self, user_id: String) -> Reply<()> {
        let account = self.account.clone();
        self.store.call_for(account.clone(), move |m| async move { m.block(account, user_id).await })
    }
}

/// The open conversation's state on the UI thread.
#[derive(Clone, Copy)]
pub struct Timeline {
    pub prepared: Signal<Shared<Prepared>>,
    pub typing: Signal<Vec<Reader>>,
    /// How many preparations were applied: tests and the jump button's count read it.
    pub applied: Signal<u64>,
    pub failed: Signal<Option<ActionError>>,
}

impl Timeline {
    pub fn new() -> Self {
        Self {
            prepared: signal(Shared::new(Prepared::empty())),
            typing: signal(Vec::new()),
            applied: signal(0),
            failed: signal(None),
        }
    }

    /// Follows `feed` until the owner goes: each update is prepared on a worker thread, and only
    /// the newest one waiting is (updates that came in meanwhile are skipped, never applied
    /// late or out of order). At midnight the last one is prepared again, so "Today" becomes
    /// "Yesterday" with nothing new arriving.
    pub fn follow(self, mut feed: mpsc::UnboundedReceiver<Feed>) {
        let style = DateStyle::current();
        spawn(async move {
            let mut previous = Some(Previous::default());
            let mut last: Option<TimelineUpdate> = None;
            loop {
                let mut latest = None;
                match next(&mut feed).await {
                    Next::Closed => break,
                    Next::Midnight => latest = last.take(),
                    Next::Feed(first) => {
                        let mut handle = |item: Feed| match item {
                            Feed::Update(update) => latest = Some(update),
                            Feed::Typing(people) => self.typing.set(people),
                        };
                        handle(first);
                        while let Ok(more) = feed.try_recv() {
                            handle(more);
                        }
                    }
                }
                let Some(update) = latest else { continue };
                let Some(mut prev) = previous.take() else { break };
                let today = prep::today();
                let done = background(async move {
                    let kept = update.clone();
                    let prepared = prep::prepare(update, &mut prev, style, today);
                    (prepared, prev, kept)
                })
                .await;
                let Ok((prepared, prev, kept)) = done else {
                    // Preparing failed (a panic on the worker): say so rather than stop silently.
                    log::error!("the timeline couldn't be prepared");
                    self.failed.set(Some(ActionError::Core(xenia_core::XeniaError::Unsupported)));
                    break;
                };
                previous = Some(prev);
                last = Some(kept);
                // Anything newer that came in while this one was prepared wins next round.
                self.prepared.set(Shared::new(prepared));
                self.applied.update(|n| *n += 1);
            }
        });
    }
}

enum Next {
    Feed(Feed),
    Midnight,
    Closed,
}

/// The feed's next item, or the start of a new day, whichever comes first.
async fn next(feed: &mut mpsc::UnboundedReceiver<Feed>) -> Next {
    let mut midnight = std::pin::pin!(timer(until_midnight()));
    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(item) = feed.poll_recv(cx) {
            return std::task::Poll::Ready(item.map_or(Next::Closed, Next::Feed));
        }
        midnight.as_mut().poll(cx).map(|()| Next::Midnight)
    })
    .await
}

/// How long until the device's next midnight, a second past it.
fn until_midnight() -> std::time::Duration {
    let now = chrono::Local::now();
    let next = now
        .date_naive()
        .succ_opt()
        .and_then(|d| d.and_hms_opt(0, 0, 1))
        .and_then(|t| t.and_local_timezone(chrono::Local).earliest());
    next.and_then(|n| (n - now).to_std().ok()).unwrap_or(std::time::Duration::from_secs(3600))
}

impl Default for Timeline {
    fn default() -> Self {
        Self::new()
    }
}
