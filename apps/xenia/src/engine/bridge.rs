//! The one `Messenger` and the thread that drives it. Nothing here runs on the UI thread: the
//! UI hands jobs over a channel and returns at once; the core's reports come back as [`Event`]s
//! in the order they were made.

use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use tokio::sync::{mpsc, watch};
use xenia_core::{
    AccountId, AccountInfo, AccountState, EncryptionStatus, IncomingMessage, ListChange, ListQuery, Messenger,
    MessengerListener, OrganizeSettings, SecretStore, VerificationPeer,
};

use super::{
    errors::{ActionError, EngineStatus, StartError},
    lists::{Directory, DirectoryChanges, ListMirror, Lists},
};
use crate::platform::{self, AppSecretStore, PathsError, StoragePaths};

/// How long an action on an account waits for it to finish restoring before giving up.
const RESTORE_WAIT: Duration = Duration::from_secs(120);

pub(crate) type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Work for the Messenger, run on the bridge's thread; given the Messenger, or why there is none.
pub(crate) type Job = Box<dyn FnOnce(Result<Arc<Messenger>, ActionError>) -> BoxFuture + Send>;

/// Where secrets are kept.
#[derive(Clone)]
pub enum SecretsSource {
    /// The platform's store (Keychain, Credential Manager, Secret Service, Android Keystore).
    System,
    /// A store the caller made: tests and previews.
    Given(Arc<dyn AppSecretStore>),
}

/// How the engine starts.
#[derive(Clone)]
pub struct EngineOptions {
    pub paths: Result<StoragePaths, PathsError>,
    pub secrets: SecretsSource,
}

/// What the core reported, in order, for the UI thread to apply.
#[derive(Debug, Clone)]
pub(crate) enum Event {
    Status(EngineStatus),
    Accounts(Arc<Vec<AccountInfo>>),
    Organize(OrganizeSettings),
    Lists { lists: Arc<Lists>, directory: Arc<Directory>, changes: DirectoryChanges },
    Incoming(IncomingMessage),
    Encryption(AccountId, EncryptionStatus),
    Verification(AccountId, VerificationPeer),
}

enum Command {
    Run { account: Option<AccountId>, job: Job },
}

/// The engine: one Messenger on a thread of its own, for the app's life.
pub struct Bridge {
    commands: mpsc::UnboundedSender<Command>,
    query: watch::Sender<Option<ListQuery>>,
    hub: Arc<Hub>,
    /// What it started with, for the core's share and push sessions beside the Messenger.
    options: EngineOptions,
}

impl Bridge {
    /// The process's engine, started on first use. One Messenger per process: a window opened
    /// again shares it.
    pub fn shared(options: impl FnOnce() -> EngineOptions) -> Arc<Bridge> {
        static SHARED: OnceLock<Arc<Bridge>> = OnceLock::new();
        Arc::clone(SHARED.get_or_init(|| Bridge::start(options())))
    }

    /// A new engine with its own Messenger: tests, each with their own folders and secrets.
    pub fn start(options: EngineOptions) -> Arc<Bridge> {
        let (commands, receiver) = mpsc::unbounded_channel();
        let (query, query_changes) = watch::channel(None);
        let hub = Arc::new(Hub::default());
        let thread_hub = Arc::clone(&hub);
        let kept = options.clone();
        let spawned = std::thread::Builder::new()
            .name("xenia-engine".into())
            .spawn(move || drive(options, thread_hub, receiver, query_changes));
        if spawned.is_err() {
            hub.set_status(EngineStatus::Failed(StartError::Stopped));
        }
        Arc::new(Bridge { commands, query, hub, options: kept })
    }

    /// Sends what the core reports to `events` from now on, starting with where things stand.
    /// Replaces any earlier subscriber.
    pub(crate) fn subscribe(&self, events: mpsc::UnboundedSender<Event>) {
        self.hub.subscribe(events);
    }

    /// Runs `job` on the engine's thread. With an account, waits until it has finished restoring;
    /// a job for an account that's gone or signed out gets the reason instead.
    pub(crate) fn run(&self, account: Option<AccountId>, job: Job) {
        if let Err(mpsc::error::SendError(Command::Run { job, .. })) = self.commands.send(Command::Run { account, job })
        {
            // The engine's thread has ended: the job still learns why.
            drop(job(Err(ActionError::Unavailable(StartError::Stopped))));
        }
    }

    pub(crate) fn options(&self) -> EngineOptions {
        self.options.clone()
    }

    /// The lists show `query`. Only the newest asked for is worked out.
    pub(crate) fn set_query(&self, query: ListQuery) {
        self.query.send_replace(Some(query));
    }
}

fn drive(
    options: EngineOptions,
    hub: Arc<Hub>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut query: watch::Receiver<Option<ListQuery>>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_time().build() {
        Ok(runtime) => runtime,
        Err(_) => {
            hub.set_status(EngineStatus::Failed(StartError::Stopped));
            return;
        }
    };
    runtime.block_on(async move {
        let messenger = open(options, &hub);
        if let Ok(messenger) = &messenger {
            let lists = Arc::clone(messenger);
            let messenger = Arc::clone(messenger);
            let hub = Arc::clone(&hub);
            tokio::spawn(async move {
                Arc::clone(&messenger).start().await;
                hub.send(Event::Organize(messenger.organize_settings()));
                hub.set_status(EngineStatus::Ready);
            });
            tokio::spawn(async move {
                // The newest query only: one asked for while another is worked out waits, and
                // any asked for in between are skipped.
                while query.changed().await.is_ok() {
                    let next = query.borrow_and_update().clone();
                    if let Some(next) = next {
                        lists.set_list_query(next).await;
                    }
                }
            });
        }
        while let Some(Command::Run { account, job }) = commands.recv().await {
            let messenger = messenger.clone();
            let gate = hub.gate.subscribe();
            tokio::spawn(async move {
                let target = match (messenger, account) {
                    (Err(error), _) => Err(error),
                    (Ok(messenger), None) => Ok(messenger),
                    (Ok(messenger), Some(id)) => wait_for(gate, &id).await.map(|()| messenger),
                };
                job(target).await;
            });
        }
    });
}

/// The secret store, the folders and the Messenger, or why the app can't start.
fn open(options: EngineOptions, hub: &Arc<Hub>) -> Result<Arc<Messenger>, ActionError> {
    let fail = |error: StartError| {
        hub.set_status(EngineStatus::Failed(error.clone()));
        ActionError::Unavailable(error)
    };
    let secrets: Arc<dyn AppSecretStore> = match options.secrets {
        SecretsSource::System => platform::secrets::system_store().map_err(|e| fail(StartError::Secrets(e)))?,
        SecretsSource::Given(store) => {
            store.check().map_err(|e| fail(StartError::Secrets(e)))?;
            store
        }
    };
    let paths = options.paths.map_err(|e| fail(StartError::Storage(e)))?;
    paths.create().map_err(|e| fail(StartError::Storage(e)))?;
    let secrets: Arc<dyn SecretStore> = secrets;
    let listener: Arc<dyn MessengerListener> = Arc::new(Listener(Arc::clone(hub)));
    Ok(Messenger::new(platform::client_config(&paths), secrets, listener))
}

/// Waits until account `id` has finished restoring.
async fn wait_for(mut gate: watch::Receiver<Option<Arc<Vec<AccountInfo>>>>, id: &AccountId) -> Result<(), ActionError> {
    let ready = async {
        loop {
            let state = gate
                .borrow_and_update()
                .as_ref()
                .map(|accounts| accounts.iter().find(|a| a.id == *id).map(|a| a.state));
            match state {
                Some(Some(AccountState::SignedIn)) => return Ok(()),
                Some(Some(AccountState::SignedOut { .. })) => {
                    return Err(ActionError::Core(xenia_core::XeniaError::NotSignedIn));
                }
                Some(None) => return Err(ActionError::Core(xenia_core::XeniaError::UnknownAccount)),
                // Not opened yet, or restoring.
                None | Some(Some(AccountState::Restoring)) => {}
            }
            if gate.changed().await.is_err() {
                return Err(ActionError::Unavailable(StartError::Stopped));
            }
        }
    };
    tokio::time::timeout(RESTORE_WAIT, ready).await.unwrap_or(Err(ActionError::AccountNotReady))
}

/// What the UI has been told, so a new subscriber starts from where things stand, and the
/// subscriber itself. One lock keeps every report in order.
#[derive(Default)]
struct HubState {
    subscriber: Option<mpsc::UnboundedSender<Event>>,
    status: EngineStatus,
    accounts: Option<Arc<Vec<AccountInfo>>>,
    organize: Option<OrganizeSettings>,
    mirror: ListMirror,
    lists: Option<Arc<Lists>>,
    directory: Arc<Directory>,
    encryption: HashMap<AccountId, EncryptionStatus>,
}

pub(crate) struct Hub {
    state: Mutex<HubState>,
    /// The accounts as last reported, for actions waiting on one to restore. `None` until the
    /// saved accounts have been read.
    gate: watch::Sender<Option<Arc<Vec<AccountInfo>>>>,
}

impl Default for Hub {
    fn default() -> Self {
        Self { state: Mutex::default(), gate: watch::channel(None).0 }
    }
}

impl Hub {
    fn with_state<R>(&self, f: impl FnOnce(&mut HubState) -> R) -> R {
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut state)
    }

    fn deliver(state: &mut HubState, event: Event) {
        if let Some(subscriber) = &state.subscriber
            && subscriber.send(event).is_err()
        {
            state.subscriber = None;
        }
    }

    fn send(&self, event: Event) {
        self.with_state(|state| {
            match &event {
                Event::Status(status) => state.status = status.clone(),
                Event::Organize(settings) => state.organize = Some(settings.clone()),
                Event::Encryption(id, status) => {
                    state.encryption.insert(id.clone(), *status);
                }
                _ => {}
            }
            Self::deliver(state, event);
        });
    }

    fn set_status(&self, status: EngineStatus) {
        self.send(Event::Status(status));
    }

    fn accounts_changed(&self, accounts: Vec<AccountInfo>) {
        let accounts = Arc::new(accounts);
        self.with_state(|state| {
            state.encryption.retain(|id, _| accounts.iter().any(|a| a.id == *id));
            state.accounts = Some(Arc::clone(&accounts));
            Self::deliver(state, Event::Accounts(Arc::clone(&accounts)));
        });
        self.gate.send_replace(Some(accounts));
    }

    fn lists_changed(&self, change: ListChange) {
        self.with_state(|state| {
            let lists = Arc::new(state.mirror.apply(change));
            let changes = match state.directory.updated(&lists) {
                Some((directory, changes)) => {
                    state.directory = Arc::new(directory);
                    changes
                }
                None => DirectoryChanges::default(),
            };
            state.lists = Some(Arc::clone(&lists));
            let directory = Arc::clone(&state.directory);
            Self::deliver(state, Event::Lists { lists, directory, changes });
        });
    }

    fn subscribe(&self, events: mpsc::UnboundedSender<Event>) {
        self.with_state(|state| {
            let mut snapshot = vec![Event::Status(state.status.clone())];
            if let Some(accounts) = &state.accounts {
                snapshot.push(Event::Accounts(Arc::clone(accounts)));
            }
            if let Some(organize) = &state.organize {
                snapshot.push(Event::Organize(organize.clone()));
            }
            if let Some(lists) = &state.lists {
                snapshot.push(Event::Lists {
                    lists: Arc::clone(lists),
                    directory: Arc::clone(&state.directory),
                    changes: DirectoryChanges::default(),
                });
            }
            for (id, status) in &state.encryption {
                snapshot.push(Event::Encryption(id.clone(), *status));
            }
            state.subscriber = Some(events);
            for event in snapshot {
                Self::deliver(state, event);
            }
        });
    }
}

/// The core's reports, on its threads: worked into whole lists here, then queued for the UI.
struct Listener(Arc<Hub>);

impl MessengerListener for Listener {
    fn on_accounts_changed(&self, accounts: Vec<AccountInfo>) {
        self.0.accounts_changed(accounts);
    }

    fn on_lists_changed(&self, change: ListChange) {
        self.0.lists_changed(change);
    }

    fn on_incoming_message(&self, message: IncomingMessage) {
        self.0.send(Event::Incoming(message));
    }

    fn on_encryption_changed(&self, account_id: AccountId, status: EncryptionStatus) {
        self.0.send(Event::Encryption(account_id, status));
    }

    fn on_verification_request(&self, account_id: AccountId, peer: VerificationPeer) {
        self.0.send(Event::Verification(account_id, peer));
    }
}
