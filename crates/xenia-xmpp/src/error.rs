//! What went wrong, in cases an app can put into words.

use xmpp_parsers::stanza_error::{DefinedCondition, ErrorType, StanzaError};

/// A failure of the XMPP engine, classified by what it means for the person using the app.
///
/// Each variant maps to one sentence in the apps; `message` fields are for logs, never shown.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum XmppError {
    /// The server refused the address or password.
    #[error("invalid credentials")]
    InvalidCredentials,
    /// The account exists but is disabled on the server.
    #[error("account disabled")]
    AccountDisabled,
    /// No server could be reached for the domain (DNS, refused, no route, timeout).
    #[error("server unreachable: {message}")]
    ServerUnreachable { message: String },
    /// The server's certificate isn't trusted for its name: expired, self-signed, wrong host or
    /// revoked. Nothing was sent.
    #[error("certificate invalid: {message}")]
    CertificateInvalid { message: String },
    /// The server doesn't offer what a secure connection needs (TLS 1.2+, a usable SASL
    /// mechanism over TLS).
    #[error("insecure server: {message}")]
    InsecureServer { message: String },
    /// No connection right now; the action can be tried again once connected.
    #[error("not connected")]
    NotConnected,
    /// The server or peer didn't answer in time.
    #[error("timed out")]
    Timeout,
    /// A contact, conversation, room or message that isn't known.
    #[error("not found")]
    NotFound,
    /// The server or room refused (no permission, banned, members only).
    #[error("forbidden: {message}")]
    Forbidden { message: String },
    /// The room asks for a password, or the given one was wrong.
    #[error("password required")]
    PasswordRequired,
    /// The nickname is taken in that room, or not allowed.
    #[error("nickname conflict")]
    NicknameConflict,
    /// Something was refused for its size (a file over the server's limit, a body over ours).
    #[error("too large")]
    TooLarge { max_bytes: Option<u64> },
    /// The server asked us to slow down.
    #[error("rate limited")]
    RateLimited,
    /// The server doesn't support what was asked (no upload service, no archive).
    #[error("unsupported: {feature}")]
    Unsupported { feature: String },
    /// The input itself is unusable: an invalid address, an empty message, an unsafe URL.
    #[error("invalid input: {message}")]
    InvalidInput { message: String },
    /// The server doesn't let people sign up (or only with an invite).
    #[error("registration closed: {message}")]
    RegistrationClosed { message: String },
    /// Someone has that username already.
    #[error("username taken")]
    UsernameTaken,
    /// The server refused the username (reserved, or characters it doesn't allow).
    #[error("invalid username: {message}")]
    InvalidUsername { message: String },
    /// The server refused the password as too weak.
    #[error("weak password: {message}")]
    WeakPassword { message: String },
    /// The invite expired, was used up, or never existed.
    #[error("invite invalid")]
    InviteInvalid,
    /// End-to-end encryption is on for the conversation and the message couldn't be encrypted.
    /// Nothing was sent.
    #[error("encryption: {0}")]
    Encryption(crate::models::EncryptionError),
    /// The local database failed.
    #[error("storage: {message}")]
    Storage { message: String },
    /// Anything else. `message` is for logs.
    #[error("{message}")]
    Other { message: String },
}

impl XmppError {
    pub(crate) fn other(error: impl std::fmt::Display) -> Self {
        Self::Other { message: error.to_string() }
    }

    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::InvalidInput { message: message.into() }
    }

    pub(crate) fn unreachable(error: impl std::fmt::Display) -> Self {
        Self::ServerUnreachable { message: error.to_string() }
    }

    /// Failures that trying again on its own can't fix: they wait for the person (a new password)
    /// or a different network (a captive portal's certificate).
    pub fn is_fatal_for_connection(&self) -> bool {
        matches!(
            self,
            Self::InvalidCredentials
                | Self::AccountDisabled
                | Self::CertificateInvalid { .. }
                | Self::InsecureServer { .. }
                | Self::InvalidInput { .. }
        )
    }

    /// Classifies an error answer to one of our requests.
    pub(crate) fn from_stanza_error(error: &StanzaError) -> Self {
        let message = error.texts.values().next().cloned().unwrap_or_default();
        match error.defined_condition {
            DefinedCondition::ItemNotFound | DefinedCondition::RemoteServerNotFound | DefinedCondition::Gone { .. } => {
                Self::NotFound
            }
            DefinedCondition::Forbidden | DefinedCondition::NotAllowed | DefinedCondition::RegistrationRequired => {
                Self::Forbidden { message }
            }
            DefinedCondition::NotAuthorized => Self::PasswordRequired,
            DefinedCondition::Conflict => Self::NicknameConflict,
            DefinedCondition::PolicyViolation if error.type_ == ErrorType::Wait => Self::RateLimited,
            DefinedCondition::ResourceConstraint if error.type_ == ErrorType::Wait => Self::RateLimited,
            DefinedCondition::FeatureNotImplemented | DefinedCondition::ServiceUnavailable => {
                Self::Unsupported { feature: message }
            }
            DefinedCondition::RemoteServerTimeout => Self::Timeout,
            DefinedCondition::BadRequest | DefinedCondition::JidMalformed => Self::InvalidInput { message },
            _ => Self::Other { message: format!("{:?}: {message}", error.defined_condition) },
        }
    }
}

impl From<rusqlite::Error> for XmppError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage { message: error.to_string() }
    }
}

impl From<jid::Error> for XmppError {
    fn from(error: jid::Error) -> Self {
        Self::invalid(format!("invalid address: {error}"))
    }
}

pub type Result<T, E = XmppError> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    fn stanza_error(type_: ErrorType, condition: DefinedCondition) -> StanzaError {
        StanzaError::new(type_, condition, "en", "because")
    }

    #[test]
    fn stanza_errors_map_to_meaningful_cases() {
        assert_eq!(
            XmppError::from_stanza_error(&stanza_error(ErrorType::Cancel, DefinedCondition::ItemNotFound)),
            XmppError::NotFound
        );
        assert!(matches!(
            XmppError::from_stanza_error(&stanza_error(ErrorType::Auth, DefinedCondition::Forbidden)),
            XmppError::Forbidden { .. }
        ));
        assert_eq!(
            XmppError::from_stanza_error(&stanza_error(ErrorType::Wait, DefinedCondition::ResourceConstraint)),
            XmppError::RateLimited
        );
        assert_eq!(
            XmppError::from_stanza_error(&stanza_error(ErrorType::Cancel, DefinedCondition::Conflict)),
            XmppError::NicknameConflict
        );
    }

    #[test]
    fn only_unfixable_failures_stop_reconnecting() {
        assert!(XmppError::InvalidCredentials.is_fatal_for_connection());
        assert!(XmppError::CertificateInvalid { message: String::new() }.is_fatal_for_connection());
        assert!(!XmppError::unreachable("refused").is_fatal_for_connection());
        assert!(!XmppError::Timeout.is_fatal_for_connection());
    }
}
