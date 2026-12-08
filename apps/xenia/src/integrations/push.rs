//! Pushes on iOS, as the Apple app's `PushRegistrar`: once notifications are allowed, the system
//! gives a token, which every account's server is told to push to through the gateway this build
//! names. A push that reaches Xenia in the background is fetched and decrypted by the core and
//! shown as a banner; in front, the running app already announces it.
//!
//! Android and the desktops have no push path in NSH: they notify while Xenia runs.

use nsh_core::prelude::*;

use crate::engine::AppStore;

/// Why pushes won't reach this device while Xenia is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushProblem {
    /// The system gave no token (offline, or the build can't receive pushes).
    NoToken,
    /// A server didn't take the pusher.
    ServerRefused,
}

#[derive(Default)]
struct PushState {
    problem: Option<PushProblem>,
    /// The token pushers were last registered with.
    #[cfg_attr(not(target_os = "ios"), allow(dead_code))]
    registered: Option<String>,
}

/// Whether this build registers for pushes at all.
pub fn is_available() -> bool {
    cfg!(target_os = "ios") && crate::engine::push::gateway().is_some()
}

/// Why pushes can't arrive while Xenia is closed, for Settings; `None` when they can, or before
/// the first try.
pub fn problem() -> Option<PushProblem> {
    global::<PushState>().with(|s| s.problem)
}

/// Asks the system for a token again (Settings' Try Again).
pub fn retry() {
    #[cfg(target_os = "ios")]
    ios::register();
}

/// Registers once notifications are allowed and handles what the system delivers, for as long as
/// the current owner lives. Call [`observe`] from the native module first.
pub(crate) fn start(store: AppStore) {
    #[cfg(target_os = "ios")]
    ios::start(store);
    #[cfg(not(target_os = "ios"))]
    let _ = store;
}

/// Adds the application delegate's observer. Before the app runs, from the native module.
pub fn observe() {
    #[cfg(target_os = "ios")]
    ios::observe();
}

#[cfg(target_os = "ios")]
fn token_received(store: AppStore, token: &[u8], sandbox: bool) {
    use crate::engine::push::{app_id, gateway, token_hex};
    let Some(gateway) = gateway() else { return };
    let key = token_hex(token);
    let state = global::<PushState>();
    if state.with_untracked(|s| s.registered.as_deref() == Some(key.as_str())) {
        return;
    }
    let reply = store.register_push(xenia_core::PushRegistration {
        push_key: key.clone(),
        app_id: app_id(crate::platform::APP_ID, sandbox),
        gateway_url: gateway.to_owned(),
        app_name: "Xenia".to_owned(),
        device_name: format!("Xenia on {}", crate::platform::platform_name()),
        lang: "en".to_owned(),
    });
    super::run_task(async move {
        match reply.await {
            Ok(()) => state.update(|s| {
                s.registered = Some(key);
                s.problem = None;
            }),
            Err(error) => {
                log::warn!("a server didn't take this device's pusher: {error}");
                state.update(|s| s.problem = Some(PushProblem::ServerRefused));
            }
        }
    });
}

#[cfg(target_os = "ios")]
mod ios {
    use std::sync::{Mutex, OnceLock};

    use nsh_core::JsonValue;
    use nsh_core::notifications::NotificationPermission;
    use nsh_core::platform::Lifecycle;
    use nsh_core::prelude::*;
    use nsh_platform_ios::{ApplicationEvent, FetchCompletion, FetchResult, on_application_event};
    use objc2::MainThreadMarker;
    use objc2_ui_kit::UIApplication;
    use tokio::sync::mpsc;

    use super::{PushProblem, PushState, token_received};
    use crate::engine::{AppStore, push::pushed_event};
    use crate::integrations::notifications::{notification_for, preferences};

    enum Delivered {
        Token(Vec<u8>),
        Failed,
        Remote(JsonValue, FetchCompletion),
    }

    type Channel = (mpsc::UnboundedSender<Delivered>, Mutex<Option<mpsc::UnboundedReceiver<Delivered>>>);

    /// Kept from the delegate's first callback until the app takes it: a push can come before
    /// any window.
    fn channel() -> &'static Channel {
        static CHANNEL: OnceLock<Channel> = OnceLock::new();
        CHANNEL.get_or_init(|| {
            let (sender, receiver) = mpsc::unbounded_channel();
            (sender, Mutex::new(Some(receiver)))
        })
    }

    pub(super) fn observe() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        if ONCE.is_completed() {
            return;
        }
        ONCE.call_once(|| {});
        let sender = channel().0.clone();
        on_application_event(move |event| {
            let delivered = match event {
                ApplicationEvent::RegisteredForRemoteNotifications { device_token, .. } => {
                    Delivered::Token(device_token.to_vec())
                }
                ApplicationEvent::FailedToRegisterForRemoteNotifications { error, .. } => {
                    log::warn!("no push token: {error}");
                    Delivered::Failed
                }
                ApplicationEvent::RemoteNotification { user_info, completion, .. } => {
                    Delivered::Remote(user_info.to_json(), (*completion).clone())
                }
                _ => return,
            };
            let _ = sender.send(delivered);
        });
    }

    pub(super) fn register() {
        if let Some(mtm) = MainThreadMarker::new() {
            UIApplication::sharedApplication(mtm).registerForRemoteNotifications();
        }
    }

    /// Builds signed for development get sandbox tokens; store builds carry no profile.
    fn sandbox() -> bool {
        if cfg!(target_abi = "sim") {
            return true;
        }
        let Some(profile) = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("embedded.mobileprovision")))
            .and_then(|path| std::fs::read(path).ok())
        else {
            return false;
        };
        let text = String::from_utf8_lossy(&profile);
        text.split("<key>aps-environment</key>")
            .nth(1)
            .is_some_and(|rest| rest.trim_start().starts_with("<string>development</string>"))
    }

    pub(super) fn start(store: AppStore) {
        if crate::engine::push::gateway().is_none() {
            return;
        }
        let Some(mut delivered) = channel().1.lock().ok().and_then(|mut r| r.take()) else { return };
        // Asked on every return to the front, so a changed token or a dropped pusher comes back.
        effect(move || {
            if lifecycle() != Lifecycle::Active {
                return;
            }
            let permission = notification_permission();
            crate::integrations::run_task(async move {
                if permission.await == NotificationPermission::Granted {
                    register();
                }
            });
        });
        let sandbox = sandbox();
        crate::integrations::run_task(async move {
            while let Some(next) = delivered.recv().await {
                match next {
                    Delivered::Token(token) => token_received(store, &token, sandbox),
                    Delivered::Failed => global::<PushState>().update(|s| s.problem = Some(PushProblem::NoToken)),
                    Delivered::Remote(payload, completion) => remote(store, payload, completion),
                }
            }
        });
    }

    /// In front, the running app announces messages itself. Otherwise the core opens the account
    /// beside the Messenger, decrypts the event and the banner shows; the system hears when done.
    fn remote(store: AppStore, payload: JsonValue, completion: FetchCompletion) {
        if lifecycle() == Lifecycle::Active {
            return;
        }
        let Some(event) = pushed_event(&payload) else { return };
        let reply = store.describe_push(event, store.rooms_notify_for_all());
        crate::integrations::run_task(async move {
            match reply.await {
                Ok(Some(pushed)) if !pushed.is_quiet => {
                    let shown = show_notification(notification_for(&pushed.message, preferences())).await;
                    completion.set_result(if shown { FetchResult::NewData } else { FetchResult::NoData });
                }
                Ok(_) => completion.set_result(FetchResult::NoData),
                Err(error) => {
                    log::warn!("a push couldn't be read: {error}");
                    completion.set_result(FetchResult::Failed);
                }
            }
            drop(completion);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_registers_off_ios() {
        if !cfg!(target_os = "ios") {
            assert!(!is_available());
        }
    }
}
