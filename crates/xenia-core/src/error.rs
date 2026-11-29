use matrix_sdk::ruma::api::error::ErrorKind;

/// What went wrong, in terms an app can put into words.
///
/// The networks' errors are detailed debug structures; the apps need to know which sentence to
/// show and whether trying again could help. Each variant maps to one message in each app's
/// strings. Most cases are shared by every network; the few that only one network can produce
/// say so, and the app words them knowing which account the call was for.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum XeniaError {
    // MARK: Any network
    /// The username or password was wrong.
    #[error("invalid username or password")]
    InvalidCredentials,
    /// The account exists but was deactivated.
    #[error("account deactivated")]
    UserDeactivated,
    /// The server asked us to slow down.
    #[error("rate limited")]
    RateLimited,
    /// The server couldn't be reached at all (DNS, TLS, no route, timeout).
    #[error("server unreachable")]
    ServerUnreachable,
    /// The address answered, but not as a server of the account's network (no Matrix
    /// homeserver there, or no XMPP service for that domain).
    #[error("not a server for this network")]
    NotAServer,
    /// The server's certificate isn't valid for its address (expired, self-signed, or for another
    /// name). Never accepted: the connection would not be private.
    #[error("invalid certificate")]
    CertificateInvalid,
    /// The server (or where its address leads) doesn't use https, and isn't on this machine:
    /// a password or access token sent there could be read on the way.
    #[error("insecure server")]
    InsecureServer,
    /// The server only allows signing in through a web page (OIDC), which this build can't do.
    #[error("password login unsupported")]
    PasswordLoginUnsupported,
    /// Something needed a signed-in account and this one isn't.
    #[error("not signed in")]
    NotSignedIn,
    /// No account with that ID on this device (removed meanwhile, say).
    #[error("unknown account")]
    UnknownAccount,
    /// The account's network can't do this. `AccountCapabilities` says beforehand.
    #[error("unsupported by this network")]
    Unsupported,
    /// A conversation, message or person that isn't known here.
    #[error("not found")]
    NotFound,
    /// The server refused (no permission, not invited, banned).
    #[error("forbidden: {message}")]
    Forbidden { message: String },
    /// The server wants the account password before it does this (signing out another device).
    #[error("password required")]
    PasswordRequired,
    /// A photo in a chat with someone who isn't a contact: it loads when the person asks for it
    /// (`force`), not by itself.
    #[error("from someone who isn't a contact")]
    FromStranger,
    /// The server (or a proxy in front of it) refused something for its size (`M_TOO_LARGE`,
    /// HTTP 413).
    #[error("too large")]
    TooLarge,
    /// A file over the limit the server named.
    #[error("file over {max_bytes} bytes")]
    FileTooLarge { max_bytes: u64 },
    /// The account's server takes no files (XMPP without an upload service).
    #[error("no file sharing")]
    FilesUnavailable,
    /// The server doesn't let people change their name or photo.
    #[error("profile changes disabled: {message}")]
    ProfileChangeDisabled { message: String },
    /// The server refused this photo as a profile photo (its size or kind).
    #[error("photo not accepted: {message}")]
    PhotoNotAccepted { message: String },

    // MARK: Creating an account (XMPP in-band registration, invitations)
    /// The server doesn't let new accounts be created from an app.
    #[error("registration closed")]
    RegistrationClosed,
    /// Someone already has that username on that server.
    #[error("username taken")]
    UsernameTaken,
    /// The server doesn't allow that username (reserved, or characters it refuses).
    #[error("invalid username")]
    InvalidUsername,
    /// The server wants a stronger password.
    #[error("weak password")]
    WeakPassword,
    /// The invitation (a link or a scanned code) is malformed, used up or expired.
    #[error("invalid invitation")]
    InviteInvalid,

    // MARK: End-to-end encryption (XMPP's OMEMO)
    /// New devices of people in the conversation (or of mine) appeared since I last decided, so
    /// nothing was sent: the app shows each as "New device" with its fingerprint, and once the
    /// person accepts (`set_identity_trust` with `Verified` after comparing, or `Undecided` to
    /// accept without verifying) or refuses (`Distrusted`) each, sending again works.
    #[error("{} device(s) need a decision", identities.len())]
    UndecidedDevices { identities: Vec<crate::network::EncryptionIdentity> },
    /// The conversation is encrypted and the message couldn't be encrypted for anyone who
    /// should read it (they publish no devices, or none can be used). Nothing was sent in the
    /// clear instead.
    #[error("couldn't encrypt")]
    EncryptionFailed,

    // MARK: Matrix only
    /// The server doesn't offer the sync Xenia needs (simplified sliding sync).
    #[error("sliding sync unsupported")]
    SlidingSyncUnsupported,
    /// The recovery key didn't unlock the backup.
    #[error("invalid recovery key")]
    InvalidRecoveryKey,

    // MARK: Anything else
    /// Anything else. `message` is for logs, not for people.
    #[error("{message}")]
    Generic { message: String },
}

impl XeniaError {
    pub(crate) fn generic(error: impl std::fmt::Display) -> Self {
        Self::Generic { message: error.to_string() }
    }

    /// Classifies an HTTP-level failure from the SDK.
    pub(crate) fn from_http(error: &matrix_sdk::HttpError) -> Self {
        if let Some(kind) = error.client_api_error_kind() {
            return Self::from_kind(kind, error.to_string());
        }
        Self::from_text(&error.to_string())
    }

    fn from_kind(kind: &ErrorKind, message: String) -> Self {
        match kind {
            ErrorKind::Forbidden if is_login_failure(&message) => Self::InvalidCredentials,
            ErrorKind::Forbidden => Self::Forbidden { message },
            ErrorKind::UserDeactivated => Self::UserDeactivated,
            ErrorKind::LimitExceeded { .. } => Self::RateLimited,
            ErrorKind::NotFound => Self::NotFound,
            ErrorKind::TooLarge => Self::TooLarge,
            ErrorKind::Unrecognized => Self::NotAServer,
            ErrorKind::UserInUse => Self::UsernameTaken,
            ErrorKind::WeakPassword => Self::WeakPassword,
            _ => Self::Generic { message },
        }
    }

    /// The HTTP failure inside a wrapped SDK error (a timeline action, recovery), classified by
    /// what the server said rather than by the wrapper's text.
    pub(crate) fn from_source_chain(error: &(dyn std::error::Error + 'static)) -> Option<Self> {
        let mut current = Some(error);
        while let Some(error) = current {
            if let Some(http) = error.downcast_ref::<matrix_sdk::HttpError>() {
                return Some(Self::from_http(http));
            }
            if let Some(matrix_sdk::Error::Http(http)) = error.downcast_ref::<matrix_sdk::Error>() {
                return Some(Self::from_http(http));
            }
            current = error.source();
        }
        None
    }

    /// Last resort: the SDK's errors are nested enums whose useful part is often only in the
    /// rendered text, so the common cases are recognised by it.
    pub(crate) fn from_text(text: &str) -> Self {
        let lower = text.to_lowercase();
        let has = |needle: &str| lower.contains(needle);
        if has("invalid username or password") || has("invalid password") {
            Self::InvalidCredentials
        } else if has("m_forbidden") {
            // Only signing in says anything about the password; anywhere else it's permission.
            Self::Forbidden { message: text.to_owned() }
        } else if has("m_too_large") || has("[413") || has("413 payload too large") {
            // A proxy's 413 page isn't Matrix JSON, so only the status says it.
            Self::TooLarge
        } else if has("m_user_deactivated") {
            Self::UserDeactivated
        } else if has("m_limit_exceeded") {
            Self::RateLimited
        } else if has("sliding sync") || has("slidingsync") {
            Self::SlidingSyncUnsupported
        } else if has("certificate") || has("invalid peer certificate") || has("unknownissuer") {
            // Checked before the connection failures: a refused certificate reads as one too.
            Self::CertificateInvalid
        } else if has("error sending request")
            || has("dns")
            || has("connection refused")
            || has("timed out")
            || has("tcp connect")
        {
            Self::ServerUnreachable
        } else if has("well-known")
            || has("wellknown")
            || has("discovery")
            || has("invalid server name")
            || has("unrecognized")
            || has("expected value")
            // A bare 404 means the address isn't a Matrix server; a Matrix "not found" from one
            // (a missing event) doesn't.
            || (has("404") && !has("m_not_found"))
        {
            Self::NotAServer
        } else if has("m_not_found") {
            Self::NotFound
        } else {
            Self::Generic { message: text.to_owned() }
        }
    }
}

impl XeniaError {
    /// The same failure, read as the answer to changing my own name or photo. There a refusal
    /// is the server's policy, not a conversation's permissions: Synapse says
    /// "Changing avatar is disabled on this server" (`enable_set_avatar_url: false`) and
    /// "This avatar is not allowed" (`max_avatar_size`, `allowed_avatar_mimetypes`), both as
    /// M_FORBIDDEN; other servers say it with M_UNKNOWN.
    pub(crate) fn for_profile_change(self) -> Self {
        let lower = self.to_string().to_lowercase();
        let photo_refused = lower.contains("avatar is not allowed")
            || lower.contains("not an allowed")
            || lower.contains("unsupported media type")
            || lower.contains("m_too_large");
        match self {
            Self::TooLarge => Self::PhotoNotAccepted { message: "too large".to_owned() },
            Self::Forbidden { message } | Self::Generic { message } if photo_refused => {
                Self::PhotoNotAccepted { message }
            }
            Self::Forbidden { message } => Self::ProfileChangeDisabled { message },
            Self::Generic { message } if lower.contains("disabled") || lower.contains("not allowed to change") => {
                Self::ProfileChangeDisabled { message }
            }
            other => other,
        }
    }
}

fn is_login_failure(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("password") || m.contains("username") || m.contains("login")
}

impl From<matrix_sdk::Error> for XeniaError {
    fn from(error: matrix_sdk::Error) -> Self {
        Self::from_source_chain(&error).unwrap_or_else(|| Self::from_text(&error.to_string()))
    }
}

impl From<matrix_sdk::HttpError> for XeniaError {
    fn from(error: matrix_sdk::HttpError) -> Self {
        Self::from_http(&error)
    }
}

impl From<matrix_sdk::ClientBuildError> for XeniaError {
    fn from(error: matrix_sdk::ClientBuildError) -> Self {
        Self::from_text(&format!("{error:?} {error}"))
    }
}

impl From<matrix_sdk_ui::timeline::Error> for XeniaError {
    fn from(error: matrix_sdk_ui::timeline::Error) -> Self {
        Self::from_source_chain(&error).unwrap_or_else(|| Self::from_text(&error.to_string()))
    }
}

impl From<matrix_sdk::IdParseError> for XeniaError {
    fn from(_: matrix_sdk::IdParseError) -> Self {
        Self::NotFound
    }
}

impl From<std::io::Error> for XeniaError {
    fn from(error: std::io::Error) -> Self {
        Self::generic(error)
    }
}

pub type Result<T, E = XeniaError> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_common_failures_by_text() {
        assert_eq!(XeniaError::from_text("M_FORBIDDEN: Invalid username or password"), XeniaError::InvalidCredentials);
        assert_eq!(XeniaError::from_text("M_LIMIT_EXCEEDED: Too many requests"), XeniaError::RateLimited);
        assert_eq!(
            XeniaError::from_text("error sending request for url (http://nowhere.invalid/): dns error"),
            XeniaError::ServerUnreachable
        );
        assert_eq!(
            XeniaError::from_text("the server doesn't support sliding sync"),
            XeniaError::SlidingSyncUnsupported
        );
        assert!(matches!(XeniaError::from_text("something odd"), XeniaError::Generic { .. }));
        // A refused redaction is about permission, and a missing event isn't a missing server.
        assert!(matches!(
            XeniaError::from_text("[403 / M_FORBIDDEN] You don't have permission to redact events"),
            XeniaError::Forbidden { .. }
        ));
        assert_eq!(XeniaError::from_text("[404 / M_NOT_FOUND] Event not found"), XeniaError::NotFound);
        assert_eq!(
            XeniaError::from_text("AutoDiscovery error: well-known lookup failed [404 / M_NOT_FOUND]"),
            XeniaError::NotAServer
        );
        // A proxy's 413 page has no Matrix error code, only the status.
        assert_eq!(XeniaError::from_text("the server returned an error: [413] <non-json bytes>"), XeniaError::TooLarge);
        assert_eq!(XeniaError::from_text("[413 / M_TOO_LARGE] Upload request body is too large"), XeniaError::TooLarge);
    }

    #[test]
    fn sign_up_and_certificate_failures_have_their_own_cases() {
        let kind = |kind: ErrorKind| XeniaError::from_kind(&kind, String::new());
        assert_eq!(kind(ErrorKind::UserInUse), XeniaError::UsernameTaken);
        assert_eq!(kind(ErrorKind::WeakPassword), XeniaError::WeakPassword);
        assert_eq!(kind(ErrorKind::Unrecognized), XeniaError::NotAServer);
        assert_eq!(
            XeniaError::from_text("error sending request: invalid peer certificate: UnknownIssuer"),
            XeniaError::CertificateInvalid
        );
        // A refused connection is still the network, not the certificate.
        assert_eq!(XeniaError::from_text("tcp connect error: Connection refused"), XeniaError::ServerUnreachable);
    }

    #[test]
    fn profile_refusals_are_the_servers_policy() {
        let forbidden = |m: &str| XeniaError::Forbidden { message: m.to_owned() };
        assert!(matches!(
            forbidden("[400 / M_FORBIDDEN] Changing avatar is disabled on this server").for_profile_change(),
            XeniaError::ProfileChangeDisabled { .. }
        ));
        assert!(matches!(
            forbidden("[403 / M_FORBIDDEN] This avatar is not allowed").for_profile_change(),
            XeniaError::PhotoNotAccepted { .. }
        ));
        assert!(matches!(XeniaError::TooLarge.for_profile_change(), XeniaError::PhotoNotAccepted { .. }));
        assert!(matches!(
            XeniaError::from_text("[400 / M_UNKNOWN] Profile changes are disabled").for_profile_change(),
            XeniaError::ProfileChangeDisabled { .. }
        ));
        // Anything else keeps its meaning.
        assert_eq!(XeniaError::RateLimited.for_profile_change(), XeniaError::RateLimited);
        assert_eq!(XeniaError::ServerUnreachable.for_profile_change(), XeniaError::ServerUnreachable);
        assert!(matches!(
            XeniaError::from_text("[500 / M_UNKNOWN] Internal server error").for_profile_change(),
            XeniaError::Generic { .. }
        ));
    }
}
