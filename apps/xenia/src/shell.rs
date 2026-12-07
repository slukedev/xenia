//! The root's content until the real screens land: real state from the store, proving the
//! pipeline from the core to the screen. Screens replace `content` with their layouts.

use nsh_base::theme;
use nsh_core::prelude::*;
use xenia_core::{AccountState, ConnectionState};

use crate::{
    engine::{AppStore, ListSource, Phase, StartError},
    platform::SecretsError,
};

/// What the window shows for where the app is.
pub fn content(store: AppStore) -> impl IntoElement {
    view().flex_1().bg(move || theme().background).text_color(move || theme().foreground).child(
        view()
            .flex_1()
            .p_safe_area()
            .items_center()
            .justify_center()
            .gap_2()
            .px_6()
            .child(
                text(move || title(&store))
                    .test_id("status-title")
                    .text_size(px(22.0))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                text(move || detail(&store))
                    .test_id("status-detail")
                    .text_size(px(15.0))
                    .text_color(move || theme().muted_foreground),
            ),
    )
}

fn title(store: &AppStore) -> String {
    match store.phase() {
        Phase::Launching => "Xenia".to_owned(),
        Phase::Welcome => "No accounts".to_owned(),
        Phase::Ready => match store.accounts().len() {
            1 => "1 account".to_owned(),
            n => format!("{n} accounts"),
        },
        Phase::Failed(StartError::Secrets(_)) => "Keyring unavailable".to_owned(),
        Phase::Failed(_) => "Xenia can't start".to_owned(),
    }
}

fn detail(store: &AppStore) -> String {
    match store.phase() {
        Phase::Launching => "Opening".to_owned(),
        Phase::Welcome => "Add an account to start".to_owned(),
        Phase::Ready => {
            let accounts = store.accounts();
            if accounts.iter().any(|a| a.state == AccountState::Restoring) {
                return "Opening".to_owned();
            }
            match store.connection_notice(&ListSource::Together) {
                None => "Connected".to_owned(),
                Some((state, account)) => {
                    let words = match state {
                        ConnectionState::Connected => "Connected",
                        ConnectionState::Connecting => "Connecting",
                        ConnectionState::Offline => "Offline",
                        ConnectionState::Error => "Can't connect",
                    };
                    match account {
                        Some(account) => format!("{}: {words}", account.title),
                        None => words.to_owned(),
                    }
                }
            }
        }
        Phase::Failed(StartError::Secrets(SecretsError::Unsupported)) => {
            "This device has no secure place for passwords.".to_owned()
        }
        Phase::Failed(StartError::Secrets(SecretsError::Unavailable)) => keyring_help().to_owned(),
        Phase::Failed(StartError::Storage(_)) => "Free some space, then open Xenia again.".to_owned(),
        Phase::Failed(StartError::Stopped) => "Open Xenia again.".to_owned(),
    }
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
