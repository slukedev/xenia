//! Answers from the engine, awaited on the UI thread, and the rule that a stale one is dropped.

use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};

use nsh_core::prelude::*;
use tokio::sync::oneshot;

use super::errors::{ActionError, StartError};

/// The engine's answer to one request. Await it in a `spawn` on the UI thread; it never blocks.
pub struct Reply<T>(pub(crate) oneshot::Receiver<Result<T, ActionError>>);

impl<T> Future for Reply<T> {
    type Output = Result<T, ActionError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0)
            .poll(cx)
            .map(|answer| answer.unwrap_or(Err(ActionError::Unavailable(StartError::Stopped))))
    }
}

/// Which request is the newest of a kind (a search as you type, the profile of the person on
/// screen): answers to older ones are dropped, never shown over a newer one.
///
/// ```ignore
/// let latest = Latest::new();
/// let results = signal(Vec::new());
/// // On each keystroke:
/// let reply = store.call(move |m| async move { m.search_people(account, query).await });
/// latest.apply(reply, move |answer| match answer {
///     Ok(people) => results.set(people),
///     Err(error) => store.present(error),
/// });
/// ```
#[derive(Clone, Copy)]
pub struct Latest {
    generation: Stored<u64>,
    running: Stored<Option<Spawned<()>>>,
    owner: Owner,
}

/// One request's place in a [`Latest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket(u64);

impl Latest {
    /// Owned by the current owner: its waits stop when that owner goes, not when the effect
    /// run, menu or sheet that asked goes.
    pub fn new() -> Self {
        Self { generation: stored(0), running: stored(None), owner: Owner::current() }
    }

    /// A new request starts: every earlier ticket is stale from now on.
    pub fn begin(&self) -> Ticket {
        Ticket(self.generation.with(|g| {
            *g += 1;
            *g
        }))
    }

    /// Whether `ticket` is still the newest.
    pub fn is_current(&self, ticket: Ticket) -> bool {
        self.generation.try_with(|g| *g == ticket.0).unwrap_or(false)
    }

    /// Drops whatever is in flight: its answer won't be applied.
    pub fn cancel(&self) {
        self.begin();
        if let Some(task) = self.running.replace(None) {
            task.cancel();
        }
    }

    /// Waits for `reply` and hands it to `apply`, unless a newer request began meanwhile.
    pub fn apply<T: 'static>(&self, reply: Reply<T>, apply: impl FnOnce(Result<T, ActionError>) + 'static) {
        self.cancel();
        let ticket = self.begin();
        let this = *self;
        let task = spawn_in(self.owner, async move {
            let answer = reply.await;
            if this.is_current(ticket) {
                apply(answer);
            }
        });
        self.running.replace(Some(task));
    }
}

/// Spawns `work` under `owner` rather than whatever runs now. A screen captures its owner while
/// building and starts work from presses, menus, sheets and effect runs through it, so closing a
/// sheet or rerunning an effect doesn't cancel work whose state outlives them.
pub fn spawn_in<T: 'static>(owner: Owner, work: impl Future<Output = T> + 'static) -> Spawned<T> {
    owner.run(|| spawn(work))
}

impl Default for Latest {
    fn default() -> Self {
        Self::new()
    }
}
