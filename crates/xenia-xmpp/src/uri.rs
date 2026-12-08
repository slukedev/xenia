//! Onboarding links as QR codes carry them: `xmpp:` URIs (RFC 5122, XEP-0147) with the actions
//! of XEP-0401 / XEP-0379 (`register`, `roster` with `preauth`), `message` and `join`, and the
//! https invite pages servers like Quark make (`https://host/invite/TOKEN`).
//!
//! Everything here is pure and treats its input as hostile: bounded length, strict addresses,
//! tokens of a known shape, and unknown schemes or actions refused.

use jid::BareJid;
use reqwest::Url;

/// The longest link we look at.
pub const MAX_URI_BYTES: usize = 2048;

/// What a scanned link asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmppUri {
    /// Make an account on `domain` (XEP-0401), with this username when the invite fixes one.
    Register { domain: BareJid, username: Option<String>, preauth: Option<String> },
    /// Add `jid` as a contact; with `preauth`, they pre-approved us (XEP-0379). `ibr` says the
    /// token also creates an account on their server for someone without one.
    Roster { jid: BareJid, name: Option<String>, preauth: Option<String>, ibr: bool },
    /// Open a chat, optionally with a draft.
    Message { jid: BareJid, body: Option<String> },
    /// Join a room.
    Join { room: BareJid, password: Option<String> },
    /// Just an address.
    Address { jid: BareJid },
    /// An https invite page: fetch it to learn the `xmpp:` link inside.
    InvitePage { url: String, host: String, token: String },
}

/// Why a link was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UriError {
    #[error("too long")]
    TooLong,
    #[error("not an XMPP link")]
    UnknownScheme,
    #[error("invalid address")]
    InvalidAddress,
    #[error("invalid invite token")]
    InvalidToken,
    #[error("unsupported action")]
    UnsupportedAction,
    #[error("malformed link")]
    Malformed,
}

/// Invite tokens are short URL-safe strings (Quark: 24 characters of base64url).
pub fn plausible_token(token: &str) -> bool {
    (16..=128).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn percent_decode(text: &str) -> Result<String, UriError> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let (Some(&h), Some(&l)) = (bytes.get(i + 1), bytes.get(i + 2)) else {
                    return Err(UriError::Malformed);
                };
                let (Some(h), Some(l)) = (hex(h), hex(l)) else { return Err(UriError::Malformed) };
                out.push(h << 4 | l);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    let decoded = String::from_utf8(out).map_err(|_| UriError::Malformed)?;
    if decoded.chars().any(char::is_control) {
        return Err(UriError::Malformed);
    }
    Ok(decoded)
}

fn parse_jid(text: &str) -> Result<BareJid, UriError> {
    let decoded = percent_decode(text)?;
    if decoded.is_empty() || decoded.contains('/') || decoded.chars().any(char::is_whitespace) {
        return Err(UriError::InvalidAddress);
    }
    let jid = BareJid::new(&decoded).map_err(|_| UriError::InvalidAddress)?;
    // A domain needs a dot or to be a plain host name we can look up; IP literals and
    // addresses like "a@b" with no domain structure are refused.
    let domain = jid.domain().as_str();
    if domain.starts_with('[') || domain.parse::<std::net::IpAddr>().is_ok() || !domain.contains('.') {
        return Err(UriError::InvalidAddress);
    }
    Ok(jid)
}

/// Parses `key=value` pairs after the action (`;`-separated). Duplicate keys are refused, as
/// are more than a handful of them.
fn parse_params(text: &str) -> Result<Vec<(String, String)>, UriError> {
    let mut out: Vec<(String, String)> = Vec::new();
    for part in text.split(';').filter(|p| !p.is_empty()) {
        if out.len() >= 8 {
            return Err(UriError::Malformed);
        }
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        let key = percent_decode(key)?;
        if out.iter().any(|(k, _)| *k == key) {
            return Err(UriError::Malformed);
        }
        out.push((key, percent_decode(value)?));
    }
    Ok(out)
}

fn param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn token(params: &[(String, String)]) -> Result<Option<String>, UriError> {
    match param(params, "preauth") {
        None => Ok(None),
        Some(t) if plausible_token(t) => Ok(Some(t.to_owned())),
        Some(_) => Err(UriError::InvalidToken),
    }
}

fn bounded(value: Option<&str>, max_chars: usize) -> Option<String> {
    value.and_then(|v| crate::limits::clean_line(v, max_chars))
}

fn parse_xmpp(rest: &str) -> Result<XmppUri, UriError> {
    // An authority (`xmpp://me@host/...`) names the account to act as; we always act as the
    // signed-in one, so such links are refused rather than half-understood.
    if rest.starts_with("//") {
        return Err(UriError::Malformed);
    }
    let rest = rest.split('#').next().unwrap_or_default();
    let (path, query) = match rest.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (rest, None),
    };
    let jid = parse_jid(path)?;
    let Some(query) = query else { return Ok(XmppUri::Address { jid }) };
    let (action, params) = match query.split_once(';') {
        Some((action, params)) => (action, parse_params(params)?),
        None => (query, Vec::new()),
    };
    match action {
        "register" => {
            let username = jid.node().map(|n| n.as_str().to_owned());
            let domain = BareJid::new(jid.domain().as_str()).map_err(|_| UriError::InvalidAddress)?;
            Ok(XmppUri::Register { domain, username, preauth: token(&params)? })
        }
        "roster" | "subscribe" => {
            jid.node().ok_or(UriError::InvalidAddress)?;
            Ok(XmppUri::Roster {
                name: bounded(param(&params, "name"), crate::limits::MAX_NAME_CHARS),
                preauth: token(&params)?,
                ibr: param(&params, "ibr") == Some("y"),
                jid,
            })
        }
        "message" => Ok(XmppUri::Message { body: param(&params, "body").and_then(crate::limits::clean_body), jid }),
        "join" => {
            jid.node().ok_or(UriError::InvalidAddress)?;
            Ok(XmppUri::Join {
                password: param(&params, "password").map(str::to_owned).filter(|p| p.len() <= 256),
                room: jid,
            })
        }
        "" => Ok(XmppUri::Address { jid }),
        _ => Err(UriError::UnsupportedAction),
    }
}

fn parse_invite_page(text: &str) -> Result<XmppUri, UriError> {
    let url = Url::parse(text).map_err(|_| UriError::Malformed)?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(UriError::UnknownScheme);
    }
    let host = url.host_str().ok_or(UriError::Malformed)?.to_ascii_lowercase();
    let segments: Vec<&str> = url.path_segments().map(|s| s.filter(|p| !p.is_empty()).collect()).unwrap_or_default();
    match segments.as_slice() {
        ["invite", token] if plausible_token(token) => {
            Ok(XmppUri::InvitePage { url: url.to_string(), host, token: (*token).to_owned() })
        }
        ["invite", _] => Err(UriError::InvalidToken),
        _ => Err(UriError::UnknownScheme),
    }
}

/// Parses a scanned or pasted link.
pub fn parse_uri(input: &str) -> Result<XmppUri, UriError> {
    let input = input.trim();
    if input.len() > MAX_URI_BYTES {
        return Err(UriError::TooLong);
    }
    let (scheme, rest) = input.split_once(':').ok_or(UriError::UnknownScheme)?;
    match scheme.to_ascii_lowercase().as_str() {
        "xmpp" => parse_xmpp(rest),
        "https" => parse_invite_page(input),
        _ => Err(UriError::UnknownScheme),
    }
}

/// The `xmpp:` link inside an invite page's HTML: the first `href="xmpp:…"`, unescaped.
pub fn uri_in_invite_page(html: &str) -> Option<XmppUri> {
    let start = html.find("href=\"xmpp:")? + "href=\"".len();
    let end = start + html[start..].find('"')?;
    let link = html[start..end]
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    match parse_uri(&link).ok()? {
        page @ XmppUri::InvitePage { .. } => {
            let _ = page;
            None
        }
        uri => Some(uri),
    }
}

/// Our own contact link, with an invite token when there is one.
pub fn contact_uri(jid: &BareJid, preauth: Option<&str>) -> String {
    let address = jid.to_string().replace('%', "%25").replace('?', "%3F").replace('#', "%23").replace(';', "%3B");
    match preauth {
        Some(token) => format!("xmpp:{address}?roster;preauth={token}"),
        None => format!("xmpp:{address}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "abcdefghijklmnopqrstuvwx";

    fn jid(s: &str) -> BareJid {
        BareJid::new(s).expect("jid")
    }

    #[test]
    fn account_invites_with_and_without_a_username() {
        assert_eq!(
            parse_uri(&format!("xmpp:chat.example.org?register;preauth={TOKEN}")),
            Ok(XmppUri::Register { domain: jid("chat.example.org"), username: None, preauth: Some(TOKEN.into()) })
        );
        assert_eq!(
            parse_uri(&format!("xmpp:sam@chat.example.org?register;preauth={TOKEN}")),
            Ok(XmppUri::Register {
                domain: jid("chat.example.org"),
                username: Some("sam".into()),
                preauth: Some(TOKEN.into())
            })
        );
    }

    #[test]
    fn roster_invites_carry_the_token_and_ibr_flag() {
        assert_eq!(
            parse_uri(&format!("xmpp:kim@a.example?roster;preauth={TOKEN};ibr=y")),
            Ok(XmppUri::Roster { jid: jid("kim@a.example"), name: None, preauth: Some(TOKEN.into()), ibr: true })
        );
        assert!(
            matches!(parse_uri("xmpp:kim@a.example?roster;name=Kim%20Lee"), Ok(XmppUri::Roster { name: Some(n), preauth: None, .. }) if n == "Kim Lee")
        );
    }

    #[test]
    fn message_join_and_plain_addresses() {
        assert_eq!(
            parse_uri("xmpp:kim@a.example?message;body=hi%20there"),
            Ok(XmppUri::Message { jid: jid("kim@a.example"), body: Some("hi there".into()) })
        );
        assert_eq!(
            parse_uri("xmpp:team@rooms.a.example?join"),
            Ok(XmppUri::Join { room: jid("team@rooms.a.example"), password: None })
        );
        assert_eq!(parse_uri("XMPP:kim@a.example"), Ok(XmppUri::Address { jid: jid("kim@a.example") }));
        assert_eq!(parse_uri("xmpp:kim@a.example#frag"), Ok(XmppUri::Address { jid: jid("kim@a.example") }));
    }

    #[test]
    fn invite_pages_are_recognised() {
        assert_eq!(
            parse_uri(&format!("https://chat.example.org/invite/{TOKEN}")),
            Ok(XmppUri::InvitePage {
                url: format!("https://chat.example.org/invite/{TOKEN}"),
                host: "chat.example.org".into(),
                token: TOKEN.into()
            })
        );
        assert_eq!(parse_uri("https://chat.example.org/other/page"), Err(UriError::UnknownScheme));
        assert_eq!(parse_uri("http://chat.example.org/invite/abcdefghijklmnopqrstuvwx"), Err(UriError::UnknownScheme));
    }

    #[test]
    fn hostile_links_are_refused() {
        assert_eq!(parse_uri("javascript:alert(1)"), Err(UriError::UnknownScheme));
        assert_eq!(parse_uri("xmpp:a.example?register;preauth=../../etc"), Err(UriError::InvalidToken));
        assert_eq!(parse_uri("xmpp:a.example?register;preauth=short"), Err(UriError::InvalidToken));
        assert_eq!(
            parse_uri(&format!("xmpp:a.example?register;preauth={}", "a".repeat(200))),
            Err(UriError::InvalidToken)
        );
        assert_eq!(parse_uri("xmpp:kim@a.example?remove"), Err(UriError::UnsupportedAction));
        assert_eq!(parse_uri("xmpp:kim@127.0.0.1"), Err(UriError::InvalidAddress));
        assert_eq!(parse_uri("xmpp:kim@a.example/phone"), Err(UriError::InvalidAddress));
        assert_eq!(parse_uri("xmpp:kim%00@a.example"), Err(UriError::Malformed));
        assert_eq!(parse_uri("xmpp:kim@a.example?message;body=%zz"), Err(UriError::Malformed));
        assert_eq!(parse_uri("xmpp://me@a.example/kim@a.example"), Err(UriError::Malformed));
        assert_eq!(parse_uri("xmpp:a.example?roster"), Err(UriError::InvalidAddress));
        assert_eq!(
            parse_uri(&format!("xmpp:a.example?register;preauth={TOKEN};preauth={TOKEN}")),
            Err(UriError::Malformed)
        );
        assert_eq!(parse_uri(&"x".repeat(MAX_URI_BYTES + 1)), Err(UriError::TooLong));
        assert_eq!(parse_uri("xmpp:"), Err(UriError::InvalidAddress));
    }

    #[test]
    fn the_link_inside_an_invite_page() {
        let html = format!("<a class=\"button\" href=\"xmpp:kim@a.example?roster;preauth={TOKEN}&amp;x\">Open</a>");
        assert!(uri_in_invite_page(&html).is_none(), "an unescaped & makes a bad token");
        let html = format!("<p>x</p><a class=\"button\" href=\"xmpp:a.example?register;preauth={TOKEN}\">Open</a>");
        assert!(matches!(uri_in_invite_page(&html), Some(XmppUri::Register { .. })));
        assert!(uri_in_invite_page("<a href=\"https://evil\">").is_none());
    }

    #[test]
    fn our_own_link_round_trips() {
        let me = jid("me@a.example");
        assert_eq!(parse_uri(&contact_uri(&me, None)), Ok(XmppUri::Address { jid: me.clone() }));
        assert!(matches!(parse_uri(&contact_uri(&me, Some(TOKEN))), Ok(XmppUri::Roster { preauth: Some(_), .. })));
    }
}
