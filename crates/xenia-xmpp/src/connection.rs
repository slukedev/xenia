//! The connection: tokio-xmpp's stanza stream (XEP-0198 acks and resumption) fed by our own
//! reconnector, which owns backoff, pausing, network changes and fatal failures.
//!
//! One I/O task owns the stream. Everything else talks to it through a channel: sending never
//! waits on receiving, and IQ answers and archive results are routed in the order they arrive.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use jid::{BareJid, FullJid, Jid};
use minidom::Element;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;
use tokio_xmpp::{
    Stanza,
    parsers::{iq::Iq, mam, message::Message, ns, stream_features::StreamFeatures},
    stanzastream::{
        Event as StreamEvent, StanzaStage, StanzaState, StanzaStream, StanzaToken, StreamEvent as Lifecycle,
    },
    xmlstream::Timeouts as StreamTimeouts,
};

use crate::{
    config::AccountConfig,
    error::{Result, XmppError},
    models::ConnectionState,
    tls::TlsConfigs,
    transport::{NonzaQueue, SecureConnector, establish},
};

/// What the connection tells the account.
#[derive(Debug)]
pub(crate) enum Inbound {
    /// Bound and ready. `resumed` means nothing was lost since the last `Online`.
    Online {
        bound: FullJid,
        features: Box<StreamFeatures>,
        resumed: bool,
    },
    Stanza(Box<Stanza>),
}

/// One archive result, already checked to come from the archive we asked.
pub(crate) type MamItem = (String, Box<xmpp_parsers::forwarding::Forwarded>);

enum Command {
    Send(Box<Stanza>, oneshot::Sender<StanzaToken>),
    Close(oneshot::Sender<()>),
}

#[derive(Debug, Clone, Default)]
struct Control {
    paused: bool,
    /// Bumped to cut a backoff or a fatal wait short.
    poke: u64,
}

/// Why a request failed: the other side's error, kept whole, or our side.
#[derive(Debug)]
pub(crate) enum IqFailure {
    Stanza(Box<xmpp_parsers::stanza_error::StanzaError>),
    Local(XmppError),
}

impl IqFailure {
    pub fn into_error(self) -> XmppError {
        match self {
            Self::Stanza(error) => XmppError::from_stanza_error(&error),
            Self::Local(error) => error,
        }
    }
}

type IqAnswer = std::result::Result<Option<Element>, IqFailure>;

struct PendingIq {
    to: Option<Jid>,
    tx: oneshot::Sender<IqAnswer>,
}

struct MamRoute {
    archive: Option<BareJid>,
    tx: mpsc::UnboundedSender<MamItem>,
}

pub(crate) struct Shared {
    config: AccountConfig,
    tls: TlsConfigs,
    identity: FullJid,
    state: watch::Sender<ConnectionState>,
    control: watch::Sender<Control>,
    kill: Mutex<CancellationToken>,
    nonzas: Mutex<NonzaQueue>,
    commands: Mutex<Option<mpsc::UnboundedSender<Command>>>,
    pending_iqs: Mutex<HashMap<String, PendingIq>>,
    mam_routes: Mutex<HashMap<String, MamRoute>>,
    first_outcome: Mutex<Vec<oneshot::Sender<Result<()>>>>,
    bound: Mutex<Option<FullJid>>,
    inbound: mpsc::Sender<Inbound>,
    stability: Mutex<Stability>,
}

/// How long a connection must stay up before its drop counts as a fresh start rather than one
/// more failed attempt (a server that kicks us right after binding, e.g. a resource conflict).
const STABLE_AFTER: Duration = Duration::from_secs(30);

/// Backoff that lasts across connections, so short-lived ones keep backing off.
#[derive(Debug, Default)]
struct Stability {
    attempt: u32,
    connected_at: Option<Instant>,
}

impl Stability {
    /// Called when the stream asks for a new connection: the delay before trying, if the last
    /// one didn't stay up long enough.
    fn on_drop(&mut self, now: Instant, max: Duration) -> Option<Duration> {
        match self.connected_at.take() {
            Some(at) if now.saturating_duration_since(at) >= STABLE_AFTER => {
                self.attempt = 0;
                None
            }
            Some(_) => Some(self.next_delay(max)),
            None => None,
        }
    }

    fn next_delay(&mut self, max: Duration) -> Duration {
        let delay = backoff(self.attempt, max);
        self.attempt = self.attempt.saturating_add(1);
        delay
    }
}

/// The account's connection. Cheap to clone.
#[derive(Clone)]
pub(crate) struct Link(Arc<Shared>);

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A panic elsewhere while holding one of these small locks leaves plain data behind.
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Exponential backoff from 1 s, capped, with up to 50% random jitter so a server restart
/// doesn't get every client back in the same second.
pub(crate) fn backoff(attempt: u32, max: Duration) -> Duration {
    let base = Duration::from_secs(1).saturating_mul(1u32 << attempt.min(16)).min(max);
    let jitter = (uuid::Uuid::new_v4().as_u128() % 1000) as u32;
    base + base.mul_f64(f64::from(jitter) / 2000.0)
}

impl Link {
    pub fn new(config: AccountConfig, identity: FullJid, inbound: mpsc::Sender<Inbound>) -> Result<Self> {
        let tls = TlsConfigs::new(&config.trust)?;
        let (state, _) = watch::channel(ConnectionState::Disconnected);
        let (control, _) = watch::channel(Control::default());
        Ok(Self(Arc::new(Shared {
            config,
            tls,
            identity,
            state,
            control,
            kill: Mutex::new(CancellationToken::new()),
            nonzas: Mutex::new(NonzaQueue::default()),
            commands: Mutex::new(None),
            pending_iqs: Mutex::new(HashMap::new()),
            mam_routes: Mutex::new(HashMap::new()),
            first_outcome: Mutex::new(Vec::new()),
            bound: Mutex::new(None),
            inbound,
            stability: Mutex::new(Stability::default()),
        })))
    }

    pub fn tls(&self) -> &TlsConfigs {
        &self.0.tls
    }

    pub fn state(&self) -> ConnectionState {
        self.0.state.borrow().clone()
    }

    pub fn watch_state(&self) -> watch::Receiver<ConnectionState> {
        self.0.state.subscribe()
    }

    fn set_state(&self, state: ConnectionState) {
        self.0.state.send_if_modified(|current| {
            let changed = *current != state;
            *current = state;
            changed
        });
    }

    fn report_first(&self, outcome: Result<()>) {
        for waiter in lock(&self.0.first_outcome).drain(..) {
            let _ = waiter.send(outcome.clone());
        }
    }

    /// Starts connecting in the background; does nothing if a stream is already running.
    pub fn start(&self) {
        let mut commands = lock(&self.0.commands);
        if commands.as_ref().is_some_and(|tx| !tx.is_closed()) {
            return;
        }
        self.0.control.send_modify(|c| c.paused = false);
        self.set_state(ConnectionState::Connecting);
        let weak = Arc::downgrade(&self.0);
        let reconnector =
            Box::new(move |_location: Option<String>, slot: oneshot::Sender<tokio_xmpp::stanzastream::Connection>| {
                tokio::spawn(reconnect(weak.clone(), slot));
            });
        let stream = StanzaStream::new(reconnector, 64);
        let (tx, rx) = mpsc::unbounded_channel();
        *commands = Some(tx);
        tokio::spawn(run_io(Arc::downgrade(&self.0), stream, rx));
    }

    /// Starts connecting and waits for the first attempt's outcome. A transient failure is
    /// returned too, while retries continue in the background.
    pub async fn connect(&self) -> Result<()> {
        if self.state().is_connected() {
            return Ok(());
        }
        let (tx, rx) = oneshot::channel();
        lock(&self.0.first_outcome).push(tx);
        self.poke();
        self.start();
        rx.await.map_err(|_| XmppError::NotConnected)?
    }

    /// Closes the stream cleanly and stops reconnecting.
    pub async fn stop(&self) {
        let commands = lock(&self.0.commands).take();
        if let Some(commands) = commands {
            let (tx, rx) = oneshot::channel();
            if commands.send(Command::Close(tx)).is_ok() {
                let _ = tokio::time::timeout(Duration::from_secs(10), rx).await;
            }
        }
        self.fail_pending(XmppError::NotConnected);
        *lock(&self.0.bound) = None;
        *lock(&self.0.stability) = Stability::default();
        self.set_state(ConnectionState::Disconnected);
    }

    fn cut_transport(&self) {
        // We cut it ourselves (pause, network change): reconnecting isn't a sign of a bad server.
        lock(&self.0.stability).connected_at = None;
        let token = std::mem::take(&mut *lock(&self.0.kill));
        token.cancel();
    }

    /// Cuts a backoff or a wait after a fatal failure short (a new password was saved).
    pub fn poke(&self) {
        self.0.control.send_modify(|c| c.poke = c.poke.wrapping_add(1));
    }

    /// Goes offline (app in the background), keeping the session resumable for when
    /// [`Link::resume`] comes soon enough.
    pub fn pause(&self) {
        self.0.control.send_modify(|c| c.paused = true);
        self.cut_transport();
        self.set_state(ConnectionState::Paused);
    }

    pub fn resume(&self) {
        self.0.control.send_modify(|c| {
            c.paused = false;
            c.poke = c.poke.wrapping_add(1);
        });
        if !self.state().is_connected() {
            self.start();
        }
    }

    /// The device's network changed: retry right away if we're down, and check a live
    /// connection still works (it often silently doesn't after a switch).
    pub fn network_changed(&self) {
        self.poke();
        if self.state().is_connected() {
            let link = self.clone();
            tokio::spawn(async move {
                let ping = Element::builder("ping", ns::PING).build();
                let timeout = link.0.config.timeouts.dead_after.min(Duration::from_secs(10));
                if let Err(XmppError::Timeout | XmppError::NotConnected) = link.iq_get_with(None, ping, timeout).await {
                    tracing::debug!("connection didn't survive the network change");
                    link.cut_transport();
                }
            });
        }
    }

    /// Drops the TCP connection without telling the server, as a network loss would.
    pub fn drop_transport_for_tests(&self) {
        self.cut_transport();
    }

    fn command_sender(&self) -> Result<mpsc::UnboundedSender<Command>> {
        lock(&self.0.commands).clone().ok_or(XmppError::NotConnected)
    }

    /// Queues a stanza for the stream (it waits there through reconnects) and returns its
    /// transmission token.
    pub async fn send(&self, stanza: impl Into<Stanza>) -> Result<StanzaToken> {
        let (tx, rx) = oneshot::channel();
        self.command_sender()?.send(Command::Send(Box::new(stanza.into()), tx)).map_err(|_| XmppError::NotConnected)?;
        rx.await.map_err(|_| XmppError::NotConnected)
    }

    /// Sends without waiting for the stream to take it.
    pub fn send_now(&self, stanza: impl Into<Stanza>) {
        let (tx, _) = oneshot::channel();
        if let Ok(commands) = self.command_sender() {
            let _ = commands.send(Command::Send(Box::new(stanza.into()), tx));
        }
    }

    /// Writes a nonza between stanzas of the current connection. A ping follows it so the
    /// stream has something to write even when idle.
    pub fn send_nonza(&self, element: &Element) {
        if !self.state().is_connected() {
            return;
        }
        let bytes = crate::util::to_xml(element).into_bytes();
        lock(&self.0.nonzas).lock().unwrap_or_else(std::sync::PoisonError::into_inner).push_back(bytes);
        let ping = Iq::from_get(format!("nonza-{}", uuid::Uuid::new_v4()), xmpp_parsers::ping::Ping);
        self.send_now(ping);
    }

    fn ensure_usable(&self) -> Result<()> {
        match self.state() {
            ConnectionState::Disconnected | ConnectionState::Failed(_) | ConnectionState::Paused => {
                Err(XmppError::NotConnected)
            }
            _ => Ok(()),
        }
    }

    async fn iq(&self, to: Option<Jid>, get: bool, payload: Element, timeout: Duration) -> Result<Option<Element>> {
        self.iq_raw(to, get, payload, timeout).await.map_err(IqFailure::into_error)
    }

    /// A get request whose error answer is kept whole.
    pub async fn iq_get_raw(&self, to: Option<Jid>, payload: impl Into<Element>) -> IqAnswer {
        self.iq_raw(to, true, payload.into(), self.0.config.timeouts.request).await
    }

    /// A set request whose error answer is kept whole (for PEP preconditions).
    pub async fn iq_set_raw(&self, to: Option<Jid>, payload: impl Into<Element>) -> IqAnswer {
        self.iq_raw(to, false, payload.into(), self.0.config.timeouts.request).await
    }

    async fn iq_raw(&self, to: Option<Jid>, get: bool, payload: Element, timeout: Duration) -> IqAnswer {
        self.ensure_usable().map_err(IqFailure::Local)?;
        let id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        lock(&self.0.pending_iqs).insert(id.clone(), PendingIq { to: to.clone(), tx });
        let iq = if get {
            Iq::Get { from: None, to, id: id.clone(), payload }
        } else {
            Iq::Set { from: None, to, id: id.clone(), payload }
        };
        if let Err(error) = self.send(iq).await {
            lock(&self.0.pending_iqs).remove(&id);
            return Err(IqFailure::Local(error));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(IqFailure::Local(XmppError::NotConnected)),
            Err(_) => {
                lock(&self.0.pending_iqs).remove(&id);
                Err(IqFailure::Local(XmppError::Timeout))
            }
        }
    }

    pub async fn iq_get(&self, to: Option<Jid>, payload: impl Into<Element>) -> Result<Option<Element>> {
        self.iq(to, true, payload.into(), self.0.config.timeouts.request).await
    }

    pub async fn iq_get_with(
        &self,
        to: Option<Jid>,
        payload: impl Into<Element>,
        timeout: Duration,
    ) -> Result<Option<Element>> {
        self.iq(to, true, payload.into(), timeout).await
    }

    pub async fn iq_set(&self, to: Option<Jid>, payload: impl Into<Element>) -> Result<Option<Element>> {
        self.iq(to, false, payload.into(), self.0.config.timeouts.request).await
    }

    /// Registers where results for archive query `query_id` go; `archive` is the room queried,
    /// or `None` for our own archive. Results from anyone else are dropped.
    pub fn route_mam(&self, query_id: &str, archive: Option<BareJid>) -> mpsc::UnboundedReceiver<MamItem> {
        let (tx, rx) = mpsc::unbounded_channel();
        lock(&self.0.mam_routes).insert(query_id.to_owned(), MamRoute { archive, tx });
        rx
    }

    pub fn unroute_mam(&self, query_id: &str) {
        lock(&self.0.mam_routes).remove(query_id);
    }

    fn fail_pending(&self, error: XmppError) {
        let pending: Vec<PendingIq> = lock(&self.0.pending_iqs).drain().map(|(_, p)| p).collect();
        for p in pending {
            let _ = p.tx.send(Err(IqFailure::Local(error.clone())));
        }
    }

    /// Delivers an IQ answer to whoever waits for it, if it comes from where we sent the
    /// request. Anything else goes back to the caller.
    fn resolve_iq(&self, iq: Iq) -> Option<Iq> {
        let (id, from) = match &iq {
            Iq::Result { id, from, .. } | Iq::Error { id, from, .. } => (id.clone(), from.clone()),
            _ => return Some(iq),
        };
        let own = self.0.config.jid.clone();
        let mut pending = lock(&self.0.pending_iqs);
        let Some(waiting) = pending.get(&id) else { return Some(iq) };
        let expected = match (&waiting.to, &from) {
            (None, None) => true,
            (None, Some(from)) => from.to_bare() == own,
            (Some(to), Some(from)) => to == from,
            (Some(to), None) => to.to_bare() == own && to.resource().is_none(),
        };
        if !expected {
            tracing::warn!("dropping an IQ answer from an unexpected sender");
            return None;
        }
        let waiting = pending.remove(&id)?;
        drop(pending);
        let answer = match iq {
            Iq::Result { payload, .. } => Ok(payload),
            Iq::Error { error, .. } => Err(IqFailure::Stanza(Box::new(error))),
            _ => return None,
        };
        let _ = waiting.tx.send(answer);
        None
    }

    /// Routes an archive result to its query, checking the archive it says it comes from.
    fn route_mam_result(&self, message: &Message) -> bool {
        let Some(result) = message.payloads.iter().find(|p| p.is("result", ns::MAM)) else { return false };
        let Ok(result) = mam::Result_::try_from(result.clone()) else { return true };
        let Some(query_id) = result.queryid.as_ref().map(|q| q.0.clone()) else { return true };
        let routes = lock(&self.0.mam_routes);
        let Some(route) = routes.get(&query_id) else { return true };
        let from_ok = match (&route.archive, &message.from) {
            (None, None) => true,
            (None, Some(from)) => from.to_bare() == self.0.config.jid && from.resource().is_none(),
            (Some(room), Some(from)) => from.resource().is_none() && from.to_bare() == *room,
            (Some(_), None) => false,
        };
        if from_ok {
            let _ = route.tx.send((result.id, Box::new(result.forwarded)));
        } else {
            tracing::warn!("dropping an archive result from the wrong archive");
        }
        true
    }
}

/// Waits out `delay` (or forever), unless the poke counter moves past `start`, which the caller
/// read before its attempt so a poke during the attempt isn't missed.
async fn wait_for_poke(
    control: &mut watch::Receiver<Control>,
    slot: &mut oneshot::Sender<tokio_xmpp::stanzastream::Connection>,
    delay: Option<Duration>,
    start: u64,
) -> bool {
    if control.borrow_and_update().poke != start {
        return true;
    }
    let sleep = async {
        match delay {
            Some(delay) => tokio::time::sleep(delay).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            () = &mut sleep => return true,
            () = slot.closed() => return false,
            changed = control.changed() => {
                if changed.is_err() {
                    return false;
                }
                if control.borrow_and_update().poke != start {
                    return true;
                }
            }
        }
    }
}

/// Makes one new connection for the stanza stream, retrying until it works, the stream is
/// gone, or a failure needs the person.
async fn reconnect(shared: Weak<Shared>, mut slot: oneshot::Sender<tokio_xmpp::stanzastream::Connection>) {
    if let Some(link) = shared.upgrade().map(Link) {
        let max = link.0.config.timeouts.max_backoff;
        let delay = lock(&link.0.stability).on_drop(Instant::now(), max);
        if let Some(delay) = delay {
            tracing::info!(?delay, "connection dropped soon after connecting, backing off");
            let mut control = link.0.control.subscribe();
            let poke_before = control.borrow().poke;
            if !control.borrow().paused {
                let error = XmppError::unreachable("the server ended the session");
                link.set_state(ConnectionState::WaitingToRetry { retry_in: delay, error });
            }
            drop(link);
            if !wait_for_poke(&mut control, &mut slot, Some(delay), poke_before).await {
                slot.closed().await;
                return;
            }
        }
    }
    loop {
        let Some(link) = shared.upgrade().map(Link) else {
            slot.closed().await;
            return;
        };
        let mut control = link.0.control.subscribe();
        while control.borrow_and_update().paused {
            link.set_state(ConnectionState::Paused);
            tokio::select! {
                changed = control.changed() => if changed.is_err() {
                    slot.closed().await;
                    return;
                },
                () = slot.closed() => return,
            }
        }
        let poke_before = control.borrow().poke;
        link.set_state(ConnectionState::Connecting);
        let kill = lock(&link.0.kill).clone();
        let nonzas = NonzaQueue::default();
        *lock(&link.0.nonzas) = nonzas.clone();
        let connector = SecureConnector {
            nonzas,
            tls: link.0.tls.clone(),
            server: link.0.config.server.clone(),
            allow_plaintext_loopback: link.0.config.allow_plaintext_loopback,
            connect_timeout: link.0.config.timeouts.connect,
            kill,
            resolver: link.0.config.srv_resolver.clone().unwrap_or_else(|| Arc::new(crate::transport::HickoryResolver)),
        };
        // The platform's secret store may block (a D-Bus round trip, an unlock prompt), and this
        // runs on every reconnect.
        let (secrets, key) = (Arc::clone(&link.0.config.secrets), link.0.config.password_key());
        let password =
            tokio::task::spawn_blocking(move || secrets.load(&key).map(zeroize::Zeroizing::new)).await.ok().flatten();
        let timeouts = StreamTimeouts {
            read_timeout: link.0.config.timeouts.keepalive,
            response_timeout: link.0.config.timeouts.dead_after * 2,
        };
        let outcome = match password {
            None => Err(XmppError::InvalidCredentials),
            Some(password) => {
                match tokio::time::timeout(
                    link.0.config.timeouts.connect,
                    establish(&connector, &link.0.identity, &password, timeouts),
                )
                .await
                {
                    Ok(outcome) => outcome,
                    Err(_) => Err(XmppError::unreachable("connecting timed out")),
                }
            }
        };
        match outcome {
            Ok(connection) => {
                if control.borrow().paused {
                    // Paused while connecting: this one is dropped, the stream will ask again.
                    continue;
                }
                lock(&link.0.stability).connected_at = Some(Instant::now());
                let _ = slot.send(connection);
                return;
            }
            Err(error) => {
                tracing::info!(%error, "connection attempt failed");
                // The state first: whoever waits for this attempt reads it next.
                let delay = if error.is_fatal_for_connection() {
                    link.set_state(ConnectionState::Failed(error.clone()));
                    lock(&link.0.stability).attempt = 0;
                    None
                } else {
                    let delay = lock(&link.0.stability).next_delay(link.0.config.timeouts.max_backoff);
                    link.set_state(ConnectionState::WaitingToRetry { retry_in: delay, error: error.clone() });
                    Some(delay)
                };
                link.report_first(Err(error));
                drop(link);
                if !wait_for_poke(&mut control, &mut slot, delay, poke_before).await {
                    // The account is gone. Dropping the slot while the stream still waits on it
                    // would make tokio-xmpp's worker panic, so wait for the stream to go first.
                    slot.closed().await;
                    return;
                }
            }
        }
    }
}

async fn run_io(shared: Weak<Shared>, mut stream: StanzaStream, mut commands: mpsc::UnboundedReceiver<Command>) {
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Send(stanza, token_tx)) => {
                    let token = stream.send(stanza).await;
                    let _ = token_tx.send(token);
                }
                Some(Command::Close(done)) => {
                    stream.close().await;
                    let _ = done.send(());
                    return;
                }
                None => {
                    stream.close().await;
                    return;
                }
            },
            event = stream.next() => {
                let Some(link) = shared.upgrade().map(Link) else { return };
                match event {
                    None => {
                        link.set_state(ConnectionState::Disconnected);
                        lock(&link.0.commands).take();
                        return;
                    }
                    Some(StreamEvent::Stream(Lifecycle::Reset { bound_jid, features })) => {
                        // A fresh session: answers to requests from the old one won't come.
                        link.fail_pending(XmppError::NotConnected);
                        let Ok(bound) = bound_jid.try_into_full() else { continue };
                        *lock(&link.0.bound) = Some(bound.clone());
                        link.set_state(ConnectionState::Connected);
                        link.report_first(Ok(()));
                        let _ = link.0.inbound.send(Inbound::Online { bound, features: Box::new(features), resumed: false }).await;
                    }
                    Some(StreamEvent::Stream(Lifecycle::Resumed)) => {
                        link.set_state(ConnectionState::Connected);
                        link.report_first(Ok(()));
                        let bound = lock(&link.0.bound).clone();
                        if let Some(bound) = bound {
                            let _ = link.0.inbound.send(Inbound::Online { bound, features: Box::default(), resumed: true }).await;
                        }
                    }
                    Some(StreamEvent::Stream(Lifecycle::Suspended)) => {
                        let paused = link.0.control.borrow().paused;
                        link.set_state(if paused { ConnectionState::Paused } else { ConnectionState::Connecting });
                    }
                    Some(StreamEvent::Stanza(Stanza::Iq(iq))) => {
                        if let Some(iq) = link.resolve_iq(iq) {
                            let _ = link.0.inbound.send(Inbound::Stanza(Box::new(Stanza::Iq(iq)))).await;
                        }
                    }
                    Some(StreamEvent::Stanza(Stanza::Message(message))) => {
                        if !link.route_mam_result(&message) {
                            let _ = link.0.inbound.send(Inbound::Stanza(Box::new(Stanza::Message(message)))).await;
                        }
                    }
                    Some(StreamEvent::Stanza(stanza)) => {
                        let _ = link.0.inbound.send(Inbound::Stanza(Box::new(stanza))).await;
                    }
                }
            }
        }
    }
}

/// How far a stanza got, once it's settled: acked by the server, or written to a stream without
/// stream management, or lost with a broken session.
pub(crate) async fn settled(mut token: StanzaToken) -> Option<StanzaStage> {
    match token.wait_for(StanzaStage::Acked).await {
        Some(StanzaState::Acked { .. }) => Some(StanzaStage::Acked),
        Some(StanzaState::Failed { .. }) => Some(StanzaStage::Failed),
        Some(StanzaState::Dropped) => Some(StanzaStage::Dropped),
        // The token's sender went away: the stanza left with a stream that broke unacked, or
        // the stream had no stream management (then `Sent` was as far as it could go).
        Some(_) | None => match token.state() {
            StanzaState::Sent { .. } => Some(StanzaStage::Sent),
            StanzaState::Acked { .. } => Some(StanzaStage::Acked),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_is_capped() {
        let max = Duration::from_secs(60);
        assert!(backoff(0, max) >= Duration::from_secs(1) && backoff(0, max) <= Duration::from_millis(1500));
        assert!(backoff(3, max) >= Duration::from_secs(8));
        assert!(backoff(30, max) <= Duration::from_secs(90));
        assert!(backoff(30, max) >= max);
    }

    #[test]
    fn short_lived_connections_keep_backing_off() {
        let max = Duration::from_secs(60);
        let start = Instant::now();
        let mut stability = Stability::default();
        assert_eq!(stability.on_drop(start, max), None, "the first connect waits for nothing");
        let mut previous = Duration::ZERO;
        for n in 0..5 {
            stability.connected_at = Some(start);
            let delay = stability.on_drop(start + Duration::from_secs(1), max).expect("kicked soon after connecting");
            assert!(delay >= Duration::from_secs(1 << n) && delay > previous.mul_f64(0.6));
            previous = delay;
        }
        stability.connected_at = Some(start);
        assert_eq!(stability.on_drop(start + STABLE_AFTER, max), None, "a stable connection starts over");
        assert_eq!(stability.attempt, 0);
    }
}
