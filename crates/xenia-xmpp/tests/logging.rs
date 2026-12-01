//! The engine's own logs, at their most verbose, never hold message text, passwords or keys.
//! One test in its own binary: it installs the process's log subscriber.

mod common;

use std::{
    io::Write,
    sync::{Arc, Mutex},
};

use xenia_xmpp::SendOptions;

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn trace_logs_hold_no_bodies_passwords_or_keys() {
    let captured = Captured::default();
    let writer = captured.clone();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("xenia_xmpp=trace,xenia_omemo=trace"))
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .init();
    let server = quark_or_skip!();
    server.create_user("alice").await;
    server.create_user("bob").await;
    let mut alice = server.connect("alice").await;
    let mut bob = server.connect("bob").await;
    common::befriend(&mut alice, &mut bob).await;

    let secret = "meet at the old mill 7731";
    alice.account.send_message(&bob.jid(), secret, SendOptions::default()).await.expect("sends");
    bob.wait_for_body(&alice.jid(), secret).await;
    let path = server.dir.path().join("note.txt");
    std::fs::write(&path, b"the file's own secret").expect("writes");
    let sent = alice.account.send_file(&bob.jid(), &path, "note.txt", "text/plain").await.expect("sends");
    let url = sent.attachment.expect("attachment").url;
    let key = url.split_once('#').map(|(_, key)| key.to_owned()).expect("an aesgcm key");
    let target = server.dir.path().join("got.txt");
    bob.account.download_to(&url, &target, 1 << 20, None).await.expect("downloads");
    alice.account.set_encryption(&bob.jid(), false).await.expect("turns off");
    let plain = "an unencrypted line 4412";
    alice.account.send_message(&bob.jid(), plain, SendOptions::default()).await.expect("sends");
    bob.wait_for_body(&alice.jid(), plain).await;

    let logs = String::from_utf8_lossy(&captured.0.lock().expect("lock")).into_owned();
    assert!(logs.contains("online"), "the capture works: {logs}");
    for forbidden in [secret, plain, common::PASSWORD, key.as_str(), "the file's own secret", "<message", "<body"] {
        assert!(!logs.contains(forbidden), "the logs contain {forbidden:?}");
    }
}
