//! The app's structure: the phase decides the root (nothing while launching, welcome, the
//! shell, or why the app can't start); in the shell the size class and the dialect decide
//! between one stack (compact) and the dialect's columns (regular). What is open lives in
//! [`Nav`], outside both, so a window resized across 600pt keeps it.

mod commands;
mod compact;
mod mounts;
mod nav;
mod overlays;
mod regular;
mod sidebar;

pub use nav::{Nav, Page, Route, nav};

use nsh_core::prelude::*;

use crate::engine::{AppStore, Phase, StartError};
use crate::integrations::Request;
use crate::platform::SecretsError;
use crate::screens::accounts::AccountRoute;
use crate::theme::{MotionDuration, Platform, Role, enter_motion, motion_tokens, tone};
use crate::ui::{ButtonVariant, Icon, button, empty_state};

/// The window's content for where the app is.
pub fn content(store: AppStore) -> impl IntoElement {
    #[derive(Clone, PartialEq)]
    enum Root {
        Launching,
        Welcome,
        Ready,
        Failed(StartError),
    }
    let root = computed(move || match store.phase() {
        Phase::Launching => Root::Launching,
        Phase::Welcome => Root::Welcome,
        Phase::Ready => Root::Ready,
        Phase::Failed(e) => Root::Failed(e),
    });
    view().flex_1().bg(tone(Role::Background)).text_color(tone(Role::Foreground)).child(dynamic(move || {
        let root = root.get();
        untracked(move || {
            let arrive = motion().entering(enter_motion(MotionDuration::Slow, motion_tokens().distance(0), false));
            let screen = match root {
                Root::Launching => view().flex_1().test_id("launching").into_element(),
                Root::Welcome => mounts::welcome(),
                Root::Ready => shell(store).into_element(),
                Root::Failed(error) => failed(&error).into_element(),
            };
            view().flex_1().bind_motion(&arrive).child(screen)
        })
    }))
}

/// Below this width a desktop window is one stack: the list and a conversation of at least
/// [`MIN_CONVERSATION`] don't fit side by side.
const STACK_BELOW: f32 = 720.0;
/// The narrowest a conversation column gets beside the list.
pub const MIN_CONVERSATION: f32 = 360.0;

/// Whether the window shows one stack (phones, narrow windows) rather than columns.
pub fn is_compact() -> bool {
    horizontal_size_class() == SizeClass::Compact || (is_desktop() && window().width.0 < STACK_BELOW)
}

/// The shell with its lists, columns or stack, menus and surfaces.
fn shell(store: AppStore) -> impl IntoElement {
    let nav = Nav::new(store);
    provide_context(nav);
    commands::install(store, nav);
    #[cfg(debug_assertions)]
    open_requested(store, nav);
    let compact = computed(is_compact);
    crate::integrations::on_request(move |request| match request {
        Request::Open { conversation, event_id } => nav.open_message(conversation, event_id, compact.get_untracked()),
        Request::NewMessage => nav.new_message(),
        Request::AddAccount => nav.add_account(AccountRoute::Choose),
        Request::CreateAccount { server, invitation } => nav.add_account(AccountRoute::Create { server, invitation }),
        Request::Show => {}
    });
    view()
        .flex_1()
        .child(dynamic(move || {
            let compact = compact.get();
            untracked(move || {
                if compact {
                    compact::stack(store, nav).into_element()
                } else {
                    regular::columns(store, nav).into_element()
                }
            })
        }))
        .child(overlays::surfaces(store, nav, compact))
}

/// Why the app can't start, and the one thing to do.
fn failed(error: &StartError) -> impl IntoElement {
    // Apple and GNOME title their alerts in Title Case; Windows and Material in sentence case.
    let title_case = matches!(untracked(crate::theme::platform), Platform::Ios | Platform::MacOs | Platform::Gnome);
    let (keyring, cant_start) = if title_case {
        ("Keyring Unavailable", "Xenia Can\u{2019}t Start")
    } else {
        ("Keyring unavailable", "Xenia can\u{2019}t start")
    };
    let (title, detail) = match error {
        StartError::Secrets(SecretsError::Unsupported) => (keyring, "This device has no secure place for passwords."),
        StartError::Secrets(_) => (keyring, keyring_help()),
        StartError::Storage(_) => (cant_start, "Free some space, then open Xenia again."),
        StartError::Stopped => (cant_start, "Open Xenia again."),
    };
    let action = is_desktop().then(|| {
        button()
            .label("Restart Xenia")
            .variant(ButtonVariant::Primary)
            .on_press(nsh_core::element::desktop::restart)
            .into_element()
    });
    view().flex_1().p_safe_area().test_id("failed").child(empty_state(
        Icon::WarningCircle,
        title,
        Some(detail.into()),
        action,
    ))
}

/// What to do when the secret store doesn't answer, in the platform's words.
fn keyring_help() -> &'static str {
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        "Unlock your keychain, then open Xenia again."
    } else if cfg!(target_os = "windows") {
        "Sign in to Windows with your account, then open Xenia again."
    } else if cfg!(target_os = "android") {
        "Restart your phone, then open Xenia again."
    } else {
        "Start GNOME Keyring or KWallet, then open Xenia again."
    }
}

/// Debug builds: `XENIA_OPEN=<conversation name>` opens it once the lists know it, and
/// `XENIA_DETAILS=1` shows its details too, for screenshots.
#[cfg(debug_assertions)]
fn open_requested(store: AppStore, nav: Nav) {
    let Some(name) = std::env::var("XENIA_OPEN").ok().filter(|n| !n.trim().is_empty()) else { return };
    let details = std::env::var("XENIA_DETAILS").is_ok_and(|v| v == "1");
    let done = stored(false);
    effect(move || {
        let found = store.directory().by_ref.iter().find(|(_, c)| c.name == name).map(|(r, _)| r.clone());
        if let Some(conversation) = found
            && !done.replace(true)
        {
            untracked(|| {
                let compact = is_compact();
                nav.open(conversation.clone(), compact);
                if details {
                    if compact {
                        nav.push(Route::Details(conversation));
                    } else {
                        nav.details.set(true);
                    }
                }
            });
        }
    });
}
