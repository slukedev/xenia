//! The words of sign-in, accounts and settings, in one place (`apple/Shared/Copy` is the
//! reference wording).

use xenia_core::{
    AccountInfo, AccountState, BackupStatus, ConnectionState, Network, SignOutReason, VerificationEnd, XeniaError,
};

use crate::engine::{ActionError, StartError};
use crate::platform::SecretsError;

pub fn network_name(network: Network) -> &'static str {
    match network {
        Network::Matrix => "Matrix",
        Network::Xmpp => "XMPP",
    }
}

/// The nine account colors' names, in the palette's order, for screen readers.
pub const COLOR_NAMES: [&str; 9] = ["Red", "Orange", "Green", "Teal", "Blue", "Indigo", "Purple", "Pink", "Brown"];

/// One sentence for why an action failed: what happened and what to do.
pub fn error(error: &ActionError) -> String {
    match error {
        ActionError::Core(core) => core_error(core),
        ActionError::Unavailable(StartError::Secrets(secrets)) => keyring_error(secrets),
        ActionError::Unavailable(_) => "Xenia couldn’t start, so quit it and open it again.".to_owned(),
        ActionError::AccountNotReady => "This account is still opening, so try again in a moment.".to_owned(),
    }
}

/// [`error`] for adding an account of `network`.
pub fn add_error(failure: &ActionError, network: Network) -> String {
    if matches!(failure, ActionError::Core(XeniaError::Unsupported)) {
        return format!("Xenia can’t sign in to {} accounts in this version.", network_name(network));
    }
    error(failure)
}

fn keyring_error(error: &SecretsError) -> String {
    match error {
        SecretsError::Unsupported => "This device has no secure place for passwords, so Xenia can’t sign in here.",
        _ => "Xenia can’t reach this device’s keyring, so unlock it and try again.",
    }
    .to_owned()
}

pub fn core_error(error: &XeniaError) -> String {
    match error {
        XeniaError::InvalidCredentials => "The username or password is incorrect.",
        XeniaError::UserDeactivated => "This account has been deactivated by its server.",
        XeniaError::RateLimited => "Too many attempts, so wait a moment and try again.",
        XeniaError::ServerUnreachable => "Xenia can’t reach the server, so check the address and your connection.",
        XeniaError::NotAServer => "That address doesn’t lead to a server Xenia can use.",
        XeniaError::CertificateInvalid => "The server’s certificate isn’t valid, so Xenia won’t connect to it.",
        XeniaError::UnknownAccount => "That account isn’t on this device any more.",
        XeniaError::Unsupported => "This account can’t do that.",
        XeniaError::RegistrationClosed => "This server isn’t taking new accounts without an invitation.",
        XeniaError::UsernameTaken => "That name is taken.",
        XeniaError::InvalidUsername => "This server doesn’t allow that username, so try only letters and numbers.",
        XeniaError::UndecidedDevices { .. } => "New devices joined this conversation, so accept or verify them first.",
        XeniaError::WeakPassword => "Choose a longer password with a mix of letters, numbers and symbols.",
        XeniaError::InviteInvalid => "That invitation has expired or was already used.",
        XeniaError::InsecureServer => {
            "This server doesn’t use a secure connection, so Xenia won’t send your password to it."
        }
        XeniaError::SlidingSyncUnsupported => "This server doesn’t support the sync Xenia needs.",
        XeniaError::PasswordLoginUnsupported => {
            "This server only signs in through its website, which Xenia doesn’t support yet."
        }
        XeniaError::NotSignedIn => "You’re signed out, so sign in again to continue.",
        XeniaError::NotFound => "Xenia couldn’t find that, or you no longer have access.",
        XeniaError::Forbidden { .. } => "You don’t have permission to do that here.",
        XeniaError::PasswordRequired => "Enter your account password to continue.",
        XeniaError::InvalidRecoveryKey => "That recovery key didn’t work.",
        XeniaError::ProfileChangeDisabled { .. } => "Your server doesn’t allow changing your profile.",
        _ => "Something went wrong, so try again in a moment.",
    }
    .to_owned()
}

/// Why an account is signed out, for its row and page.
pub fn sign_out_reason(reason: Option<SignOutReason>) -> &'static str {
    match reason {
        Some(SignOutReason::SessionRevoked) => "This device was signed out from another one.",
        Some(SignOutReason::RestoreFailed) => "Xenia couldn’t open this account.",
        Some(SignOutReason::KeysChanged) => "This device’s encryption keys don’t match, so sign in again.",
        None => "Sign in again to get new messages.",
    }
}

/// An account's state in a word or two, or `None` when all is well.
pub fn account_status(account: &AccountInfo) -> Option<&'static str> {
    match account.state {
        AccountState::SignedOut { .. } => Some("Signed Out"),
        AccountState::Restoring => None,
        AccountState::SignedIn => match account.connection {
            ConnectionState::Offline => Some("Offline"),
            ConnectionState::Error => Some("Can’t Connect"),
            _ => None,
        },
    }
}

pub fn backup_value(backup: Option<BackupStatus>) -> &'static str {
    match backup {
        Some(BackupStatus::On) => "On",
        Some(BackupStatus::NeedsKey) => "Needs Key",
        Some(BackupStatus::Off) => "Off",
        Some(BackupStatus::Checking) | None => "Checking…",
    }
}

pub fn backup_hero(backup: Option<BackupStatus>) -> &'static str {
    match backup {
        Some(BackupStatus::On) => "Your messages are backed up and encrypted.",
        Some(BackupStatus::NeedsKey) => "Enter your recovery key to read older messages.",
        Some(BackupStatus::Off) => "Without it, new devices can’t read your old messages.",
        Some(BackupStatus::Checking) | None => "Checking…",
    }
}

/// The remove confirmation's message.
pub fn remove_message(several: bool) -> String {
    let mut message = "Its conversations and keys leave this device.".to_owned();
    if several {
        message.push_str(" Other accounts stay as they are.");
    }
    message
}

/// The warning before removing, from the account's chat backup.
pub fn remove_warning(backup: Option<BackupStatus>) -> Option<&'static str> {
    match backup {
        Some(BackupStatus::On) => Some("You’ll need your recovery key to read encrypted messages again."),
        Some(BackupStatus::Off | BackupStatus::NeedsKey) => {
            Some("Chat backup is off. You’ll lose access to your encrypted messages.")
        }
        _ => None,
    }
}

/// What the server line under a sign-in form says about an XMPP server that isn't ready.
pub fn xmpp_problem(check: crate::engine::XmppCheck, domain: &str) -> Option<String> {
    use crate::engine::XmppCheck;
    match check {
        XmppCheck::Ready { .. } | XmppCheck::InvalidAddress => None,
        XmppCheck::NotAServer => Some(format!("{domain} doesn’t have an XMPP server.")),
        XmppCheck::CertificateInvalid => Some("This server’s certificate isn’t valid.".to_owned()),
        XmppCheck::Insecure => Some("This server doesn’t offer a secure connection.".to_owned()),
        XmppCheck::Unreachable => Some(format!("Can’t reach {domain} right now.")),
    }
}

/// A verification step's title and message. `other` names the other device, `None` for any of
/// mine.
pub fn verification_words(
    state: Option<&xenia_core::VerificationState>,
    other: Option<&str>,
    incoming: bool,
) -> (String, String) {
    use xenia_core::VerificationState as S;
    let name = other.unwrap_or("your other device");
    match state {
        None | Some(S::Requested) => match other {
            None => (
                format!("Verify This {}", device_kind()),
                "Accept the request on another device you’re signed in on.".to_owned(),
            ),
            Some(device) => (format!("Waiting for {device}"), format!("Accept the request on {device}.")),
        },
        Some(S::Incoming) => (format!("Verify {name}?"), "Only accept if you started this.".to_owned()),
        Some(S::Starting) => ("Getting Ready…".to_owned(), "Just a moment.".to_owned()),
        Some(S::Compare { .. }) => (
            "Compare Emoji".to_owned(),
            "Check that the other screen shows the same emoji, in the same order.".to_owned(),
        ),
        Some(S::Confirmed) => ("Waiting for the Other Side".to_owned(), format!("Confirm the emoji on {name}.")),
        Some(S::Done) => ("Verified".to_owned(), "Older messages will unlock shortly.".to_owned()),
        Some(S::Ended { reason }) => ("Verification Stopped".to_owned(), ended_message(*reason, incoming).to_owned()),
    }
}

/// What this device is called: "iPhone", "Mac", "Phone", "Computer".
pub fn device_kind() -> &'static str {
    use crate::theme::{Platform, platform};
    match nsh_core::prelude::untracked(platform) {
        Platform::Ios => "iPhone",
        Platform::MacOs => "Mac",
        Platform::Android => "Phone",
        _ => "Computer",
    }
}

fn ended_message(reason: VerificationEnd, incoming: bool) -> &'static str {
    match reason {
        VerificationEnd::Declined if incoming => "It was cancelled on the other device.",
        VerificationEnd::Declined => "It was declined on the other device.",
        VerificationEnd::CancelledHere => "You cancelled verification.",
        VerificationEnd::Mismatch => "The emoji didn’t match, so someone may be intercepting your messages.",
        VerificationEnd::TimedOut => "No response came, so try again with both devices open.",
        VerificationEnd::AnsweredElsewhere => "Answered on another device.",
        VerificationEnd::Crossed if incoming => "Two requests arrived at once, so both stopped.",
        VerificationEnd::Crossed => "Both sides started at once, so start from one side only.",
        VerificationEnd::Other => "Something went wrong, so try again.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_one_sentence_without_codes() {
        for e in [
            XeniaError::InvalidCredentials,
            XeniaError::ServerUnreachable,
            XeniaError::PasswordLoginUnsupported,
            XeniaError::Generic { message: "M_UNKNOWN 500".into() },
        ] {
            let text = core_error(&e);
            assert!(text.ends_with('.') && !text.contains("M_") && !text.contains('—'), "{text}");
        }
    }
}
