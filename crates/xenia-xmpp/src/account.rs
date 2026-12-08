//! [`XmppAccount`]: one signed-in XMPP account, its connection, its database and its events.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use jid::{BareJid, FullJid, ResourcePart};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{
    config::AccountConfig,
    connection::{Inbound, Link},
    error::{Result, XmppError},
    models::{Availability, ConnectionState, Occupant, ServerInfo, XmppEvent},
    store::{self, Store},
};

/// One device's presence.
#[derive(Debug, Clone)]
pub(crate) struct ResourcePresence {
    pub availability: Availability,
    pub status: Option<String>,
    pub priority: i8,
    /// Its entity capabilities (XEP-0115): `node`, and the verification string with its
    /// algorithm.
    pub caps: Option<crate::caps::CapsRef>,
}

/// What we know about a room while we're in it (or joining).
#[derive(Debug, Default)]
pub(crate) struct RoomState {
    pub nick: String,
    pub password: Option<String>,
    pub joined: bool,
    pub my_occupant_id: Option<String>,
    pub occupants: HashMap<String, Occupant>,
    /// Waits for the outcome of a join: our own presence (with whether the room was just
    /// created) or the error.
    pub joining: Option<oneshot::Sender<Result<bool>>>,
    /// Members-only and showing real addresses: OMEMO works here.
    pub private: bool,
    /// Members, admins and owners by real address (for OMEMO, so members who are away can read
    /// what was said from the archive).
    pub members: HashSet<BareJid>,
}

/// Session state that lives only in memory.
#[derive(Debug, Default)]
pub(crate) struct Runtime {
    pub presence: HashMap<BareJid, HashMap<String, ResourcePresence>>,
    pub rooms: HashMap<BareJid, RoomState>,
    pub server: ServerInfo,
    pub sm_enabled: bool,
    pub inactive: bool,
    pub own_availability: Option<(Availability, Option<String>)>,
    /// Outbox entries whose stanza is with the stream now.
    pub in_flight: HashSet<i64>,
    /// Read positions are about to be sent (`displayed::send_soon`).
    pub displayed_sending: bool,
    /// The OMEMO versions whose bundle is about to be published again
    /// (`omemo::republish_bundle_soon`).
    pub bundles_pending: HashSet<xenia_omemo::Version>,
    /// When device lists were last read again to vouch for a room sender's new device
    /// (`omemo::listed_by_its_account`).
    pub device_lists_checked: HashMap<BareJid, std::time::Instant>,
    /// Messages that failed to decrypt are about to be tried again (`chat::retry_decryptions_soon`).
    pub decryption_retry_due: bool,
    /// When this device last introduced itself to a contact whose messages weren't encrypted
    /// for it (`omemo::introduce`).
    pub introduced: HashMap<BareJid, std::time::Instant>,
    /// Why each group that should be joined isn't (`muc::rejoin_all`).
    pub room_errors: HashMap<BareJid, XmppError>,
    /// The own archive is being read back (`mam::backfill`).
    pub backfilling: bool,
    /// Own messages a room refused for coming too fast: how often, and when last
    /// (`chat::retry_rate_limited`).
    pub rate_limited: HashMap<i64, (u32, std::time::Instant)>,
}

pub(crate) struct Inner {
    pub config: AccountConfig,
    pub store: Store,
    pub link: Link,
    pub events: broadcast::Sender<XmppEvent>,
    pub runtime: Mutex<Runtime>,
    pub http: reqwest::Client,
    pub omemo: xenia_omemo::Omemo,
    pub resource: String,
    /// Delivery receipts and read markers go to the people I talk to (on by default).
    pub send_receipts: AtomicBool,
    /// Background work that writes to the stores, so a pause can wait for it.
    pub work: TaskTracker,
    /// Cancelled by a pause: tracked work stops at its next await, and work started meanwhile
    /// doesn't run.
    pub quiet: Mutex<CancellationToken>,
}

impl Inner {
    pub fn emit(&self, event: XmppEvent) {
        // No listener is fine: events are hints, the database has the truth.
        let _ = self.events.send(event);
    }

    pub fn rt(&self) -> std::sync::MutexGuard<'_, Runtime> {
        self.runtime.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn me(&self) -> &BareJid {
        &self.config.jid
    }

    pub fn allow_loopback_http(&self) -> bool {
        self.config.allow_plaintext_loopback
    }

    /// A room's saved password, from the secret store.
    pub fn room_password(&self, room: &BareJid) -> Option<String> {
        self.config.secrets.load(&self.config.room_password_key(room))
    }

    pub fn save_room_password(&self, room: &BareJid, password: &str) {
        if !self.config.secrets.save(&self.config.room_password_key(room), password) {
            tracing::warn!("the secret store refused a room password");
        }
    }

    pub fn sends_receipts(&self) -> bool {
        self.send_receipts.load(Ordering::Relaxed)
    }

    /// Where background work starts, so a pause can wait for it (or cut it short).
    pub fn spawner(&self) -> Spawner {
        let quiet = self.quiet.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        Spawner { work: self.work.clone(), quiet }
    }

    /// After a pause, background work may run again.
    fn wake(&self) {
        let mut quiet = self.quiet.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if quiet.is_cancelled() {
            *quiet = CancellationToken::new();
        }
    }
}

/// The OMEMO store's file name in the account folder.
const OMEMO_STORE: &str = "omemo.sqlite3";
/// Starts tracked background work: see [`Inner::spawner`].
pub(crate) struct Spawner {
    work: TaskTracker,
    quiet: CancellationToken,
}

impl Spawner {
    pub fn spawn<F>(self, work: F)
    where
        F: std::future::Future + Send + 'static,
    {
        let quiet = self.quiet;
        self.work.spawn(async move {
            tokio::select! {
                biased;
                () = quiet.cancelled() => {}
                _ = work => {}
            }
        });
    }
}

/// How long a pause waits for background work to stop at its next await.
const PAUSE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// How often OMEMO housekeeping runs (signed prekey rotation, prekey refills).
const OMEMO_MAINTENANCE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// One XMPP account: open it from its config, connect, and drive everything with async calls.
/// Events arrive on [`XmppAccount::subscribe`]; reads come from the local database.
///
/// All methods are safe to call from any task; none blocks the async runtime.
#[derive(Clone)]
pub struct XmppAccount {
    pub(crate) inner: Arc<Inner>,
}

impl std::fmt::Debug for XmppAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XmppAccount").field("jid", &self.inner.config.jid).finish_non_exhaustive()
    }
}

fn random_suffix() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_owned()
}

impl XmppAccount {
    /// Opens the account's database (creating it on first use). Nothing touches the network
    /// until [`connect`](Self::connect) or [`start`](Self::start).
    pub async fn open(config: AccountConfig) -> Result<Self> {
        if config.jid.node().is_none() {
            return Err(XmppError::invalid("the address needs a user name"));
        }
        std::fs::create_dir_all(&config.data_dir).map_err(|e| XmppError::Storage { message: e.to_string() })?;
        let store = Store::open(&config.data_dir.join("xmpp.sqlite3")).await?;
        let omemo = xenia_omemo::Omemo::open(config.data_dir.join(OMEMO_STORE), config.jid.clone())
            .await
            .map_err(|e| XmppError::Storage { message: e.to_string() })?;
        if let Some(since) = omemo.created_at() {
            let since_ms = since.saturating_mul(1000);
            store.call(move |c| store::note_device_since(c, since_ms).map(|_| ())).await?;
        }
        // The resource stays the same across launches, so the server can recognise this device
        // (and offline messages and carbons follow it).
        let tag = crate::limits::clean_line(&config.resource_tag, 32).unwrap_or_else(|| "xenia".into());
        let resource = match store.call(|c| store::meta_get(c, "resource")).await? {
            Some(resource) => resource,
            None => {
                let resource = format!("{tag}.{}", random_suffix());
                let saved = resource.clone();
                store.call(move |c| store::meta_set(c, "resource", Some(&saved))).await?;
                resource
            }
        };
        let resource_part = ResourcePart::new(&resource).map_err(XmppError::from)?;
        let identity = FullJid::from_parts(config.jid.node(), config.jid.domain(), &resource_part);
        let (inbound_tx, inbound_rx) = mpsc::channel(256);
        let link = Link::new(config.clone(), identity, inbound_tx)?;
        let http = crate::upload::http_client(&config, link.tls())?;
        let (events, _) = broadcast::channel(1024);
        let inner = Arc::new(Inner {
            config,
            store,
            link,
            events,
            runtime: Mutex::new(Runtime::default()),
            http,
            omemo,
            resource,
            send_receipts: AtomicBool::new(true),
            work: TaskTracker::new(),
            quiet: Mutex::new(CancellationToken::new()),
        });
        tokio::spawn(run_handler(Arc::downgrade(&inner), inbound_rx));
        tokio::spawn(forward_connection_state(Arc::downgrade(&inner), inner.link.watch_state()));
        tokio::spawn(check_rooms_periodically(Arc::downgrade(&inner)));
        tokio::spawn(maintain_omemo_periodically(Arc::downgrade(&inner)));
        Ok(Self { inner })
    }

    /// The account's address.
    pub fn jid(&self) -> &BareJid {
        &self.inner.config.jid
    }

    /// This device's resource.
    pub fn resource(&self) -> &str {
        &self.inner.resource
    }

    /// Saves the password in the host's secret store (never in the database). A connection
    /// waiting after a wrong password tries again.
    pub fn set_password(&self, password: &str) -> Result<()> {
        if password.is_empty() {
            return Err(XmppError::invalid("empty password"));
        }
        if !self.inner.config.secrets.save(&self.inner.config.password_key(), password) {
            return Err(XmppError::Storage { message: "the secret store refused the password".into() });
        }
        self.inner.link.poke();
        Ok(())
    }

    /// Events: connection changes, roster, conversations, messages, typing, rooms. A slow
    /// listener that lags behind gets `RecvError::Lagged` and should re-read what it shows.
    pub fn subscribe(&self) -> broadcast::Receiver<XmppEvent> {
        self.inner.events.subscribe()
    }

    pub fn connection_state(&self) -> ConnectionState {
        self.inner.link.state()
    }

    /// The connection state as a value to watch.
    pub fn watch_connection(&self) -> watch::Receiver<ConnectionState> {
        self.inner.link.watch_state()
    }

    /// Starts connecting in the background (at launch with a saved account).
    pub fn start(&self) {
        self.inner.wake();
        self.inner.link.start();
    }

    /// Connects and waits for the first attempt: `Ok` once online, or why the first attempt
    /// failed (wrong password, untrusted certificate, unreachable). After a transient failure
    /// retries continue in the background.
    pub async fn connect(&self) -> Result<()> {
        self.inner.wake();
        self.inner.link.connect().await
    }

    /// Goes offline cleanly: our presence goes, the session ends, nothing reconnects.
    pub async fn disconnect(&self) {
        if self.inner.link.state().is_connected() {
            let unavailable = xmpp_parsers::presence::Presence::unavailable();
            let _ = self.inner.link.send(unavailable).await;
        }
        self.inner.link.stop().await;
        let rooms: Vec<BareJid> = {
            let mut rt = self.inner.rt();
            rt.presence.clear();
            rt.in_flight.clear();
            rt.rooms.drain().map(|(room, _)| room).collect()
        };
        for room in rooms {
            let jid = room.to_string();
            let _ = self
                .inner
                .store
                .call(move |c| store::set_conversation_fields(c, &jid, None, None, None, Some(false)))
                .await;
        }
    }

    /// The app is going to the background: drop the connection but keep the session resumable
    /// (XEP-0198), so [`resume`](Self::resume) within the server's window loses nothing.
    ///
    /// Returns once nothing writes to the stores any more: iOS kills an app suspended in the
    /// middle of a write to a shared container.
    pub async fn pause(&self) {
        let inner = &self.inner;
        inner.link.pause();
        inner.quiet.lock().unwrap_or_else(std::sync::PoisonError::into_inner).cancel();
        inner.work.close();
        if tokio::time::timeout(PAUSE_WAIT, inner.work.wait()).await.is_err() {
            tracing::warn!("background work was still running when the account paused");
        }
        inner.work.reopen();
        // Work cut short leaves these set; nothing runs now to clear them.
        {
            let mut rt = inner.rt();
            rt.displayed_sending = false;
            rt.bundles_pending.clear();
            rt.decryption_retry_due = false;
            rt.in_flight.clear();
        }
        // Both stores run jobs in order: these come back once the writes queued before them are done.
        if let Err(error) = inner.store.call(|_| Ok(())).await {
            tracing::debug!(%error, "the store had closed");
        }
        inner.omemo.flush().await;
    }

    /// The app is back: reconnect (resuming the session when the server still has it).
    pub fn resume(&self) {
        self.inner.wake();
        self.inner.link.resume();
    }

    /// The device's network changed (NWPathMonitor): reconnect now if down, and check a live
    /// connection still works.
    pub fn network_changed(&self) {
        self.inner.link.network_changed();
    }

    /// Whether someone is looking at the app (XEP-0352): while inactive the server holds back
    /// presence and other unimportant traffic.
    pub fn set_active(&self, active: bool) {
        self.inner.rt().inactive = !active;
        if self.inner.link.state().is_connected() {
            send_csi(&self.inner, active);
        }
    }

    /// Whether the people I talk to learn that I got their messages (XEP-0184 receipts) and read
    /// them (XEP-0333 markers). Off, conversations are still marked read here.
    pub fn set_send_receipts(&self, enabled: bool) {
        self.inner.send_receipts.store(enabled, Ordering::Relaxed);
    }

    pub fn sends_receipts(&self) -> bool {
        self.inner.sends_receipts()
    }

    /// What the server offers, as discovered on the last connect.
    pub fn server_info(&self) -> ServerInfo {
        self.inner.rt().server.clone()
    }

    /// Checks the server answers (XEP-0199).
    pub async fn ping(&self) -> Result<()> {
        let ping = minidom::Element::from(xmpp_parsers::ping::Ping);
        self.inner.link.iq_get(None, ping).await.map(|_| ())
    }

    /// Cuts the TCP connection without a goodbye, like a lost network. For tests of resumption.
    #[doc(hidden)]
    pub fn simulate_connection_loss(&self) {
        self.inner.link.drop_transport_for_tests();
    }

    /// Sends any stanza as is. For tests that play a misbehaving peer.
    #[doc(hidden)]
    pub async fn send_raw_for_tests(&self, stanza: minidom::Element) -> Result<()> {
        let stanza = tokio_xmpp::Stanza::try_from(stanza).map_err(|_| XmppError::invalid("not a stanza"))?;
        self.inner.link.send(stanza).await.map(|_| ())
    }

    /// Signs out: disconnects, forgets the password and room passwords, and deletes the
    /// account's local data, the OMEMO keys included.
    pub async fn sign_out(self) -> Result<()> {
        self.disconnect().await;
        let config = &self.inner.config;
        config.secrets.delete(&config.password_key());
        if let Ok(rooms) = self.inner.store.call(store::room_jids).await {
            for room in rooms.iter().filter_map(|r| BareJid::new(r).ok()) {
                config.secrets.delete(&config.room_password_key(&room));
                config.secrets.delete(&config.invite_password_key(&room));
            }
        }
        if let Err(error) = self.inner.omemo.clone().close().await {
            tracing::debug!(%error, "OMEMO store already closed");
        }
        let dir = config.data_dir.clone();
        drop(self);
        tokio::fs::remove_dir_all(&dir)
            .await
            .or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
            .map_err(|e| XmppError::Storage { message: e.to_string() })
    }
}

pub(crate) fn send_csi(inner: &Inner, active: bool) {
    if !inner.rt().server.features.iter().any(|f| f == xmpp_parsers::ns::CSI) {
        return;
    }
    let element: minidom::Element =
        if active { xmpp_parsers::csi::Active.into() } else { xmpp_parsers::csi::Inactive.into() };
    inner.link.send_nonza(&element);
}

async fn forward_connection_state(inner: Weak<Inner>, mut state: watch::Receiver<ConnectionState>) {
    loop {
        let current = state.borrow_and_update().clone();
        match inner.upgrade() {
            Some(inner) => inner.emit(XmppEvent::ConnectionChanged(current)),
            None => return,
        }
        if state.changed().await.is_err() {
            return;
        }
    }
}

/// XEP-0410 recommends checking now and then that rooms still have us, since a room's
/// restart doesn't tell its occupants.
async fn check_rooms_periodically(inner: Weak<Inner>) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(15 * 60));
    interval.tick().await;
    loop {
        interval.tick().await;
        let Some(inner) = inner.upgrade() else { return };
        if inner.link.state().is_connected() {
            let _busy = inner.work.token();
            crate::muc::self_ping_all(&inner).await;
        }
    }
}

/// OMEMO housekeeping about daily (the connect after a long pause also runs it).
async fn maintain_omemo_periodically(inner: Weak<Inner>) {
    let mut interval = tokio::time::interval(OMEMO_MAINTENANCE);
    interval.tick().await;
    loop {
        interval.tick().await;
        let Some(inner) = inner.upgrade() else { return };
        if inner.link.state().is_connected() {
            let _busy = inner.work.token();
            if let Err(error) = crate::omemo::maintain(&inner).await {
                tracing::info!(%error, "OMEMO housekeeping failed");
            }
        }
    }
}

async fn run_handler(inner: Weak<Inner>, mut inbound: mpsc::Receiver<Inbound>) {
    while let Some(item) = inbound.recv().await {
        let Some(inner) = inner.upgrade() else { return };
        // Busy until the queue is empty: a pause waits for what arrived before the cut.
        let _busy = inner.work.token();
        crate::handler::handle(&inner, item).await;
        while let Ok(item) = inbound.try_recv() {
            crate::handler::handle(&inner, item).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    fn spawner(work: &TaskTracker, quiet: &CancellationToken) -> Spawner {
        Spawner { work: work.clone(), quiet: quiet.clone() }
    }

    #[tokio::test]
    async fn a_pause_cuts_waiting_work_short_and_waits_for_it() {
        let (work, quiet) = (TaskTracker::new(), CancellationToken::new());
        let finished = Arc::new(AtomicUsize::new(0));
        let done = Arc::clone(&finished);
        spawner(&work, &quiet).spawn(async move {
            std::future::pending::<()>().await;
            done.fetch_add(1, Ordering::SeqCst);
        });
        quiet.cancel();
        work.close();
        tokio::time::timeout(std::time::Duration::from_secs(1), work.wait()).await.expect("stops at its next await");
        assert_eq!(finished.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn work_started_while_paused_never_runs() {
        let (work, quiet) = (TaskTracker::new(), CancellationToken::new());
        quiet.cancel();
        let ran = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ran);
        spawner(&work, &quiet).spawn(async move {
            tokio::task::yield_now().await;
            flag.store(true, Ordering::SeqCst);
        });
        work.close();
        work.wait().await;
        assert!(!ran.load(Ordering::SeqCst));
    }
}
