//! `Messenger`: the object an app holds for its whole life, one per process.
//!
//! It owns every account on the device, whatever its network, and is the only door the app
//! needs: accounts are added, signed in again and removed here; every action names its
//! conversation with a `ConversationRef` and goes to that account's engine; and everything the
//! app shows arrives on one [`MessengerListener`], from the core's own threads, already worked
//! out (see `ListState`).

mod actions;
mod events;
mod find;
mod lists;
mod settings;

use std::sync::{
    Arc, RwLock, Weak,
    atomic::{AtomicBool, Ordering},
};

use tracing::{info, warn};

use self::{events::Sink, lists::ListHub};
use crate::{
    accounts::{AccountAppearance, AccountInfo, AccountRecord, AccountState, Registry, migration, title},
    client::{DeviceSettings, MatrixAccount, ServerInfo},
    encryption::EncryptionStatus,
    error::{Result, XeniaError},
    ids::{AccountId, ConversationRef, Network},
    lists::ListChange,
    models::{Account, ConnectionState},
    network::{AccountCapabilities, NetworkAccount},
    notifications::IncomingMessage,
    organize::OrganizeSettings,
    platform::{ClientConfig, SecretStore},
    push::PushRegistration,
    runtime::{TaskGuard, run},
    session::session_key,
    sync::{MutexExt, RwLockExt},
    verification::VerificationPeer,
};

/// Everything the core reports to the app. Calls come from the core's threads, in order for each
/// kind; the app hops to its UI thread itself and, for lists, only assigns what arrives. Return
/// quickly and don't call back into the Messenger from inside a call: queue the work instead.
#[uniffi::export(rust, foreign)]
pub trait MessengerListener: Send + Sync {
    /// Every account, in order, whenever anything about one changes (its session, connection,
    /// name, photo, category). Identical lists aren't sent twice.
    fn on_accounts_changed(&self, accounts: Vec<AccountInfo>);
    /// Every list, worked out for the current `ListQuery`, as what changed since the last call:
    /// apply each in order to get the `ListState` it stands for. Sent when anything in a list
    /// changes, coalesced to a few calls a second in a burst. Lists whose `fingerprint` didn't
    /// change needn't be assigned again.
    fn on_lists_changed(&self, change: ListChange);
    /// A message that deserves a notification on this device.
    fn on_incoming_message(&self, message: IncomingMessage);
    /// Matrix: an account's chat backup or this device's verification changed.
    fn on_encryption_changed(&self, account_id: AccountId, status: EncryptionStatus);
    /// Matrix: another device (or person) asks to verify with this one. Pick it up with the
    /// account's `MatrixAccount::incoming_verification`.
    fn on_verification_request(&self, account_id: AccountId, peer: VerificationPeer);
}

/// How to sign in to an account. Never logged: its `Debug` leaves the password out.
#[derive(Clone, PartialEq, Eq, uniffi::Enum)]
pub enum AccountCredentials {
    /// A Matrix ID or username on `server` (as typed: "matrix.org", "https://m.example.org").
    Matrix { server: String, username: String, password: String },
    /// An XMPP address ("luke@example.org"); the server is discovered from it.
    Xmpp { address: String, password: String },
    /// A new XMPP account made on `server` (in-band registration): `username` there, or a
    /// whole address in `username` with `server` empty. `invite_token` for servers that let
    /// people sign up only with an invitation.
    XmppSignUp { server: String, username: String, password: String, invite_token: Option<String> },
    /// A new XMPP account from an invitation link (a scanned QR code: an `xmpp:` sign-up or
    /// contact link, or an https invite page). `username` is used when the link doesn't fix one.
    XmppInviteLink { link: String, username: String, password: String },
}

impl AccountCredentials {
    pub(crate) fn network(&self) -> Network {
        match self {
            Self::Matrix { .. } => Network::Matrix,
            Self::Xmpp { .. } | Self::XmppSignUp { .. } | Self::XmppInviteLink { .. } => Network::Xmpp,
        }
    }
}

impl std::fmt::Debug for AccountCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Matrix { server, .. } => f.debug_struct("Matrix").field("server", server).finish_non_exhaustive(),
            Self::Xmpp { .. } => f.debug_struct("Xmpp").finish_non_exhaustive(),
            Self::XmppSignUp { server, .. } => {
                f.debug_struct("XmppSignUp").field("server", server).finish_non_exhaustive()
            }
            Self::XmppInviteLink { .. } => f.debug_struct("XmppInviteLink").finish_non_exhaustive(),
        }
    }
}

/// What a network engine needs from the account layer to start.
pub(crate) struct EngineContext {
    pub config: ClientConfig,
    pub secrets: Arc<dyn SecretStore>,
    pub events: Arc<dyn crate::network::AccountEvents>,
    pub settings: DeviceSettings,
}

/// Makes the engine for an account: the network's own, or `None` for a network this build can't
/// run yet.
pub(crate) type EngineFactory =
    Arc<dyn Fn(&AccountRecord, EngineContext) -> Option<Arc<dyn NetworkAccount>> + Send + Sync>;

fn engines_of_this_build() -> EngineFactory {
    engines_reaching(crate::networks::xmpp::session::Reach::default())
}

/// Every network's engine, XMPP accounts reaching their servers as `reach` says (tests point
/// them at a local server).
pub(crate) fn engines_reaching(reach: crate::networks::xmpp::session::Reach) -> EngineFactory {
    Arc::new(move |record, cx| match record.network {
        Network::Matrix => {
            let engine = MatrixAccount::new(record.id.clone(), cx.config, cx.secrets, cx.events, cx.settings);
            Some(Arc::new(crate::networks::matrix::MatrixNetwork::new(engine)) as Arc<dyn NetworkAccount>)
        }
        Network::Xmpp => {
            let engine = crate::networks::xmpp::XmppNetwork::new(record.id.clone(), cx, reach.clone());
            Some(Arc::new(engine) as Arc<dyn NetworkAccount>)
        }
    })
}

/// What a network's accounts can do once signed in, for the Add Account screen.
#[uniffi::export]
pub fn network_capabilities(network: Network) -> AccountCapabilities {
    match network {
        Network::Matrix => crate::networks::matrix::CAPABILITIES,
        Network::Xmpp => crate::networks::xmpp::CAPABILITIES,
    }
}

/// One account and its engine.
struct Slot {
    record: AccountRecord,
    engine: Arc<dyn NetworkAccount>,
    state: AccountState,
    connection: ConnectionState,
    profile: Option<Account>,
}

/// Every account on the device, all networks, and the lists across them.
#[derive(uniffi::Object)]
pub struct Messenger {
    /// For the accounts' event sinks, which hold it weakly.
    me: Weak<Messenger>,
    config: ClientConfig,
    secrets: Arc<dyn SecretStore>,
    listener: Arc<dyn MessengerListener>,
    factory: EngineFactory,
    /// How XMPP servers are reached (tests point it at a local server), for the server check.
    xmpp_reach: crate::networks::xmpp::session::Reach,
    settings: DeviceSettings,
    /// The accounts in the app's order, being added ones included (they're not shown).
    slots: RwLock<Vec<Slot>>,
    /// Accounts saved here that this build can't open (a network a newer build added): kept in
    /// the registry as they are, never shown.
    aside: std::sync::Mutex<Registry>,
    /// Held while the registry is written, so the newest one is always the one saved.
    registry_writes: tokio::sync::Mutex<()>,
    organize: std::sync::Mutex<OrganizeSettings>,
    lists: Arc<ListHub>,
    /// The accounts last sent, so the same list isn't sent twice.
    published: std::sync::Mutex<Option<Vec<AccountInfo>>>,
    /// Where pushes go, once the app has said: each account signed in later registers too.
    push: std::sync::Mutex<Option<PushRegistration>>,
    /// The saved accounts have been read (by `start`, or an account added before it).
    opened: tokio::sync::Mutex<bool>,
    /// `start` has restored them.
    restored: AtomicBool,
    /// In the background, where iOS suspends the app: accounts started meanwhile wait to sync.
    paused: AtomicBool,
    _tasks: Vec<TaskGuard>,
}

#[uniffi::export]
impl Messenger {
    /// The one Messenger for this process. Nothing is read until `start`.
    #[uniffi::constructor]
    pub fn new(config: ClientConfig, secrets: Arc<dyn SecretStore>, listener: Arc<dyn MessengerListener>) -> Arc<Self> {
        Self::with_factory(config, secrets, listener, engines_of_this_build())
    }

    /// The server the Matrix sign-in screen starts with.
    pub fn default_server(&self) -> String {
        self.config.default_server.clone()
    }

    /// Every account, in the app's order (also sent to `on_accounts_changed`).
    pub fn accounts(&self) -> Vec<AccountInfo> {
        self.account_infos()
    }

    /// Opens the accounts saved on this device, moving the session from before accounts into
    /// the first one when it's there, and restores each. Every account reports `Restoring`, then
    /// `SignedIn` or `SignedOut`. Once per process: later calls report what's there again.
    pub async fn start(self: Arc<Self>) {
        let this = Arc::clone(&self);
        run(async move { this.start_once().await }).await
    }

    /// Checks what a typed Matrix server address offers, for the sign-in screen.
    pub async fn check_matrix_server(&self, address: String) -> Result<ServerInfo> {
        run(MatrixAccount::check_server(address)).await
    }

    /// Checks where a typed XMPP address points, for the sign-in field: that its domain hosts a
    /// reachable XMPP server with a valid certificate (found and checked as signing in would)
    /// and whether it offers making accounts. Never signs in or sends the address, only reads
    /// the server's stream features; answers within about ten seconds. Debounce typing in the
    /// app: each call opens a connection.
    pub async fn check_xmpp_server(&self, address: String) -> crate::networks::xmpp::onboarding::XmppServerCheck {
        let config = self.config.clone();
        let reach = self.xmpp_reach.clone();
        run(async move { crate::networks::xmpp::onboarding::check_server(&config, &reach, &address).await }).await
    }

    /// Adds an account and signs in to it. It's saved only once signed in: a failure leaves
    /// nothing behind.
    pub async fn add_account(
        self: Arc<Self>,
        credentials: AccountCredentials,
        appearance: AccountAppearance,
    ) -> Result<AccountInfo> {
        let this = Arc::clone(&self);
        run(async move { this.add(credentials, appearance).await }).await
    }

    /// Signs in again to an account that was signed out (by its server, or a restore that
    /// failed), keeping its ID, name, color and category.
    pub async fn sign_in_again(
        self: Arc<Self>,
        account_id: AccountId,
        credentials: AccountCredentials,
    ) -> Result<AccountInfo> {
        let this = Arc::clone(&self);
        run(async move {
            let engine = this.engine(&account_id)?;
            if credentials.network() != engine.network() {
                return Err(XeniaError::Unsupported);
            }
            engine.sign_in(credentials).await?;
            this.account_info(&account_id).ok_or(XeniaError::UnknownAccount)
        })
        .await
    }

    /// Signs an account out on its server and removes it from this device: its session, stores,
    /// saved files and place in the lists. Other accounts aren't touched.
    pub async fn remove_account(self: Arc<Self>, account_id: AccountId) -> Result<()> {
        let this = Arc::clone(&self);
        run(async move { this.remove(&account_id).await }).await
    }

    /// Renames or recolors an account.
    pub async fn update_account(
        self: Arc<Self>,
        account_id: AccountId,
        appearance: AccountAppearance,
    ) -> Result<AccountInfo> {
        let me = Arc::clone(&self);
        run(async move {
            me.change_record(&account_id, |record| {
                record.name = appearance.name.trim().to_owned();
                record.color = appearance.color % crate::text::AVATAR_COLOR_COUNT;
                record.symbol = appearance.symbol.trim().to_owned();
            })?;
            me.save_registry().await;
            me.publish_accounts();
            me.account_info(&account_id).ok_or(XeniaError::UnknownAccount)
        })
        .await
    }

    /// Puts the accounts in this order (for tabs and pages). Accounts left out keep their places
    /// after the ones named.
    pub async fn reorder_accounts(self: Arc<Self>, account_ids: Vec<AccountId>) {
        let me = Arc::clone(&self);
        run(async move {
            {
                let mut slots = me.slots.write_now();
                let mut registry = self.registry_of(&slots);
                registry.reorder(&account_ids);
                slots.sort_by_key(|slot| registry.accounts().iter().position(|r| r.id == slot.record.id));
            }
            me.save_registry().await;
            me.relayout();
            me.publish_accounts();
        })
        .await
    }

    /// Makes an XMPP account from an invitation link (a scanned QR code, see
    /// `parse_onboarding_link`) and adds it, as `add_account` with
    /// `AccountCredentials::XmppInviteLink`. `username` is used when the link doesn't fix one.
    pub async fn sign_up_with_link(
        self: Arc<Self>,
        link: String,
        username: String,
        password: String,
        appearance: AccountAppearance,
    ) -> Result<AccountInfo> {
        self.add_account(AccountCredentials::XmppInviteLink { link, username, password }, appearance).await
    }

    /// Acts on a scanned contact code or link with an existing account: adds the person (an
    /// invitation code pre-approves both ways), opens a chat or joins a group. Returns the
    /// conversation to open.
    pub async fn redeem_contact_link(&self, account_id: AccountId, link: String) -> Result<ConversationRef> {
        let engine = self.engine(&account_id)?;
        run(async move { Ok(ConversationRef::new(&account_id, engine.open_link(link).await?)) }).await
    }

    /// My contact link for an account, to show as a QR code: an invitation others can scan to
    /// add me without my approval when the server makes them, else my address.
    pub async fn contact_link(&self, account_id: AccountId) -> Result<String> {
        let engine = self.engine(&account_id)?;
        run(async move { engine.contact_link().await }).await
    }

    /// The password kept for an XMPP account (to offer it to the person's other devices), or
    /// `None` for an account of another network or without one.
    pub async fn xmpp_password(&self, account_id: AccountId) -> Option<String> {
        let secrets = Arc::clone(&self.secrets);
        run(async move {
            tokio::task::spawn_blocking(move || {
                let jid = crate::networks::xmpp::session::saved(secrets.as_ref(), &account_id)?.jid()?;
                secrets.load(xenia_xmpp::AccountConfig::password_key_for(&jid))
            })
            .await
            .ok()
            .flatten()
        })
        .await
    }

    /// The Matrix side of an account (verification, backups, sessions, threads, the room
    /// directory, links), or `None` for an account of another network.
    pub fn matrix(&self, account_id: AccountId) -> Option<Arc<MatrixAccount>> {
        self.engine(&account_id).ok()?.matrix()
    }

    /// The app went to the background (iOS suspends it): every account stops syncing cleanly
    /// first. Holds for accounts started later, until `resume`.
    pub async fn pause(&self) {
        self.paused.store(true, Ordering::Release);
        let engines = self.all_engines();
        run(async move {
            futures_util::future::join_all(engines.iter().map(|e| e.pause())).await;
        })
        .await
    }

    /// The app came back: every account picks up where it left off.
    pub async fn resume(&self) {
        self.paused.store(false, Ordering::Release);
        let engines = self.all_engines();
        run(async move {
            futures_util::future::join_all(engines.iter().map(|e| e.resume())).await;
        })
        .await
    }

    /// Sends what the share sheet or a notification handed to the app while it was running:
    /// call it when an extension says it left something in the outbox (it posts the Darwin
    /// notification `dev.xenia.outbox`). Accounts also send what's there whenever they connect
    /// or come back, so a missed call only delays it.
    pub async fn send_handed_off(&self) {
        let engines = self.all_engines();
        run(async move {
            futures_util::future::join_all(engines.iter().map(|e| e.send_handed_off())).await;
        })
        .await
    }

    /// The device's network changed (Wi-Fi to cellular, a VPN): every account reconnects now
    /// rather than when its connection times out.
    pub async fn network_changed(&self) {
        let engines = self.all_engines();
        run(async move {
            futures_util::future::join_all(engines.iter().map(|e| e.network_changed())).await;
        })
        .await
    }
}

impl Messenger {
    pub(crate) fn with_factory(
        config: ClientConfig,
        secrets: Arc<dyn SecretStore>,
        listener: Arc<dyn MessengerListener>,
        factory: EngineFactory,
    ) -> Arc<Self> {
        Self::with_engines(config, secrets, listener, factory, crate::networks::xmpp::session::Reach::default())
    }

    /// A Messenger whose XMPP accounts, and server checks, reach servers as `reach` says.
    #[cfg(test)]
    pub(crate) fn reaching(
        config: ClientConfig,
        secrets: Arc<dyn SecretStore>,
        listener: Arc<dyn MessengerListener>,
        reach: crate::networks::xmpp::session::Reach,
    ) -> Arc<Self> {
        Self::with_engines(config, secrets, listener, engines_reaching(reach.clone()), reach)
    }

    fn with_engines(
        config: ClientConfig,
        secrets: Arc<dyn SecretStore>,
        listener: Arc<dyn MessengerListener>,
        factory: EngineFactory,
        xmpp_reach: crate::networks::xmpp::session::Reach,
    ) -> Arc<Self> {
        crate::client::init_tracing();
        let lists = ListHub::new(Arc::clone(&listener));
        let publisher = lists.start();
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            config,
            secrets,
            listener,
            factory,
            xmpp_reach,
            settings: DeviceSettings::default(),
            slots: RwLock::default(),
            aside: std::sync::Mutex::default(),
            registry_writes: tokio::sync::Mutex::new(()),
            organize: std::sync::Mutex::default(),
            lists,
            published: std::sync::Mutex::new(None),
            push: std::sync::Mutex::new(None),
            opened: tokio::sync::Mutex::new(false),
            restored: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            _tasks: vec![publisher],
        })
    }

    async fn start_once(self: &Arc<Self>) {
        self.open().await;
        if self.restored.swap(true, Ordering::AcqRel) {
            self.publish_accounts_again();
            self.lists.publish();
            return;
        }
        let engines = self.all_engines();
        futures_util::future::join_all(engines.iter().map(|engine| engine.restore())).await;
    }

    /// Reads the saved accounts, once: the registry (repaired if it needs it), the migration of
    /// the session from before accounts, and the organize settings.
    async fn open(self: &Arc<Self>) {
        let mut opened = self.opened.lock().await;
        if *opened {
            return;
        }
        let secrets = Arc::clone(&self.secrets);
        let data_dir = self.config.data_dir.clone();
        let cache_dir = self.config.cache_dir.clone();
        let read = tokio::task::spawn_blocking(move || {
            let mut registry = Registry::load(secrets.as_ref(), &data_dir);
            if let Some(id) = migration::migrate(&mut registry, secrets.as_ref(), &data_dir, &cache_dir) {
                info!("Opened the account from before accounts: {id}");
            }
            let organize = crate::organize::load(&data_dir);
            (registry, organize)
        })
        .await;
        let Ok((registry, organize)) = read else {
            warn!("Couldn't read the saved accounts");
            return;
        };
        *self.organize.locked() = organize;
        let (registry, unfinished) = self.without_unfinished(registry);
        {
            let mut aside = self.aside.locked();
            for record in registry.accounts() {
                if self.insert_slot(record.clone(), AccountState::Restoring).is_none() {
                    aside.push(record.clone());
                }
            }
            for other in registry.others() {
                aside.keep_other(other.clone());
            }
        }
        *opened = true;
        drop(opened);
        if unfinished {
            self.save_registry().await;
        }
        if self.paused.load(Ordering::Acquire) {
            futures_util::future::join_all(self.all_engines().iter().map(|e| e.pause())).await;
        }
        self.relayout();
        self.publish_accounts();
        self.lists.publish();
    }

    /// Accounts still being added when the app last stopped: one whose sign-in got as far as
    /// saving its session is kept (it restores like any other); the rest never signed in.
    fn without_unfinished(&self, registry: Registry) -> (Registry, bool) {
        let mut kept = Registry::default();
        for other in registry.others() {
            kept.keep_other(other.clone());
        }
        let mut changed = false;
        for record in registry.accounts() {
            let mut record = record.clone();
            if record.pending {
                changed = true;
                if self.secrets.load(session_key(&record.id)).is_none() {
                    info!("Dropped an account whose sign-in never finished");
                    continue;
                }
                record.pending = false;
            }
            kept.push(record);
        }
        (kept, changed)
    }

    /// Makes an account's engine and puts it in the list. `None` for a network this build can't
    /// run.
    fn insert_slot(&self, record: AccountRecord, state: AccountState) -> Option<Arc<dyn NetworkAccount>> {
        let events = Arc::new(Sink { account_id: record.id.clone(), messenger: self.me.clone() });
        let cx = EngineContext {
            config: self.config.clone(),
            secrets: Arc::clone(&self.secrets),
            events,
            settings: self.settings.clone(),
        };
        let Some(engine) = (self.factory)(&record, cx) else {
            warn!("This build can't open {:?} accounts yet", record.network);
            return None;
        };
        let mut slots = self.slots.write_now();
        if slots.iter().any(|s| s.record.id == record.id) {
            return None;
        }
        slots.push(Slot {
            record,
            engine: Arc::clone(&engine),
            state,
            connection: ConnectionState::Connecting,
            profile: None,
        });
        Some(engine)
    }

    async fn add(
        self: &Arc<Self>,
        credentials: AccountCredentials,
        appearance: AccountAppearance,
    ) -> Result<AccountInfo> {
        // The saved accounts are read first, so the new one goes after them.
        self.open().await;
        let id = AccountId::new_random();
        let mut record = AccountRecord::new(id.clone(), credentials.network());
        record.name = appearance.name.trim().to_owned();
        record.color = appearance.color % crate::text::AVATAR_COLOR_COUNT;
        record.symbol = appearance.symbol.trim().to_owned();
        record.pending = true;
        let engine = self.insert_slot(record, AccountState::Restoring).ok_or(XeniaError::Unsupported)?;
        // Saved as being added first: if the app stops mid sign-in, the next launch knows.
        self.save_registry().await;
        if self.paused.load(Ordering::Acquire) {
            engine.pause().await;
        }
        match engine.sign_in(credentials).await {
            Ok(()) => {
                self.change_record(&id, |record| record.pending = false)?;
                self.save_registry().await;
                self.relayout();
                self.publish_accounts();
                self.refresh_push();
                self.account_info(&id).ok_or(XeniaError::UnknownAccount)
            }
            Err(error) => {
                self.slots.write_now().retain(|s| s.record.id != id);
                self.save_registry().await;
                Err(error)
            }
        }
    }

    async fn remove(self: &Arc<Self>, id: &AccountId) -> Result<()> {
        let engine = self.engine(id)?;
        engine.sign_out().await;
        self.slots.write_now().retain(|s| s.record.id != *id);
        self.save_registry().await;
        self.relayout();
        self.publish_accounts();
        self.refresh_push();
        Ok(())
    }

    /// An account's engine, for an action on it.
    pub(crate) fn engine(&self, id: &AccountId) -> Result<Arc<dyn NetworkAccount>> {
        self.slots
            .read_now()
            .iter()
            .find(|s| s.record.id == *id && !s.record.pending)
            .map(|s| Arc::clone(&s.engine))
            .ok_or(XeniaError::UnknownAccount)
    }

    fn all_engines(&self) -> Vec<Arc<dyn NetworkAccount>> {
        self.slots.read_now().iter().map(|s| Arc::clone(&s.engine)).collect()
    }

    /// Signed-in accounts' engines, with their IDs, in order.
    pub(crate) fn signed_in_engines(&self) -> Vec<(AccountId, Arc<dyn NetworkAccount>)> {
        self.slots
            .read_now()
            .iter()
            .filter(|s| !s.record.pending && s.state == AccountState::SignedIn)
            .map(|s| (s.record.id.clone(), Arc::clone(&s.engine)))
            .collect()
    }

    fn change_record(&self, id: &AccountId, change: impl FnOnce(&mut AccountRecord)) -> Result<()> {
        let mut slots = self.slots.write_now();
        let slot = slots.iter_mut().find(|s| s.record.id == *id).ok_or(XeniaError::UnknownAccount)?;
        change(&mut slot.record);
        Ok(())
    }

    /// Saves the registry as it is now, off the async threads.
    pub(crate) async fn save_registry(&self) {
        let _held = self.registry_writes.lock().await;
        let registry = self.registry_of(&self.slots.read_now());
        let secrets = Arc::clone(&self.secrets);
        let data_dir = self.config.data_dir.clone();
        if tokio::task::spawn_blocking(move || registry.save(secrets.as_ref(), &data_dir)).await.is_err() {
            warn!("Couldn't save the account list");
        }
    }

    /// Tells the lists the accounts' order and categories.
    pub(crate) fn relayout(&self) {
        let organize = self.organize.locked().clone();
        let layout = self
            .slots
            .read_now()
            .iter()
            .filter(|s| !s.record.pending)
            .map(|s| (s.record.id.clone(), s.record.category_id.clone().filter(|c| organize.has_category(c))))
            .collect();
        self.lists.set_layout(layout, organize.categories);
    }

    fn info_of(slot: &Slot, organize: &OrganizeSettings) -> AccountInfo {
        let record = &slot.record;
        let profile = slot.profile.as_ref();
        let display_name = profile.and_then(|p| p.display_name.clone()).or_else(|| record.display_name.clone());
        let address = profile.map(|p| p.user_id.clone()).or_else(|| record.address.clone());
        AccountInfo {
            id: record.id.clone(),
            network: record.network,
            name: record.name.clone(),
            title: title(&record.name, display_name.as_deref(), address.as_deref()),
            color: record.color,
            symbol: record.symbol.clone(),
            category_id: record.category_id.clone().filter(|c| organize.has_category(c)),
            address,
            server: profile.map(|p| p.homeserver.clone()).or_else(|| record.server.clone()),
            display_name,
            avatar_url: profile.map_or_else(|| record.avatar_url.clone(), |p| p.avatar_url.clone()),
            device_id: profile.map(|p| p.device_id.clone()).filter(|d| !d.is_empty()),
            state: slot.state,
            connection: slot.connection,
            capabilities: slot.engine.capabilities(),
        }
    }

    fn account_infos(&self) -> Vec<AccountInfo> {
        let organize = self.organize.locked().clone();
        self.slots.read_now().iter().filter(|s| !s.record.pending).map(|s| Self::info_of(s, &organize)).collect()
    }

    fn account_info(&self, id: &AccountId) -> Option<AccountInfo> {
        self.account_infos().into_iter().find(|a| a.id == *id)
    }

    /// Sends the accounts if they changed since last sent.
    pub(crate) fn publish_accounts(&self) {
        let mut published = self.published.locked();
        let accounts = self.account_infos();
        if published.as_ref() == Some(&accounts) {
            return;
        }
        *published = Some(accounts.clone());
        self.listener.on_accounts_changed(accounts);
    }

    /// Sends the accounts even if unchanged, for a second `start` (a reopened window).
    fn publish_accounts_again(&self) {
        *self.published.locked() = None;
        self.publish_accounts();
    }

    /// Registers every signed-in account's pusher again: one signed in or removed changes who
    /// sets the badge.
    pub(crate) fn refresh_push(self: &Arc<Self>) {
        let Some(registration) = self.push.locked().clone() else { return };
        let me = Arc::clone(self);
        crate::runtime::spawn(async move {
            if let Err(error) = me.register_all(registration).await {
                warn!("Couldn't register an account for push: {error}");
            }
        });
    }
}

impl Messenger {
    /// The registry the slots make, in their order, then the accounts kept aside.
    fn registry_of(&self, slots: &[Slot]) -> Registry {
        let mut registry = Registry::default();
        for slot in slots {
            registry.push(slot.record.clone());
        }
        let aside = self.aside.locked();
        for record in aside.accounts() {
            registry.push(record.clone());
        }
        for other in aside.others() {
            registry.keep_other(other.clone());
        }
        registry
    }
}

#[cfg(test)]
mod tests;
