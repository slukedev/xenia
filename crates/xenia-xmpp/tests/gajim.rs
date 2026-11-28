//! OMEMO with Gajim's stack over a real server: slixmpp with slixmpp-omemo (python-omemo with
//! the twomemo and oldmemo backends) as the other account, both publishing and fetching
//! devices and bundles on Quark's PEP.
//!
//! Needs Quark (see `common`) and `XENIA_OMEMO_INTEROP_PYTHON` naming a Python with
//! `slixmpp-omemo` installed (it brings python-omemo, twomemo and oldmemo):
//!
//! ```sh
//! python3 -m venv /tmp/omemo-venv && /tmp/omemo-venv/bin/pip install slixmpp-omemo 'twomemo[xml]' 'oldmemo[xml]'
//! XENIA_OMEMO_INTEROP_PYTHON=/tmp/omemo-venv/bin/python cargo test -p xenia-xmpp --test gajim
//! ```

mod common;

use std::process::Stdio;

use common::{Client, PASSWORD, TestServer, WAIT};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};
use xenia_xmpp::{BareJid, EncryptionState, OmemoVersion, SendOptions, XmppEvent};

struct Gajim {
    child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    jid: BareJid,
    device_id: u32,
}

fn pem(der: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in der.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { TABLE[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    let body: Vec<String> = out.as_bytes().chunks(64).map(|line| String::from_utf8_lossy(line).into_owned()).collect();
    format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", body.join("\n"))
}

impl Gajim {
    async fn start(server: &TestServer, user: &str) -> Option<Self> {
        let Some(python) = std::env::var_os("XENIA_OMEMO_INTEROP_PYTHON") else {
            eprintln!("XENIA_OMEMO_INTEROP_PYTHON is not set; skipping the Gajim interop test");
            return None;
        };
        server.create_user(user).await;
        let ca = server.dir.path().join("ca.pem");
        std::fs::write(&ca, pem(&server.ca.ca_der)).expect("writes the CA");
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/interop/omemo_peer.py");
        let jid = server.jid(user);
        let mut child = tokio::process::Command::new(python)
            .arg("-I")
            .arg(script)
            .args([jid.to_string(), PASSWORD.to_owned(), "127.0.0.1".to_owned(), server.c2s.to_string()])
            .arg(&ca)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("starts the Python peer");
        let stdin = child.stdin.take().expect("stdin");
        let lines = BufReader::new(child.stdout.take().expect("stdout")).lines();
        let mut gajim = Self { child, stdin, lines, jid, device_id: 0 };
        let ready = gajim.next("ready").await;
        gajim.device_id = u32::try_from(ready["device_id"].as_u64().expect("device id")).expect("31-bit");
        Some(gajim)
    }

    async fn next(&mut self, event: &str) -> Value {
        let line = tokio::time::timeout(WAIT, self.lines.next_line())
            .await
            .unwrap_or_else(|_| panic!("Gajim sent no {event} in time"))
            .expect("reads")
            .expect("Gajim's peer is running");
        let value: Value = serde_json::from_str(&line).expect("JSON");
        assert_eq!(value["event"], event, "Gajim: {value}");
        value
    }

    async fn send(&mut self, to: &BareJid, version: &str, text: &str) {
        let line = json!({"cmd": "send", "to": to.to_string(), "version": version, "text": text});
        self.stdin.write_all(format!("{line}\n").as_bytes()).await.expect("writes");
        self.stdin.flush().await.expect("flushes");
    }

    async fn receive(&mut self) -> (String, String) {
        let message = self.next("message").await;
        (message["version"].as_str().expect("version").to_owned(), message["text"].as_str().expect("text").to_owned())
    }
}

impl Drop for Gajim {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

async fn wait_encrypted(client: &mut Client, from: &BareJid, body: &str) {
    let message = client.wait_for_body(from, body).await;
    assert!(message.encrypted && message.encryption.is_some_and(|e| !e.failed), "{body:?} didn't decrypt");
}

/// Alice adds Gajim's account; Gajim accepts and asks back, and Alice accepts.
async fn befriend(alice: &mut Client, gajim: &BareJid) {
    alice.account.add_contact(gajim, None).await.expect("adds");
    alice
        .wait_for("Gajim's request back", |e| {
            matches!(e, XmppEvent::SubscriptionRequest(r) if r.from == *gajim).then_some(())
        })
        .await;
    alice.account.accept_subscription(gajim).await.expect("accepts");
}

#[tokio::test(flavor = "multi_thread")]
async fn xenia_and_gajim_talk_omemo_2_over_a_real_server() {
    let server = quark_or_skip!();
    let Some(mut gajim) = Gajim::start(&server, "gajim").await else { return };
    server.create_user("alice").await;
    let mut alice = server.connect("alice").await;
    befriend(&mut alice, &gajim.jid).await;

    let listed = alice.account.omemo_devices(&gajim.jid).await.expect("devices");
    let device = listed.iter().find(|d| d.device_id == gajim.device_id).expect("Gajim's device");
    assert_eq!(device.versions, vec![OmemoVersion::V03, OmemoVersion::V2], "one id in both lists, like Xenia");
    assert!(device.fingerprint.is_some(), "its bundle is readable");
    assert_eq!(
        alice.account.encryption_state(&gajim.jid).await.expect("state"),
        EncryptionState::On { version: OmemoVersion::V2 }
    );

    // Before it speaks OMEMO 2 here, Gajim's OMEMO 0.3 reads, on the same device and identity.
    gajim.send(&alice.jid(), "0.3", "the old way").await;
    wait_encrypted(&mut alice, &gajim.jid, "the old way").await;

    alice.account.send_message(&gajim.jid, "hello gajim", SendOptions::default()).await.expect("sends");
    assert_eq!(gajim.receive().await, ("2".to_owned(), "hello gajim".to_owned()));
    gajim.send(&alice.jid(), "2", "hello xenia").await;
    wait_encrypted(&mut alice, &gajim.jid, "hello xenia").await;

    for round in 0..3 {
        let text = format!("xenia {round} <&>");
        alice.account.send_message(&gajim.jid, &text, SendOptions::default()).await.expect("sends");
        assert_eq!(gajim.receive().await, ("2".to_owned(), text));
        let text = format!("gajim {round}");
        gajim.send(&alice.jid(), "2", &text).await;
        wait_encrypted(&mut alice, &gajim.jid, &text).await;
    }

    // Once it spoke OMEMO 2, its OMEMO 0.3 is a downgrade, refused: shown as unreadable.
    gajim.send(&alice.jid(), "0.3", "downgraded").await;
    let refused =
        alice.wait_for_message("the refused downgrade", &gajim.jid, |m| m.encryption.is_some_and(|e| e.failed)).await;
    assert!(refused.body.is_none());
}
