//! Making XMPP accounts and contacts from what people type and scan: addresses, sign-up on a
//! server, invitation links (`xmpp:` URIs and https invite pages, as QR codes carry them) and
//! my own contact link for a QR code.

use std::sync::Arc;

use xenia_xmpp::{AccountConfig, BareJid, ServerCheck, XmppAccount, XmppUri, parse_uri};

use super::{
    XmppNetwork, convert,
    session::{Reach, apply_reach},
};
use crate::{
    error::{Result, XeniaError},
    platform::ClientConfig,
};

/// What a scanned or pasted link is, for the app to offer the right next step. The app passes
/// the link itself on (`Messenger::sign_up_with_link`, `Messenger::redeem_contact_link`,
/// `Messenger::join`); invitation tokens never cross.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum OnboardingLink {
    /// An invitation to make an account on `server`, with the username fixed when the invite
    /// says one.
    SignUp { server: String, username: Option<String>, is_invite: bool },
    /// Someone's contact code: add them (pre-approved when `is_invite`). `can_sign_up` says the
    /// code also makes an account on their server for someone without one.
    Contact { address: String, name: Option<String>, is_invite: bool, can_sign_up: bool },
    /// Open a chat, with a draft.
    Chat { address: String, body: Option<String> },
    /// Join a group.
    Group { address: String, has_password: bool },
    /// Just an address: a person or a group.
    Address { address: String },
    /// An invitation page on `host`: the app shows it as an invitation; signing up or adding
    /// the contact reads the page first.
    InvitePage { host: String },
}

/// What a link scanned from a QR code (or pasted) is, or `None` when it's no XMPP link.
#[uniffi::export]
pub fn parse_onboarding_link(text: String) -> Option<OnboardingLink> {
    Some(match parse_uri(&text).ok()? {
        XmppUri::Register { domain, username, preauth } => {
            OnboardingLink::SignUp { server: domain.to_string(), username, is_invite: preauth.is_some() }
        }
        XmppUri::Roster { jid, name, preauth, ibr } => OnboardingLink::Contact {
            address: jid.to_string(),
            name,
            is_invite: preauth.is_some(),
            can_sign_up: ibr && preauth.is_some(),
        },
        XmppUri::Message { jid, body } => OnboardingLink::Chat { address: jid.to_string(), body },
        XmppUri::Join { room, password } => {
            OnboardingLink::Group { address: room.to_string(), has_password: password.is_some() }
        }
        XmppUri::Address { jid } => OnboardingLink::Address { address: jid.to_string() },
        XmppUri::InvitePage { host, .. } => OnboardingLink::InvitePage { host },
    })
}

/// What `Messenger::check_xmpp_server` found where an address points, for the sign-in field's
/// mark before the password step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum XmppServerCheck {
    /// An XMPP server that signing in would accept, with a valid certificate. `can_sign_up`: it
    /// offers making accounts (perhaps only with an invitation).
    Ready { can_sign_up: bool },
    /// The text has no domain to look at yet.
    InvalidAddress,
    /// Something answered, but not as an XMPP server for this domain.
    NotAServer,
    /// The server's certificate isn't valid for the domain (expired, self-signed, another name).
    CertificateInvalid,
    /// The server doesn't offer a secure sign-in (TLS, a mechanism Xenia trusts).
    Insecure,
    /// Nothing answered: no such domain, nothing listening, or no network.
    Unreachable,
}

/// The domain an address typed to sign in names: "luke@example.org", "xmpp:luke@example.org" or
/// just "example.org".
pub(crate) fn typed_domain(typed: &str) -> Option<BareJid> {
    let typed = typed.trim().trim_start_matches("xmpp:");
    let after_at = typed.rsplit_once('@').map_or(typed, |(_, domain)| domain);
    let domain = after_at.split('/').next()?.trim_end_matches('.');
    if domain.is_empty() || domain.contains(char::is_whitespace) {
        return None;
    }
    BareJid::new(domain).ok().filter(|jid| jid.node().is_none())
}

/// Looks for the XMPP server of the address's domain as signing in would, without signing in.
pub(crate) async fn check_server(config: &ClientConfig, reach: &Reach, typed: &str) -> XmppServerCheck {
    let Some(domain) = typed_domain(typed) else { return XmppServerCheck::InvalidAddress };
    let mut engine = AccountConfig::new(&config.data_dir, domain, Arc::new(NoSecrets));
    apply_reach(&mut engine, config, reach);
    match XmppAccount::check_server(&engine).await {
        ServerCheck::Ready(features) => XmppServerCheck::Ready { can_sign_up: features.can_register },
        ServerCheck::NotXmpp => XmppServerCheck::NotAServer,
        ServerCheck::CertificateInvalid { message } => {
            tracing::info!("The XMPP server's certificate isn't valid: {message}");
            XmppServerCheck::CertificateInvalid
        }
        ServerCheck::Insecure { message } => {
            tracing::info!("The XMPP server isn't secure enough: {message}");
            XmppServerCheck::Insecure
        }
        ServerCheck::Unreachable { message } => {
            tracing::debug!("No XMPP server answered: {message}");
            XmppServerCheck::Unreachable
        }
    }
}

/// The check never signs in, so it has no secrets to keep.
struct NoSecrets;

impl xenia_xmpp::SecretStore for NoSecrets {
    fn load(&self, _: &str) -> Option<String> {
        None
    }
    fn save(&self, _: &str, _: &str) -> bool {
        false
    }
    fn delete(&self, _: &str) {}
}

/// An address typed to sign in: "luke@example.org", with or without "xmpp:".
pub(crate) fn address(typed: &str) -> Result<BareJid> {
    let typed = typed.trim().trim_start_matches("xmpp:");
    let jid = BareJid::new(typed).map_err(|_| XeniaError::InvalidCredentials)?;
    if jid.node().is_none() {
        return Err(XeniaError::InvalidCredentials);
    }
    Ok(jid)
}

/// The address a new account gets: `username` on `server`, or a whole address in `username`.
pub(crate) fn new_address(server: &str, username: &str) -> Result<BareJid> {
    let username = username.trim();
    let server = server.trim().trim_start_matches("xmpp:").trim_end_matches('/');
    let typed =
        if username.contains('@') || server.is_empty() { username.to_owned() } else { format!("{username}@{server}") };
    let jid = BareJid::new(&typed).map_err(|_| XeniaError::InvalidUsername)?;
    if jid.node().is_none() {
        return Err(XeniaError::InvalidUsername);
    }
    Ok(jid)
}

/// Makes an account from an invitation link: an account invite, an https invite page, or a
/// contact code that can make accounts (whose owner then becomes a contact).
pub(crate) async fn sign_up_with_link(
    network: &Arc<XmppNetwork>,
    link: &str,
    username: &str,
    password: &str,
) -> Result<XmppAccount> {
    let mut uri = parse_uri(link).map_err(|_| XeniaError::InviteInvalid)?;
    if let XmppUri::InvitePage { host, .. } = &uri {
        // Any address on the page's host will do for reading it.
        let reader = BareJid::new(&format!("invite@{host}")).map_err(|_| XeniaError::InviteInvalid)?;
        uri = XmppAccount::resolve_invite_page(&network.engine_config(reader), link).await.map_err(convert::error)?;
    }
    match uri {
        XmppUri::Register { domain, username: fixed, preauth } => {
            let chosen = fixed.as_deref().unwrap_or(username);
            let jid = new_address(domain.as_str(), chosen)?;
            XmppAccount::register(network.engine_config(jid), password, preauth.as_deref())
                .await
                .map_err(convert::error)
        }
        XmppUri::Roster { jid: inviter, name, preauth, ibr } => {
            let jid = new_address(inviter.domain().as_str(), username)?;
            let token = if ibr { preauth.as_deref() } else { None };
            let account =
                XmppAccount::register(network.engine_config(jid), password, token).await.map_err(convert::error)?;
            if let Err(error) = account.redeem_roster_invite(&inviter, preauth.as_deref(), name.as_deref()).await {
                tracing::warn!("Signed up, but couldn't add the person who invited: {error}");
            }
            Ok(account)
        }
        _ => Err(XeniaError::InviteInvalid),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_say_what_they_offer() {
        assert_eq!(
            parse_onboarding_link("xmpp:chat.example.org?register;preauth=abcdefghijklmnopqrstuvwx".into()),
            Some(OnboardingLink::SignUp { server: "chat.example.org".into(), username: None, is_invite: true })
        );
        assert_eq!(
            parse_onboarding_link("xmpp:maya@chat.example.org?roster;preauth=abcdefghijklmnopqrstuvwx;ibr=y".into()),
            Some(OnboardingLink::Contact {
                address: "maya@chat.example.org".into(),
                name: None,
                is_invite: true,
                can_sign_up: true
            })
        );
        assert_eq!(
            parse_onboarding_link("xmpp:team@rooms.example.org?join".into()),
            Some(OnboardingLink::Group { address: "team@rooms.example.org".into(), has_password: false })
        );
        assert_eq!(
            parse_onboarding_link("https://chat.example.org/invite/abcdefghijklmnopqrstuvwx".into()),
            Some(OnboardingLink::InvitePage { host: "chat.example.org".into() })
        );
        assert_eq!(
            parse_onboarding_link("xmpp:maya@chat.example.org".into()),
            Some(OnboardingLink::Address { address: "maya@chat.example.org".into() })
        );
    }

    #[test]
    fn anything_else_is_no_link() {
        for text in [
            "",
            "hello",
            "https://example.org/",
            "matrix:u/maya:example.org",
            "xmpp://me@x.org/maya@chat.example.org",
            "xmpp:maya@chat.example.org?roster;preauth=../../x",
            "xmpp:maya@chat.example.org?frobnicate",
            "xmpp:maya@127.0.0.1",
        ] {
            assert_eq!(parse_onboarding_link(text.into()), None, "{text:?}");
        }
        assert_eq!(parse_onboarding_link(format!("xmpp:{}@x.org", "a".repeat(5000))), None);
    }

    #[test]
    fn new_addresses_come_from_a_username_and_a_server() {
        assert_eq!(new_address("chat.example.org", "luke").expect("address").as_str(), "luke@chat.example.org");
        assert_eq!(new_address("", "luke@chat.example.org").expect("address").as_str(), "luke@chat.example.org");
        assert_eq!(new_address("chat.example.org", ""), Err(XeniaError::InvalidUsername));
        assert_eq!(address("xmpp:luke@example.org").expect("address").as_str(), "luke@example.org");
        assert_eq!(address("example.org"), Err(XeniaError::InvalidCredentials));
    }

    #[test]
    fn the_server_check_looks_at_the_domain_of_whatever_is_typed() {
        let domain = |typed: &str| typed_domain(typed).map(|jid| jid.to_string());
        assert_eq!(domain("luke@example.org").as_deref(), Some("example.org"));
        assert_eq!(domain(" xmpp:luke@example.org/phone ").as_deref(), Some("example.org"));
        assert_eq!(domain("example.org").as_deref(), Some("example.org"));
        assert_eq!(domain("luke@Example.org.").as_deref(), Some("example.org"));
        for unusable in ["", "luke@", "@", "luke@exa mple.org", "luke@/phone"] {
            assert_eq!(domain(unusable), None, "{unusable:?}");
        }
    }
}
