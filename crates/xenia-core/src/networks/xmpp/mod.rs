//! The XMPP network: `xenia-xmpp` (with OMEMO from `xenia-omemo`) behind `NetworkAccount`.
//!
//! - Session: the address in the session secret, the password in the secret store
//!   (xenia-xmpp's key), everything else in the account's folder (`session.rs`). `restore`
//!   comes back signed in at once from what's stored and connects in the background; `pause`,
//!   `resume` and `network_changed` drive stream management and resumption. The app holds the
//!   account's session lock while it runs the session, and lets go while paused, so a
//!   notification extension can connect for a moment (`extension.rs`).
//! - Conversations: the conversations xenia-xmpp keeps (chats, group chats, private messages in
//!   groups), contact requests and group invitations, one `ConversationSummary` each, with `id`
//!   the address (`lists.rs`). Pins, their order and marked-unread follow the account to its
//!   other devices (xenia-xmpp's private PEP node); notification modes and drafts are this
//!   device's (`state.rs`); archive is xenia-xmpp's; unread counts come from how far each
//!   conversation is read, here or on another device (XEP-0490, synced with receipts off too).
//!   Group invitations wait in the engine's database until answered.
//! - Messages: local history first, then the archive (MAM) when it runs out; carbons, receipts,
//!   markers, typing, corrections, retractions, reactions, replies and files (HTTP upload,
//!   encrypted in encrypted conversations) map one to one (`timeline.rs`). Text is XEP-0393
//!   styling (`text::parse_styling`).
//! - Encryption: OMEMO 2 where every device has it, else OMEMO 0.3, on by default in chats.
//!   `EncryptionState` is the engine's (`On` with its version, `Off`, `Unavailable`); device lists and trust are `encryption_identities` and
//!   `set_identity_trust`; a send that new devices hold up fails with
//!   `XeniaError::UndecidedDevices`.
//! - Push: registered with the server's push app server (`push.<domain>`, XEP-0050 commands)
//!   and enabled with XEP-0357, labeled with the account's ID (`push.rs`). Without an app server
//!   the account simply has no push.
//! - Signing up and invitations: in-band registration, invite links and contact codes
//!   (`onboarding.rs`).

pub(crate) mod convert;
pub(crate) mod extension;
mod lists;
pub(crate) mod onboarding;
mod push;
mod search;
pub(crate) mod session;
mod state;
#[cfg(test)]
mod tests;
mod timeline;

use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use tracing::{info, warn};
use xenia_xmpp::{BareJid, ConversationKind, Jid, RoomOptions, SendOptions, XmppAccount, XmppError};

use self::{
    convert::{error_for, parse_avatar_handle, parse_file_handle},
    lists::Lists,
    session::{Reach, SessionLock, StoredXmpp},
    state::LocalState,
};
use crate::{
    client::DeviceSettings,
    error::{Result, XeniaError},
    ids::{AccountId, Network},
    messenger::{AccountCredentials, EngineContext},
    models::{
        Account, ConnectionState, ConversationSummary, EncryptionProtocol, Member, NotificationMode, Person,
        SessionState, SignOutReason,
    },
    network::{
        AccountCapabilities, AccountEvents, EncryptionIdentity, IdentityTrust, NetworkAccount, PushTarget, SearchArea,
        SearchEngine, TimelineEngine,
    },
    platform::{ClientConfig, SecretStore},
    runtime::TaskGuard,
    search::SearchFilters,
    sync::MutexExt,
    text::ComposedMessage,
    timeline::{TimelineFocus, TimelineListener},
};

/// What XMPP accounts can do, for the Add Account screen. A signed-in account says more
/// precisely (`XmppNetwork::capabilities`): push only with an app server, files only with an
/// upload service.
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
    message_pins: false,
    reports: false,
    permalinks: false,
    read_receipts: true,
    read_receipt_details: false,
    typing: true,
    link_previews: false,
    mentions_list: false,
    message_search: true,
    filtered_search: false,
    people_search: false,
    blocking: true,
    display_name: true,
    profile_photo: true,
    encryption: Some(EncryptionProtocol::Omemo),
    encryption_toggle: true,
    device_trust: true,
    verification: false,
    key_backup: false,
    sessions: false,
    public_directory: false,
    threads: false,
    polls: false,
    notification_keywords: false,
    matrix_links: false,
    push: true,
    group_service_available: true,
};

/// How long the app waits for an extension to let go of the session lock.
const APP_LOCK_WAIT: Duration = Duration::from_secs(30);
/// How often a connected app looks for what an extension handed it (when the extension's
/// notification didn't reach it).
const OUTBOX_CHECK: Duration = Duration::from_secs(10);
/// How long before something handed over that couldn't be sent is tried again.
const OUTBOX_RETRY: Duration = Duration::from_secs(60);
/// How long a handed-over message for a group waits for the group to be joined after a connect.
const GROUP_JOIN_WAIT: Duration = Duration::from_secs(15);
/// The largest file loaded into memory for the app (bigger ones are saved with `save_media`).
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

/// One signed-in account's running parts.
pub(crate) struct Live {
    pub account: XmppAccount,
    pub state: Arc<LocalState>,
    pub lists: Arc<Lists>,
    lock: tokio::sync::Mutex<Option<SessionLock>>,
    _tasks: Vec<TaskGuard>,
}

/// An XMPP account behind `NetworkAccount`.
pub(crate) struct XmppNetwork {
    id: AccountId,
    config: ClientConfig,
    secrets: Arc<dyn SecretStore>,
    events: Arc<dyn AccountEvents>,
    settings: DeviceSettings,
    reach: Reach,
    live: tokio::sync::RwLock<Option<Arc<Live>>>,
    /// The latest list, shared with `Lists`.
    snapshot: Arc<Mutex<Arc<Vec<ConversationSummary>>>>,
    /// The server has a push app server (or nobody has looked yet).
    push_available: Arc<AtomicBool>,
    /// The server takes files (an upload service), as of the last connect.
    uploads: Arc<AtomicBool>,
    /// The server has a group chat service, as of the last connect.
    rooms_service: Arc<AtomicBool>,
    /// Where pushes go, once the app has said; registered after every connect.
    push_target: Arc<Mutex<Option<PushTarget>>>,
    push_registrar: push::Registrar,
    push_search: push::SearchBackoff,
    /// Counts connects, so a registration is known to be this connection's.
    connects: AtomicU64,
    paused: AtomicBool,
}

impl XmppNetwork {
    pub(crate) fn new(id: AccountId, cx: EngineContext, reach: Reach) -> Arc<Self> {
        Arc::new(Self {
            id,
            config: cx.config,
            secrets: cx.secrets,
            events: cx.events,
            settings: cx.settings,
            reach,
            live: tokio::sync::RwLock::new(None),
            snapshot: Arc::default(),
            push_available: Arc::new(AtomicBool::new(true)),
            uploads: Arc::new(AtomicBool::new(true)),
            rooms_service: Arc::new(AtomicBool::new(true)),
            push_target: Arc::default(),
            push_registrar: push::Registrar::default(),
            push_search: push::SearchBackoff::default(),
            connects: AtomicU64::new(0),
            paused: AtomicBool::new(false),
        })
    }

    async fn live(&self) -> Result<Arc<Live>> {
        self.live.read().await.clone().ok_or(XeniaError::NotSignedIn)
    }

    async fn account(&self) -> Result<XmppAccount> {
        Ok(self.live().await?.account.clone())
    }

    fn folder(&self) -> std::path::PathBuf {
        session::folder(&self.config, &self.id)
    }

    fn engine_config(&self, jid: BareJid) -> xenia_xmpp::AccountConfig {
        session::account_config(&self.config, &self.secrets, &self.id, jid, &self.reach)
    }

    fn profile_of(account: &XmppAccount, name: Option<String>, avatar_hash: Option<&str>) -> Account {
        let jid = account.jid();
        Account {
            user_id: jid.to_string(),
            display_name: name,
            avatar_url: convert::avatar_handle(jid, avatar_hash),
            device_id: account.own_device_id().to_string(),
            homeserver: jid.domain().to_string(),
        }
    }

    /// Starts the account's lists, connection and push, and reports it signed in.
    async fn go_live(self: &Arc<Self>, account: XmppAccount, lock: Option<SessionLock>) -> Arc<Live> {
        let state = Arc::new(LocalState::open(&self.folder()).await);
        let receipts = self.settings.public_receipts.load(Ordering::Relaxed);
        account.set_send_receipts(receipts);
        state.change(|s| s.send_receipts = Some(receipts)).await;
        move_pins_to_marks(&account, &state).await;
        let lists = Lists::new(
            self.id.clone(),
            account.clone(),
            Arc::clone(&state),
            Arc::clone(&self.events),
            self.settings.clone(),
            Arc::clone(&self.snapshot),
        );
        let mut tasks = lists.start();
        tasks.push(self.watch_connection(account.clone(), Arc::clone(&state)));
        tasks.push(self.watch_outbox(account.clone()));
        tasks.push(self.watch_server(account.clone()));
        let live = Arc::new(Live {
            account: account.clone(),
            state,
            lists,
            lock: tokio::sync::Mutex::new(lock),
            _tasks: tasks,
        });
        *self.live.write().await = Some(Arc::clone(&live));
        self.events.on_session_changed(SessionState::SignedIn { account: Self::profile_of(&account, None, None) });
        live
    }

    /// Follows the connection: reports it, re-registers push after each connect, and signs the
    /// account out when the server stops taking its password.
    fn watch_connection(self: &Arc<Self>, account: XmppAccount, state: Arc<LocalState>) -> TaskGuard {
        let me = Arc::downgrade(self);
        let mut watch = account.watch_connection();
        TaskGuard::spawn(async move {
            let mut was_connected = false;
            loop {
                let current = watch.borrow_and_update().clone();
                let Some(network) = me.upgrade() else { return };
                network.events.on_connection_changed(connection_state(&current));
                let connected = current.is_connected();
                if connected && !was_connected {
                    network.connects.fetch_add(1, Ordering::AcqRel);
                    let (network, account, state) = (Arc::clone(&network), account.clone(), Arc::clone(&state));
                    crate::runtime::spawn(async move { network.after_connect(&account, &state).await });
                }
                was_connected = connected;
                if let xenia_xmpp::ConnectionState::Failed(XmppError::InvalidCredentials | XmppError::AccountDisabled) =
                    current
                {
                    info!("The XMPP server no longer takes this account's password");
                    network
                        .events
                        .on_session_changed(SessionState::SignedOut { reason: Some(SignOutReason::SessionRevoked) });
                }
                drop(network);
                if watch.changed().await.is_err() {
                    return;
                }
            }
        })
    }

    /// Follows what the server offers, learned after each connect: Attach comes and goes with
    /// its upload service.
    fn watch_server(self: &Arc<Self>, account: XmppAccount) -> TaskGuard {
        let me = Arc::downgrade(self);
        let mut events = account.subscribe();
        TaskGuard::spawn(async move {
            loop {
                use tokio::sync::broadcast::error::RecvError;
                match events.recv().await {
                    Ok(xenia_xmpp::XmppEvent::ServerDiscovered) | Err(RecvError::Lagged(_)) => {}
                    Ok(_) => continue,
                    Err(RecvError::Closed) => return,
                }
                let Some(network) = me.upgrade() else { return };
                let uploads = account.server_info().upload_service.is_some();
                // A server that can't be asked keeps what was known.
                let rooms = account
                    .find_room_service()
                    .await
                    .map_or(network.rooms_service.load(Ordering::Acquire), |s| s.is_some());
                let uploads_changed = network.uploads.swap(uploads, Ordering::AcqRel) != uploads;
                let rooms_changed = network.rooms_service.swap(rooms, Ordering::AcqRel) != rooms;
                if uploads_changed || rooms_changed {
                    let jid = account.jid().clone();
                    let name = account.fetch_nickname(&jid).await.ok().flatten();
                    let avatar = account.avatar(&jid).await.ok().flatten().map(|a| a.hash);
                    network.events.on_account_changed(Self::profile_of(&account, name, avatar.as_deref()));
                }
            }
        })
    }

    /// Looks for what an extension handed over while the app runs the session: when the
    /// outbox changed, and again a while after something couldn't be sent.
    fn watch_outbox(self: &Arc<Self>, account: XmppAccount) -> TaskGuard {
        let me = Arc::downgrade(self);
        TaskGuard::spawn(async move {
            let mut seen = None;
            let mut retry_at: Option<tokio::time::Instant> = None;
            loop {
                tokio::time::sleep(OUTBOX_CHECK).await;
                let Some(network) = me.upgrade() else { return };
                if network.paused.load(Ordering::Acquire) || !account.connection_state().is_connected() {
                    continue;
                }
                let changed = crate::share::outbox_changed_at(&network.config.data_dir).await;
                let due = retry_at.is_some_and(|at| tokio::time::Instant::now() >= at);
                if changed != seen || due {
                    seen = changed;
                    let left = network.drain_outbox(&account).await;
                    retry_at = left.then(|| tokio::time::Instant::now() + OUTBOX_RETRY);
                }
            }
        })
    }

    /// Sends what an extension handed over for this account. Returns whether some is left.
    async fn drain_outbox(&self, account: &XmppAccount) -> bool {
        let out = XmppOutgoing(account);
        crate::share::drain_handed_off(&out, &self.config.data_dir, &self.id, account.jid().as_str()).await
    }

    /// What follows every connect: the profile, the push registration, and what an extension
    /// handed over.
    async fn after_connect(&self, account: &XmppAccount, state: &LocalState) {
        self.drain_outbox(account).await;
        let me = account.jid().clone();
        let name = account.fetch_nickname(&me).await.ok().flatten();
        let avatar = account.avatar(&me).await.ok().flatten().map(|a| a.hash);
        self.events.on_account_changed(Self::profile_of(account, name, avatar.as_deref()));
        if let Err(error) = self.register_push_now(account, state).await {
            warn!("Couldn't register an XMPP account for push: {error}");
        }
    }

    /// Registers the app's push target, if it has given one, once per connection and token.
    async fn register_push_now(&self, account: &XmppAccount, state: &LocalState) -> Result<()> {
        let outcome = self
            .push_registrar
            .register(
                || {
                    let target = self.push_target.locked().clone()?;
                    Some((self.connects.load(Ordering::Acquire), target))
                },
                |target| async move { push::register(account, state, &self.id, &target, &self.push_search).await },
            )
            .await;
        let Some(outcome) = outcome else { return Ok(()) };
        if let Some(available) = outcome.available
            && self.push_available.swap(available, Ordering::AcqRel) != available
        {
            // The account's capabilities changed: the app hears it with the account.
            let me = account.jid().clone();
            let name = account.fetch_nickname(&me).await.ok().flatten();
            let avatar = account.avatar(&me).await.ok().flatten().map(|a| a.hash);
            self.events.on_account_changed(Self::profile_of(account, name, avatar.as_deref()));
        }
        outcome.result
    }

    /// Stops this device's pushes for the account, in turn with registrations.
    async fn unregister_push_now(&self, live: &Live) {
        self.push_registrar.unregister(push::unregister(&live.account, &live.state)).await;
    }

    /// Opens the engine for an address in the account's folder.
    async fn open(&self, jid: BareJid) -> Result<XmppAccount> {
        XmppAccount::open(self.engine_config(jid)).await.map_err(convert::error)
    }

    /// Signs in to an existing account, or makes one.
    async fn sign_in_with(self: &Arc<Self>, credentials: AccountCredentials) -> Result<()> {
        let current = self.live.read().await.clone();
        if let Some(live) = current {
            // Signed out by the server (a new password elsewhere): the same address signs in
            // again with the new password, keeping its history and keys.
            let AccountCredentials::Xmpp { address, password } = credentials else {
                return Err(XeniaError::Forbidden { message: "already signed in".into() });
            };
            if onboarding::address(&address)? != *live.account.jid() {
                return Err(XeniaError::Forbidden { message: "already signed in as someone else".into() });
            }
            live.account.set_password(&password).map_err(convert::error)?;
            live.account.connect().await.map_err(convert::error)?;
            self.events
                .on_session_changed(SessionState::SignedIn { account: Self::profile_of(&live.account, None, None) });
            return Ok(());
        }
        let fresh = !self.folder().join("xmpp.sqlite3").exists();
        let lock = SessionLock::acquire(&self.folder(), APP_LOCK_WAIT).await;
        let outcome = match credentials {
            AccountCredentials::Xmpp { address, password } => {
                let jid = onboarding::address(&address)?;
                let account = self.open(jid).await?;
                let connected = async {
                    account.set_password(&password).map_err(convert::error)?;
                    account.connect().await.map_err(convert::error)
                }
                .await;
                match connected {
                    Ok(()) => Ok(account),
                    Err(error) => {
                        account.disconnect().await;
                        Err(error)
                    }
                }
            }
            AccountCredentials::XmppSignUp { server, username, password, invite_token } => {
                let jid = onboarding::new_address(&server, &username)?;
                XmppAccount::register(
                    self.engine_config(jid),
                    &password,
                    invite_token.as_deref().filter(|t| !t.is_empty()),
                )
                .await
                .map_err(convert::error)
            }
            AccountCredentials::XmppInviteLink { link, username, password } => {
                onboarding::sign_up_with_link(self, &link, &username, &password).await
            }
            AccountCredentials::Matrix { .. } => Err(XeniaError::Unsupported),
        };
        let account = match outcome {
            Ok(account) => account,
            Err(error) => {
                if fresh {
                    remove_folder(&self.folder()).await;
                }
                return Err(error);
            }
        };
        session::save(self.secrets.as_ref(), &self.id, &StoredXmpp::new(account.jid()))?;
        self.go_live(account, lock).await;
        Ok(())
    }
}

async fn remove_folder(folder: &Path) {
    if let Err(error) = tokio::fs::remove_dir_all(folder).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        warn!("Couldn't remove an XMPP account's folder: {error}");
    }
}

/// The connection as the account's indicator shows it.
fn connection_state(state: &xenia_xmpp::ConnectionState) -> ConnectionState {
    use xenia_xmpp::ConnectionState as Wire;
    match state {
        Wire::Connected => ConnectionState::Connected,
        Wire::Connecting | Wire::Paused => ConnectionState::Connecting,
        Wire::WaitingToRetry { error: XmppError::ServerUnreachable { .. } | XmppError::Timeout, .. }
        | Wire::Disconnected => ConnectionState::Offline,
        Wire::WaitingToRetry { .. } | Wire::Failed(_) => ConnectionState::Error,
    }
}

/// A conversation ID as an address: bare for chats and groups, full for private messages.
pub(crate) fn jid_of(id: &str) -> Result<Jid> {
    Jid::new(id.trim()).map_err(|_| XeniaError::NotFound)
}

fn bare_of(id: &str) -> Result<BareJid> {
    BareJid::new(id.trim().trim_start_matches("xmpp:")).map_err(|_| XeniaError::NotFound)
}

#[async_trait]
impl NetworkAccount for Arc<XmppNetwork> {
    fn network(&self) -> Network {
        Network::Xmpp
    }

    fn capabilities(&self) -> AccountCapabilities {
        AccountCapabilities {
            push: self.push_available.load(Ordering::Acquire),
            attachments: self.uploads.load(Ordering::Acquire),
            group_service_available: self.rooms_service.load(Ordering::Acquire),
            ..CAPABILITIES
        }
    }

    async fn sign_in(&self, credentials: AccountCredentials) -> Result<()> {
        self.sign_in_with(credentials).await
    }

    async fn restore(&self) {
        self.events.on_session_changed(SessionState::Restoring);
        let Some(jid) = session::saved(self.secrets.as_ref(), &self.id).and_then(|s| s.jid()) else {
            self.events.on_session_changed(SessionState::SignedOut { reason: None });
            return;
        };
        let account = match self.open(jid).await {
            Ok(account) => account,
            Err(error) => {
                warn!("An XMPP account couldn't open its stores: {error}");
                self.events.on_session_changed(SessionState::SignedOut { reason: Some(SignOutReason::RestoreFailed) });
                return;
            }
        };
        // Signed in from what's stored; connecting follows once the lock is ours.
        self.go_live(account.clone(), None).await;
        if self.paused.load(Ordering::Acquire) {
            return;
        }
        self.connect_holding_lock().await;
    }

    async fn sign_out(&self) {
        let live = self.live.write().await.take();
        if let Some(live) = live {
            self.unregister_push_now(&live).await;
            live.lists.stop();
            if let Err(error) = live.account.clone().sign_out().await {
                warn!("Couldn't remove an XMPP account's data: {error}");
            }
            live.lock.lock().await.take();
        }
        if let Some(jid) = session::saved(self.secrets.as_ref(), &self.id).and_then(|s| s.jid()) {
            crate::share::discard_handed_off(&self.config.data_dir, &self.id, jid.as_str()).await;
        }
        self.secrets.delete(crate::session::session_key(&self.id));
        remove_folder(&self.folder()).await;
        remove_folder(&session::media_folder(&self.config, &self.id)).await;
        remove_folder(&crate::media::saved_files_dir(&self.config.cache_dir, &self.id)).await;
        *self.snapshot.locked() = Arc::default();
        self.events.on_session_changed(SessionState::SignedOut { reason: None });
    }

    async fn pause(&self) {
        self.paused.store(true, Ordering::Release);
        let Ok(live) = self.live().await else { return };
        live.account.set_active(false);
        live.account.pause().await;
        // An extension may run the session while the app is away.
        live.lock.lock().await.take();
    }

    async fn resume(&self) {
        self.paused.store(false, Ordering::Release);
        self.connect_holding_lock().await;
    }

    async fn network_changed(&self) {
        if let Ok(account) = self.account().await {
            account.network_changed();
        }
    }

    async fn receipts_changed(&self, enabled: bool) {
        let Ok(live) = self.live().await else { return };
        live.account.set_send_receipts(enabled);
        live.state.change(|s| s.send_receipts = Some(enabled)).await;
    }

    async fn send_handed_off(&self) {
        let Ok(account) = self.account().await else { return };
        if !self.paused.load(Ordering::Acquire) && account.connection_state().is_connected() {
            self.drain_outbox(&account).await;
        }
    }

    fn conversations(&self) -> Arc<Vec<ConversationSummary>> {
        Arc::clone(&self.snapshot.locked())
    }

    async fn storage_bytes(&self) -> u64 {
        let folders = [
            session::media_folder(&self.config, &self.id),
            crate::media::saved_files_dir(&self.config.cache_dir, &self.id),
        ];
        tokio::task::spawn_blocking(move || folders.iter().map(|f| folder_size(f)).sum()).await.unwrap_or(0)
    }

    async fn clear_media_cache(&self) -> Result<()> {
        remove_folder(&session::media_folder(&self.config, &self.id)).await;
        Ok(())
    }

    async fn upload_limit(&self) -> Option<u64> {
        self.account().await.ok()?.server_info().upload_max_bytes
    }

    async fn mark_read(&self, id: String) -> Result<()> {
        let account = self.account().await?;
        account.mark_read(&jid_of(&id)?).await.map_err(convert::error)
    }

    async fn set_marked_unread(&self, id: String, unread: bool) -> Result<()> {
        self.change_mark(&id, |m| m.marked_unread = unread).await
    }

    async fn set_pinned(&self, id: String, pinned: bool) -> Result<()> {
        self.change_mark(&id, |m| {
            if m.pinned != pinned {
                m.pin_order = None;
            }
            m.pinned = pinned;
        })
        .await
    }

    async fn set_pin_order(&self, id: String, order: f64) -> Result<()> {
        let order = order.is_finite().then(|| order.clamp(0.0, 1.0));
        self.change_mark(&id, |m| {
            m.pinned = true;
            m.pin_order = order;
        })
        .await
    }

    async fn set_archived(&self, id: String, archived: bool) -> Result<()> {
        let account = self.account().await?;
        account.set_archived(&jid_of(&id)?, archived).await.map_err(convert::error)
    }

    async fn set_notification_mode(&self, id: String, mode: NotificationMode) -> Result<()> {
        let live = self.live().await?;
        live.state
            .change(|s| {
                s.modes.insert(id, mode);
            })
            .await;
        live.lists.refresh();
        Ok(())
    }

    async fn leave(&self, id: String) -> Result<()> {
        let account = self.account().await?;
        let jid = jid_of(&id)?;
        if self.kind_of(&account, &id).await == Some(ConversationKind::Group) {
            let room = jid.to_bare();
            account.leave_room(&room).await.map_err(convert::error)?;
            match account.remove_bookmark(&room).await {
                Ok(()) | Err(XmppError::NotFound) => {}
                Err(error) => warn!("Couldn't remove a group's bookmark: {error}"),
            }
        }
        account.set_archived(&jid, true).await.map_err(convert::error)
    }

    async fn accept_invite(&self, id: String) -> Result<()> {
        let live = self.live().await?;
        let jid = bare_of(&id)?;
        let invited = live.account.room_invitations().await.map_err(convert::error)?.iter().any(|i| i.room == jid);
        if invited {
            let nick = my_nick(&live.account);
            live.account.accept_room_invitation(&jid, &nick).await.map_err(convert::error)?;
            bookmark(&live.account, &jid, None, &nick).await;
            return Ok(());
        }
        live.account.accept_subscription(&jid).await.map_err(convert::error)?;
        live.lists.refresh();
        Ok(())
    }

    async fn decline_invite(&self, id: String) -> Result<()> {
        let live = self.live().await?;
        let jid = bare_of(&id)?;
        if live.account.decline_room_invitation(&jid).await.map_err(convert::error)? {
            live.lists.refresh();
            return Ok(());
        }
        live.account.deny_subscription(&jid).await.map_err(convert::error)?;
        live.lists.refresh();
        Ok(())
    }

    async fn join(&self, address: String) -> Result<String> {
        let account = self.account().await?;
        let room = match xenia_xmpp::parse_uri(&address) {
            Ok(xenia_xmpp::XmppUri::Join { room, password }) => {
                let nick = my_nick(&account);
                account.join_room(&room, &nick, password.as_deref()).await.map_err(convert::error)?;
                bookmark(&account, &room, None, &nick).await;
                return Ok(room.to_string());
            }
            Ok(xenia_xmpp::XmppUri::Address { jid }) => jid,
            _ => bare_of(&address)?,
        };
        let nick = my_nick(&account);
        account.join_room(&room, &nick, None).await.map_err(convert::error)?;
        bookmark(&account, &room, None, &nick).await;
        Ok(room.to_string())
    }

    async fn start_direct_chat(&self, user_id: String) -> Result<String> {
        let account = self.account().await?;
        let jid = bare_of(&user_id)?;
        if jid.node().is_none() || jid == *account.jid() {
            return Err(XeniaError::NotFound);
        }
        if account.contact(&jid).await.map_err(convert::error)?.is_none() {
            account.add_contact(&jid, None).await.map_err(convert::error)?;
        }
        account.open_chat(&jid).await.map_err(convert::error)?;
        Ok(jid.to_string())
    }

    async fn create_group(&self, name: String, user_ids: Vec<String>) -> Result<String> {
        let account = self.account().await?;
        let service = account.find_room_service().await.map_err(convert::error)?.ok_or(XeniaError::Unsupported)?;
        let local = uuid::Uuid::new_v4().simple().to_string()[..12].to_owned();
        let room = BareJid::new(&format!("{local}@{service}")).map_err(XeniaError::generic)?;
        let nick = my_nick(&account);
        let name = Some(name.trim().to_owned()).filter(|n| !n.is_empty());
        let options = RoomOptions { name: name.clone(), ..RoomOptions::default() };
        account.create_room(&room, &nick, options).await.map_err(convert::error)?;
        bookmark(&account, &room, name, &nick).await;
        for user in user_ids {
            let Ok(jid) = bare_of(&user) else { continue };
            if let Err(error) = account.invite_to_room(&room, &jid, None, true).await {
                warn!("Couldn't invite someone to a new group: {error}");
            }
        }
        Ok(room.to_string())
    }

    async fn invite(&self, id: String, user_ids: Vec<String>) -> Result<()> {
        let account = self.account().await?;
        let room = bare_of(&id)?;
        for user in user_ids {
            account.invite_to_room(&room, &bare_of(&user)?, None, true).await.map_err(convert::error)?;
        }
        Ok(())
    }

    async fn set_name(&self, id: String, name: String) -> Result<()> {
        let account = self.account().await?;
        let jid = bare_of(&id)?;
        let name = Some(name.trim().to_owned()).filter(|n| !n.is_empty());
        match self.kind_of(&account, &id).await {
            Some(ConversationKind::Group) => {
                let nick = my_nick(&account);
                let existing = account.bookmarks().await.map_err(convert::error)?.into_iter().find(|b| b.room == jid);
                // The owner renames the group for everyone; then the bookmark keeps no name of
                // its own, so the group's shows here too. Anyone else renames their bookmark.
                let for_everyone = account.is_room_owner(&jid);
                if for_everyone {
                    account.rename_room(&jid, name.as_deref().unwrap_or_default()).await.map_err(convert::error)?;
                    if existing.as_ref().is_none_or(|b| b.name.is_none()) {
                        return Ok(());
                    }
                }
                let mut saved = existing.unwrap_or(xenia_xmpp::Bookmark {
                    room: jid,
                    name: None,
                    nick: Some(nick),
                    autojoin: true,
                    password: None,
                });
                saved.name = if for_everyone { None } else { name };
                saved.password = None;
                account.set_bookmark(&saved).await.map_err(convert::error)
            }
            _ => account.rename_contact(&jid, name.as_deref()).await.map_err(convert::error),
        }
    }

    async fn set_topic(&self, id: String, topic: String) -> Result<()> {
        let account = self.account().await?;
        account.set_subject(&bare_of(&id)?, topic.trim()).await.map_err(convert::error)
    }

    /// Occupants and contacts are already here: nothing is asked of the server.
    async fn known_members(&self, id: String) -> Option<Vec<Member>> {
        self.members(id).await.ok()
    }

    async fn members(&self, id: String) -> Result<Vec<Member>> {
        let account = self.account().await?;
        let me = account.jid().clone();
        let mut members = match self.kind_of(&account, &id).await {
            Some(ConversationKind::Group) => {
                let my_nick = account.conversation(&jid_of(&id)?).await.ok().flatten().and_then(|c| c.nick);
                account
                    .occupants(&bare_of(&id)?)
                    .into_iter()
                    .map(|o| Member {
                        user_id: o.jid.as_ref().map(ToString::to_string).unwrap_or_else(|| o.nick.clone()),
                        is_you: o.jid.as_ref() == Some(&me) || my_nick.as_deref() == Some(o.nick.as_str()),
                        is_admin: matches!(o.affiliation.as_str(), "owner" | "admin") || o.role == "moderator",
                        avatar_url: None,
                        is_invited: false,
                        name: o.nick,
                    })
                    .collect()
            }
            _ => {
                let jid = bare_of(&id)?;
                let contact = account.contact(&jid).await.map_err(convert::error)?;
                vec![
                    Member {
                        user_id: jid.to_string(),
                        name: contact
                            .as_ref()
                            .map(xenia_xmpp::Contact::display_name)
                            .unwrap_or_else(|| jid.to_string()),
                        avatar_url: contact.and_then(|c| convert::avatar_handle(&jid, c.avatar_hash.as_deref())),
                        is_invited: false,
                        is_admin: false,
                        is_you: false,
                    },
                    Member {
                        user_id: me.to_string(),
                        name: me.node().map(|n| n.to_string()).unwrap_or_default(),
                        avatar_url: None,
                        is_invited: false,
                        is_admin: false,
                        is_you: true,
                    },
                ]
            }
        };
        members.sort_by_key(|m| m.name.to_lowercase());
        Ok(members)
    }

    async fn load_draft(&self, id: String, _thread_root: Option<String>) -> Option<String> {
        self.live().await.ok()?.state.get().drafts.get(&id).cloned()
    }

    async fn save_draft(&self, id: String, _thread_root: Option<String>, text: String) {
        let Ok(live) = self.live().await else { return };
        let changed = live
            .state
            .change(|s| {
                if text.trim().is_empty() {
                    s.drafts.remove(&id);
                } else {
                    s.drafts.insert(id, text);
                }
            })
            .await;
        if changed {
            live.lists.refresh();
        }
    }

    async fn send_message(&self, id: String, message: ComposedMessage) -> Result<()> {
        let account = self.account().await?;
        let body = if message.is_emote { format!("/me {}", message.body) } else { message.body };
        account
            .send_message(&jid_of(&id)?, &body, SendOptions::default())
            .await
            .map(|_| ())
            .map_err(|e| error_for(account.jid(), e))
    }

    async fn timeline(
        &self,
        id: String,
        focus: TimelineFocus,
        listener: Arc<dyn TimelineListener>,
    ) -> Result<Arc<dyn TimelineEngine>> {
        if matches!(focus, TimelineFocus::Thread { .. }) {
            return Err(XeniaError::Unsupported);
        }
        let live = self.live().await?;
        let kind = self.kind_of(&live.account, &id).await.unwrap_or(ConversationKind::Chat);
        let engine = timeline::XmppTimeline::open(
            self.id.clone(),
            live,
            jid_of(&id)?,
            kind,
            focus,
            listener,
            session::media_folder(&self.config, &self.id),
        )
        .await?;
        Ok(engine)
    }

    async fn search(&self, query: String, area: SearchArea, filters: SearchFilters) -> Result<Arc<dyn SearchEngine>> {
        let account = self.account().await?;
        // The server is asked only about chats it can read: not encrypted ones.
        let readable: std::collections::HashSet<BareJid> = self
            .conversations()
            .iter()
            .filter(|c| c.is_dm && !c.is_invite && c.encryption == crate::models::EncryptionState::NotEncrypted)
            .filter_map(|c| bare_of(&c.id).ok())
            .collect();
        let server = match &area {
            SearchArea::Conversation { id } => bare_of(id)
                .ok()
                .filter(|jid| readable.contains(jid))
                .map(|jid| search::ServerScope { readable: std::iter::once(jid.clone()).collect(), with: Some(jid) }),
            SearchArea::Everywhere { kind: Some(crate::models::Scope::Rooms) } => None,
            SearchArea::Everywhere { .. } => Some(search::ServerScope { with: None, readable }),
        };
        let conversations = match area {
            SearchArea::Conversation { id } => {
                vec![(jid_of(&id)?, self.kind_of(&account, &id).await.unwrap_or(ConversationKind::Chat))]
            }
            SearchArea::Everywhere { kind } => self
                .conversations()
                .iter()
                .filter(|c| !c.is_invite && kind.is_none_or(|k| c.scope == k))
                .filter_map(|c| {
                    Some((
                        jid_of(&c.id).ok()?,
                        if c.is_direct { ConversationKind::Chat } else { ConversationKind::Group },
                    ))
                })
                .collect(),
        };
        Ok(search::XmppSearch::new(self.id.clone(), account, query, filters, conversations, server))
    }

    async fn set_encryption(&self, id: String, enabled: bool) -> Result<()> {
        let live = self.live().await?;
        live.account.set_encryption(&jid_of(&id)?, enabled).await.map_err(convert::error)?;
        live.lists.forget_encryption(&id);
        Ok(())
    }

    async fn encryption_identities(&self, id: String) -> Result<Vec<EncryptionIdentity>> {
        let account = self.account().await?;
        let me = account.jid().clone();
        let mut owners: Vec<BareJid> = match self.kind_of(&account, &id).await {
            Some(ConversationKind::Group) => {
                account.occupants(&bare_of(&id)?).into_iter().filter_map(|o| o.jid).filter(|j| *j != me).collect()
            }
            Some(ConversationKind::Private) => Vec::new(),
            _ => vec![bare_of(&id)?],
        };
        owners.sort();
        owners.dedup();
        owners.truncate(50);
        let mut out = Vec::new();
        if let Ok(fingerprint) = account.own_fingerprint().await {
            out.push(EncryptionIdentity {
                owner: me.to_string(),
                device_id: account.own_device_id().to_string(),
                fingerprint: convert::grouped(&fingerprint.to_string()),
                trust: IdentityTrust::Verified,
                is_mine: true,
                is_active: true,
            });
        }
        for device in account.omemo_devices(&me).await.map_err(convert::error)? {
            out.extend(convert::identity(&me, &device, true));
        }
        for owner in owners {
            for device in account.omemo_devices(&owner).await.map_err(convert::error)? {
                out.extend(convert::identity(&owner, &device, false));
            }
        }
        Ok(out)
    }

    async fn set_identity_trust(&self, owner: String, device_id: String, trust: IdentityTrust) -> Result<()> {
        let live = self.live().await?;
        let account = &live.account;
        let owner_jid = bare_of(&owner)?;
        let device: u32 = device_id.trim().parse().map_err(|_| XeniaError::NotFound)?;
        match trust {
            IdentityTrust::Verified => {
                let fingerprint = account
                    .omemo_devices(&owner_jid)
                    .await
                    .map_err(convert::error)?
                    .into_iter()
                    .find(|d| d.device_id == device)
                    .and_then(|d| d.fingerprint)
                    .ok_or(XeniaError::NotFound)?;
                account.verify_device(&owner_jid, device, &fingerprint).await
            }
            IdentityTrust::Undecided => account.trust_device(&owner_jid, device).await,
            IdentityTrust::Distrusted => account.distrust_device(&owner_jid, device).await,
            IdentityTrust::NeedsDecision => return Err(XeniaError::Unsupported),
        }
        .map_err(convert::error)?;
        live.lists.forget_encryption(&owner);
        Ok(())
    }

    async fn open_link(&self, link: String) -> Result<String> {
        let account = self.account().await?;
        let mut uri = xenia_xmpp::parse_uri(&link).map_err(|_| XeniaError::InviteInvalid)?;
        if let xenia_xmpp::XmppUri::InvitePage { .. } = uri {
            uri = XmppAccount::resolve_invite_page(&self.engine_config(account.jid().clone()), &link)
                .await
                .map_err(convert::error)?;
            // A web page speaks only for its own server's contacts: it mustn't join groups or
            // start chats elsewhere on my behalf.
            let page_host = url::Url::parse(&link).ok().and_then(|u| u.host_str().map(str::to_owned));
            let allowed = matches!(&uri, xenia_xmpp::XmppUri::Roster { jid, .. }
                if page_host.as_deref().is_some_and(|host| page_vouches_for(host, jid.domain().as_str())));
            if !allowed {
                return Err(XeniaError::InviteInvalid);
            }
        }
        match uri {
            xenia_xmpp::XmppUri::Roster { jid, name, preauth, .. } => {
                if jid == *account.jid() {
                    return Err(XeniaError::InviteInvalid);
                }
                account
                    .redeem_roster_invite(&jid, preauth.as_deref(), name.as_deref())
                    .await
                    .map_err(convert::error)?;
                account.open_chat(&jid).await.map_err(convert::error)?;
                Ok(jid.to_string())
            }
            xenia_xmpp::XmppUri::Address { jid } | xenia_xmpp::XmppUri::Message { jid, .. } => {
                self.start_direct_chat(jid.to_string()).await
            }
            xenia_xmpp::XmppUri::Join { room, password } => {
                let nick = my_nick(&account);
                account.join_room(&room, &nick, password.as_deref()).await.map_err(convert::error)?;
                bookmark(&account, &room, None, &nick).await;
                Ok(room.to_string())
            }
            // An account invite is for signing up, not for an account that has one.
            xenia_xmpp::XmppUri::Register { .. } | xenia_xmpp::XmppUri::InvitePage { .. } => {
                Err(XeniaError::InviteInvalid)
            }
        }
    }

    async fn contact_link(&self) -> Result<String> {
        self.account().await?.contact_uri().await.map_err(convert::error)
    }

    async fn search_people(&self, _query: String) -> Result<Vec<Person>> {
        Err(XeniaError::Unsupported)
    }

    async fn profile(&self, user_id: String) -> Result<Person> {
        let account = self.account().await?;
        let jid = bare_of(&user_id)?;
        let contact = account.contact(&jid).await.map_err(convert::error)?;
        let name = match contact.as_ref().and_then(|c| c.name.clone().or(c.nickname.clone())) {
            Some(name) => Some(name),
            None => account.fetch_nickname(&jid).await.ok().flatten(),
        };
        Ok(Person {
            user_id: jid.to_string(),
            display_name: name,
            avatar_url: contact.and_then(|c| convert::avatar_handle(&jid, c.avatar_hash.as_deref())),
        })
    }

    async fn set_display_name(&self, name: String) -> Result<()> {
        let account = self.account().await?;
        account.set_nickname(name.trim()).await.map_err(convert::error)?;
        let avatar = account.avatar(account.jid()).await.ok().flatten().map(|a| a.hash);
        self.events.on_account_changed(XmppNetwork::profile_of(
            &account,
            Some(name.trim().to_owned()),
            avatar.as_deref(),
        ));
        Ok(())
    }

    async fn set_avatar(&self, data: Vec<u8>, mimetype: String) -> Result<()> {
        let account = self.account().await?;
        account.set_avatar(&data, &mimetype).await.map_err(|e| convert::error(e).for_profile_change())?;
        let me = account.jid().clone();
        let name = account.fetch_nickname(&me).await.ok().flatten();
        let avatar = account.avatar(&me).await.ok().flatten().map(|a| a.hash);
        self.events.on_account_changed(XmppNetwork::profile_of(&account, name, avatar.as_deref()));
        Ok(())
    }

    async fn remove_avatar(&self) -> Result<()> {
        let account = self.account().await?;
        account.remove_avatar().await.map_err(|e| convert::error(e).for_profile_change())?;
        let me = account.jid().clone();
        let name = account.fetch_nickname(&me).await.ok().flatten();
        self.events.on_account_changed(XmppNetwork::profile_of(&account, name, None));
        Ok(())
    }

    async fn blocked_people(&self) -> Result<Vec<Person>> {
        let account = self.account().await?;
        Ok(account
            .blocklist()
            .await
            .map_err(convert::error)?
            .into_iter()
            .map(|user_id| Person { user_id, display_name: None, avatar_url: None })
            .collect())
    }

    async fn blocked_user_ids(&self) -> Vec<String> {
        match self.account().await {
            Ok(account) => account.blocklist().await.unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    async fn block(&self, user_id: String) -> Result<()> {
        self.account().await?.block(&bare_of(&user_id)?).await.map_err(convert::error)
    }

    async fn unblock(&self, user_id: String) -> Result<()> {
        self.account().await?.unblock(&bare_of(&user_id)?).await.map_err(convert::error)
    }

    async fn load_avatar(&self, url: String, _size_px: u32) -> Result<Vec<u8>> {
        let account = self.account().await?;
        let jid = parse_avatar_handle(&url).ok_or(XeniaError::NotFound)?;
        account.avatar(&jid).await.map_err(convert::error)?.map(|a| a.bytes).ok_or(XeniaError::NotFound)
    }

    async fn load_thumbnail(&self, source: String, width_px: u32, height_px: u32, force: bool) -> Result<Vec<u8>> {
        // XMPP servers don't scale files (and can't, for encrypted ones): the photo comes whole
        // and is scaled down here, once per size, with bounded decoding.
        let account = self.account().await?;
        let folder = session::media_folder(&self.config, &self.id);
        thumbnail(&account, &source, &folder, Thumbnail { width_px, height_px, force }).await
    }

    async fn load_media(&self, source: String) -> Result<Vec<u8>> {
        let account = self.account().await?;
        let path =
            download(&account, &source, &session::media_folder(&self.config, &self.id), MAX_DOWNLOAD_BYTES).await?;
        tokio::fs::read(&path).await.map_err(XeniaError::from)
    }

    async fn save_media(&self, source: String, filename: String) -> Result<String> {
        let account = self.account().await?;
        let cached =
            download(&account, &source, &session::media_folder(&self.config, &self.id), MAX_DOWNLOAD_BYTES).await?;
        let folder = crate::media::saved_files_dir(&self.config.cache_dir, &self.id);
        tokio::fs::create_dir_all(&folder).await?;
        let name = xenia_xmpp::limits::sanitize_file_name(&filename);
        let target = folder.join(if name.is_empty() { "file".to_owned() } else { name });
        tokio::fs::copy(&cached, &target).await?;
        Ok(target.to_string_lossy().into_owned())
    }

    async fn register_push(&self, target: PushTarget) -> Result<()> {
        *self.push_target.locked() = Some(target);
        let live = self.live().await?;
        if live.account.connection_state().is_connected() {
            return self.register_push_now(&live.account, &live.state).await;
        }
        // Otherwise it registers after the next connect.
        Ok(())
    }

    async fn unregister_push(&self, _push_key: String, _app_id: String) -> Result<()> {
        *self.push_target.locked() = None;
        let live = self.live().await?;
        self.unregister_push_now(&live).await;
        Ok(())
    }
}

impl XmppNetwork {
    /// Changes how a conversation is marked (pins, marked-unread), on every device of the
    /// account.
    async fn change_mark(&self, id: &str, change: impl FnOnce(&mut xenia_xmpp::ConversationMark)) -> Result<()> {
        let live = self.live().await?;
        let conversation = jid_of(id)?;
        let mut mark = live
            .account
            .conversation_marks()
            .await
            .map_err(convert::error)?
            .into_iter()
            .find(|m| m.conversation == conversation)
            .unwrap_or(xenia_xmpp::ConversationMark {
                conversation,
                pinned: false,
                pin_order: None,
                marked_unread: false,
            });
        change(&mut mark);
        live.account.set_conversation_mark(mark).await.map_err(convert::error)?;
        live.lists.refresh();
        Ok(())
    }

    /// What kind of conversation an ID is, from the engine's database.
    async fn kind_of(&self, account: &XmppAccount, id: &str) -> Option<ConversationKind> {
        let jid = jid_of(id).ok()?;
        account.conversation(&jid).await.ok().flatten().map(|c| c.kind)
    }

    /// Takes the session lock (waiting for an extension to finish) and connects.
    async fn connect_holding_lock(&self) {
        let Ok(live) = self.live().await else { return };
        {
            let mut held = live.lock.lock().await;
            if held.is_none() {
                *held = SessionLock::acquire(&self.folder(), APP_LOCK_WAIT).await;
                if held.is_none() {
                    warn!("An extension held an XMPP account's session for too long; connecting anyway");
                }
            }
        }
        if self.paused.load(Ordering::Acquire) {
            live.lock.lock().await.take();
            return;
        }
        live.account.set_active(true);
        match live.account.connection_state() {
            xenia_xmpp::ConnectionState::Paused => live.account.resume(),
            xenia_xmpp::ConnectionState::Disconnected => live.account.start(),
            _ => live.account.resume(),
        }
    }
}

/// Whether an invite page on `host` may name a contact on `domain`: its own, or one under it.
fn page_vouches_for(host: &str, domain: &str) -> bool {
    let (host, domain) =
        (host.trim_end_matches('.').to_ascii_lowercase(), domain.trim_end_matches('.').to_ascii_lowercase());
    domain == host || domain.ends_with(&format!(".{host}")) || host.ends_with(&format!(".{domain}"))
}

/// My nickname in groups: my name on the network's address.
fn my_nick(account: &XmppAccount) -> String {
    account.jid().node().map(|n| n.to_string()).unwrap_or_else(|| "me".into())
}

/// Saves a group as a bookmark that rejoins on every connect, here and on my other devices.
async fn bookmark(account: &XmppAccount, room: &BareJid, name: Option<String>, nick: &str) {
    let saved =
        xenia_xmpp::Bookmark { room: room.clone(), name, nick: Some(nick.to_owned()), autojoin: true, password: None };
    if let Err(error) = account.set_bookmark(&saved).await {
        warn!("Couldn't bookmark a group: {error}");
    }
}

/// Where what an extension handed over goes out: through the engine, which encrypts it as the
/// conversation is and keeps it in its own outbox until the server has it.
struct XmppOutgoing<'a>(&'a XmppAccount);

#[async_trait]
impl crate::share::Outgoing for XmppOutgoing<'_> {
    async fn has_conversation(&self, id: &str) -> bool {
        let Ok(jid) = jid_of(id) else { return false };
        self.0.conversation(&jid).await.ok().flatten().is_some()
    }

    async fn queue(&self, id: &str, step: &crate::share::Step) -> Result<()> {
        let jid = jid_of(id)?;
        // Groups are joined again after a connect: give it a moment.
        let deadline = tokio::time::Instant::now() + GROUP_JOIN_WAIT;
        loop {
            let conversation = self.0.conversation(&jid).await.map_err(convert::error)?.ok_or(XeniaError::NotFound)?;
            if conversation.kind != ConversationKind::Group || conversation.joined {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(XeniaError::ServerUnreachable);
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        extension::send_step(self.0, &jid, step).await.map(|_| ())
    }
}

/// Moves pins this device kept before they synced across devices into the engine's marks
/// (once), unless the account has marks already.
async fn move_pins_to_marks(account: &XmppAccount, state: &LocalState) {
    let pins = state.get().pins;
    if pins.is_empty() {
        return;
    }
    if account.conversation_marks().await.is_ok_and(|m| m.is_empty()) {
        for (id, order) in &pins {
            let Ok(conversation) = jid_of(id) else { continue };
            let mark =
                xenia_xmpp::ConversationMark { conversation, pinned: true, pin_order: *order, marked_unread: false };
            if let Err(error) = account.set_conversation_mark(mark).await {
                warn!("Couldn't move a pin: {error}");
                return;
            }
        }
    }
    state.change(|s| s.pins.clear()).await;
}

/// A downscaled copy of a photo for showing in a conversation: made once per size from the
/// downloaded file and cached beside it. Only photos get one; a format that can't be decoded
/// here (HEIC) comes whole, as before, when it's small enough.
/// The size a thumbnail is asked for, and whether the person asked for it (a tap) rather than
/// the conversation showing it by itself.
pub(crate) struct Thumbnail {
    pub width_px: u32,
    pub height_px: u32,
    pub force: bool,
}

pub(crate) async fn thumbnail(account: &XmppAccount, source: &str, folder: &Path, asked: Thumbnail) -> Result<Vec<u8>> {
    if let Some(key) = convert::parse_upload_handle(source) {
        // Mine, still on its way: shown from the copy here.
        let path = timeline::upload_path(folder, key);
        let size = crate::thumbnails::Size::bucket(asked.width_px, asked.height_px);
        let cached = crate::thumbnails::cached_path(&path, size);
        if let Ok(bytes) = tokio::fs::read(&cached).await {
            return Ok(bytes);
        }
        return tokio::task::spawn_blocking(move || crate::thumbnails::make(&path, None, size, &cached))
            .await
            .map_err(XeniaError::generic)?;
    }
    let id = parse_file_handle(source).ok_or(XeniaError::NotFound)?;
    let message = account.message(id).await.map_err(convert::error)?.ok_or(XeniaError::NotFound)?;
    let attachment = message.attachment.as_ref().ok_or(XeniaError::NotFound)?;
    if !convert::is_image(&message) {
        return Err(XeniaError::NotFound);
    }
    // Not even downloaded when it says it's too big to decode (it's checked again on disk).
    if attachment.size.is_some_and(|s| s > crate::thumbnails::MAX_SOURCE_BYTES) {
        return Err(XeniaError::TooLarge);
    }
    let size = crate::thumbnails::Size::bucket(asked.width_px, asked.height_px);
    let cached_already = tokio::fs::try_exists(folder.join(download_name(&attachment.url))).await.unwrap_or(false);
    if !asked.force && !cached_already && from_stranger(account, &message).await {
        return Err(XeniaError::FromStranger);
    }
    let path = download(account, source, folder, crate::thumbnails::MAX_SOURCE_BYTES).await?;
    let cached = crate::thumbnails::cached_path(&path, size);
    if let Ok(bytes) = tokio::fs::read(&cached).await {
        return Ok(bytes);
    }
    let mime = attachment.mime.clone();
    tokio::task::spawn_blocking(move || crate::thumbnails::make(&path, mime.as_deref(), size, &cached))
        .await
        .map_err(XeniaError::generic)?
}

/// A photo arriving in a one-to-one chat from someone I haven't accepted as a contact: a
/// stranger could otherwise make the app fetch whatever they like, from wherever they like.
async fn from_stranger(account: &XmppAccount, message: &xenia_xmpp::Message) -> bool {
    if message.is_outgoing {
        return false;
    }
    let jid = message.conversation.to_bare();
    let kind = account.conversation(&jid).await.ok().flatten().map(|c| c.kind);
    if kind != Some(ConversationKind::Chat) {
        return false;
    }
    let contact = account.contact(&jid).await.ok().flatten();
    !contact.is_some_and(|c| c.subscription.shares_ours())
}

/// The media folder's name for a file, from its address.
pub(crate) fn download_name(url: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(url.as_bytes());
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// Downloads the file behind a handle into the media folder once, returning where it is.
/// Refuses one larger than `max` bytes, whatever it claimed.
pub(crate) async fn download(
    account: &XmppAccount,
    source: &str,
    folder: &Path,
    max: u64,
) -> Result<std::path::PathBuf> {
    if let Some(key) = convert::parse_upload_handle(source) {
        let path = timeline::upload_path(folder, key);
        return if tokio::fs::try_exists(&path).await.unwrap_or(false) { Ok(path) } else { Err(XeniaError::NotFound) };
    }
    let id = parse_file_handle(source).ok_or(XeniaError::NotFound)?;
    let message = account.message(id).await.map_err(convert::error)?.ok_or(XeniaError::NotFound)?;
    let attachment = message.attachment.ok_or(XeniaError::NotFound)?;
    let path = folder.join(download_name(&attachment.url));
    if tokio::fs::try_exists(&path).await.unwrap_or(false) {
        return Ok(path);
    }
    tokio::fs::create_dir_all(folder).await?;
    account.download_to(&attachment.url, &path, max, None).await.map_err(convert::error)?;
    Ok(path)
}

fn folder_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else { return 0 };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => folder_size(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}
