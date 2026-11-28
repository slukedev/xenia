//! Making accounts and contacts from invites against a real Quark server.

mod common;

use common::{Options, PASSWORD, TestServer};
use xenia_xmpp::{Subscription, XmppAccount, XmppError, XmppUri, parse_uri};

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
