//! Push for XMPP accounts: this device registered with a push app server that relays wake-ups
//! to Xenia's gateway (Quark's on `push.<domain>`, the XEP-0050 `register-push-apns` command),
//! then enabled on the account's own server (XEP-0357) with the node and secret it answered.
//!
//! The registration names the account by its `AccountId` (a random UUID, never the address),
//! which the gateway forwards as `account_id` like a Matrix push, so the notification extension
//! opens the right account. Registering again on every launch is cheap: the app server keeps
//! the node for the same device id and issues a new secret, which is enabled again. A server
//! without an app server simply has no push; that's looked up again a day later or when the
//! device token changes, not on every launch, and only an answer counts (a server that couldn't
//! be asked is asked again next time, or an hour later when a search couldn't finish).

use std::sync::atomic::{AtomicU64, Ordering};

use tokio::time::{Duration, Instant};
use xenia_xmpp::{ApnsRegistration, BareJid, XmppAccount, XmppError};

use super::{
    convert,
    state::{LocalState, NoPush, PushState},
};
use crate::{
    error::{Result, XeniaError},
    ids::AccountId,
    network::PushTarget,
    sync::MutexExt,
};

/// The APNs topic (the app's bundle ID) and environment for a pusher app ID like
/// "dev.xenia.matrix.ios.dev": builds from Xcode are sandbox, the others production.
pub(crate) fn apns_topic_and_environment(app_id: &str) -> (String, &'static str) {
    let (base, environment) = match app_id.strip_suffix(".dev") {
        Some(base) => (base, "sandbox"),
        None => (app_id, "production"),
    };
    let topic = base.strip_suffix(".ios").or_else(|| base.strip_suffix(".mac")).unwrap_or(base);
    (topic.to_owned(), environment)
}

/// How long a server found without an app server is taken at its word before asking again.
const NO_PUSH_RECHECK_SECS: i64 = 24 * 60 * 60;

/// What a registration attempt learned.
pub(crate) struct Registered {
    /// Whether the server has an app server, when that was found out.
    pub available: Option<bool>,
    pub result: Result<()>,
}

/// How long a whole registration may take: two answers from the known app server, or a
/// search through the server's components, and the registration itself. Past it the attempt
/// fails and is tried again later, so the turn isn't held for minutes.
const REGISTRATION_DEADLINE: Duration = Duration::from_secs(30);
/// How long an unregistration waits for a registration to finish before going ahead anyway:
/// signing out mustn't wait on a server that doesn't answer.
const UNREGISTER_TURN_WAIT: Duration = Duration::from_secs(5);
/// How long an unregistration waits for the servers' answers.
const UNREGISTER_DEADLINE: Duration = Duration::from_secs(10);
/// How long a search that couldn't finish isn't started again, so a component that never
/// answers doesn't cost a full search on every connect. Kept in memory only.
const SEARCH_BACKOFF: Duration = Duration::from_secs(60 * 60);

/// Lets one registration or unregistration run at a time for an account. After every connect,
/// after a refresh and when the app hands over its token, a registration starts; each one
/// makes the app server issue a new secret, so two at once could leave the server enabled with
/// the older secret, and wake-ups signed with the newer one would be refused.
#[derive(Default)]
pub(crate) struct Registrar {
    turn: tokio::sync::Mutex<()>,
    /// What the current connection has registered.
    done: std::sync::Mutex<Option<Done>>,
    /// Bumped by every unregistration, so a registration it didn't wait for doesn't count as
    /// done afterwards.
    unregistrations: AtomicU64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Done {
    connection: u64,
    token: String,
    app_id: String,
}

impl Registrar {
    /// Registers the newest target, read once it's this call's turn so a call that waited
    /// doesn't register an older one. Skips it (`None`) when there's none, or when this
    /// connection has registered the same token for the same app already.
    pub(crate) async fn register<Fut>(
        &self,
        current: impl FnOnce() -> Option<(u64, PushTarget)>,
        register: impl FnOnce(PushTarget) -> Fut,
    ) -> Option<Registered>
    where
        Fut: Future<Output = Registered>,
    {
        let _turn = self.turn.lock().await;
        let unregistrations = self.unregistrations.load(Ordering::Acquire);
        let (connection, target) = current()?;
        let key = Done {
            connection,
            token: target.registration.push_key.to_ascii_lowercase(),
            app_id: target.registration.app_id.clone(),
        };
        if self.done.locked().as_ref() == Some(&key) {
            return None;
        }
        let outcome = tokio::time::timeout(REGISTRATION_DEADLINE, register(target)).await.unwrap_or_else(|_| {
            tracing::info!("An XMPP push registration took too long");
            Registered { available: None, result: Err(XeniaError::ServerUnreachable) }
        });
        let unchanged = self.unregistrations.load(Ordering::Acquire) == unregistrations;
        *self.done.locked() = (outcome.result.is_ok() && unchanged).then_some(key);
        Some(outcome)
    }

    /// Unregisters, in turn with registrations when the running one finishes soon; otherwise
    /// beside it.
    pub(crate) async fn unregister(&self, unregister: impl Future<Output = ()>) {
        self.unregistrations.fetch_add(1, Ordering::AcqRel);
        *self.done.locked() = None;
        let _turn = tokio::time::timeout(UNREGISTER_TURN_WAIT, self.turn.lock()).await.ok();
        unregister.await;
    }
}

/// Remembers, for an hour and in memory only, that a search for an app server couldn't finish.
#[derive(Default)]
pub(crate) struct SearchBackoff(std::sync::Mutex<Option<(String, Instant)>>);

impl SearchBackoff {
    /// Whether a search for `token` failed (or was cut off) recently. A new token searches again.
    fn holds(&self, token: &str) -> bool {
        self.0.locked().as_ref().is_some_and(|(t, at)| t == token && at.elapsed() < SEARCH_BACKOFF)
    }

    /// Set before a search and cleared once it settles, so one cut off by the deadline counts too.
    fn start(&self, token: &str) {
        *self.0.locked() = Some((token.to_owned(), Instant::now()));
    }

    fn clear(&self) {
        *self.0.locked() = None;
    }
}

/// Whether a server remembered without an app server should be asked again.
fn should_look_again(no_push: Option<&NoPush>, domain: &str, token: &str, now: i64) -> bool {
    let Some(no_push) = no_push else { return true };
    no_push.domain != domain
        || no_push.token != token
        // A clock set back counts as expired too.
        || !(0..NO_PUSH_RECHECK_SECS).contains(&now.saturating_sub(no_push.checked_at))
}

/// Registers this device for the account's pushes.
pub(crate) async fn register(
    account: &XmppAccount,
    state: &LocalState,
    account_id: &AccountId,
    target: &PushTarget,
    search: &SearchBackoff,
) -> Registered {
    let domain = account.jid().domain().to_string();
    let token = target.registration.push_key.to_ascii_lowercase();
    let saved = state.get();
    let known = saved.push.as_ref().and_then(|p| BareJid::new(&p.app_server).ok());
    let still_there = match known {
        Some(server) => match account.is_apns_app_server(&server).await {
            Ok(yes) => yes.then_some(server),
            Err(error) => return failed(None, "Couldn't reach the XMPP push server", error),
        },
        None => None,
    };
    let app_server = match still_there {
        Some(server) => server,
        None => {
            let now = chrono::Utc::now().timestamp();
            if saved.push.is_none() && !should_look_again(saved.no_push.as_ref(), &domain, &token, now) {
                return Registered { available: Some(false), result: Ok(()) };
            }
            if search.holds(&token) {
                tracing::info!("An XMPP push server search failed lately; not searching again yet");
                return Registered { available: None, result: Err(XeniaError::ServerUnreachable) };
            }
            search.start(&token);
            let found = account.find_push_app_server().await;
            if found.is_ok() {
                search.clear();
            }
            match found {
                Ok(Some(found)) => found,
                Ok(None) => {
                    let no_push = NoPush { domain, checked_at: now, token };
                    state
                        .change(|s| {
                            s.push = None;
                            s.no_push = Some(no_push);
                        })
                        .await;
                    return Registered { available: Some(false), result: Ok(()) };
                }
                Err(error) => return failed(None, "Couldn't look for an XMPP push server", error),
            }
        }
    };
    let (topic, environment) = apns_topic_and_environment(&target.registration.app_id);
    let registration = ApnsRegistration {
        token,
        // Already a random ID per account on this device.
        device_id: account_id.to_string(),
        topic: Some(topic),
        environment: Some(environment.to_owned()),
        account: Some(account_id.to_string()),
    };
    let node = match account.register_apns(&app_server, &registration).await {
        Ok(node) => node,
        Err(error) => return failed(Some(true), "The XMPP push server refused this device", error),
    };
    if let Err(error) = account.enable_push(&node.jid, &node.node, node.secret.as_deref()).await {
        return failed(Some(true), "The XMPP server didn't enable pushes", error);
    }
    state
        .change(|s| {
            s.no_push = None;
            s.push = Some(PushState {
                app_server: app_server.to_string(),
                service: node.jid.to_string(),
                node: node.node.clone(),
                token: registration.token.clone(),
                device_id: registration.device_id.clone(),
            });
        })
        .await;
    Registered { available: Some(true), result: Ok(()) }
}

fn failed(available: Option<bool>, what: &str, error: XmppError) -> Registered {
    // The caller warns with the error; this says which step it was.
    tracing::info!("{what}: {error}");
    Registered { available, result: Err(convert::error(error)) }
}

/// Stops this device's pushes: on the account's server, and at the app server. Forgets them
/// here even when the servers don't answer in time.
pub(crate) async fn unregister(account: &XmppAccount, state: &LocalState) {
    let Some(push) = state.get().push else { return };
    let ask = async {
        if let Ok(service) = BareJid::new(&push.service)
            && let Err(error) = account.disable_push(&service, Some(&push.node)).await
        {
            tracing::info!("Couldn't disable an XMPP account's pushes: {error}");
        }
        if let Ok(app_server) = BareJid::new(&push.app_server)
            && let Err(error) = account.unregister_apns(&app_server, &push.device_id).await
        {
            tracing::info!("Couldn't unregister from an XMPP push server: {error}");
        }
    };
    if tokio::time::timeout(UNREGISTER_DEADLINE, ask).await.is_err() {
        tracing::info!("Unregistering an XMPP account's pushes took too long");
    }
    state.change(|s| s.push = None).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_ids_give_the_bundle_and_the_environment() {
        assert_eq!(apns_topic_and_environment("dev.xenia.matrix.ios"), ("dev.xenia.matrix".into(), "production"));
        assert_eq!(apns_topic_and_environment("dev.xenia.matrix.ios.dev"), ("dev.xenia.matrix".into(), "sandbox"));
        assert_eq!(apns_topic_and_environment("dev.xenia.matrix.mac.dev"), ("dev.xenia.matrix".into(), "sandbox"));
    }

    #[test]
    fn a_server_without_push_is_asked_again_after_a_day_or_a_new_token() {
        let at = 1_700_000_000;
        let no_push = NoPush { domain: "x.org".into(), checked_at: at, token: "aa".into() };
        assert!(should_look_again(None, "x.org", "aa", at));
        assert!(!should_look_again(Some(&no_push), "x.org", "aa", at));
        assert!(!should_look_again(Some(&no_push), "x.org", "aa", at + NO_PUSH_RECHECK_SECS - 1));
        assert!(should_look_again(Some(&no_push), "x.org", "aa", at + NO_PUSH_RECHECK_SECS));
        assert!(should_look_again(Some(&no_push), "x.org", "bb", at), "a new token");
        assert!(should_look_again(Some(&no_push), "y.org", "aa", at), "another server");
        assert!(should_look_again(Some(&no_push), "x.org", "aa", at - 60), "the clock went back");
    }

    fn target(token: &str) -> PushTarget {
        PushTarget {
            registration: crate::push::PushRegistration {
                push_key: token.into(),
                app_id: "dev.xenia.matrix.ios".into(),
                gateway_url: String::new(),
                app_name: String::new(),
                device_name: String::new(),
                lang: String::new(),
            },
            account_id: AccountId::new_random(),
            sets_badge: false,
        }
    }

    /// Registrations started together (after a connect, on a refresh, from the app) run one
    /// at a time, the last one registers the newest token, and nothing registers twice on the
    /// same connection.
    #[tokio::test(start_paused = true)]
    async fn registrations_take_turns_and_end_with_the_newest_token() {
        use std::sync::{Arc, Mutex};
        use tokio::time::{Duration, sleep};

        let registrar = Arc::new(Registrar::default());
        let newest = Arc::new(Mutex::new(Some(target("aa"))));
        let running = Arc::new(Mutex::new(0usize));
        let registered = Arc::new(Mutex::new(Vec::<String>::new()));
        let attempt = || {
            let (registrar, newest, running, registered) =
                (Arc::clone(&registrar), Arc::clone(&newest), Arc::clone(&running), Arc::clone(&registered));
            tokio::spawn(async move {
                registrar
                    .register(
                        || Some((1, newest.lock().unwrap().clone()?)),
                        |target| async move {
                            *running.lock().unwrap() += 1;
                            assert_eq!(*running.lock().unwrap(), 1, "two registrations at once");
                            sleep(Duration::from_secs(1)).await;
                            registered.lock().unwrap().push(target.registration.push_key);
                            *running.lock().unwrap() -= 1;
                            Registered { available: Some(true), result: Ok(()) }
                        },
                    )
                    .await
                    .is_some()
            })
        };
        let first = attempt();
        sleep(Duration::from_millis(10)).await;
        // The app hands over a new token while the first registration runs; two more start.
        *newest.lock().unwrap() = Some(target("bb"));
        let (second, third) = (attempt(), attempt());
        assert!(first.await.unwrap());
        let ran = [second.await.unwrap(), third.await.unwrap()];
        assert_eq!(ran.iter().filter(|r| **r).count(), 1, "the newest token registers once");
        assert_eq!(*registered.lock().unwrap(), ["aa", "bb"]);

        // Unregistering forgets it, so the same token registers again.
        registrar.unregister(async {}).await;
        assert!(attempt().await.unwrap());
        // A new connection registers again too.
        let again = registrar
            .register(|| Some((2, target("bb"))), |_| async { Registered { available: Some(true), result: Ok(()) } })
            .await;
        assert!(again.is_some());
    }

    #[tokio::test]
    async fn a_failed_registration_is_tried_again() {
        let registrar = Registrar::default();
        let failing = registrar
            .register(
                || Some((1, target("aa"))),
                |_| async { Registered { available: None, result: Err(crate::error::XeniaError::ServerUnreachable) } },
            )
            .await;
        assert!(failing.is_some_and(|r| r.result.is_err()));
        let retried = registrar
            .register(|| Some((1, target("aa"))), |_| async { Registered { available: Some(true), result: Ok(()) } })
            .await;
        assert!(retried.is_some());
    }

    /// A registration stuck on a component that never answers gives up at the deadline, and
    /// fails, so it's tried again.
    #[tokio::test(start_paused = true)]
    async fn a_stuck_registration_gives_up_at_the_deadline() {
        let registrar = Registrar::default();
        let started = Instant::now();
        let stuck = registrar
            .register(
                || Some((1, target("aa"))),
                |_| async {
                    tokio::time::sleep(REGISTRATION_DEADLINE * 10).await;
                    Registered { available: Some(true), result: Ok(()) }
                },
            )
            .await;
        assert_eq!(started.elapsed(), REGISTRATION_DEADLINE);
        assert!(stuck.is_some_and(|r| r.available.is_none() && r.result.is_err()));
        let retried = registrar
            .register(|| Some((1, target("aa"))), |_| async { Registered { available: Some(true), result: Ok(()) } })
            .await;
        assert!(retried.is_some());
    }

    /// Signing out waits only briefly for a running registration, and that registration then
    /// doesn't count as done.
    #[tokio::test(start_paused = true)]
    async fn unregistering_doesnt_wait_out_a_slow_registration() {
        use std::sync::Arc;

        let registrar = Arc::new(Registrar::default());
        let slow = tokio::spawn({
            let registrar = Arc::clone(&registrar);
            async move {
                registrar
                    .register(
                        || Some((1, target("aa"))),
                        |_| async {
                            tokio::time::sleep(REGISTRATION_DEADLINE - Duration::from_secs(1)).await;
                            Registered { available: Some(true), result: Ok(()) }
                        },
                    )
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(10)).await;
        let started = Instant::now();
        registrar.unregister(async {}).await;
        assert_eq!(started.elapsed(), UNREGISTER_TURN_WAIT);
        assert!(slow.await.unwrap().is_some_and(|r| r.result.is_ok()));
        // The same token registers again: the slow one ran beside the unregistration.
        let again = registrar
            .register(|| Some((1, target("aa"))), |_| async { Registered { available: Some(true), result: Ok(()) } })
            .await;
        assert!(again.is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn a_search_that_failed_waits_an_hour_unless_the_token_changes() {
        let search = SearchBackoff::default();
        assert!(!search.holds("aa"));
        // Started and never settled: failed, or cut off by the deadline.
        search.start("aa");
        assert!(search.holds("aa"));
        assert!(!search.holds("bb"), "a new token");
        tokio::time::advance(SEARCH_BACKOFF - Duration::from_secs(1)).await;
        assert!(search.holds("aa"));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(!search.holds("aa"));
        search.start("aa");
        search.clear();
        assert!(!search.holds("aa"), "a settled search");
    }
}
