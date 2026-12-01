//! Sessions and verification: the account's signed-in devices, and comparing emoji with another
//! device (or person) so each trusts the other's encryption keys.

use std::{
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use futures_util::{Stream, StreamExt};
use matrix_sdk::{
    Client,
    encryption::CrossSigningResetAuthType,
    encryption::verification::{
        CancelInfo, SasState, SasVerification, Verification as SdkVerification, VerificationRequest,
        VerificationRequestState,
    },
    ruma::{
        OwnedDeviceId, UserId,
        api::client::uiaa::{AuthData, MatrixUserIdentifier, Password, UserIdentifier},
        events::{
            key::verification::{VerificationMethod, cancel::CancelCode, request::ToDeviceKeyVerificationRequestEvent},
            room::message::{MessageType, OriginalSyncRoomMessageEvent},
        },
    },
};
use tracing::warn;

use crate::{
    client::MatrixAccount,
    error::{Result, XeniaError},
    network::AccountEvents,
    runtime::{TaskGuard, run},
    sync::MutexExt,
};

// MARK: Records

/// One of the account's signed-in devices.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Session {
    pub device_id: String,
    /// What the device calls itself, like "Xenia on iPhone".
    pub name: Option<String>,
    pub last_seen_ms: Option<i64>,
    pub last_seen_ip: Option<String>,
    /// This device.
    pub is_current: bool,
    /// Cross-signed: its messages are trusted by my other devices.
    pub is_verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SasEmoji {
    pub symbol: String,
    /// The emoji's name in English, from the Matrix spec's list; apps may translate it.
    pub description: String,
}

/// Why a verification ended without trust.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum VerificationEnd {
    /// The other side declined or cancelled.
    Declined,
    /// I cancelled.
    CancelledHere,
    /// The emoji didn't match on one side.
    Mismatch,
    /// No answer in time.
    TimedOut,
    /// Another of my devices answered first.
    AnsweredElsewhere,
    /// Both sides asked at the same time, so both requests stopped.
    Crossed,
    Other,
}

/// Where a verification stands.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum VerificationState {
    /// Sent; waiting for the other device to accept.
    Requested,
    /// Someone asked to verify with this device: accept or decline.
    Incoming,
    /// Both sides agreed; the emoji are being worked out.
    Starting,
    /// Compare these with the other screen.
    Compare {
        emojis: Vec<SasEmoji>,
        decimals: Vec<u16>,
    },
    /// I said they match; waiting for the other side to say so too.
    Confirmed,
    Done,
    Ended {
        reason: VerificationEnd,
    },
}

/// Who a verification is with.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VerificationPeer {
    pub flow_id: String,
    pub user_id: String,
    /// The other device's name, when it's known.
    pub device_name: Option<String>,
    pub device_id: Option<String>,
    /// One of my own devices.
    pub is_self: bool,
}

/// How much a person's encryption is trusted, for their Details.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PersonTrust {
    Verified,
    NotVerified,
    /// Their keys changed since I verified them.
    ChangedSinceVerified,
    /// No encryption identity known (they've never used encryption, or it's not loaded yet).
    Unknown,
}

#[uniffi::export(rust, foreign)]
pub trait VerificationListener: Send + Sync {
    fn on_state(&self, state: VerificationState);
}

// MARK: Rules

pub(crate) fn end_reason(info: &CancelInfo, cancelled_here: bool) -> VerificationEnd {
    end_reason_for(info.cancel_code(), info.cancelled_by_us(), cancelled_here)
}

/// `cancelled_here`: the app asked to cancel. The SDK also cancels in my name when a request
/// arrives from someone I'm already verifying with (both stop), which nobody here asked for.
pub(crate) fn end_reason_for(code: &CancelCode, by_us: bool, cancelled_here: bool) -> VerificationEnd {
    match code {
        CancelCode::User if by_us && cancelled_here => VerificationEnd::CancelledHere,
        CancelCode::User if by_us => VerificationEnd::Crossed,
        CancelCode::User => VerificationEnd::Declined,
        CancelCode::MismatchedSas | CancelCode::KeyMismatch | CancelCode::MismatchedCommitment => {
            VerificationEnd::Mismatch
        }
        CancelCode::Timeout => VerificationEnd::TimedOut,
        CancelCode::Accepted => VerificationEnd::AnsweredElsewhere,
        _ => VerificationEnd::Other,
    }
}

fn sas_state(state: SasState, cancelled_here: bool) -> Option<VerificationState> {
    match state {
        SasState::Created { .. } | SasState::Started { .. } | SasState::Accepted { .. } => {
            Some(VerificationState::Starting)
        }
        SasState::KeysExchanged { emojis, decimals } => Some(VerificationState::Compare {
            emojis: emojis
                .map(|e| {
                    e.emojis
                        .iter()
                        .map(|e| SasEmoji { symbol: e.symbol.to_owned(), description: e.description.to_owned() })
                        .collect()
                })
                .unwrap_or_default(),
            decimals: vec![decimals.0, decimals.1, decimals.2],
        }),
        SasState::Confirmed => Some(VerificationState::Confirmed),
        SasState::Done { .. } => Some(VerificationState::Done),
        SasState::Cancelled(info) => Some(VerificationState::Ended { reason: end_reason(&info, cancelled_here) }),
    }
}

fn is_final(state: &VerificationState) -> bool {
    matches!(state, VerificationState::Done | VerificationState::Ended { .. })
}

// MARK: Verification

type SasStream = Pin<Box<dyn Stream<Item = SasState> + Send>>;

/// One verification, from request to done. Dropping it stops following; it doesn't cancel.
#[derive(uniffi::Object)]
pub struct Verification {
    client: Client,
    request: VerificationRequest,
    store: Arc<Mutex<Option<StoreGuard>>>,
    sas: Arc<Mutex<Option<SasVerification>>>,
    peer: VerificationPeer,
    cancelled_here: Arc<AtomicBool>,
    _task: TaskGuard,
}

impl Verification {
    fn new(client: Client, request: VerificationRequest, listener: Arc<dyn VerificationListener>) -> Arc<Self> {
        let store: Arc<Mutex<Option<StoreGuard>>> = Arc::default();
        let sas: Arc<Mutex<Option<SasVerification>>> = Arc::default();
        let cancelled_here = Arc::new(AtomicBool::new(false));
        let peer = peer_of(&request);
        let task = TaskGuard::spawn(drive(
            client.clone(),
            Arc::clone(&store),
            request.clone(),
            Arc::clone(&sas),
            Arc::clone(&cancelled_here),
            listener,
        ));
        Arc::new(Self { client, request, store, sas, peer, cancelled_here, _task: task })
    }

    fn current_sas(&self) -> Option<SasVerification> {
        self.sas.locked().clone()
    }
}

fn peer_of(request: &VerificationRequest) -> VerificationPeer {
    let device = match request.state() {
        VerificationRequestState::Requested { other_device_data, .. }
        | VerificationRequestState::Ready { other_device_data, .. } => Some(other_device_data),
        _ => None,
    };
    VerificationPeer {
        flow_id: request.flow_id().to_owned(),
        user_id: request.other_user_id().to_string(),
        device_name: device.as_ref().and_then(|d| d.display_name().map(str::to_owned)),
        device_id: device.as_ref().map(|d| d.device_id().to_string()),
        is_self: request.is_self_verification(),
    }
}

/// Follows the request, starts or accepts the emoji comparison when it's time, and reports
/// every step.
async fn drive(
    client: Client,
    store: Arc<Mutex<Option<StoreGuard>>>,
    request: VerificationRequest,
    slot: Arc<Mutex<Option<SasVerification>>>,
    cancelled_here: Arc<AtomicBool>,
    listener: Arc<dyn VerificationListener>,
) {
    let mut requests = request.changes();
    let mut sas_changes: Option<SasStream> = None;
    // Answering a request: the comparison starts here too if the side that asked doesn't.
    let mut start_unless_they_do: Option<Pin<Box<tokio::time::Sleep>>> = None;
    // An incoming request holds the store from the start, but not for ever unanswered.
    let mut let_go_unanswered: Option<Pin<Box<tokio::time::Sleep>>> = None;
    let mut held_unanswered = false;

    let here = || cancelled_here.load(Ordering::Relaxed);

    // Reports a state; returns true when the flow is over.
    let report = |state: VerificationState| {
        let done = is_final(&state);
        listener.on_state(state);
        done
    };

    // Follows an emoji comparison from now on. When both sides start one at once, the SDK keeps
    // one of the two and the request moves to it, so a later one replaces the earlier.
    let adopt = |sas: SasVerification| -> SasStream {
        *slot.locked() = Some(sas.clone());
        Box::pin(sas.changes())
    };

    let mut state = request.state();
    loop {
        match state {
            VerificationRequestState::Created { .. } => {
                report(VerificationState::Requested);
            }
            VerificationRequestState::Requested { .. } => {
                if !held_unanswered {
                    held_unanswered = true;
                    keep_crypto_store(&client, &store).await;
                    let_go_unanswered = Some(Box::pin(tokio::time::sleep(INCOMING_HOLD)));
                }
                report(VerificationState::Incoming);
            }
            VerificationRequestState::Ready { .. } => {
                let_go_unanswered = None;
                keep_crypto_store(&client, &store).await;
                report(VerificationState::Starting);
                // The side that asked starts the comparison once the other accepts. Some apps
                // that ask (Element X) wait for the other side instead, so after a moment the side
                // that answered starts it. If both start at once, the SDK keeps one of the two.
                if request.we_started() {
                    if let Some(sas) = start_emoji(&request).await {
                        sas_changes = Some(adopt(sas.clone()));
                        if let Some(s) = sas_state(sas.state(), here())
                            && report(s)
                        {
                            return;
                        }
                    }
                } else if slot.locked().is_none() {
                    start_unless_they_do = Some(Box::pin(tokio::time::sleep(ANSWERER_STARTS_AFTER)));
                }
            }
            VerificationRequestState::Transitioned { verification } => {
                if let SdkVerification::SasV1(sas) = verification {
                    start_unless_they_do = None;
                    sas_changes = Some(adopt(sas.clone()));
                    // Accepts their start; does nothing for one we started. Not `we_started`,
                    // which says who asked, not who started the comparison: the side that answered
                    // may start it (Element X does), and the side that asked must then accept.
                    if let Err(error) = sas.accept().await {
                        warn!("Accepting emoji verification failed: {error}");
                    }
                    if let Some(s) = sas_state(sas.state(), here())
                        && report(s)
                    {
                        return;
                    }
                }
            }
            VerificationRequestState::Done => {
                report(VerificationState::Done);
                return;
            }
            VerificationRequestState::Cancelled(info) => {
                report(VerificationState::Ended { reason: end_reason(&info, here()) });
                return;
            }
        }

        // Wait for the next change from either the request or the comparison.
        loop {
            tokio::select! {
                next = requests.next() => match next {
                    Some(next) => { state = next; break; }
                    None => return,
                },
                next = async {
                    match sas_changes.as_mut() {
                        Some(stream) => stream.next().await,
                        None => std::future::pending().await,
                    }
                } => match next {
                    Some(next) => {
                        if let Some(s) = sas_state(next, here()) && report(s) {
                            return;
                        }
                    }
                    None => sas_changes = None,
                },
                () = async {
                    match let_go_unanswered.as_mut() {
                        Some(timer) => timer.await,
                        None => std::future::pending().await,
                    }
                } => {
                    // Accepting takes it again.
                    let_go_unanswered = None;
                    store.locked().take();
                },
                () = async {
                    match start_unless_they_do.as_mut() {
                        Some(timer) => timer.await,
                        None => std::future::pending().await,
                    }
                } => {
                    start_unless_they_do = None;
                    if slot.locked().is_none()
                        && let Some(sas) = start_emoji(&request).await
                    {
                        sas_changes = Some(adopt(sas.clone()));
                        if let Some(s) = sas_state(sas.state(), here())
                            && report(s)
                        {
                            return;
                        }
                    }
                },
            }
        }
    }
}

/// How long an incoming request nobody has answered keeps the store from the notification
/// extension.
const INCOMING_HOLD: std::time::Duration = std::time::Duration::from_secs(if cfg!(test) { 3 } else { 120 });

/// How long the side that answered waits for the side that asked to start the comparison.
const ANSWERER_STARTS_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

async fn start_emoji(request: &VerificationRequest) -> Option<SasVerification> {
    match request.start_sas().await {
        Ok(sas) => sas,
        Err(error) => {
            warn!("Starting emoji verification failed: {error}");
            None
        }
    }
}

type StoreGuard = matrix_sdk::cross_process_lock::CrossProcessLockGuard;

/// Holds the crypto store for a verification. Its steps live only in this process's memory: the
/// notification extension taking the store meanwhile would receive (and lose) the other device's
/// next step, and the app, taking it back, would reload its keys and forget the verification.
/// Held, the extension skips its own sync for now. An incoming request holds it from the start
/// (`INCOMING_HOLD` at most while unanswered), one sent from here once the other side answers:
/// waiting for that can take ten minutes of notifications nobody could read. Without the lock (a
/// store that isn't shared) there's nothing to hold.
async fn keep_crypto_store(client: &Client, held: &Mutex<Option<StoreGuard>>) {
    if held.locked().is_some() {
        return;
    }
    let guard = hold_crypto_store(client).await;
    let mut held = held.locked();
    if held.is_none() {
        *held = guard;
    }
}

async fn hold_crypto_store(client: &Client) -> Option<StoreGuard> {
    match tokio::time::timeout(STORE_WAIT, client.encryption().spin_lock_store(None)).await {
        Ok(Ok(guard)) => guard,
        Ok(Err(error)) => {
            warn!("Couldn't hold the crypto store for verification: {error}");
            None
        }
        Err(_) => {
            warn!("The crypto store stayed busy; verifying without holding it");
            None
        }
    }
}

const STORE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

#[uniffi::export]
impl Verification {
    pub fn peer(&self) -> VerificationPeer {
        self.peer.clone()
    }

    /// Accepts an incoming request (emoji only; Xenia has no camera flow).
    pub async fn accept(&self) -> Result<()> {
        let client = self.client.clone();
        let store = Arc::clone(&self.store);
        let request = self.request.clone();
        run(async move {
            keep_crypto_store(&client, &store).await;
            // Taking the store reloads the keys when the extension wrote meanwhile, and the
            // reloaded keys know nothing of this request.
            let user = request.other_user_id().to_owned();
            if client.encryption().get_verification_request(&user, request.flow_id()).await.is_none() {
                let _ = request.cancel().await;
                return Err(XeniaError::NotFound);
            }
            request.accept_with_methods(vec![VerificationMethod::SasV1]).await.map_err(XeniaError::generic)
        })
        .await
    }

    /// The emoji match.
    pub async fn confirm(&self) -> Result<()> {
        let sas = self.current_sas().ok_or(XeniaError::NotFound)?;
        run(async move { sas.confirm().await.map_err(XeniaError::generic) }).await
    }

    /// The emoji don't match: both sides stop, and nothing is trusted.
    pub async fn mismatch(&self) -> Result<()> {
        let sas = self.current_sas().ok_or(XeniaError::NotFound)?;
        run(async move { sas.mismatch().await.map_err(XeniaError::generic) }).await
    }

    /// Cancels (or declines) at any step.
    pub async fn cancel(&self) {
        self.cancelled_here.store(true, Ordering::Relaxed);
        let sas = self.current_sas();
        let request = self.request.clone();
        run(async move {
            let result = match sas {
                Some(sas) => sas.cancel().await,
                None => request.cancel().await,
            };
            if let Err(error) = result {
                warn!("Cancelling verification failed: {error}");
            }
        })
        .await
    }
}

// MARK: Incoming requests

/// Tells the app when another device or person asks to verify with this one.
pub(crate) fn watch_verification_requests(client: &Client, listener: Arc<dyn AccountEvents>) {
    let to_device = Arc::clone(&listener);
    client.add_event_handler(move |event: ToDeviceKeyVerificationRequestEvent, client: Client| {
        let listener = Arc::clone(&to_device);
        async move {
            announce(&client, &event.sender, event.content.transaction_id.as_str(), listener).await;
        }
    });
    client.add_event_handler(move |event: OriginalSyncRoomMessageEvent, client: Client| {
        let listener = Arc::clone(&listener);
        async move {
            if let MessageType::VerificationRequest(_) = &event.content.msgtype {
                announce(&client, &event.sender, event.event_id.as_str(), listener).await;
            }
        }
    });
}

async fn announce(client: &Client, sender: &UserId, flow_id: &str, listener: Arc<dyn AccountEvents>) {
    let Some(request) = client.encryption().get_verification_request(sender, flow_id).await else { return };
    // Requests I sent, and ones already over, aren't news.
    if request.we_started() || request.is_done() || request.is_cancelled() || request.is_passive() {
        return;
    }
    listener.on_verification_request(peer_of(&request));
}

// MARK: Client

#[uniffi::export]
impl MatrixAccount {
    /// The account's signed-in devices, this one first, then most recently used.
    pub async fn sessions(&self) -> Result<Vec<Session>> {
        let core = self.core().await?;
        run(async move {
            let client = core.client.clone();
            let response = client.devices().await?;
            let me = client.user_id().ok_or(XeniaError::NotSignedIn)?.to_owned();
            let current = client.device_id().map(|d| d.to_owned());
            let mut sessions = Vec::with_capacity(response.devices.len());
            for device in response.devices {
                let is_verified = client
                    .encryption()
                    .get_device(&me, &device.device_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|d| d.is_verified_with_cross_signing());
                sessions.push(Session {
                    is_current: current.as_ref() == Some(&device.device_id),
                    device_id: device.device_id.to_string(),
                    name: device.display_name.filter(|n| !n.trim().is_empty()),
                    last_seen_ms: device.last_seen_ts.map(|t| i64::from(t.get())),
                    last_seen_ip: device.last_seen_ip,
                    is_verified,
                });
            }
            sort_sessions(&mut sessions);
            Ok(sessions)
        })
        .await
    }

    /// Asks my other devices to verify this one. Any of them can answer.
    pub async fn verify_this_device(&self, listener: Arc<dyn VerificationListener>) -> Result<Arc<Verification>> {
        let core = self.core().await?;
        run(async move {
            let client = &core.client;
            let me = client.user_id().ok_or(XeniaError::NotSignedIn)?;
            let identity = client
                .encryption()
                .get_user_identity(me)
                .await
                .map_err(XeniaError::generic)?
                .ok_or(XeniaError::NotFound)?;
            let request = identity
                .request_verification_with_methods(vec![VerificationMethod::SasV1])
                .await
                .map_err(XeniaError::generic)?;
            Ok(Verification::new(core.client.clone(), request, listener))
        })
        .await
    }

    /// Asks one of my other devices to verify with this one.
    pub async fn verify_session(
        &self,
        device_id: String,
        listener: Arc<dyn VerificationListener>,
    ) -> Result<Arc<Verification>> {
        let core = self.core().await?;
        run(async move {
            let client = &core.client;
            let me = client.user_id().ok_or(XeniaError::NotSignedIn)?;
            let device_id: OwnedDeviceId = device_id.into();
            let device = client
                .encryption()
                .get_device(me, &device_id)
                .await
                .map_err(XeniaError::generic)?
                .ok_or(XeniaError::NotFound)?;
            let request = device
                .request_verification_with_methods(vec![VerificationMethod::SasV1])
                .await
                .map_err(XeniaError::generic)?;
            Ok(Verification::new(core.client.clone(), request, listener))
        })
        .await
    }

    /// Asks someone else to compare emoji, through our chat.
    pub async fn verify_person(
        &self,
        user_id: String,
        listener: Arc<dyn VerificationListener>,
    ) -> Result<Arc<Verification>> {
        let core = self.core().await?;
        run(async move {
            let user = UserId::parse(&user_id)?;
            let identity = core
                .client
                .encryption()
                .request_user_identity(&user)
                .await
                .map_err(XeniaError::generic)?
                .ok_or(XeniaError::NotFound)?;
            let request = identity
                .request_verification_with_methods(vec![VerificationMethod::SasV1])
                .await
                .map_err(XeniaError::generic)?;
            Ok(Verification::new(core.client.clone(), request, listener))
        })
        .await
    }

    /// Picks up a request someone sent (from `on_verification_request`).
    pub async fn incoming_verification(
        &self,
        user_id: String,
        flow_id: String,
        listener: Arc<dyn VerificationListener>,
    ) -> Result<Arc<Verification>> {
        let core = self.core().await?;
        run(async move {
            let user = UserId::parse(&user_id)?;
            let request =
                core.client.encryption().get_verification_request(&user, &flow_id).await.ok_or(XeniaError::NotFound)?;
            Ok(Verification::new(core.client.clone(), request, listener))
        })
        .await
    }

    /// Whether I've verified someone.
    pub async fn person_trust(&self, user_id: String) -> PersonTrust {
        let Ok(core) = self.core().await else { return PersonTrust::Unknown };
        run(async move {
            let Ok(user) = UserId::parse(&user_id) else { return PersonTrust::Unknown };
            match core.client.encryption().get_user_identity(&user).await {
                Ok(Some(identity)) if identity.is_verified() => PersonTrust::Verified,
                Ok(Some(identity)) if identity.has_verification_violation() => PersonTrust::ChangedSinceVerified,
                Ok(Some(_)) => PersonTrust::NotVerified,
                _ => PersonTrust::Unknown,
            }
        })
        .await
    }

    pub async fn rename_session(&self, device_id: String, name: String) -> Result<()> {
        let core = self.core().await?;
        run(async move {
            let device_id: OwnedDeviceId = device_id.into();
            core.client.rename_device(&device_id, name.trim()).await?;
            Ok(())
        })
        .await
    }

    /// Signs other devices out. Servers ask for the account password first:
    /// `PasswordRequired` means call again with it.
    pub async fn sign_out_sessions(&self, device_ids: Vec<String>, password: Option<String>) -> Result<()> {
        let core = self.core().await?;
        run(async move {
            let client = &core.client;
            let devices: Vec<OwnedDeviceId> = device_ids.into_iter().map(OwnedDeviceId::from).collect();
            if devices.is_empty() {
                return Ok(());
            }
            let Err(error) = client.delete_devices(&devices, None).await else { return Ok(()) };
            let Some(info) = error.as_uiaa_response() else { return Err(XeniaError::from_http(&error)) };
            let auth = password_auth(client, password, info.session.clone())?;
            client.delete_devices(&devices, Some(auth)).await.map_err(|error| {
                if error.as_uiaa_response().is_some() {
                    XeniaError::InvalidCredentials
                } else {
                    XeniaError::from_http(&error)
                }
            })?;
            Ok(())
        })
        .await
    }

    /// Checks the account password with the server, changing nothing (it asks to sign out no
    /// devices, which needs the password). For keeping the password where other devices sign in
    /// with it. A server that doesn't ask for it there can't check it, and it passes.
    pub async fn check_password(&self, password: String) -> Result<()> {
        let core = self.core().await?;
        run(async move {
            let client = &core.client;
            let Err(error) = client.delete_devices(&[], None).await else { return Ok(()) };
            let Some(info) = error.as_uiaa_response() else { return Err(XeniaError::from_http(&error)) };
            // An account that signs in through a web page has no password to check.
            let takes_password = info
                .flows
                .iter()
                .any(|flow| flow.stages.first() == Some(&matrix_sdk::ruma::api::client::uiaa::AuthType::Password));
            if !takes_password {
                return Err(XeniaError::PasswordLoginUnsupported);
            }
            let auth = password_auth(client, Some(password), info.session.clone())?;
            client.delete_devices(&[], Some(auth)).await.map_err(|error| {
                if error.as_uiaa_response().is_some() {
                    XeniaError::InvalidCredentials
                } else {
                    XeniaError::from_http(&error)
                }
            })?;
            Ok(())
        })
        .await
    }

    /// Starts encryption over when no other device or recovery key can verify this one: new keys
    /// that make this device the verified one, and a new recovery key (returned, to show once).
    /// Other devices need verifying again, and messages only the old backup held stay unreadable.
    pub async fn reset_encryption_identity(&self, password: String) -> Result<String> {
        let core = self.core().await?;
        run(async move {
            let client = &core.client;
            let recovery = client.encryption().recovery();
            if let Some(handle) = recovery.reset_identity().await.map_err(XeniaError::generic)? {
                let session = match handle.auth_type() {
                    CrossSigningResetAuthType::Uiaa(info) => info.session().to_owned(),
                    CrossSigningResetAuthType::OAuth(_) => return Err(XeniaError::PasswordLoginUnsupported),
                };
                let auth = password_auth(client, Some(password), Some(session))?;
                handle.reset(auth).await.map_err(|error| {
                    let text = error.to_string().to_lowercase();
                    if text.contains("password") || text.contains("forbidden") || text.contains("uiaa") {
                        XeniaError::InvalidCredentials
                    } else {
                        XeniaError::generic(error)
                    }
                })?;
            }
            recovery.enable().await.map_err(XeniaError::generic)
        })
        .await
    }
}

fn password_auth(client: &Client, password: Option<String>, session: Option<String>) -> Result<AuthData> {
    let Some(password) = password.filter(|p| !p.is_empty()) else { return Err(XeniaError::PasswordRequired) };
    let me = client.user_id().ok_or(XeniaError::NotSignedIn)?;
    let mut auth =
        Password::new(UserIdentifier::Matrix(MatrixUserIdentifier::new(me.localpart().to_owned())), password);
    auth.session = session;
    Ok(AuthData::Password(auth))
}

/// This device first, then the most recently seen.
pub(crate) fn sort_sessions(sessions: &mut [Session]) {
    sessions.sort_by(|a, b| b.is_current.cmp(&a.is_current).then(b.last_seen_ms.cmp(&a.last_seen_ms)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, current: bool, seen: Option<i64>) -> Session {
        Session {
            device_id: id.to_owned(),
            name: None,
            last_seen_ms: seen,
            last_seen_ip: None,
            is_current: current,
            is_verified: false,
        }
    }

    #[test]
    fn this_device_comes_first_then_most_recent() {
        let mut sessions = vec![
            session("OLD", false, Some(10)),
            session("NEVER", false, None),
            session("ME", true, Some(5)),
            session("NEW", false, Some(90)),
        ];
        sort_sessions(&mut sessions);
        let ids: Vec<&str> = sessions.iter().map(|s| s.device_id.as_str()).collect();
        assert_eq!(ids, ["ME", "NEW", "OLD", "NEVER"]);
    }

    #[test]
    fn cancellations_say_who_and_why() {
        assert_eq!(end_reason_for(&CancelCode::User, true, true), VerificationEnd::CancelledHere);
        // The SDK stopped both crossed requests in my name; nobody here cancelled.
        assert_eq!(end_reason_for(&CancelCode::User, true, false), VerificationEnd::Crossed);
        assert_eq!(end_reason_for(&CancelCode::User, false, false), VerificationEnd::Declined);
        assert_eq!(end_reason_for(&CancelCode::User, false, true), VerificationEnd::Declined);
        assert_eq!(end_reason_for(&CancelCode::MismatchedSas, false, false), VerificationEnd::Mismatch);
        assert_eq!(end_reason_for(&CancelCode::KeyMismatch, true, false), VerificationEnd::Mismatch);
        assert_eq!(end_reason_for(&CancelCode::Timeout, false, false), VerificationEnd::TimedOut);
        assert_eq!(end_reason_for(&CancelCode::Accepted, false, false), VerificationEnd::AnsweredElsewhere);
        assert_eq!(end_reason_for(&CancelCode::UnknownMethod, false, false), VerificationEnd::Other);
    }

    #[derive(Default)]
    struct Steps(Mutex<Vec<VerificationState>>);

    impl VerificationListener for Steps {
        fn on_state(&self, state: VerificationState) {
            self.0.locked().push(state);
        }
    }

    impl Steps {
        async fn wait(&self, done: impl Fn(&VerificationState) -> bool) -> VerificationState {
            for _ in 0..300 {
                if let Some(state) = self.0.locked().iter().find(|s| done(s)) {
                    return state.clone();
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            panic!("never reached; steps: {:?}", self.0.locked());
        }
    }

    /// `device`: its ID, which decides whose comparison the SDK keeps when both sides start one.
    async fn signed_in(user: &str, register: bool, device: &str) -> Client {
        use matrix_sdk::ruma::api::client::{account::register::v3::Request, uiaa};
        let client = Client::builder().homeserver_url("http://localhost:8008").build().await.expect("a client");
        if register {
            let mut request = Request::new();
            request.username = Some(user.to_owned());
            request.password = Some("relay-dev-password".to_owned());
            request.auth = Some(AuthData::Dummy(uiaa::Dummy::new()));
            request.device_id = Some(device.into());
            client.matrix_auth().register(request).await.expect("registered");
        } else {
            client
                .matrix_auth()
                .login_username(user, "relay-dev-password")
                .device_id(device)
                .send()
                .await
                .expect("signed in");
        }
        let syncing = client.clone();
        tokio::spawn(async move {
            let settings = matrix_sdk::config::SyncSettings::default().timeout(std::time::Duration::from_secs(2));
            let _ = syncing.sync(settings).await;
        });
        client
    }

    /// Element X asks and then waits for the side that answered to start the emoji: Xenia
    /// answering must start them itself, or both wait forever after "accepted".
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs the local test server (localhost:8008)"]
    async fn answering_a_request_that_waits_still_reaches_the_emoji() {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("now").as_millis();
        let user = format!("waits{stamp}");
        let asker = signed_in(&user, true, "ASKER").await;
        let answerer = signed_in(&user, false, "XENIA").await;
        let me = asker.user_id().expect("signed in").to_owned();
        let answerer_device = answerer.device_id().expect("a device").to_owned();
        let mut device = None;
        for _ in 0..100 {
            let _ = asker.encryption().request_user_identity(&me).await;
            device = asker.encryption().get_device(&me, &answerer_device).await.expect("store");
            if device.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let asked = device.expect("the asker knows the answerer").request_verification().await.expect("asked");
        let mut incoming = None;
        for _ in 0..100 {
            incoming = answerer.encryption().get_verification_request(&me, asked.flow_id()).await;
            if incoming.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let steps = Arc::new(Steps::default());
        let verification = Verification::new(answerer.clone(), incoming.expect("the request arrived"), steps.clone());
        verification.accept().await.expect("accepted");

        // The asker only follows: it accepts a comparison the other side starts, never starts one.
        let mut changes = asked.changes();
        let sas = loop {
            let next = tokio::time::timeout(std::time::Duration::from_secs(30), changes.next()).await;
            match next.expect("Xenia started the comparison").expect("the request goes on") {
                VerificationRequestState::Transitioned { verification: SdkVerification::SasV1(sas) } => break sas,
                VerificationRequestState::Cancelled(info) => panic!("cancelled: {:?}", info.cancel_code()),
                _ => {}
            }
        };
        sas.accept().await.expect("the asker accepts");
        let mine = steps.wait(|s| matches!(s, VerificationState::Compare { .. })).await;
        let VerificationState::Compare { emojis, .. } = mine else { unreachable!() };
        let mut theirs = Vec::new();
        for _ in 0..100 {
            if let Some(emoji) = sas.emoji() {
                theirs = emoji.iter().map(|e| e.symbol.to_owned()).collect();
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(emojis.iter().map(|e| e.symbol.clone()).collect::<Vec<_>>(), theirs);
        sas.confirm().await.expect("the asker confirms");
        verification.confirm().await.expect("confirmed");
        assert_eq!(steps.wait(is_final).await, VerificationState::Done);
    }

    /// Two devices of a new account that know each other, the first with the store's lock.
    async fn locked_pair(name: &str) -> (Client, Client) {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("now").as_millis();
        let user = format!("{name}{stamp}");
        let locked = signed_in(&user, true, "XENIA").await;
        let other = signed_in(&user, false, "OTHER").await;
        locked.encryption().enable_cross_process_store_lock("main".to_owned()).await.expect("a lock");
        let me = locked.user_id().expect("signed in").to_owned();
        let (locked_device, other_device) =
            (locked.device_id().expect("a device"), other.device_id().expect("a device"));
        for _ in 0..100 {
            let _ = locked.encryption().request_user_identity(&me).await;
            let _ = other.encryption().request_user_identity(&me).await;
            let knows = locked.encryption().get_device(&me, other_device).await.expect("store").is_some();
            let known = other.encryption().get_device(&me, locked_device).await.expect("store").is_some();
            if knows && known {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        (locked, other)
    }

    async fn arrived(client: &Client, asked: &VerificationRequest) -> VerificationRequest {
        let me = client.user_id().expect("signed in").to_owned();
        for _ in 0..100 {
            if let Some(request) = client.encryption().get_verification_request(&me, asked.flow_id()).await {
                return request;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("the request never arrived");
    }

    /// A request sent from here can wait ten minutes for an answer: the notification extension
    /// keeps the store until the other side accepts.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs the local test server (localhost:8008)"]
    async fn an_outgoing_request_holds_the_store_once_answered() {
        let (asker, answerer) = locked_pair("holds").await;
        let me = asker.user_id().expect("signed in").to_owned();
        let device = asker.encryption().get_device(&me, answerer.device_id().expect("a device")).await;
        let asked = device.expect("store").expect("known").request_verification().await.expect("asked");
        let steps = Arc::new(Steps::default());
        let verification = Verification::new(asker.clone(), asked.clone(), steps.clone());
        steps.wait(|s| matches!(s, VerificationState::Requested)).await;
        assert!(verification.store.locked().is_none(), "free while nobody has answered");

        arrived(&answerer, &asked).await.accept().await.expect("answered");
        steps.wait(|s| matches!(s, VerificationState::Starting)).await;
        assert!(verification.store.locked().is_some(), "held from the answer on");
        verification.cancel().await;
    }

    /// An incoming request holds the store from the start, so the extension can't take the
    /// other device's next step (or make the app forget the request) before it's accepted; left
    /// unanswered it lets go, and accepting takes it again.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs the local test server (localhost:8008)"]
    async fn an_incoming_request_holds_the_store_for_a_while_and_again_once_accepted() {
        let (answerer, asker) = locked_pair("incoming").await;
        let me = asker.user_id().expect("signed in").to_owned();
        let device = asker.encryption().get_device(&me, answerer.device_id().expect("a device")).await;
        let asked = device.expect("store").expect("known").request_verification().await.expect("asked");
        let steps = Arc::new(Steps::default());
        let verification = Verification::new(answerer.clone(), arrived(&answerer, &asked).await, steps.clone());
        steps.wait(|s| matches!(s, VerificationState::Incoming)).await;
        assert!(verification.store.locked().is_some(), "held as soon as it arrives");

        tokio::time::sleep(INCOMING_HOLD + std::time::Duration::from_millis(500)).await;
        assert!(verification.store.locked().is_none(), "let go while nobody answers");

        verification.accept().await.expect("accepted");
        assert!(verification.store.locked().is_some(), "held again once accepted");
        steps.wait(|s| matches!(s, VerificationState::Starting)).await;
        verification.cancel().await;
    }

    /// Element X answering starts the emoji itself, while Xenia, which asked, starts them too:
    /// Xenia must follow the comparison the SDK keeps and accept it when it's theirs.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs the local test server (localhost:8008)"]
    async fn asking_a_device_that_starts_the_emoji_itself_still_verifies() {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("now").as_millis();
        let user = format!("starts{stamp}");
        // The answerer's comparison wins when both start ("AAAA" sorts first), so Xenia, which
        // asked, has to accept one it didn't start.
        let answerer = signed_in(&user, true, "AAAAANSWER").await;
        let asker = signed_in(&user, false, "ZZZZXENIA").await;
        let me = asker.user_id().expect("signed in").to_owned();
        let answerer_device = answerer.device_id().expect("a device").to_owned();
        let mut device = None;
        for _ in 0..100 {
            let _ = asker.encryption().request_user_identity(&me).await;
            device = asker.encryption().get_device(&me, &answerer_device).await.expect("store");
            if device.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        // The answerer drops requests from a device it doesn't know yet.
        let asker_device = asker.device_id().expect("a device").to_owned();
        for _ in 0..100 {
            let _ = answerer.encryption().request_user_identity(&me).await;
            if answerer.encryption().get_device(&me, &asker_device).await.expect("store").is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let asked = device.expect("the asker knows the answerer").request_verification().await.expect("asked");
        let steps = Arc::new(Steps::default());
        let verification = Verification::new(asker.clone(), asked.clone(), steps.clone());

        let mut incoming = None;
        for _ in 0..100 {
            incoming = answerer.encryption().get_verification_request(&me, asked.flow_id()).await;
            if incoming.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let incoming = incoming.expect("the request arrived");
        incoming.accept().await.expect("answered");
        // Starts at once, as Xenia does on its side when the answer arrives.
        let started = incoming.start_sas().await.expect("started");
        let mut changes = incoming.changes();
        let mut followed = started;
        let compare = loop {
            tokio::select! {
                state = steps.wait(|s| matches!(s, VerificationState::Compare { .. })) => break state,
                Some(VerificationRequestState::Transitioned { verification: SdkVerification::SasV1(sas) }) = changes.next() => {
                    sas.accept().await.expect("accepts theirs");
                    followed = Some(sas);
                }
            }
        };
        assert!(matches!(compare, VerificationState::Compare { .. }));
        let sas = followed.expect("a comparison on the answerer");
        for _ in 0..100 {
            if sas.emoji().is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        sas.confirm().await.expect("the answerer confirms");
        verification.confirm().await.expect("confirmed");
        assert_eq!(steps.wait(is_final).await, VerificationState::Done);
    }
}
