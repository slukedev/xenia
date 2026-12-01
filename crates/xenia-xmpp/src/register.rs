//! Making accounts and contacts from invites: in-band registration (XEP-0077) with data forms
//! (XEP-0004), invite tokens (XEP-0401, `urn:xmpp:pars:0` and Quark's `urn:xmpp:ibr-token:0`),
//! pre-approved subscriptions (XEP-0379), and our own invite links (`urn:xmpp:invite#invite`).

use futures_util::{SinkExt, StreamExt};
use jid::{BareJid, Jid};
use minidom::Element;
use tokio_util::sync::CancellationToken;
use tokio_xmpp::{
    Stanza,
    parsers::{
        data_forms::{DataForm, DataFormType, Field},
        iq::Iq,
        ns,
        presence::Presence,
        roster::{self, Roster},
        stanza_error::{DefinedCondition, StanzaError},
    },
    xmlstream::{FallibleStreamElement, ReadError, Timeouts as StreamTimeouts, XmlStream, XmppStreamElement},
};

use std::time::Duration;

use crate::{
    XmppAccount,
    config::AccountConfig,
    error::{Result, XmppError},
    models::{ServerCheck, ServerFeatures},
    payloads::{Command, Preauth},
    tls::TlsConfigs,
    transport::{BoxedStream, NonzaQueue, Probe, SecureConnector},
    uri::{XmppUri, contact_uri, parse_uri, plausible_token, uri_in_invite_page},
    util::new_id,
};

type PreauthStream = XmlStream<BoxedStream, FallibleStreamElement>;

/// What a registration failure means for the person.
pub(crate) fn registration_error(error: &StanzaError) -> XmppError {
    let message = error.texts.values().next().cloned().unwrap_or_default();
    match error.defined_condition {
        DefinedCondition::Conflict => XmppError::UsernameTaken,
        DefinedCondition::NotAllowed | DefinedCondition::Forbidden | DefinedCondition::RegistrationRequired => {
            XmppError::RegistrationClosed { message }
        }
        DefinedCondition::NotAcceptable if message.to_lowercase().contains("password") => {
            XmppError::WeakPassword { message }
        }
        DefinedCondition::NotAcceptable | DefinedCondition::JidMalformed => XmppError::InvalidUsername { message },
        DefinedCondition::ItemNotFound => XmppError::InviteInvalid,
        DefinedCondition::PolicyViolation | DefinedCondition::ResourceConstraint => XmppError::RateLimited,
        _ => XmppError::from_stanza_error(error),
    }
}

/// Fields a registration form may ask for that we can fill in.
const KNOWN_FIELDS: &[&str] = &["FORM_TYPE", "username", "password", "token", "preauth"];

/// The answer to a registration form: our username and password (and token, when the form has
/// a field for it). Refuses forms that require anything else (a CAPTCHA, an email).
pub(crate) fn fill_form(form: &DataForm, username: &str, password: &str, token: Option<&str>) -> Result<DataForm> {
    if let Some(unknown) =
        form.fields.iter().find(|f| f.required && f.var.as_deref().is_some_and(|v| !KNOWN_FIELDS.contains(&v)))
    {
        return Err(XmppError::Unsupported { feature: format!("registration field {:?}", unknown.var) });
    }
    let mut fields = vec![Field::text_single("username", username), Field::text_single("password", password)];
    if let Some(token) = token {
        for var in ["token", "preauth"] {
            if form.fields.iter().any(|f| f.var.as_deref() == Some(var)) {
                fields.push(Field::text_single(var, token));
            }
        }
    }
    let form_type = form.form_type().unwrap_or(ns::REGISTER).to_owned();
    Ok(DataForm::new(DataFormType::Submit, &form_type, fields))
}

async fn request(stream: &mut PreauthStream, iq: Iq) -> Result<std::result::Result<Option<Element>, StanzaError>> {
    let id = iq.id().to_owned();
    stream.send(&XmppStreamElement::Stanza(Stanza::Iq(iq))).await.map_err(XmppError::unreachable)?;
    loop {
        match stream.next().await.map(|item| item.and_then(|el| el.into_read_error())) {
            Some(Ok(XmppStreamElement::Stanza(Stanza::Iq(answer)))) if answer.id() == id => {
                return Ok(match answer {
                    Iq::Result { payload, .. } => Ok(payload),
                    Iq::Error { error, .. } => Err(error),
                    _ => continue,
                });
            }
            Some(Ok(XmppStreamElement::StreamError(error))) => return Err(XmppError::other(error)),
            Some(Ok(_)) | Some(Err(ReadError::SoftTimeout)) => continue,
            Some(Err(ReadError::HardError(e))) => return Err(XmppError::unreachable(e)),
            Some(Err(ReadError::ParseError(e))) => return Err(XmppError::unreachable(e)),
            Some(Err(ReadError::StreamFooterReceived)) | None => return Err(XmppError::unreachable("stream closed")),
        }
    }
}

async fn register_on_stream(
    stream: &mut PreauthStream,
    username: &str,
    password: &str,
    token: Option<&str>,
) -> Result<()> {
    if let Some(token) = token {
        let preauth = Iq::from_set(new_id(), Preauth { token: token.to_owned() });
        if let Err(error) = request(stream, preauth).await? {
            return Err(match error.defined_condition {
                DefinedCondition::ItemNotFound | DefinedCondition::NotAuthorized | DefinedCondition::Forbidden => {
                    XmppError::InviteInvalid
                }
                _ => registration_error(&error),
            });
        }
    }
    let query = Element::builder("query", ns::REGISTER).build();
    let form = match request(stream, Iq::Get { from: None, to: None, id: new_id(), payload: query }).await? {
        Ok(Some(answer)) => answer.get_child("x", ns::DATA_FORMS).and_then(|x| DataForm::try_from(x.clone()).ok()),
        Ok(None) => None,
        Err(error) => return Err(registration_error(&error)),
    };
    let text = |name: &str, value: &str| Element::builder(name, ns::REGISTER).append(value).build();
    let mut submit =
        Element::builder("query", ns::REGISTER).append(text("username", username)).append(text("password", password));
    if let Some(form) = &form {
        let filled: Element = fill_form(form, username, password, token)?.into();
        submit = submit.append(filled);
    }
    let set = Iq::Set { from: None, to: None, id: new_id(), payload: submit.build() };
    match request(stream, set).await? {
        Ok(_) => Ok(()),
        Err(error) => Err(registration_error(&error)),
    }
}

/// A connector for a stream that never signs in (registration, the server check).
fn unauthenticated_connector(config: &AccountConfig, connect_timeout: Duration) -> Result<SecureConnector> {
    Ok(SecureConnector {
        tls: TlsConfigs::new(&config.trust)?,
        server: config.server.clone(),
        allow_plaintext_loopback: config.allow_plaintext_loopback,
        connect_timeout,
        kill: CancellationToken::new(),
        nonzas: NonzaQueue::default(),
        resolver: config.srv_resolver.clone().unwrap_or_else(|| std::sync::Arc::new(crate::transport::HickoryResolver)),
    })
}

/// How long the server check waits for any one step, and for all of it.
const CHECK_STEP: Duration = Duration::from_secs(5);
const CHECK_LIMIT: Duration = Duration::from_secs(10);

impl XmppAccount {
    /// Checks, before signing in, that the domain of `config.jid` hosts an XMPP server this
    /// account could sign in to: found as signing in finds it (SRV, then the domain itself),
    /// reached over TLS with a certificate valid for the domain, offering a sign-in mechanism
    /// we'd use. Reads the stream features and closes the stream: no account name, password or
    /// stanza is sent. Takes at most a few seconds; only `config`'s jid domain, trust, server,
    /// SRV resolver and timeouts are used.
    pub async fn check_server(config: &AccountConfig) -> ServerCheck {
        let connector = match unauthenticated_connector(config, config.timeouts.connect.min(CHECK_STEP)) {
            Ok(connector) => connector,
            Err(error) => return ServerCheck::Unreachable { message: error.to_string() },
        };
        let step = config.timeouts.request.min(CHECK_STEP);
        let timeouts = StreamTimeouts { read_timeout: step, response_timeout: step };
        let domain = Jid::from(BareJid::from_parts(None, config.jid.domain()));
        let probe = match tokio::time::timeout(CHECK_LIMIT, connector.probe(&domain, timeouts)).await {
            Ok(probe) => probe,
            Err(_) => return ServerCheck::Unreachable { message: "the server didn't answer in time".into() },
        };
        match probe {
            Probe::Features { can_authenticate: false, .. } => {
                ServerCheck::Insecure { message: "no sign-in mechanism we trust".into() }
            }
            Probe::Features { features, .. } => {
                ServerCheck::Ready(ServerFeatures { can_register: features.in_band_registration })
            }
            Probe::NotXmpp => ServerCheck::NotXmpp,
            Probe::Unreachable(error) => ServerCheck::Unreachable { message: error.to_string() },
            Probe::Refused(XmppError::CertificateInvalid { message }) => ServerCheck::CertificateInvalid { message },
            Probe::Refused(error) => ServerCheck::Insecure { message: error.to_string() },
        }
    }

    /// Makes the account `config.jid` on its server (XEP-0077), with an invite token when sign-up
    /// needs one, then opens it and signs in. The password goes to the secret store only.
    pub async fn register(config: AccountConfig, password: &str, preauth: Option<&str>) -> Result<XmppAccount> {
        let username =
            config.jid.node().ok_or_else(|| XmppError::invalid("the address needs a user name"))?.as_str().to_owned();
        if password.is_empty() {
            return Err(XmppError::WeakPassword { message: "empty password".into() });
        }
        if preauth.is_some_and(|t| !plausible_token(t)) {
            return Err(XmppError::InviteInvalid);
        }
        let connector = unauthenticated_connector(&config, config.timeouts.connect)?;
        let timeouts =
            StreamTimeouts { read_timeout: config.timeouts.request, response_timeout: config.timeouts.request };
        let domain = Jid::from(BareJid::from_parts(None, config.jid.domain()));
        let attempt = async {
            let (pending, _, encrypted) = connector.open_any(&domain, timeouts).await?;
            if !encrypted && !config.allow_plaintext_loopback {
                return Err(XmppError::InsecureServer { message: "registration needs TLS".into() });
            }
            let (features, mut stream) =
                pending.recv_features::<FallibleStreamElement>().await.map_err(XmppError::unreachable)?;
            if !features.in_band_registration {
                return Err(XmppError::RegistrationClosed { message: "the server doesn't offer sign-up".into() });
            }
            let outcome = register_on_stream(&mut stream, &username, password, preauth).await;
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                SinkExt::<&XmppStreamElement>::close(&mut stream),
            )
            .await;
            outcome
        };
        tokio::time::timeout(config.timeouts.connect + config.timeouts.request * 3, attempt)
            .await
            .map_err(|_| XmppError::Timeout)??;
        let account = XmppAccount::open(config).await?;
        account.set_password(password)?;
        account.connect().await?;
        Ok(account)
    }

    /// Adds the contact a scanned roster invite names, using its token so their server approves
    /// us without asking (XEP-0379); we pre-approve them back, so both sides end up subscribed.
    pub async fn redeem_roster_invite(&self, jid: &BareJid, preauth: Option<&str>, name: Option<&str>) -> Result<()> {
        if preauth.is_some_and(|t| !plausible_token(t)) {
            return Err(XmppError::InviteInvalid);
        }
        let item = roster::Item {
            jid: jid.clone(),
            name: name.and_then(|n| crate::limits::clean_line(n, crate::limits::MAX_NAME_CHARS)),
            subscription: roster::Subscription::None,
            ask: roster::Ask::None,
            groups: Vec::new(),
            approved: None,
        };
        self.inner.link.iq_set(None, Roster { ver: None, items: vec![item] }).await?;
        // Pre-approval (RFC 6121 §3.4): their subscription request back is accepted at once.
        self.inner.link.send(Presence::subscribed().with_to(jid.clone())).await?;
        let mut subscribe = Presence::subscribe().with_to(jid.clone());
        if let Some(token) = preauth {
            subscribe.add_payload(Preauth { token: token.to_owned() });
        }
        self.inner.link.send(subscribe).await.map(|_| ())
    }

    /// Acts on a scanned link that needs this account: a roster invite or a plain address
    /// adds the contact, a room link joins it. Account invites are for [`XmppAccount::register`].
    pub async fn open_uri(&self, link: &str) -> Result<XmppUri> {
        let uri = parse_uri(link).map_err(|e| XmppError::invalid(e.to_string()))?;
        match &uri {
            XmppUri::Roster { jid, name, preauth, .. } => {
                self.redeem_roster_invite(jid, preauth.as_deref(), name.as_deref()).await?
            }
            XmppUri::Address { jid } if jid.node().is_some() => self.add_contact(jid, None).await?,
            XmppUri::Join { room, password } => {
                let nick = self.jid().node().map(|n| n.as_str().to_owned()).unwrap_or_else(|| "me".into());
                self.join_room(room, &nick, password.as_deref()).await?;
            }
            _ => {}
        }
        Ok(uri)
    }

    /// Our contact link for a QR code: a roster invite with a fresh token when the server makes
    /// invites (`urn:xmpp:invite#invite`), else just our address.
    pub async fn contact_uri(&self) -> Result<String> {
        if !self.inner.rt().server.supports_invites {
            return Ok(contact_uri(self.jid(), None));
        }
        let domain = Jid::from(BareJid::from_parts(None, self.jid().domain()));
        let execute = Command {
            node: crate::disco::NODE_INVITE.to_owned(),
            action: Some("execute".into()),
            sessionid: None,
            status: None,
            payloads: Vec::new(),
        };
        let mut answer =
            self.inner.link.iq_set(Some(domain.clone()), execute).await?.and_then(|el| Command::try_from(el).ok());
        if let Some(command) = answer.as_ref().filter(|c| c.status.as_deref() == Some("executing")) {
            // A server that asks first: accept its defaults.
            let submit = Command {
                node: command.node.clone(),
                action: Some("complete".into()),
                sessionid: command.sessionid.clone(),
                status: None,
                payloads: vec![
                    DataForm { type_: DataFormType::Submit, title: None, instructions: None, fields: Vec::new() }
                        .into(),
                ],
            };
            answer = self.inner.link.iq_set(Some(domain), submit).await?.and_then(|el| Command::try_from(el).ok());
        }
        let link = answer
            .into_iter()
            .flat_map(|c| c.payloads)
            .filter_map(|p| DataForm::try_from(p).ok())
            .flat_map(|f| f.fields)
            .find(|f| f.var.as_deref() == Some("uri"))
            .and_then(|f| f.values.into_iter().next())
            .ok_or_else(|| XmppError::other("the invite command returned no link"))?;
        match parse_uri(&link) {
            Ok(XmppUri::Roster { ref jid, .. }) if jid == self.jid() => Ok(link),
            _ => Err(XmppError::other("the server's invite link isn't for this account")),
        }
    }

    /// Reads an https invite page (as Quark serves them) for the `xmpp:` link inside it.
    pub async fn resolve_invite_page(config: &AccountConfig, url: &str) -> Result<XmppUri> {
        let XmppUri::InvitePage { url, .. } = parse_uri(url).map_err(|e| XmppError::invalid(e.to_string()))? else {
            return Err(XmppError::invalid("not an invite page"));
        };
        let tls = TlsConfigs::new(&config.trust)?;
        let http = crate::upload::http_client(config, &tls)?;
        let mut response =
            http.get(&url).send().await.map_err(|e| XmppError::unreachable(format!("invite page: {e}")))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(XmppError::InviteInvalid);
        }
        if !response.status().is_success() {
            return Err(XmppError::other(format!("invite page: HTTP {}", response.status())));
        }
        let mut html = Vec::new();
        while let Some(chunk) =
            response.chunk().await.map_err(|e| XmppError::unreachable(format!("invite page: {e}")))?
        {
            if html.len() + chunk.len() > 512 * 1024 {
                return Err(XmppError::TooLarge { max_bytes: Some(512 * 1024) });
            }
            html.extend_from_slice(&chunk);
        }
        uri_in_invite_page(&String::from_utf8_lossy(&html)).ok_or(XmppError::InviteInvalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xmpp_parsers::{data_forms::FieldType, stanza_error::ErrorType};

    fn error(condition: DefinedCondition, text: &str) -> StanzaError {
        StanzaError::new(ErrorType::Cancel, condition, "en", text)
    }

    #[test]
    fn registration_failures_have_meanings() {
        assert_eq!(registration_error(&error(DefinedCondition::Conflict, "taken")), XmppError::UsernameTaken);
        assert!(matches!(
            registration_error(&error(DefinedCondition::NotAllowed, "by invitation")),
            XmppError::RegistrationClosed { .. }
        ));
        assert!(matches!(
            registration_error(&error(DefinedCondition::NotAcceptable, "The password needs 8 characters.")),
            XmppError::WeakPassword { .. }
        ));
        assert!(matches!(
            registration_error(&error(DefinedCondition::NotAcceptable, "That username is reserved.")),
            XmppError::InvalidUsername { .. }
        ));
        assert_eq!(registration_error(&error(DefinedCondition::ItemNotFound, "expired")), XmppError::InviteInvalid);
    }

    fn form(fields: Vec<Field>) -> DataForm {
        DataForm::new(DataFormType::Form, ns::REGISTER, fields)
    }

    #[test]
    fn forms_are_filled_with_what_we_know() {
        let mut token_field = Field::new("token", FieldType::TextSingle);
        token_field.required = false;
        let filled = fill_form(
            &form(vec![Field::new("username", FieldType::TextSingle), token_field]),
            "sam",
            "pw",
            Some("tok"),
        )
        .expect("fills");
        let vars: Vec<_> = filled.fields.iter().filter_map(|f| f.var.clone()).collect();
        assert!(
            vars.contains(&"username".into()) && vars.contains(&"password".into()) && vars.contains(&"token".into())
        );
    }

    #[test]
    fn forms_needing_more_are_refused() {
        let mut captcha = Field::new("ocr", FieldType::TextSingle);
        captcha.required = true;
        assert!(matches!(fill_form(&form(vec![captcha]), "sam", "pw", None), Err(XmppError::Unsupported { .. })));
    }
}
