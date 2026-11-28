//! The account's database: one SQLite file in the data folder, owned by one dedicated thread so
//! no query ever runs on an async worker. Secrets never go here (see `SecretStore`).

mod messages;
mod other;
pub(crate) mod schema;

use std::{path::Path, sync::mpsc, thread};

use rusqlite::Connection;
use tokio::sync::oneshot;

pub(crate) use messages::*;
pub(crate) use other::*;

use crate::error::{Result, XmppError};

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

/// A handle to the database thread. Cloning is cheap; the thread stops when the last handle goes.
#[derive(Clone, Debug)]
pub(crate) struct Store {
    jobs: mpsc::Sender<Job>,
}

impl Store {
    /// Opens (or creates) `path` and runs the migrations.
    pub async fn open(path: &Path) -> Result<Self> {
        let path = path.to_owned();
        let (ready_tx, ready_rx) = oneshot::channel();
        let (jobs, rx) = mpsc::channel::<Job>();
        thread::Builder::new()
            .name("xenia-xmpp-db".into())
            .spawn(move || {
                let mut conn = match Connection::open(&path).and_then(|mut c| schema::open(&mut c).map(|()| c)) {
                    Ok(conn) => {
                        let _ = ready_tx.send(Ok(()));
                        conn
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(XmppError::from(error)));
                        return;
                    }
                };
                while let Ok(job) = rx.recv() {
                    job(&mut conn);
                }
            })
            .map_err(|e| XmppError::Storage { message: e.to_string() })?;
        ready_rx.await.map_err(|_| XmppError::Storage { message: "database thread died".into() })??;
        Ok(Self { jobs })
    }

    /// An in-memory database, for tests.
    #[cfg(test)]
    pub async fn in_memory() -> Self {
        Self::open(Path::new(":memory:")).await.expect("in-memory database opens")
    }

    /// Runs `f` on the database thread and waits for its result without blocking the runtime.
    pub async fn call<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        self.call_mut(move |conn| f(conn)).await
    }

    async fn call_mut<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        self.jobs
            .send(Box::new(move |conn| {
                let _ = tx.send(f(conn));
            }))
            .map_err(|_| XmppError::Storage { message: "database closed".into() })?;
        rx.await.map_err(|_| XmppError::Storage { message: "database job dropped".into() })?.map_err(XmppError::from)
    }

    /// Runs `f` inside one transaction.
    pub async fn transaction<T, F>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&rusqlite::Transaction<'_>) -> rusqlite::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        self.call_mut(move |conn| {
            let tx = conn.transaction()?;
            let value = f(&tx)?;
            tx.commit()?;
            Ok(value)
        })
        .await
    }
}
