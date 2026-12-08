//! Reconnect pacing against a real Quark server.

mod common;

use std::time::Duration;

use xenia_xmpp::{ConnectionState, XmppAccount, XmppEvent};

/// Two live clients on one device folder share a resource, so each connect kicks the other
/// (a `conflict` stream error). Without backoff across connections they'd reconnect many
/// times a second.
#[tokio::test(flavor = "multi_thread")]
async fn clients_kicking_each_other_back_off() {
    let server = quark_or_skip!();
    server.create_user("alice").await;
    let data = server.dir.path().join("clients").join("alice-phone");
    let mut first = server.connect_in("alice", &data).await;

    let second = XmppAccount::open(server.config("alice", &data)).await.expect("opens");
    second.set_password(common::PASSWORD).expect("password");
    let _ = second.connect().await;

    let mut connects = 0u64;
    let quiet = tokio::time::Instant::now() + Duration::from_secs(6);
    loop {
        match tokio::time::timeout_at(quiet, first.events.recv()).await {
            Ok(Ok(XmppEvent::ConnectionChanged(ConnectionState::Connected))) => connects += 1,
            Ok(Ok(_)) => {}
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(n))) => connects += n,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) | Err(_) => break,
        }
    }
    assert!(connects <= 6, "reconnected {connects} times in 6 s");
    second.disconnect().await;
}
