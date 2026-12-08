//! `MatrixAccount`: the Matrix engine for one account.
//!
//! It owns the account's session (sign in, restore, sign out), the sync service and the room
//! list, and reports what happens through the [`AccountEvents`] the account layer gave it. The
//! account layer drives it through `NetworkAccount` (see `networks::matrix`); what only Matrix
//! has (verification, backups, sessions, threads, the room directory, links) the app reaches
//! on this object through `Messenger::matrix`.

use std::sync::{
    Arc, Mutex, Once, RwLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use matrix_sdk::{
    Client, RoomState, SessionChange,
    notification_settings::RoomNotificationMode,
    room::{Receipts, RoomMember},
    ruma::{
        OwnedEventId, OwnedUserId, RoomId, RoomOrAliasId, UserId,
        api::client::{
            receipt::create_receipt::v3::ReceiptType,
            room::{Visibility, create_room::v3::Request as CreateRoomRequest, create_room::v3::RoomPreset},
            session::get_login_types::v3::LoginType,
        },
        events::StateEventType,
        events::room::{encryption::RoomEncryptionEventContent, power_levels::RoomPowerLevels},
        events::{
            InitialStateEvent,
            tag::{TagInfo, TagName},
        },
        serde::Raw,
    },
};
use matrix_sdk_ui::{
    room_list_service::State as RoomListState,
    sync_service::{State as SyncState, SyncService},
};
use tracing::{info, warn};

use crate::{
    encryption::watch_encryption,
    error::{Result, XeniaError},
    ids::AccountId,
    models::{
        Account, ConnectionState, ConversationSummary, Member, NotificationMode, Person, RoomPowers, SessionState,
        SignOutReason,
    },
    network::AccountEvents,
    notifications::NotificationContext,
    platform::{ClientConfig, SecretStore},
    rooms::{ARCHIVED_TAG, RoomListHub},
    runtime::{TaskGuard, run},
    session::{
        LEGACY_SESSION_KEY, ParkedIndex, Process, Server, StoredSession, build_client, lock_crypto_store,
        new_passphrase, remove_stores, session_key,
    },
    sync::{MutexExt, RwLockExt},
};

/// The app's settings that every account follows, shared by all of them.
#[derive(Clone)]
pub(crate) struct DeviceSettings {
    pub notification_context: Arc<Mutex<NotificationContext>>,
    pub public_receipts: Arc<AtomicBool>,
    pub show_membership: Arc<AtomicBool>,
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self {
            notification_context: Arc::default(),
            public_receipts: Arc::new(AtomicBool::new(true)),
            show_membership: Arc::new(AtomicBool::new(true)),
        }
    }
}

/// What the rest of the crate shares about the signed-in session.
pub(crate) struct Core {
    pub account_id: AccountId,
    pub client: Client,
    pub user_id: String,
    pub listener: Arc<dyn AccountEvents>,
    my_name: RwLock<String>,
    /// The account's notification keywords, which notify like mentions.
    keywords: RwLock<Vec<String>>,
    notification_context: Arc<Mutex<NotificationContext>>,
    public_receipts: Arc<AtomicBool>,
    show_membership: Arc<AtomicBool>,
    /// Rooms with threads, kept across launches.
    pub threaded: crate::rooms::threaded::ThreadedRooms,
}

impl Core {
    pub(crate) fn keywords(&self) -> Vec<String> {
        self.keywords.read_now().clone()
    }

    /// Reads the keywords from the account's push rules again.
    pub(crate) async fn reload_keywords(&self) {
        let words = self.client.notification_settings().await.enabled_keywords().await;
        *self.keywords.write_now() = words.into_iter().collect();
    }

    /// Joins, leaves and name changes appear in conversations.
    pub(crate) fn shows_membership(&self) -> bool {
        self.show_membership.load(Ordering::Relaxed)
    }

    pub(crate) fn my_name(&self) -> String {
        self.my_name.read_now().clone()
    }

    pub(crate) fn notification_context(&self) -> NotificationContext {
        self.notification_context.locked().clone()
    }

    /// The receipt to send when marking something read: public, or private to my own devices.
    pub(crate) fn read_receipt(&self) -> ReceiptType {
        if self.public_receipts.load(Ordering::Relaxed) { ReceiptType::Read } else { ReceiptType::ReadPrivate }
    }
}

/// What marking a conversation read up to `latest` sends, in one request: the read receipt
/// (`receipt`, public or private) and the fully-read marker, so my other devices and the next
/// visit agree on what's read whether or not the people in it are told.
pub(crate) fn read_up_to(receipt: ReceiptType, latest: OwnedEventId) -> Receipts {
    let receipts = Receipts::new().fully_read_marker(latest.clone());
    match receipt {
        ReceiptType::Read => receipts.public_read_receipt(latest),
        _ => receipts.private_read_receipt(latest),
    }
}

struct Active {
    core: Arc<Core>,
    stored: StoredSession,
    sync: Arc<SyncService>,
    hub: Arc<RoomListHub>,
    _tasks: Vec<TaskGuard>,
    /// Held while paused; goes with the session.
    parked_index: Mutex<Option<ParkedIndex>>,
}

/// What a server offers, checked while someone types its address.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ServerInfo {
    /// The address sign-in will use, like "https://matrix-client.matrix.org".
    pub homeserver_url: String,
    pub supports_password: bool,
    /// Offers signing in through a web page (SSO or OIDC).
    pub supports_web_login: bool,
    /// Offers the sync Xenia needs.
    pub supports_sliding_sync: bool,
}

/// A public room in a server's directory.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DirectoryRoom {
    pub id: String,
    pub name: String,
    pub topic: Option<String>,
    pub alias: Option<String>,
    pub avatar_url: Option<String>,
    pub member_count: u64,
    /// I'm already in it.
    pub is_joined: bool,
    /// Anyone can join (not knock-only or invite-only).
    pub can_join: bool,
}

/// The Matrix side of one account: verification, backups, sessions, threads, the room directory
/// and links. Get it from `Messenger::matrix` for an account whose `capabilities` say so.
#[derive(uniffi::Object)]
pub struct MatrixAccount {
    account_id: AccountId,
    config: ClientConfig,
    secrets: Arc<dyn SecretStore>,
    listener: Arc<dyn AccountEvents>,
    active: tokio::sync::RwLock<Option<Active>>,
    /// The running room list, for synchronous reads that must never wait on `active`.
    current_hub: RwLock<Option<Arc<RoomListHub>>>,
    /// A copy of the signed-in account for synchronous reads.
    account: RwLock<Option<Account>>,
    settings: DeviceSettings,
    /// Held while a session is restored, signed in or signed out. One at a time: two clients on
    /// one account's stores would corrupt them, a second sign-in would leave a device behind,
    /// and a sign-out must never delete stores a restore is opening.
    gate: tokio::sync::Mutex<()>,
    /// A sign-out is waiting for the gate: a restore waiting to retry gives up instead.
    sign_out_requested: AtomicBool,
    sign_out_wakes: tokio::sync::Notify,
    /// The app is in the background, where iOS suspends it: a session opened meanwhile waits to
    /// sync, since being suspended mid-write to the shared stores gets the app killed.
    paused: tokio::sync::Mutex<bool>,
    /// Counts pauses, so an index parked after a resume (or a later pause) is let go.
    pauses: AtomicU64,
}

static TRACING: Once = Once::new();

/// How many times the first check of this device's keys waits for them to reach the server.
const OWN_KEYS_RETRIES: u32 = 8;

/// Sessions whose sign-out never reached the server (signed out offline, say). Their tokens
/// still work there, and their pushers keep sending this device pushes, so the logout is tried
/// again each time a session starts here.
const PENDING_LOGOUTS_KEY: &str = "xenia.pendingLogouts.v1";

/// How long to wait before each read of my profile at launch, until one works.
const PROFILE_RETRIES: [std::time::Duration; 6] = [
    std::time::Duration::ZERO,
    std::time::Duration::from_secs(5),
    std::time::Duration::from_secs(15),
    std::time::Duration::from_secs(60),
    std::time::Duration::from_secs(300),
    std::time::Duration::from_secs(900),
];

#[derive(serde::Serialize, serde::Deserialize)]
struct PendingLogout {
    homeserver_url: String,
    session: matrix_sdk::authentication::matrix::MatrixSession,
}

/// Directives appended to whatever `XENIA_LOG` says in builds people use: tokio-xmpp logs every
/// stanza it reads and writes (message text included) at trace level, so it never goes below
/// info there. Its `log` records are also compiled out of release builds altogether
/// (`release_max_level_info` on the `log` crate), so this holds even for a logger set up
/// elsewhere.
const RELEASE_LOG_LIMITS: &[&str] = &["tokio_xmpp=info", "xmpp_parsers=info", "minidom=info"];

/// The indicator for a Matrix account. The room list is set up once the server has answered
/// with the first rooms; it only reaches `Running` on the answer after that, which for an
/// account with nothing new can be a whole long poll later, so set up already counts as
/// connected.
fn connection_of(sync: &SyncState, list: &RoomListState) -> ConnectionState {
    match sync {
        SyncState::Offline => ConnectionState::Offline,
        SyncState::Error(_) => ConnectionState::Error,
        SyncState::Running if matches!(list, RoomListState::SettingUp | RoomListState::Running) => {
            ConnectionState::Connected
        }
        _ => ConnectionState::Connecting,
    }
}

pub(crate) fn init_tracing() {
    TRACING.call_once(|| {
        let mut filter = tracing_subscriber::EnvFilter::try_from_env("XENIA_LOG").unwrap_or_else(|_| {
            tracing_subscriber::EnvFilter::new(
                "warn,xenia_core=info,xenia_xmpp=info,xenia_omemo=info,matrix_sdk::encryption=warn",
            )
        });
        if !cfg!(debug_assertions) {
            for directive in RELEASE_LOG_LIMITS.iter().filter_map(|d| d.parse().ok()) {
                filter = filter.add_directive(directive);
            }
        }
        crate::logging::install(filter);
    });
}

impl MatrixAccount {
    pub(crate) async fn core(&self) -> Result<Arc<Core>> {
        self.active.read().await.as_ref().map(|a| Arc::clone(&a.core)).ok_or(XeniaError::NotSignedIn)
    }

    pub(crate) async fn hub(&self) -> Result<Arc<RoomListHub>> {
        self.active.read().await.as_ref().map(|a| Arc::clone(&a.hub)).ok_or(XeniaError::NotSignedIn)
    }

    /// A room by ID, from the list or the client.
    pub(crate) async fn sdk_room(&self, room_id: &str) -> Result<matrix_sdk::Room> {
        let guard = self.active.read().await;
        let active = guard.as_ref().ok_or(XeniaError::NotSignedIn)?;
        if let Some(room) = active.hub.room(room_id) {
            return Ok(room);
        }
        let id = RoomId::parse(room_id)?;
        active.core.client.get_room(&id).ok_or(XeniaError::NotFound)
    }

    fn set_account(&self, account: Option<Account>) {
        *self.account.write_now() = account.clone();
        if let Some(account) = account {
            self.listener.on_account_changed(account);
        }
    }

    fn save_session(&self, stored: &StoredSession) -> Result<()> {
        let json = serde_json::to_string(stored).map_err(XeniaError::generic)?;
        if self.secrets.save(session_key(&self.account_id), json) {
            Ok(())
        } else {
            Err(XeniaError::generic("the session couldn't be saved"))
        }
    }

    /// The account's saved session. One saved before Xenia had accounts, under the old key, is
    /// this account's when its folder is this account's ID (see `accounts::migration`): read
    /// from there until the migration has moved it.
    pub(crate) fn load_session(&self) -> Option<StoredSession> {
        if let Some(raw) = self.secrets.load(session_key(&self.account_id)) {
            return parse_session(&raw);
        }
        let legacy = parse_session(&self.secrets.load(LEGACY_SESSION_KEY.to_owned())?)?;
        crate::accounts::migration::legacy_account_id(&legacy).filter(|id| *id == self.account_id).map(|_| legacy)
    }

    /// Forgets the saved session, wherever it's kept.
    fn delete_saved_session(&self) {
        self.secrets.delete(session_key(&self.account_id));
        let legacy = self.secrets.load(LEGACY_SESSION_KEY.to_owned()).and_then(|raw| parse_session(&raw));
        if legacy
            .and_then(|s| crate::accounts::migration::legacy_account_id(&s))
            .is_some_and(|id| id == self.account_id)
        {
            self.secrets.delete(LEGACY_SESSION_KEY.to_owned());
        }
    }

    /// Starts sync and the room list for a signed-in client, and remembers it.
    async fn activate(self: &Arc<Self>, client: Client, stored: StoredSession) -> Result<Account> {
        let user_id = client.user_id().ok_or(XeniaError::NotSignedIn)?.to_string();
        lock_crypto_store(&client, Process::App).await?;
        let threaded = crate::rooms::threaded::ThreadedRooms::load(&client).await;
        let core = Arc::new(Core {
            account_id: self.account_id.clone(),
            client: client.clone(),
            user_id: user_id.clone(),
            listener: Arc::clone(&self.listener),
            my_name: RwLock::new(String::new()),
            keywords: RwLock::default(),
            notification_context: Arc::clone(&self.settings.notification_context),
            public_receipts: Arc::clone(&self.settings.public_receipts),
            show_membership: Arc::clone(&self.settings.show_membership),
            threaded,
        });

        // Offline mode keeps the service alive through network drops and resumes by itself.
        let sync = Arc::new(
            SyncService::builder(client.clone())
                .with_offline_mode()
                .with_room_list_timeline_limit(crate::rooms::LIST_TIMELINE_LIMIT)
                .build()
                .await
                .map_err(XeniaError::generic)?,
        );
        let hub = RoomListHub::new(Arc::clone(&core));
        hub.start(sync.room_list_service());
        hub.watch_thread_replies(&client);
        crate::verification::watch_verification_requests(&client, Arc::clone(&self.listener));

        let tasks = vec![
            self.watch_connection(&sync),
            self.watch_session_changes(&client, stored.folder.clone()),
            watch_encryption(&client, Arc::clone(&self.listener)),
            self.watch_own_keys(&client, stored.folder.clone()),
        ];

        self.retry_pending_logouts();

        let account = Account {
            user_id: user_id.clone(),
            display_name: None,
            // The photo from last time shows at once, offline too; the profile read replaces it.
            avatar_url: crate::account::cached_avatar_url(&client).await,
            device_id: client.device_id().map(|d| d.to_string()).unwrap_or_default(),
            homeserver: client.homeserver().to_string().trim_end_matches('/').to_owned(),
        };

        let paused = self.paused.lock().await;
        let park = paused.then(|| self.pauses.load(Ordering::Acquire));
        *self.current_hub.write_now() = Some(Arc::clone(&hub));
        *self.active.write().await = Some(Active {
            core: Arc::clone(&core),
            stored,
            sync: Arc::clone(&sync),
            hub,
            _tasks: tasks,
            parked_index: Mutex::new(None),
        });
        self.set_account(Some(account.clone()));
        self.listener.on_session_changed(SessionState::SignedIn { account: account.clone() });
        if !*paused {
            sync.start().await;
            // Anything the share extension couldn't send itself goes out now. Not while paused in
            // the background: an upload then could be suspended mid-write; `resume` sends it.
            crate::runtime::spawn(crate::share::send_handed_off(
                client.clone(),
                self.config.data_dir.clone(),
                self.account_id.clone(),
                user_id,
            ));
        }
        drop(paused);
        if let Some(pause) = park {
            self.park_index(&core, pause).await;
        }

        // The profile arrives a moment later; the account updates when it does.
        self.load_profile_until_read();
        self.watch_own_membership(&client);
        let keywords = Arc::clone(&core);
        crate::runtime::spawn(async move { keywords.reload_keywords().await });
        Ok(account)
    }

    fn pending_logouts(&self) -> Vec<PendingLogout> {
        self.secrets
            .load(PENDING_LOGOUTS_KEY.to_owned())
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    /// Changes the stored list under a lock, read and written in one go, so a sign-out recorded
    /// while a retry is out isn't lost when the retry saves what's left.
    fn update_pending_logouts(&self, change: impl FnOnce(&mut Vec<PendingLogout>)) {
        static LOCK: Mutex<()> = Mutex::new(());
        let _held = LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut pending = self.pending_logouts();
        change(&mut pending);
        match serde_json::to_string(&pending) {
            Ok(json) if !pending.is_empty() => {
                self.secrets.save(PENDING_LOGOUTS_KEY.to_owned(), json);
            }
            _ => self.secrets.delete(PENDING_LOGOUTS_KEY.to_owned()),
        }
    }

    fn add_pending_logout(&self, homeserver_url: String, session: matrix_sdk::authentication::matrix::MatrixSession) {
        self.update_pending_logouts(|pending| pending.push(PendingLogout { homeserver_url, session }));
    }

    /// Ends, on their servers, sessions signed out here while offline. Ones the server answered
    /// for (signed out, or the token already gone) are forgotten; ones it couldn't take now
    /// (unreachable, busy, failing) wait for next time.
    fn retry_pending_logouts(self: &Arc<Self>) {
        static RETRYING: AtomicBool = AtomicBool::new(false);
        let pending = self.pending_logouts();
        if pending.is_empty() || RETRYING.swap(true, Ordering::AcqRel) {
            return;
        }
        let this = Arc::clone(self);
        crate::runtime::spawn(async move {
            let mut handled = Vec::new();
            for item in pending {
                let result = async {
                    let client = Client::builder().homeserver_url(&item.homeserver_url).build().await?;
                    crate::session::require_secure(&client.homeserver())?;
                    client.restore_session(item.session.clone()).await?;
                    client.logout().await?;
                    Ok::<_, XeniaError>(())
                }
                .await;
                let answered = match &result {
                    Ok(()) => true,
                    // Its token can't be sent safely: drop it rather than try forever.
                    Err(XeniaError::InsecureServer) => true,
                    Err(error) => is_session_gone(error),
                };
                match result {
                    Ok(()) => info!("Signed out a session that was signed out offline"),
                    Err(error) if answered => info!("Dropped a pending sign-out the server answered: {error}"),
                    Err(error) => info!("A pending sign-out waits for next time: {error}"),
                }
                if answered {
                    handled.push(item.session.tokens.access_token.clone());
                }
            }
            this.update_pending_logouts(|pending| {
                pending.retain(|p| !handled.contains(&p.session.tokens.access_token));
            });
            RETRYING.store(false, Ordering::Release);
        });
    }

    /// Reads my name and photo from the server again. Returns whether both could be read; a
    /// field that couldn't keeps what was shown.
    pub(crate) async fn reload_profile(&self) -> bool {
        let Ok(core) = self.core().await else { return false };
        let read = crate::account::read_own_profile(core.client.clone()).await;
        if let Some(name) = &read.display_name {
            let changed = {
                let mut my_name = core.my_name.write_now();
                let new = name.clone().unwrap_or_default();
                let changed = *my_name != new;
                *my_name = new;
                changed
            };
            // Summaries built before the name arrived missed mentions by name.
            if changed && let Ok(hub) = self.hub().await {
                hub.refresh_all();
            }
        }
        let current = self.account.read_now().clone();
        if let Some(mut current) = current {
            let before = current.clone();
            if let Some(name) = read.display_name.clone() {
                current.display_name = name;
            }
            if let Some(avatar) = read.avatar_url.clone() {
                current.avatar_url = avatar;
            }
            if current != before {
                self.set_account(Some(current));
            }
        }
        read.is_complete()
    }

    /// Shows my photo as just set or removed here.
    pub(crate) fn show_avatar(&self, url: Option<String>) {
        let current = self.account.read_now().clone();
        if let Some(mut current) = current {
            current.avatar_url = url;
            self.set_account(Some(current));
        }
    }

    /// Reads my profile now, and again a little later while it can't be read (launched
    /// offline, the server busy), instead of showing no name and no photo all session.
    fn load_profile_until_read(self: &Arc<Self>) {
        let this = Arc::downgrade(self);
        crate::runtime::spawn(async move {
            for wait in PROFILE_RETRIES {
                tokio::time::sleep(wait).await;
                let Some(this) = this.upgrade() else { return };
                if this.reload_profile().await {
                    return;
                }
            }
            warn!("Gave up reading my profile for now");
        });
    }

    /// My photo or name changed somewhere else (another app, another device): my membership in
    /// each room changes with it, so a membership of mine that disagrees with what's shown
    /// reads the profile again. At most once a minute, since a room can keep a photo of its
    /// own for me.
    fn watch_own_membership(self: &Arc<Self>, client: &Client) {
        use matrix_sdk::ruma::events::room::member::{MembershipState, SyncRoomMemberEvent};
        let this = Arc::downgrade(self);
        let last = Arc::new(Mutex::new(None::<std::time::Instant>));
        client.add_event_handler(move |event: SyncRoomMemberEvent| {
            let this = this.clone();
            let last = Arc::clone(&last);
            async move {
                let SyncRoomMemberEvent::Original(event) = event else { return };
                if event.content.membership != MembershipState::Join {
                    return;
                }
                let Some(this) = this.upgrade() else { return };
                let Some(account) = this.account.read_now().clone() else { return };
                if event.state_key.as_str() != account.user_id {
                    return;
                }
                let photo = event.content.avatar_url.and_then(|u| crate::account::usable_avatar_url(u.to_string()));
                if photo == account.avatar_url {
                    return;
                }
                {
                    let mut last = last.locked();
                    if last.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(60)) {
                        return;
                    }
                    *last = Some(std::time::Instant::now());
                }
                this.reload_profile().await;
            }
        });
    }

    fn watch_connection(self: &Arc<Self>, sync: &Arc<SyncService>) -> TaskGuard {
        let listener = Arc::clone(&self.listener);
        let mut sync_states = sync.state();
        let mut list_states = sync.room_list_service().state();
        TaskGuard::spawn(async move {
            let mut sync_state = sync_states.get();
            let mut list_state = list_states.get();
            let mut last = None;
            loop {
                let connection = connection_of(&sync_state, &list_state);
                if last != Some(connection) {
                    last = Some(connection);
                    listener.on_connection_changed(connection);
                }
                tokio::select! {
                    next = sync_states.next() => match next { Some(s) => sync_state = s, None => break },
                    next = list_states.next() => match next { Some(s) => list_state = s, None => break },
                }
            }
        })
    }

    fn watch_session_changes(self: &Arc<Self>, client: &Client, folder: String) -> TaskGuard {
        let this = Arc::downgrade(self);
        let mut changes = client.subscribe_to_session_changes();
        let client = client.clone();
        TaskGuard::spawn(async move {
            loop {
                let change = match changes.recv().await {
                    Ok(change) => change,
                    // Fell behind: save the tokens in case a refresh was missed. (A revoked token
                    // keeps failing, so that change comes again.)
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => SessionChange::TokensRefreshed,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                let Some(this) = this.upgrade() else { break };
                match change {
                    SessionChange::UnknownToken(token) => {
                        // Even a soft logout is the end here: signing in again makes a new device
                        // (Xenia doesn't resume one), so the old stores could never be used.
                        info!("The server ended the session (soft logout: {})", token.soft_logout);
                        // Ending the session drops this task; do it from a fresh one. It waits its
                        // turn with sign-ins and sign-outs, and ends only this session: by then
                        // another may have taken its place.
                        let folder = folder.clone();
                        crate::runtime::spawn(async move {
                            let _gate = this.gate.lock().await;
                            let running = this.active.read().await.as_ref().map(|a| a.stored.folder.clone());
                            if running.as_deref() == Some(folder.as_str()) {
                                this.end_session(Some(SignOutReason::SessionRevoked), Ending::Forget).await;
                            }
                        });
                        break;
                    }
                    SessionChange::TokensRefreshed => {
                        let stored = this.active.read().await.as_ref().map(|a| a.stored.clone());
                        if let (Some(mut stored), Some(session)) = (stored, client.matrix_auth().session()) {
                            stored.session = session;
                            this.save_refreshed_session(&stored);
                        }
                    }
                }
            }
        })
    }

    /// Checks that the server knows this device by this store's keys, now and whenever the
    /// account's devices change. When it doesn't (another copy of the app or a reinstall made
    /// new keys under the same device), the device stops here before it sends anything nobody
    /// could read, and the account asks to be signed in again.
    fn watch_own_keys(self: &Arc<Self>, client: &Client, folder: String) -> TaskGuard {
        let this = Arc::downgrade(self);
        let client = client.clone();
        TaskGuard::spawn(async move {
            let Ok(changes) = client.encryption().devices_stream().await else { return };
            let mut changes = std::pin::pin!(changes);
            let me = client.user_id().map(ToOwned::to_owned);
            let mut checks = 0u32;
            loop {
                match crate::encryption::own_keys_match(&client).await {
                    Some(false) => {
                        let Some(this) = this.upgrade() else { return };
                        warn!("The server knows this device by other keys; it stops here");
                        crate::session::mark_keys_changed(&this.config, &folder).await;
                        // Ending the session drops this task: do it from a fresh one.
                        crate::runtime::spawn(async move {
                            let _gate = this.gate.lock().await;
                            let running = this.active.read().await.as_ref().map(|a| a.stored.folder.clone());
                            if running.as_deref() == Some(folder.as_str()) {
                                this.end_session(Some(SignOutReason::KeysChanged), Ending::Keep).await;
                            }
                        });
                        return;
                    }
                    // Not uploaded yet, or the server can't be asked: again shortly, a few times.
                    None if checks < OWN_KEYS_RETRIES => {
                        checks += 1;
                        tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                        continue;
                    }
                    _ => {}
                }
                // Then again whenever this account's devices change.
                loop {
                    let Some(update) = futures_util::StreamExt::next(&mut changes).await else { return };
                    let mine = |user: &matrix_sdk::ruma::OwnedUserId| Some(user) == me.as_ref();
                    if update.new.keys().any(mine) || update.changed.keys().any(mine) {
                        break;
                    }
                }
            }
        })
    }

    /// Stops the running session and reports `SignedOut`. `reason` explains it to the person
    /// when it happened by itself; `ending` says whether anything on disk goes with it.
    async fn end_session(&self, reason: Option<SignOutReason>, ending: Ending) {
        let active = self.active.write().await.take();
        *self.current_hub.write_now() = None;
        if let Some(active) = &active {
            active.hub.stop();
            active.sync.stop().await;
        }
        if ending == Ending::Forget {
            if let Some(active) = &active {
                remove_stores(&self.config, &active.stored.folder).await;
                self.forget_saved_session(&active.stored.folder);
                crate::share::discard_handed_off(&self.config.data_dir, &self.account_id, &active.core.user_id).await;
            }
            self.remove_saved_files().await;
        }
        *self.account.write_now() = None;
        self.listener.on_session_changed(SessionState::SignedOut { reason });
    }

    /// Decrypted copies of attachments belong to the session that opened them; other accounts'
    /// stay.
    async fn remove_saved_files(&self) {
        let files = crate::media::saved_files_dir(&self.config.cache_dir, &self.account_id);
        if let Err(error) = tokio::fs::remove_dir_all(files).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            warn!("Couldn't remove saved files: {error}");
        }
    }

    /// Ends a session saved here but not running (kept after a restore that failed): on the
    /// server when it can be reached, and on this device now. One whose stores aren't in this
    /// container is another copy's (sharing the Keychain), and its device stays signed in.
    /// Call with the gate held.
    async fn discard_saved_session(&self) {
        let Some(saved) = self.load_session() else { return };
        if crate::session::crypto_store_is_here(&self.config, &saved.folder).await {
            self.add_pending_logout(saved.homeserver_url.clone(), saved.session.clone());
        }
        remove_stores(&self.config, &saved.folder).await;
        self.forget_saved_session(&saved.folder);
        self.remove_saved_files().await;
    }

    /// Waits up to `delay` before a restore tries again; false when a sign-out asked it to stop.
    async fn wait_to_retry(&self, delay: std::time::Duration) -> bool {
        let wake = self.sign_out_wakes.notified();
        tokio::pin!(wake);
        wake.as_mut().enable();
        if self.sign_out_requested.load(Ordering::Acquire) {
            return false;
        }
        tokio::select! {
            () = tokio::time::sleep(delay) => !self.sign_out_requested.load(Ordering::Acquire),
            () = wake => false,
        }
    }

    /// Deletes the saved session, but only if it's still the one in `folder`. The secret store
    /// is shared (another copy of the app, the notification extensions), and a newer session
    /// saved there by someone else isn't this one to forget.
    fn forget_saved_session(&self, folder: &str) {
        if self.load_session().is_some_and(|saved| saved.folder == folder) {
            self.delete_saved_session();
        }
    }

    /// Saves refreshed tokens, unless another sign-in has replaced the saved session meanwhile.
    fn save_refreshed_session(&self, stored: &StoredSession) {
        if self.load_session().is_some_and(|saved| saved.folder != stored.folder) {
            return;
        }
        if let Err(error) = self.save_session(stored) {
            warn!("Couldn't save refreshed tokens: {error}");
        }
    }
}

/// What ending a session does to what's saved on this device.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ending {
    /// The session is over for good (signed out here, or the server ended it): its saved secret,
    /// stores and decrypted files go.
    Forget,
    /// It can't run now but may later (a store that wouldn't open): the secret and the stores,
    /// with the encryption keys, stay for next time.
    Keep,
}

#[uniffi::export]
impl MatrixAccount {
    /// The account this is the Matrix side of.
    pub fn account_id(&self) -> AccountId {
        self.account_id.clone()
    }

    /// Public rooms on my server, matching `query`.
    pub async fn public_rooms(&self, query: String) -> Result<Vec<DirectoryRoom>> {
        self.public_rooms_matching(query).await
    }
}

impl MatrixAccount {
    pub(crate) fn new(
        account_id: AccountId,
        config: ClientConfig,
        secrets: Arc<dyn SecretStore>,
        listener: Arc<dyn AccountEvents>,
        settings: DeviceSettings,
    ) -> Arc<Self> {
        init_tracing();
        Arc::new(Self {
            account_id,
            config,
            secrets,
            listener,
            active: tokio::sync::RwLock::new(None),
            current_hub: RwLock::new(None),
            account: RwLock::new(None),
            settings,
            gate: tokio::sync::Mutex::new(()),
            sign_out_requested: AtomicBool::new(false),
            sign_out_wakes: tokio::sync::Notify::new(),
            paused: tokio::sync::Mutex::new(false),
            pauses: AtomicU64::new(0),
        })
    }

    /// Comes back signed in if a session was saved. Reports `SignedIn` or `SignedOut`.
    pub(crate) async fn restore(self: Arc<Self>) {
        let this = Arc::clone(&self);
        run(async move {
            // Whatever holds the gate reports to the same listener, so a second caller (another
            // window) has nothing to do.
            let Ok(_gate) = this.gate.try_lock() else { return };

            // A session already running (a Mac window reopened) is simply reported again, whatever
            // the secret store says this moment.
            if let Some(account) = this.account() {
                this.listener.on_session_changed(SessionState::SignedIn { account });
                return;
            }
            this.listener.on_session_changed(SessionState::Restoring);
            let Some(stored) = this.load_session() else {
                this.listener.on_session_changed(SessionState::SignedOut { reason: None });
                return;
            };
            // A session without its keys here: the app's container went while the Keychain kept
            // the session (deleted and installed again), or this is another copy of the app that
            // shares the Keychain but not the container. Opening it would make new keys for a
            // device known by others, and every verification after would fail. It isn't touched
            // (it may be another copy's); signing in here makes a new device.
            if !crate::session::has_crypto_store(&this.config, &stored.folder).await {
                warn!("The saved session's encryption keys aren't here; not opening it");
                this.listener.on_session_changed(SessionState::SignedOut { reason: Some(SignOutReason::KeysChanged) });
                return;
            }
            let mut delay = std::time::Duration::from_secs(2);
            // Opening the stores can fail for a moment (the notification extension holding the
            // database, a busy disk): only give the session up after it keeps failing.
            let mut local_failures = 0;
            loop {
                // Signed out or in again elsewhere while waiting to retry: this session is over.
                if this.load_session().is_none_or(|s| s.folder != stored.folder) {
                    this.listener.on_session_changed(SessionState::SignedOut { reason: None });
                    return;
                }
                let restored = async {
                    let client = build_client(
                        &this.config,
                        Server::Url(&stored.homeserver_url),
                        &stored.folder,
                        &stored.passphrase,
                        Process::App,
                    )
                    .await?;
                    client.restore_session(stored.session.clone()).await?;
                    Ok::<_, XeniaError>(client)
                }
                .await;
                match restored {
                    // A sign-out came in while the stores opened: it ends this session instead.
                    Ok(_) if this.sign_out_requested.load(Ordering::Acquire) => return,
                    Ok(client) => {
                        if let Err(error) = this.activate(client, stored.clone()).await {
                            warn!("Couldn't start the restored session: {error}");
                            this.end_session(Some(SignOutReason::RestoreFailed), Ending::Keep).await;
                        }
                        return;
                    }
                    // A network problem is never a reason to throw the session (and its keys)
                    // away: wait and try again.
                    Err(XeniaError::ServerUnreachable) => {
                        this.listener.on_connection_changed(ConnectionState::Offline);
                        if !this.wait_to_retry(delay).await {
                            return;
                        }
                        delay = (delay * 2).min(std::time::Duration::from_secs(60));
                    }
                    Err(error) if local_failures < 3 => {
                        local_failures += 1;
                        warn!("Couldn't restore the session (attempt {local_failures}), trying again: {error}");
                        if !this.wait_to_retry(std::time::Duration::from_secs(1 << local_failures)).await {
                            return;
                        }
                    }
                    Err(error) => {
                        // Not today, but nothing is thrown away: a store that wouldn't open (held
                        // by another process, a full disk) may open next launch, and its keys are
                        // the only copy of older messages. Nor is the session ended on the server.
                        warn!("Couldn't restore the session; keeping it for next time: {error}");
                        this.end_session(Some(SignOutReason::RestoreFailed), Ending::Keep).await;
                        return;
                    }
                }
            }
        })
        .await
    }

    /// Checks what a typed server address offers, for the sign-in screen.
    pub(crate) async fn check_server(address: String) -> Result<ServerInfo> {
        run(async move {
            let client = Client::builder()
                .server_name_or_homeserver_url(crate::session::normalize_server(&address))
                .build()
                .await?;
            crate::session::require_secure(&client.homeserver())?;
            let login_types = client.matrix_auth().get_login_types().await?;
            let supports_password = login_types.flows.iter().any(|f| matches!(f, LoginType::Password(_)));
            let supports_web_login = login_types.flows.iter().any(|f| matches!(f, LoginType::Sso(_)));
            let supports_sliding_sync = client
                .available_sliding_sync_versions()
                .await
                .iter()
                .any(|v| matches!(v, matrix_sdk::sliding_sync::Version::Unstable));
            Ok(ServerInfo {
                homeserver_url: client.homeserver().to_string().trim_end_matches('/').to_owned(),
                supports_password,
                supports_web_login,
                supports_sliding_sync,
            })
        })
        .await
    }

    /// Signs in with a username (or full Matrix ID) and password.
    pub(crate) async fn sign_in(
        self: Arc<Self>,
        server: String,
        username: String,
        password: String,
    ) -> Result<Account> {
        let this = Arc::clone(&self);
        run(async move {
            // The app only offers signing in while signed out; getting here otherwise is a race
            // (a restore finishing, two sign-ins at once). Replacing the session would orphan
            // its device on the server, so the one already there stays.
            let Ok(_gate) = this.gate.try_lock() else {
                return Err(XeniaError::generic("a session is already starting"));
            };
            if this.account().is_some() {
                return Err(XeniaError::generic("already signed in"));
            }
            let folder = uuid::Uuid::new_v4().to_string();
            let passphrase = new_passphrase();
            let attempt = async {
                let client =
                    build_client(&this.config, Server::Typed(&server), &folder, &passphrase, Process::App).await?;
                let login_types = client.matrix_auth().get_login_types().await?;
                if !login_types.flows.iter().any(|f| matches!(f, LoginType::Password(_))) {
                    return Err(XeniaError::PasswordLoginUnsupported);
                }
                let username = username.trim();
                client
                    .matrix_auth()
                    .login_username(username, &password)
                    .initial_device_display_name(&this.config.device_name)
                    .send()
                    .await?;
                let session = client.matrix_auth().session().ok_or(XeniaError::NotSignedIn)?;
                // Only now, with the new session in hand, does one kept after a restore that
                // failed go (its device on the server, its stores and keys here): a wrong password
                // or a dropped connection must never cost the only copy of those keys.
                this.discard_saved_session().await;
                let stored = StoredSession {
                    session,
                    homeserver_url: client.homeserver().to_string(),
                    folder: folder.clone(),
                    passphrase: passphrase.clone(),
                };
                this.save_session(&stored)?;
                let signed_in = client.clone();
                let activated = this.activate(client, stored.clone()).await;
                if activated.is_err() {
                    // Signed in on the server but not here: end that session there too, now or
                    // when the network allows, rather than leave a device behind.
                    if signed_in.logout().await.is_err() {
                        this.add_pending_logout(stored.homeserver_url, stored.session);
                    }
                }
                activated
            }
            .await;
            if attempt.is_err() {
                // The session may already be saved; left behind, the next launch would restore
                // it into empty stores without its keys.
                if this.load_session().is_some_and(|s| s.folder == folder) {
                    this.delete_saved_session();
                }
                remove_stores(&this.config, &folder).await;
            }
            attempt
        })
        .await
    }

    /// Signs out: tells the server, then forgets the session and its stores on this device.
    pub(crate) async fn sign_out(self: Arc<Self>) {
        let this = Arc::clone(&self);
        run(async move {
            // Wait for any restore or sign-in to finish (a restore waiting to retry stops now),
            // so nothing deletes stores while they're being opened.
            this.sign_out_requested.store(true, Ordering::Release);
            this.sign_out_wakes.notify_waiters();
            let _gate = this.gate.lock().await;
            this.sign_out_requested.store(false, Ordering::Release);
            let current = this
                .active
                .read()
                .await
                .as_ref()
                .map(|a| (a.core.client.clone(), a.stored.clone(), Arc::clone(&a.sync)));
            if let Some((client, stored, sync)) = current {
                sync.stop().await;
                if let Err(error) = client.logout().await {
                    warn!("The logout request failed; clearing the session anyway: {error}");
                    // Offline, busy or failing: the server still has the session (and its
                    // pusher). Try again later, unless it already forgot the session.
                    if !is_session_gone(&XeniaError::from(error)) {
                        this.add_pending_logout(stored.homeserver_url, stored.session);
                    }
                }
            } else {
                this.discard_saved_session().await;
            }
            this.end_session(None, Ending::Forget).await;
        })
        .await
    }

    /// The signed-in account, if any.
    pub(crate) fn account(&self) -> Option<Account> {
        self.account.read_now().clone()
    }

    /// The app went to the background (iOS suspends it; sync stops cleanly first). Holds for a
    /// session restored or signed in later, until `resume`.
    pub(crate) async fn pause(&self) {
        let mut paused = self.paused.lock().await;
        *paused = true;
        let pause = self.pauses.fetch_add(1, Ordering::AcqRel) + 1;
        let running = self.active.read().await.as_ref().and_then(|a| {
            let parked = a.parked_index.locked().is_some();
            (!parked).then(|| (Arc::clone(&a.sync), Arc::clone(&a.core)))
        });
        let Some((sync, core)) = running else { return };
        run(async move { sync.stop().await }).await;
        // Parking waits for an index write to finish, which can take a while: `resume` must not
        // wait behind it.
        drop(paused);
        self.park_index(&core, pause).await;
    }

    /// Holds `core`'s search index while the app stays in the pause numbered `pause`.
    async fn park_index(&self, core: &Arc<Core>, pause: u64) {
        let client = core.client.clone();
        let parked = run(ParkedIndex::park(client)).await;
        let paused = self.paused.lock().await;
        if !*paused || self.pauses.load(Ordering::Acquire) != pause {
            return;
        }
        // The same session still: one signed out meanwhile took its index with it.
        if let Some(active) = self.active.read().await.as_ref()
            && Arc::ptr_eq(&active.core, core)
        {
            *active.parked_index.locked() = Some(parked);
        }
    }

    /// The app came back: sync picks up where it left off, and anything shared from another app
    /// meanwhile that the share extension handed over is sent.
    pub(crate) async fn resume(&self) {
        let mut paused = self.paused.lock().await;
        *paused = false;
        let active = self.active.read().await.as_ref().map(|a| {
            a.parked_index.locked().take();
            (Arc::clone(&a.sync), Arc::clone(&a.core))
        });
        if let Some((sync, core)) = active {
            let data_dir = self.config.data_dir.clone();
            run(async move {
                sync.start().await;
                crate::runtime::spawn(crate::share::send_handed_off(
                    core.client.clone(),
                    data_dir,
                    core.account_id.clone(),
                    core.user_id.clone(),
                ));
            })
            .await;
        }
    }

    /// Sends what the share extension handed over, now (the app heard it left something).
    /// Not while paused: `resume` sends it.
    pub(crate) async fn send_handed_off(&self) {
        if *self.paused.lock().await {
            return;
        }
        let core = self.active.read().await.as_ref().map(|a| Arc::clone(&a.core));
        if let Some(core) = core {
            crate::runtime::spawn(crate::share::send_handed_off(
                core.client.clone(),
                self.config.data_dir.clone(),
                core.account_id.clone(),
                core.user_id.clone(),
            ));
        }
    }

    // MARK: Conversation actions
    // Shared by the list's menus and swipes, the Mac menu bar and the info screen, so every
    // door does the same thing.

    /// Marks a conversation read (and clears a manual unread flag).
    pub(crate) async fn mark_read(&self, room_id: String) -> Result<()> {
        let room = self.sdk_room(&room_id).await?;
        let core = self.core().await?;
        let hub = self.hub().await?;
        run(async move {
            if room.is_marked_unread() {
                room.set_unread_flag(false).await?;
            }
            if let Some(event_id) = latest_event_id(&room).await {
                room.send_multiple_receipts(read_up_to(core.read_receipt(), event_id)).await?;
            }
            hub.refresh(&room_id);
            Ok(())
        })
        .await
    }

    /// Flags a conversation unread (or clears the flag).
    pub(crate) async fn set_marked_unread(&self, room_id: String, unread: bool) -> Result<()> {
        if !unread {
            return self.mark_read(room_id).await;
        }
        let room = self.sdk_room(&room_id).await?;
        let hub = self.hub().await?;
        run(async move {
            room.set_unread_flag(true).await?;
            hub.refresh(&room_id);
            Ok(())
        })
        .await
    }

    pub(crate) async fn set_favourite(&self, room_id: String, favourite: bool) -> Result<()> {
        let room = self.sdk_room(&room_id).await?;
        let hub = self.hub().await?;
        run(async move {
            room.set_is_favourite(favourite, None).await?;
            hub.refresh(&room_id);
            Ok(())
        })
        .await
    }

    /// Archives a conversation or brings it back. It's a room tag, so every device agrees.
    pub(crate) async fn set_archived(&self, room_id: String, archived: bool) -> Result<()> {
        let room = self.sdk_room(&room_id).await?;
        let hub = self.hub().await?;
        run(async move {
            let tag = TagName::from(ARCHIVED_TAG);
            if archived {
                room.set_tag(tag, TagInfo::new()).await?;
            } else {
                room.remove_tag(tag).await?;
            }
            hub.refresh(&room_id);
            Ok(())
        })
        .await
    }

    /// Moves a pin: saves its place among the others, so every device shows the same order.
    pub(crate) async fn set_favourite_order(&self, room_id: String, order: f64) -> Result<()> {
        let room = self.sdk_room(&room_id).await?;
        let hub = self.hub().await?;
        run(async move {
            room.set_is_favourite(true, Some(order)).await?;
            hub.refresh(&room_id);
            Ok(())
        })
        .await
    }

    pub(crate) async fn set_notification_mode(&self, room_id: String, mode: NotificationMode) -> Result<()> {
        let core = self.core().await?;
        let hub = self.hub().await?;
        run(async move {
            let settings = core.client.notification_settings().await;
            let id = RoomId::parse(&room_id)?;
            let result = match mode {
                NotificationMode::Mute => settings.set_room_notification_mode(&id, RoomNotificationMode::Mute).await,
                NotificationMode::MentionsOnly => {
                    settings.set_room_notification_mode(&id, RoomNotificationMode::MentionsAndKeywordsOnly).await
                }
                NotificationMode::AllMessages => {
                    settings.set_room_notification_mode(&id, RoomNotificationMode::AllMessages).await
                }
            };
            result.map_err(XeniaError::generic)?;
            hub.refresh(&room_id);
            Ok(())
        })
        .await
    }

    pub(crate) async fn leave(&self, room_id: String) -> Result<()> {
        let room = self.sdk_room(&room_id).await?;
        run(async move { room.leave().await.map_err(XeniaError::from) }).await
    }

    pub(crate) async fn accept_invite(&self, room_id: String) -> Result<()> {
        let room = self.sdk_room(&room_id).await?;
        run(async move { room.join().await.map_err(XeniaError::from) }).await
    }

    pub(crate) async fn decline_invite(&self, room_id: String) -> Result<()> {
        let room = self.sdk_room(&room_id).await?;
        run(async move { room.leave().await.map_err(XeniaError::from) }).await
    }

    /// Joins "#room:server" or "!id:server". Returns the room ID.
    pub(crate) async fn join(&self, address: String) -> Result<String> {
        let core = self.core().await?;
        run(async move {
            let address = address.trim();
            let id = RoomOrAliasId::parse(address).map_err(|_| XeniaError::NotFound)?;
            let via: Vec<_> = id.server_name().map(|s| vec![s.to_owned()]).unwrap_or_default();
            let room = core.client.join_room_by_id_or_alias(&id, &via).await?;
            Ok(room.room_id().to_string())
        })
        .await
    }

    /// Opens the existing chat with someone, or starts an encrypted one. Returns the room ID.
    pub(crate) async fn start_direct_chat(&self, user_id: String) -> Result<String> {
        let core = self.core().await?;
        run(async move {
            let user = UserId::parse(&user_id)?;
            if let Some(room) = core.client.get_dm_room(&user)
                && room.state() == RoomState::Joined
            {
                return Ok(room.room_id().to_string());
            }
            let room = core.client.create_dm(&user).await?;
            Ok(room.room_id().to_string())
        })
        .await
    }

    /// Creates an encrypted group with a name and people. Returns the room ID.
    pub(crate) async fn create_group(&self, name: String, user_ids: Vec<String>) -> Result<String> {
        let core = self.core().await?;
        run(async move {
            let invite: Vec<OwnedUserId> = user_ids.iter().filter_map(|u| UserId::parse(u).ok()).collect();
            let mut request = CreateRoomRequest::new();
            let name = name.trim();
            if !name.is_empty() {
                request.name = Some(name.to_owned());
            }
            request.invite = invite;
            request.is_direct = false;
            request.preset = Some(RoomPreset::PrivateChat);
            request.visibility = Visibility::Private;
            let encryption =
                InitialStateEvent::with_empty_state_key(RoomEncryptionEventContent::with_recommended_defaults());
            request.initial_state = vec![Raw::new(&encryption).map_err(XeniaError::generic)?.cast_unchecked()];
            let room = core.client.create_room(request).await?;
            Ok(room.room_id().to_string())
        })
        .await
    }

    pub(crate) async fn invite(&self, room_id: String, user_ids: Vec<String>) -> Result<()> {
        let room = self.sdk_room(&room_id).await?;
        run(async move {
            for user in user_ids {
                room.invite_user_by_id(&UserId::parse(&user)?).await?;
            }
            Ok(())
        })
        .await
    }

    pub(crate) async fn set_room_name(&self, room_id: String, name: String) -> Result<()> {
        let room = self.sdk_room(&room_id).await?;
        run(async move {
            room.set_name(name.trim().to_owned()).await?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn set_room_topic(&self, room_id: String, topic: String) -> Result<()> {
        let room = self.sdk_room(&room_id).await?;
        run(async move {
            room.set_room_topic(topic.trim()).await?;
            Ok(())
        })
        .await
    }

    /// Joined and invited members, sorted by name.
    pub(crate) async fn members(&self, room_id: String) -> Result<Vec<Member>> {
        let room = self.sdk_room(&room_id).await?;
        let me = self.core().await?.user_id.clone();
        run(async move {
            let members = room.members(matrix_sdk::RoomMemberships::JOIN | matrix_sdk::RoomMemberships::INVITE).await?;
            let mut out: Vec<Member> = members.iter().map(|m| member(m, &me)).collect();
            out.sort_by_key(|m| crate::text::normalize_for_search(&m.name));
            Ok(out)
        })
        .await
    }

    /// What my power level lets me change in the room.
    pub(crate) async fn my_powers(&self, room_id: String) -> Result<RoomPowers> {
        let room = self.sdk_room(&room_id).await?;
        run(async move { Ok(powers(&room.power_levels().await.map_err(matrix_sdk::Error::from)?, room.own_user_id())) })
            .await
    }

    /// Joined and invited members from the store, without loading them from the server.
    pub(crate) async fn known_members(&self, room_id: String) -> Option<Vec<Member>> {
        let room = self.sdk_room(&room_id).await.ok()?;
        let me = self.core().await.ok()?.user_id.clone();
        run(async move {
            let members =
                room.members_no_sync(matrix_sdk::RoomMemberships::JOIN | matrix_sdk::RoomMemberships::INVITE).await?;
            Ok::<_, XeniaError>(members.iter().map(|m| member(m, &me)).collect::<Vec<Member>>())
        })
        .await
        .ok()
    }

    /// People in the server's user directory.
    pub(crate) async fn search_people(&self, query: String) -> Result<Vec<Person>> {
        let core = self.core().await?;
        run(async move {
            let term = query.trim();
            if term.is_empty() {
                return Ok(Vec::new());
            }
            let response = core.client.search_users(term, 20).await?;
            Ok(response
                .results
                .into_iter()
                .filter(|u| u.user_id.as_str() != core.user_id)
                .map(|u| Person {
                    user_id: u.user_id.to_string(),
                    display_name: u.display_name,
                    avatar_url: u.avatar_url.map(|a| a.to_string()),
                })
                .collect())
        })
        .await
    }

    /// A person's profile, for a Matrix ID typed in full.
    pub(crate) async fn profile(&self, user_id: String) -> Result<Person> {
        let core = self.core().await?;
        run(async move {
            let user = UserId::parse(&user_id)?;
            let profile = core.client.account().fetch_user_profile_of(&user).await?;
            Ok(Person {
                user_id,
                display_name: profile.get("displayname").and_then(|v| v.as_str()).map(str::to_owned),
                avatar_url: profile.get("avatar_url").and_then(|v| v.as_str()).map(str::to_owned),
            })
        })
        .await
    }

    /// Public rooms on my server, matching `query`.
    pub(crate) async fn public_rooms_matching(&self, query: String) -> Result<Vec<DirectoryRoom>> {
        let core = self.core().await?;
        let joined: std::collections::HashSet<String> =
            self.room_snapshot().iter().filter(|r| !r.is_invite).map(|r| r.id.clone()).collect();
        run(async move {
            use matrix_sdk::ruma::{
                api::client::directory::get_public_rooms_filtered::v3::Request, directory::Filter, room::JoinRuleKind,
            };
            let mut request = Request::new();
            let mut filter = Filter::new();
            let term = query.trim();
            if !term.is_empty() {
                filter.generic_search_term = Some(term.to_owned());
            }
            request.filter = filter;
            request.limit = Some(50u32.into());
            let response = core.client.public_rooms_filtered(request).await?;
            Ok(response
                .chunk
                .into_iter()
                .map(|r| DirectoryRoom {
                    id: r.room_id.to_string(),
                    name: r
                        .name
                        .filter(|n| !n.trim().is_empty())
                        .or_else(|| r.canonical_alias.as_ref().map(|a| a.to_string()))
                        .unwrap_or_else(|| r.room_id.to_string()),
                    topic: r.topic.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()),
                    alias: r.canonical_alias.map(|a| a.to_string()),
                    avatar_url: r.avatar_url.map(|a| a.to_string()),
                    member_count: r.num_joined_members.into(),
                    is_joined: joined.contains(r.room_id.as_str()),
                    can_join: matches!(r.join_rule, JoinRuleKind::Public),
                })
                .collect())
        })
        .await
    }

    // MARK: Drafts

    /// Unsent text for a conversation or thread.
    pub(crate) async fn load_draft(&self, room_id: String, thread_root: Option<String>) -> Option<String> {
        let room = self.sdk_room(&room_id).await.ok()?;
        run(async move {
            let root = thread_root.as_deref().and_then(|r| matrix_sdk::ruma::EventId::parse(r).ok());
            room.load_composer_draft(root.as_deref()).await.ok().flatten().map(|d| d.plain_text)
        })
        .await
    }

    /// Keeps unsent text; empty text clears the draft.
    pub(crate) async fn save_draft(&self, room_id: String, thread_root: Option<String>, text: String) {
        let Ok(room) = self.sdk_room(&room_id).await else {
            return;
        };
        let hub = self.hub().await.ok();
        run(async move {
            let root = thread_root.as_deref().and_then(|r| matrix_sdk::ruma::EventId::parse(r).ok());
            let result = if text.trim().is_empty() {
                room.clear_composer_draft(root.as_deref()).await
            } else {
                room.save_composer_draft(
                    matrix_sdk::ComposerDraft {
                        plain_text: text.clone(),
                        html_text: None,
                        draft_type: matrix_sdk::ComposerDraftType::NewMessage,
                        attachments: Vec::new(),
                    },
                    root.as_deref(),
                )
                .await
            };
            if let Err(error) = result {
                warn!("Couldn't save a draft: {error}");
            }
            if root.is_none()
                && let Some(hub) = hub
            {
                hub.set_draft(&room_id, Some(text));
            }
        })
        .await
    }

    // MARK: Profile

    pub(crate) async fn set_display_name(&self, name: String) -> Result<()> {
        let core = self.core().await?;
        run(async move {
            core.client.account().set_display_name(Some(name.trim())).await.map_err(|error| {
                warn!("Couldn't change my display name: {error}");
                XeniaError::from(error).for_profile_change()
            })
        })
        .await?;
        // Rebuilds the summaries too, since mentions by name change with it.
        self.reload_profile().await;
        Ok(())
    }
}

impl MatrixAccount {
    /// The latest room list, empty while signed out.
    pub(crate) fn room_snapshot(&self) -> Arc<Vec<ConversationSummary>> {
        self.current_hub.read_now().as_ref().map(|hub| hub.snapshot()).unwrap_or_default()
    }

    pub(crate) fn account_id_ref(&self) -> &AccountId {
        &self.account_id
    }

    pub(crate) fn cache_dir(&self) -> String {
        self.config.cache_dir.clone()
    }

    pub(crate) async fn sync_service(&self) -> Option<Arc<SyncService>> {
        self.active.read().await.as_ref().map(|a| Arc::clone(&a.sync))
    }
}

fn powers(levels: &RoomPowerLevels, me: &UserId) -> RoomPowers {
    RoomPowers {
        rename: levels.user_can_send_state(me, StateEventType::RoomName),
        topic: levels.user_can_send_state(me, StateEventType::RoomTopic),
    }
}

fn member(m: &RoomMember, me: &str) -> Member {
    Member {
        user_id: m.user_id().to_string(),
        name: m
            .display_name()
            .map(str::to_owned)
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| m.user_id().to_string()),
        avatar_url: m.avatar_url().map(|a| a.to_string()),
        is_invited: matches!(m.membership(), matrix_sdk::ruma::events::room::member::MembershipState::Invite),
        is_admin: m.power_level() >= matrix_sdk::ruma::int!(50),
        is_you: m.user_id().as_str() == me,
    }
}

async fn latest_event_id(room: &matrix_sdk::Room) -> Option<matrix_sdk::ruma::OwnedEventId> {
    let (cache, _drop) = crate::rooms::event_cache(room).await?;
    let events = cache.events().await.ok()?;
    events.iter().rev().find_map(|e| e.event_id().map(ToOwned::to_owned))
}

fn parse_session(raw: &str) -> Option<StoredSession> {
    match serde_json::from_str(raw) {
        Ok(stored) => Some(stored),
        Err(error) => {
            warn!("The saved session couldn't be read: {error}");
            None
        }
    }
}

/// The server has already ended the session (signed out elsewhere, or the token is unknown), so
/// there's nothing left to sign out.
fn is_session_gone(error: &XeniaError) -> bool {
    match error {
        XeniaError::Generic { message } | XeniaError::Forbidden { message } => {
            message.to_lowercase().contains("m_unknown_token")
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn an_account_is_connected_once_the_server_has_sent_its_first_rooms() {
        assert_eq!(connection_of(&SyncState::Running, &RoomListState::Init), ConnectionState::Connecting);
        assert_eq!(connection_of(&SyncState::Running, &RoomListState::SettingUp), ConnectionState::Connected);
        assert_eq!(connection_of(&SyncState::Running, &RoomListState::Running), ConnectionState::Connected);
        assert_eq!(connection_of(&SyncState::Running, &RoomListState::Recovering), ConnectionState::Connecting);
        assert_eq!(connection_of(&SyncState::Offline, &RoomListState::Running), ConnectionState::Offline);
    }

    #[test]
    fn renaming_and_the_topic_follow_the_rooms_power_levels() {
        use matrix_sdk::ruma::{
            events::{TimelineEventType, room::power_levels::RoomPowerLevelsEventContent},
            int,
            room_version_rules::AuthorizationRules,
        };
        let me = OwnedUserId::try_from("@me:example.org").expect("user id");
        let mut content = RoomPowerLevelsEventContent::new(&AuthorizationRules::V1);
        content.state_default = int!(50);
        content.users.insert(me.clone(), int!(10));
        content.events.insert(TimelineEventType::RoomTopic, int!(0));
        let levels = RoomPowerLevels::new(content.clone().into(), &AuthorizationRules::V1, []);
        assert_eq!(powers(&levels, &me), RoomPowers { rename: false, topic: true });

        content.users.insert(me.clone(), int!(50));
        let levels = RoomPowerLevels::new(content.into(), &AuthorizationRules::V1, []);
        assert_eq!(powers(&levels, &me), RoomPowers { rename: true, topic: true });
    }

    #[test]
    fn reading_with_receipts_off_still_tells_my_own_devices() {
        let latest = OwnedEventId::try_from("$latest:localhost").expect("event id");
        let private = read_up_to(ReceiptType::ReadPrivate, latest.clone());
        assert_eq!(private.private_read_receipt.as_ref(), Some(&latest));
        assert_eq!(private.fully_read.as_ref(), Some(&latest));
        assert_eq!(private.public_read_receipt, None, "nobody else learns it");
        let public = read_up_to(ReceiptType::Read, latest.clone());
        assert_eq!(public.public_read_receipt.as_ref(), Some(&latest));
        assert_eq!(public.fully_read.as_ref(), Some(&latest));
        assert_eq!(public.private_read_receipt, None);
    }

    #[derive(Default)]
    struct Secrets(Mutex<HashMap<String, String>>);

    impl SecretStore for Secrets {
        fn load(&self, key: String) -> Option<String> {
            self.0.locked().get(&key).cloned()
        }
        fn save(&self, key: String, value: String) -> bool {
            self.0.locked().insert(key, value);
            true
        }
        fn delete(&self, key: String) {
            self.0.locked().remove(&key);
        }
    }

    pub(crate) struct Quiet;

    impl AccountEvents for Quiet {
        fn on_session_changed(&self, _: SessionState) {}
        fn on_account_changed(&self, _: Account) {}
        fn on_connection_changed(&self, _: ConnectionState) {}
        fn on_rooms_changed(&self, _: Arc<Vec<ConversationSummary>>, _: bool) {}
        fn on_incoming_message(&self, _: crate::notifications::IncomingMessage) {}
        fn on_encryption_changed(&self, _: crate::encryption::EncryptionStatus) {}
        fn on_verification_request(&self, _: crate::verification::VerificationPeer) {}
    }

    fn account_id() -> AccountId {
        AccountId::parse("00000000-0000-4000-8000-000000000001").expect("a UUID")
    }

    fn stored(folder: &str, token: &str) -> StoredSession {
        serde_json::from_value(serde_json::json!({
            "session": { "user_id": "@luke:x", "device_id": "DEVICE", "access_token": token },
            "homeserver_url": "http://x",
            "folder": folder,
            "passphrase": "secret",
        }))
        .expect("a stored session")
    }

    fn client_in(dir: &std::path::Path) -> Arc<MatrixAccount> {
        let config = ClientConfig {
            data_dir: dir.join("data").to_string_lossy().into_owned(),
            cache_dir: dir.join("cache").to_string_lossy().into_owned(),
            device_name: String::new(),
            user_agent: String::new(),
            default_server: String::new(),
            srv_resolver: None,
            index_dir: None,
        };
        MatrixAccount::new(
            account_id(),
            config,
            Arc::new(Secrets::default()),
            Arc::new(Quiet),
            DeviceSettings::default(),
        )
    }

    /// A client sharing its secret store with another copy of the app, which has since signed in
    /// as the session in "newer".
    fn client_after_another_sign_in() -> Arc<MatrixAccount> {
        let client = client_in(std::path::Path::new("/nonexistent"));
        client.save_session(&stored("newer", "new-token")).expect("saved");
        client
    }

    /// A session saved and given stores on disk but not running, as a restore that failed
    /// leaves it, plus a decrypted attachment.
    fn kept_session(dir: &std::path::Path) -> (Arc<MatrixAccount>, Vec<std::path::PathBuf>) {
        let client = client_in(dir);
        client.save_session(&stored("kept", "kept-token")).expect("saved");
        let paths = crate::session::store_paths(&client.config, "kept");
        let saved_files = crate::media::saved_files_dir(&client.config.cache_dir, &account_id());
        let leftovers = vec![paths.data, paths.cache, saved_files];
        for path in &leftovers {
            std::fs::create_dir_all(path).expect("a folder");
        }
        std::fs::write(leftovers[0].join("matrix-sdk-crypto.sqlite3"), b"").expect("its keys");
        (client, leftovers)
    }

    #[test]
    fn ending_an_older_session_leaves_a_newer_saved_one_alone() {
        let client = client_after_another_sign_in();
        client.forget_saved_session("older");
        assert_eq!(client.load_session().map(|s| s.folder), Some("newer".to_owned()));
        client.forget_saved_session("newer");
        assert!(client.load_session().is_none());
    }

    #[tokio::test]
    async fn signing_out_ends_a_kept_session_that_never_ran() {
        let dir = tempfile::tempdir().expect("a folder");
        let (client, leftovers) = kept_session(dir.path());
        client.clone().sign_out().await;
        assert!(client.load_session().is_none());
        assert!(leftovers.iter().all(|path| !path.exists()), "stores and decrypted files are gone");
        let pending: Vec<String> =
            client.pending_logouts().into_iter().map(|p| p.session.tokens.access_token).collect();
        assert_eq!(pending, ["kept-token"], "the server is told when it can be reached");
    }

    #[tokio::test]
    async fn a_failed_sign_in_keeps_the_kept_session_and_its_keys() {
        let dir = tempfile::tempdir().expect("a folder");
        let (client, leftovers) = kept_session(dir.path());
        // Nothing listens there, as when offline: the sign-in fails before any login.
        let result = client.clone().sign_in("http://127.0.0.1:9".into(), "luke".into(), "pw".into()).await;
        assert!(result.is_err());
        assert_eq!(client.load_session().map(|s| s.folder), Some("kept".to_owned()));
        assert!(leftovers.iter().all(|path| path.exists()), "its stores are still there");
        assert!(client.pending_logouts().is_empty(), "its device isn't signed out");
    }

    /// Restores the kept session against a server that isn't there, reporting the sync state.
    async fn restored_sync_state(pause_first: bool) -> Option<SyncState> {
        let dir = tempfile::tempdir().expect("a folder");
        let client = client_in(dir.path());
        let mut session = stored("kept", "kept-token");
        // Nothing listens there, as when offline.
        session.homeserver_url = "http://127.0.0.1:9".into();
        client.save_session(&session).expect("saved");
        open_stores(&client, &session).await;
        if pause_first {
            client.pause().await;
        }
        client.clone().restore().await;
        let sync = client.active.read().await.as_ref().map(|a| Arc::clone(&a.sync));
        let state = sync.as_ref().map(|s| s.state().get());
        if let Some(sync) = sync {
            sync.stop().await;
        }
        state
    }

    /// Opens a saved session's stores once, as signing in did, so its keys exist.
    async fn open_stores(client: &MatrixAccount, session: &StoredSession) {
        build_client(
            &client.config,
            Server::Url(&session.homeserver_url),
            &session.folder,
            &session.passphrase,
            Process::App,
        )
        .await
        .expect("stores open");
        assert!(crate::session::has_crypto_store(&client.config, &session.folder).await);
    }

    #[tokio::test]
    async fn a_session_whose_keys_are_not_here_is_never_opened() {
        // The Keychain has the session; this container has no keys for it (reinstalled, or
        // another copy of the app sharing the Keychain).
        let dir = tempfile::tempdir().expect("a folder");
        let client = client_in(dir.path());
        let mut session = stored("kept", "kept-token");
        session.homeserver_url = "http://127.0.0.1:9".into();
        client.save_session(&session).expect("saved");
        client.clone().restore().await;
        assert!(client.active.read().await.is_none(), "never opened over a fresh store");
        assert!(!crate::session::has_crypto_store(&client.config, "kept").await, "no new keys for its device");
        assert_eq!(client.load_session().map(|s| s.folder), Some("kept".to_owned()), "left for whoever has its keys");
        assert!(client.pending_logouts().is_empty(), "its device isn't signed out");
    }

    #[tokio::test]
    async fn signing_in_again_never_signs_out_another_copys_device() {
        let dir = tempfile::tempdir().expect("a folder");
        let client = client_in(dir.path());
        let mut session = stored("theirs", "their-token");
        session.homeserver_url = "http://127.0.0.1:9".into();
        client.save_session(&session).expect("saved");
        client.discard_saved_session().await;
        assert!(client.pending_logouts().is_empty(), "its stores are in another container");
        assert!(client.load_session().is_none());

        let mut session = stored("mine", "my-token");
        session.homeserver_url = "http://127.0.0.1:9".into();
        client.save_session(&session).expect("saved");
        open_stores(&client, &session).await;
        crate::session::mark_keys_changed(&client.config, "mine").await;
        client.discard_saved_session().await;
        let pending: Vec<_> = client.pending_logouts().into_iter().map(|p| p.session.tokens.access_token).collect();
        assert_eq!(pending, ["my-token"], "this copy's device whose keys changed is signed out");
    }

    #[tokio::test]
    async fn a_session_whose_keys_the_server_replaced_stays_closed() {
        let dir = tempfile::tempdir().expect("a folder");
        let client = client_in(dir.path());
        let mut session = stored("kept", "kept-token");
        session.homeserver_url = "http://127.0.0.1:9".into();
        client.save_session(&session).expect("saved");
        open_stores(&client, &session).await;
        crate::session::mark_keys_changed(&client.config, "kept").await;
        client.clone().restore().await;
        assert!(client.active.read().await.is_none(), "never used again");
        assert!(client.load_session().is_some(), "kept, so signing in again ends its device on the server");
    }

    #[tokio::test]
    async fn a_session_restored_in_the_background_waits_to_sync() {
        let state = restored_sync_state(true).await.expect("restored");
        assert!(matches!(state, SyncState::Idle), "not syncing while paused: {state:?}");
        let state = restored_sync_state(false).await.expect("restored");
        assert!(!matches!(state, SyncState::Idle), "syncing in front: {state:?}");
    }

    #[tokio::test]
    async fn coming_back_never_waits_for_a_pause_parking_the_index() {
        let dir = tempfile::tempdir().expect("a folder");
        let client = client_in(dir.path());
        let mut session = stored("kept", "kept-token");
        session.homeserver_url = "http://127.0.0.1:9".into();
        client.save_session(&session).expect("saved");
        open_stores(&client, &session).await;
        client.clone().restore().await;
        let (sync, index_client) = {
            let active = client.active.read().await;
            let active = active.as_ref().expect("restored");
            (Arc::clone(&active.sync), active.core.client.clone())
        };
        // An index write in progress: parking waits for it.
        let writing = index_client.search_index().lock().await;
        let pausing = tokio::spawn({
            let client = Arc::clone(&client);
            async move { client.pause().await }
        });
        while client.pauses.load(Ordering::Acquire) == 0 {
            tokio::task::yield_now().await;
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), client.resume())
            .await
            .expect("resumed while the pause waits for the index");
        drop(writing);
        pausing.await.expect("paused");
        let active = client.active.read().await;
        assert!(active.as_ref().is_some_and(|a| a.parked_index.locked().is_none()), "the stale park let go");
        drop(active);
        assert!(!matches!(sync.state().get(), SyncState::Idle), "syncing again");
        sync.stop().await;
    }

    #[test]
    fn the_list_reads_while_a_sign_in_or_out_holds_the_session() {
        use crate::account::tests::{MockServer, block_on_foreign, signed_in};
        let server = MockServer::start(|_, _| (404, r#"{"errcode":"M_UNRECOGNIZED","error":"no"}"#.to_owned()));
        let dir = tempfile::tempdir().expect("a folder");
        let account = client_in(dir.path());
        let core = Arc::new(Core {
            account_id: account_id(),
            client: signed_in(&server),
            user_id: "@me:localhost".into(),
            listener: Arc::new(Quiet),
            my_name: RwLock::default(),
            keywords: RwLock::default(),
            notification_context: Arc::default(),
            public_receipts: Arc::default(),
            show_membership: Arc::default(),
            threaded: Default::default(),
        });
        let hub = RoomListHub::new(core);
        *account.current_hub.write_now() = Some(Arc::clone(&hub));
        let held = block_on_foreign(account.active.write());
        assert!(Arc::ptr_eq(&account.room_snapshot(), &hub.snapshot()), "the hub's list, not an empty one");
        drop(held);
        *account.current_hub.write_now() = None;
        assert!(account.room_snapshot().is_empty());
    }

    #[test]
    fn an_accounts_session_lives_under_its_own_key_and_reads_the_old_one_until_moved() {
        let dir = tempfile::tempdir().expect("a folder");
        let config = ClientConfig {
            data_dir: dir.path().join("data").to_string_lossy().into_owned(),
            cache_dir: dir.path().join("cache").to_string_lossy().into_owned(),
            device_name: String::new(),
            user_agent: String::new(),
            default_server: String::new(),
            srv_resolver: None,
            index_dir: None,
        };
        let secrets = Arc::new(Secrets::default());
        let mine = MatrixAccount::new(
            account_id(),
            config.clone(),
            Arc::clone(&secrets) as Arc<dyn SecretStore>,
            Arc::new(Quiet),
            DeviceSettings::default(),
        );
        // The session from before accounts, in this account's folder.
        let legacy = serde_json::to_string(&stored(account_id().as_str(), "old")).unwrap();
        secrets.save(LEGACY_SESSION_KEY.to_owned(), legacy);
        assert_eq!(mine.load_session().map(|s| s.session.tokens.access_token), Some("old".into()));
        // Another account never reads it.
        let other_id = AccountId::parse("00000000-0000-4000-8000-000000000002").unwrap();
        let other = MatrixAccount::new(
            other_id.clone(),
            config,
            Arc::clone(&secrets) as Arc<dyn SecretStore>,
            Arc::new(Quiet),
            DeviceSettings::default(),
        );
        assert!(other.load_session().is_none());

        mine.save_session(&stored(account_id().as_str(), "new")).unwrap();
        assert!(secrets.load(session_key(&account_id())).is_some());
        assert_eq!(mine.load_session().map(|s| s.session.tokens.access_token), Some("new".into()));
        // Forgetting it forgets both copies, and nothing of the other account's.
        other.save_session(&stored("theirs", "theirs")).unwrap();
        mine.forget_saved_session(account_id().as_str());
        assert!(mine.load_session().is_none());
        assert!(secrets.load(LEGACY_SESSION_KEY.to_owned()).is_none());
        assert!(other.load_session().is_some());
    }

    #[test]
    fn refreshed_tokens_never_overwrite_a_newer_session() {
        let client = client_after_another_sign_in();
        client.save_refreshed_session(&stored("older", "refreshed"));
        assert_eq!(client.load_session().map(|s| s.session.tokens.access_token), Some("new-token".to_owned()));
        client.save_refreshed_session(&stored("newer", "refreshed"));
        assert_eq!(client.load_session().map(|s| s.session.tokens.access_token), Some("refreshed".to_owned()));
    }
}
