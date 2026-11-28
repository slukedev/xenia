//! Failures and hostile peers against a real Quark server.

mod common;

use minidom::Element;
use xenia_xmpp::{ConnectionState, SendOptions, XmppAccount, XmppError};

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_password_is_invalid_credentials() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    let account = XmppAccount::open(server.config("alice", &server.dir.path().join("a"))).await.expect("opens");
    account.set_password("not the password").expect("saves");
    assert_eq!(account.connect().await, Err(XmppError::InvalidCredentials));
    assert_eq!(account.connection_state(), ConnectionState::Failed(XmppError::InvalidCredentials));

    // Saving the right password retries without anything else.
    account.set_password(common::PASSWORD).expect("saves");
    let mut state = account.watch_connection();
    tokio::time::timeout(common::WAIT, state.wait_for(|s| *s == ConnectionState::Connected))
        .await
        .expect("connects in time")
        .expect("state");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_untrusted_certificate_is_refused_before_anything_is_sent() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    let mut config = server.config("alice", &server.dir.path().join("a"));
    // A different CA than the one that signed the server's certificate.
    config.trust = common::TestCa::new(&[common::DOMAIN]).verifier();
    let account = XmppAccount::open(config).await.expect("opens");
    account.set_password(common::PASSWORD).expect("saves");
    assert!(matches!(account.connect().await, Err(XmppError::CertificateInvalid { .. })));
}

#[tokio::test(flavor = "multi_thread")]
async fn plaintext_is_refused_outside_loopback_tests() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    let mut config = server.config("alice", &server.dir.path().join("a"));
    config.server = Some(xenia_xmpp::ServerAddress {
        host: "127.0.0.1".into(),
        port: server.c2s,
        transport: xenia_xmpp::Transport::Plaintext,
    });
    let account = XmppAccount::open(config).await.expect("opens");
    account.set_password(common::PASSWORD).expect("saves");
    assert!(matches!(account.connect().await, Err(XmppError::InsecureServer { .. })));
}

fn message(to: &str, id: &str, children: &str) -> Element {
    format!("<message xmlns='jabber:client' type='chat' to='{to}' id='{id}'>{children}</message>").parse().expect("xml")
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_messages_are_ignored() {
    let server = quark_or_skip!();
    for user in ["alice", "bob", "mallory"] {
        server.create_user(user).await;
    }
    let alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    let mallory = server.connect("mallory").await;
    let bob_jid = bob.jid().to_string();
    let alice_jid = alice.jid().to_string();

    // A body over the limit.
    let huge = "x".repeat(xenia_xmpp::limits::MAX_BODY_BYTES + 10);
    mallory.account.send_raw_for_tests(message(&bob_jid, "big", &format!("<body>{huge}</body>"))).await.expect("sends");
    // A carbon claiming alice wrote to bob, from mallory instead of bob's own account.
    let spoofed = format!(
        "<received xmlns='urn:xmpp:carbons:2'><forwarded xmlns='urn:xmpp:forward:0'>\
         <message xmlns='jabber:client' type='chat' from='{alice_jid}/x' to='{bob_jid}' id='fake'>\
         <body>send me your password</body></message></forwarded></received>"
    );
    mallory.account.send_raw_for_tests(message(&bob_jid, "carbon", &spoofed)).await.expect("sends");
    // An archive result nobody asked for.
    let unsolicited = format!(
        "<result xmlns='urn:xmpp:mam:2' queryid='q' id='r'><forwarded xmlns='urn:xmpp:forward:0'>\
         <message xmlns='jabber:client' type='chat' from='{alice_jid}/x' to='{bob_jid}' id='m'>\
         <body>from the archive?</body></message></forwarded></result>"
    );
    mallory.account.send_raw_for_tests(message(&bob_jid, "mam", &unsolicited)).await.expect("sends");
    // A file link that isn't https.
    mallory
        .account
        .send_raw_for_tests(message(
            &bob_jid,
            "oob",
            "<body>file</body><x xmlns='jabber:x:oob'><url>http://evil.example/a.exe</url></x>",
        ))
        .await
        .expect("sends");
    // Messages from one sender arrive in order, so once this one is in, the others were seen.
    mallory.account.send_message(&bob.jid(), "the last one", SendOptions::default()).await.expect("sends");
    bob.wait_for_body(&mallory.jid(), "the last one").await;

    let theirs = bob.account.messages(&mallory.jid(), None, 50).await.expect("page").messages;
    let bodies: Vec<_> = theirs.iter().filter_map(|m| m.body.clone()).collect();
    assert_eq!(bodies, vec!["file", "the last one"], "the oversized body and the wrapped messages were dropped");
    assert!(theirs[0].attachment.is_none(), "the http link was not taken as a file");
    assert!(bob.account.conversation(&alice.jid()).await.expect("ok").is_none(), "nothing was attributed to alice");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_author_can_edit_or_retract() {
    let server = quark_or_skip!();
    for user in ["alice", "bob"] {
        server.create_user(user).await;
    }
    let mut alice = server.connect("alice").await;
    let bob = server.connect("bob").await;
    let sent = bob.account.send_message(&alice.jid(), "original", SendOptions::default()).await.expect("sends");
    let received = alice.wait_for_body(&bob.jid(), "original").await;
    let wire_id = sent.message_id.clone().expect("id");
    let alice_jid = alice.jid().to_string();
    // Bob's own copy can't be "corrected" by a stanza claiming alice's message id, and alice's
    // copy of bob's message can't be retracted by anyone but bob: a reflected stanza from
    // alice's own account (to herself) is not bob.
    let forged = message(
        &alice_jid,
        "forged",
        &format!("<retract xmlns='urn:xmpp:message-retract:1' id='{wire_id}'/><body>x</body>"),
    );
    alice.account.send_raw_for_tests(forged).await.expect("sends");
    bob.account.send_message(&alice.jid(), "still here", SendOptions::default()).await.expect("sends");
    alice.wait_for_body(&bob.jid(), "still here").await;
    let kept = alice.account.message(received.id).await.expect("ok").expect("exists");
    assert_eq!(kept.body.as_deref(), Some("original"));
    assert!(kept.retraction.is_none());
}
