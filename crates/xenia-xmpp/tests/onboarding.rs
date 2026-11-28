//! Making accounts and contacts from invites, and checking a server before signing in, against
//! a real Quark server.

mod common;

use common::{Options, PASSWORD, TestServer};
use xenia_xmpp::{
    BareJid, ServerAddress, ServerCheck, ServerFeatures, Subscription, Transport, TrustPolicy, XmppAccount, XmppError,
    XmppUri, parse_uri,
};

async fn register(
    server: &TestServer,
    user: &str,
    password: &str,
    token: Option<&str>,
) -> Result<XmppAccount, XmppError> {
    let config = server.config(user, &server.dir.path().join("clients").join(user));
    XmppAccount::register(config, password, token).await
}

async fn admin_invite(server: &TestServer) -> (String, String) {
    let invite = server
        .ctl("invite.create", serde_json::json!({ "host": common::DOMAIN, "username": null, "role": "member", "days": 1, "reusable": false }))
        .await;
    (invite["token"].as_str().expect("token").to_owned(), invite["uri"].as_str().expect("uri").to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn open_sign_up_registers_and_signs_in() {
    let server = quark_or_skip!();
    let account = register(&server, "newbie", PASSWORD, None).await.expect("registers");
    assert!(account.connection_state().is_connected());
    account.ping().await.expect("pings");

    assert_eq!(register(&server, "newbie", PASSWORD, None).await.err(), Some(XmppError::UsernameTaken));
    assert!(matches!(register(&server, "weakling", "short", None).await, Err(XmppError::WeakPassword { .. })));
}

#[tokio::test(flavor = "multi_thread")]
async fn invite_only_sign_up_needs_a_valid_unused_token() {
    let server = quark_or_skip!(Options { sign_up: Some("invite") });
    assert!(matches!(register(&server, "carol", PASSWORD, None).await, Err(XmppError::RegistrationClosed { .. })));

    let (token, uri) = admin_invite(&server).await;
    let Ok(XmppUri::Register { domain, username: None, preauth: Some(scanned) }) = parse_uri(&uri) else {
        panic!("unexpected invite link {uri}");
    };
    assert_eq!(domain.as_str(), common::DOMAIN);
    assert_eq!(scanned, token);
    register(&server, "carol", PASSWORD, Some(&scanned)).await.expect("registers with the invite");

    // Single use: the next person can't reuse it.
    assert_eq!(register(&server, "dave", PASSWORD, Some(&token)).await.err(), Some(XmppError::InviteInvalid));

    // Revoked before use: refused too.
    let (revoked, _) = admin_invite(&server).await;
    server.ctl("invite.revoke", serde_json::json!({ "host": common::DOMAIN, "token": revoked })).await;
    assert_eq!(register(&server, "erin", PASSWORD, Some(&revoked)).await.err(), Some(XmppError::InviteInvalid));
    // A token of the wrong shape never leaves the device.
    assert_eq!(register(&server, "erin", PASSWORD, Some("../../x")).await.err(), Some(XmppError::InviteInvalid));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_roster_invite_makes_both_contacts() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("bob").await;
    let mut alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;

    let link = alice.account.contact_uri().await.expect("makes an invite link");
    let Ok(XmppUri::Roster { jid, preauth: Some(_), .. }) = parse_uri(&link) else { panic!("unexpected link {link}") };
    assert_eq!(jid, alice.jid());
    bob.account.open_uri(&link).await.expect("redeems");

    for (client, other) in [(&mut alice, server.jid("bob")), (&mut bob, server.jid("alice"))] {
        let deadline = tokio::time::Instant::now() + common::WAIT;
        loop {
            let contact = client.account.contact(&other).await.expect("roster");
            if contact.as_ref().is_some_and(|c| c.subscription == Subscription::Both) {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "not mutual: {contact:?}");
            let _ = tokio::time::timeout(std::time::Duration::from_millis(500), client.events.recv()).await;
        }
    }
    assert!(alice.account.subscription_requests().await.expect("list").is_empty(), "nobody had to approve anything");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invite_page_leads_to_its_link() {
    let server = quark_or_skip!(Options { sign_up: Some("invite") });
    let invite = server
        .ctl("invite.create", serde_json::json!({ "host": common::DOMAIN, "username": "frank", "role": "member", "days": 1, "reusable": false }))
        .await;
    let Some(page) = invite["page"].as_str() else {
        eprintln!("skipping: web pages are off on this server");
        return;
    };
    let config = server.config("frank", &server.dir.path().join("frank"));
    let uri = XmppAccount::resolve_invite_page(&config, page).await.expect("reads the page");
    let XmppUri::Register { username, preauth: Some(token), .. } = uri else { panic!("unexpected {uri:?}") };
    assert_eq!(username.as_deref(), Some("frank"));
    register(&server, "frank", PASSWORD, Some(&token)).await.expect("registers");
}

/// A server check against `server`, adjusted first.
async fn check(server: &TestServer, adjust: impl FnOnce(&mut xenia_xmpp::AccountConfig)) -> ServerCheck {
    let mut config = server.config("nobody", &server.dir.path().join("clients").join("check"));
    adjust(&mut config);
    XmppAccount::check_server(&config).await
}

/// Listens on loopback and answers every connection with `reply`, as a web server or anything
/// else that isn't XMPP would.
async fn impostor(reply: &'static [u8]) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, reply).await;
        }
    });
    port
}

fn at(port: u16, transport: Transport) -> Option<ServerAddress> {
    Some(ServerAddress { host: "127.0.0.1".into(), port, transport })
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_check_tells_a_server_from_anything_else_without_signing_in() {
    let server = quark_or_skip!();
    let ready = ServerCheck::Ready(ServerFeatures { can_register: true });
    assert_eq!(check(&server, |_| {}).await, ready, "STARTTLS");
    let direct = server.c2s_tls;
    assert_eq!(check(&server, |c| c.server = at(direct, Transport::DirectTls)).await, ready, "direct TLS");

    // The same verifier as signing in: a CA the device doesn't trust is refused.
    let untrusted = check(&server, |c| c.trust = TrustPolicy::Platform).await;
    assert!(matches!(untrusted, ServerCheck::CertificateInvalid { .. }), "{untrusted:?}");

    // A domain the server doesn't host answers, but not for that domain.
    let elsewhere = check(&server, |c| c.jid = BareJid::new("someone@elsewhere.test").expect("jid")).await;
    assert_eq!(elsewhere, ServerCheck::NotXmpp);

    let web = impostor(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n").await;
    assert_eq!(check(&server, |c| c.server = at(web, Transport::StartTls)).await, ServerCheck::NotXmpp);
    assert_eq!(check(&server, |c| c.server = at(web, Transport::DirectTls)).await, ServerCheck::NotXmpp);

    let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("binds").local_addr().expect("addr").port();
    let unreachable = check(&server, |c| c.server = at(closed, Transport::StartTls)).await;
    assert!(matches!(unreachable, ServerCheck::Unreachable { .. }), "{unreachable:?}");

    // The address being checked never reaches the server, only its domain.
    assert!(!server.log().contains("nobody"), "the address reached the server");
}
