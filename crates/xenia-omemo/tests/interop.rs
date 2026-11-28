//! Interoperability with Gajim's OMEMO stack: python-omemo with the oldmemo (OMEMO 0.3) and
//! twomemo (OMEMO 2) backends.
//!
//! Runs only when `XENIA_OMEMO_INTEROP_PYTHON` names a Python interpreter that has
//! `oldmemo[xml]` and `twomemo[xml]` installed, for example:
//!
//! ```sh
//! python3 -m venv /tmp/omemo-venv && /tmp/omemo-venv/bin/pip install 'oldmemo[xml]' 'twomemo[xml]'
//! XENIA_OMEMO_INTEROP_PYTHON=/tmp/omemo-venv/bin/python cargo test -p xenia-omemo --test interop
//! ```

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use common::{Directory, device, jid};
use serde_json::{Value, json};
use xenia_omemo::sce::Envelope;
use xenia_omemo::{Bundle, Encrypted, Fingerprint, Omemo, OmemoConfig, parse_encrypted, v2};
use xmpp_parsers::minidom::Element;

const GAJIM: &str = "gajim@example.org";
const XENIA: &str = "xenia@example.org";

struct Gajim {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    device_id: u32,
    bundle: Bundle,
    bundle_v2: v2::Bundle,
}

impl Gajim {
    /// Starts the Python peer, or returns `None` when interop testing is not set up.
    fn start() -> Option<Self> {
        let Some(python) = std::env::var_os("XENIA_OMEMO_INTEROP_PYTHON") else {
            eprintln!("XENIA_OMEMO_INTEROP_PYTHON is not set; skipping the Gajim interop test");
            return None;
        };
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/interop/gajim_peer.py");
        let mut child = Command::new(python)
            .arg("-I")
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("starts the Python peer");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        let mut gajim = Self {
            child,
            stdin,
            stdout,
            device_id: 0,
            bundle: Bundle {
                signed_pre_key_public: None,
                signed_pre_key_signature: None,
                identity_key: None,
                prekeys: None,
            },
            bundle_v2: v2::Bundle { spk_id: 0, spk: [0; 32], spks: [0; 64], ik: [0; 32], prekeys: Vec::new() },
        };
        let init = gajim.call(json!({"cmd": "init", "jid": GAJIM}));
        gajim.device_id = u32::try_from(init["device_id"].as_u64().expect("device id")).expect("31-bit");
        gajim.bundle = Bundle::try_from(element(init["bundle"].as_str().expect("bundle")))
            .expect("Gajim's bundle parses with xmpp-parsers");
        gajim.bundle_v2 = v2::Bundle::try_from(element(init["bundle_v2"].as_str().expect("bundle")))
            .expect("Gajim's OMEMO 2 bundle parses");
        Some(gajim)
    }

    fn call(&mut self, request: Value) -> Value {
        writeln!(self.stdin, "{request}").expect("writes");
        self.stdin.flush().expect("flushes");
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("reads");
        let reply: Value = serde_json::from_str(&line).expect("JSON reply");
        if let Some(error) = reply.get("error") {
            panic!("Gajim's stack failed on {request}: {error}");
        }
        reply
    }

    async fn meet(&mut self, xenia: &Omemo, directory: &Directory) {
        directory.put(jid(GAJIM), self.device_id, self.bundle.clone());
        directory.put_v2(jid(GAJIM), self.device_id, self.bundle_v2.clone());
        let bundle = xenia.own_bundle().await.expect("bundle");
        let bundle_v2 = xenia.own_bundle_v2().await.expect("bundle");
        self.call(json!({
            "cmd": "peer",
            "jid": XENIA,
            "device_id": xenia.device_id(),
            "bundle": String::from(&Element::from(bundle)),
            "bundle_v2": String::from(&Element::from(bundle_v2)),
        }));
    }

    /// Decrypts a message from Xenia; returns the text and what Gajim sent back on
    /// its own.
    fn read(&mut self, encrypted: &Encrypted) -> (Option<String>, Vec<Encrypted>) {
        let reply = self.call(json!({
            "cmd": "decrypt",
            "version": "0.3",
            "from": XENIA,
            "xml": String::from(&Element::from(encrypted.clone())),
        }));
        let sent =
            reply["sent"].as_array().expect("sent").iter().map(|xml| parse(xml.as_str().expect("xml"))).collect();
        (reply["text"].as_str().map(str::to_owned), sent)
    }

    fn write(&mut self, text: &str) -> Encrypted {
        let reply = self.call(json!({"cmd": "encrypt", "version": "0.3", "to": XENIA, "text": text}));
        parse(reply["xml"].as_str().expect("xml"))
    }

    fn read_v2(&mut self, encrypted: &v2::Encrypted) -> (Option<String>, Vec<v2::Encrypted>) {
        let reply = self.call(json!({
            "cmd": "decrypt",
            "version": "2",
            "from": XENIA,
            "xml": String::from(&Element::from(encrypted.clone())),
        }));
        let sent = reply["sent"]
            .as_array()
            .expect("sent")
            .iter()
            .map(|xml| v2::Encrypted::try_from(element(xml.as_str().expect("xml"))).expect("valid OMEMO 2 element"))
            .collect();
        (reply["text"].as_str().map(str::to_owned), sent)
    }

    fn write_v2(&mut self, text: &str) -> v2::Encrypted {
        let reply = self.call(json!({"cmd": "encrypt", "version": "2", "to": XENIA, "text": text}));
        v2::Encrypted::try_from(element(reply["xml"].as_str().expect("xml"))).expect("valid OMEMO 2 element")
    }

    fn fingerprint(&self) -> Fingerprint {
        let key = &self.bundle.identity_key.as_ref().expect("identity key").data;
        let hex: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
        hex.parse().expect("a fingerprint")
    }
}

impl Drop for Gajim {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn element(xml: &str) -> Element {
    xml.parse().expect("well-formed XML")
}

fn parse(xml: &str) -> Encrypted {
    parse_encrypted(element(xml), &OmemoConfig::default()).expect("valid OMEMO element")
}

async fn encrypt_for_gajim(xenia: &Omemo, gajim: &Gajim, text: &str, directory: &Directory) -> Encrypted {
    let outcome =
        xenia.encrypt(&[(jid(GAJIM), vec![gajim.device_id])], &[], text.as_bytes(), directory).await.expect("encrypts");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    for key in &outcome.encrypted.header.keys {
        assert_eq!(key.data[0], 0x33, "OMEMO 0.3 peers only accept version byte 0x33");
    }
    outcome.encrypted
}

async fn read_from_gajim(xenia: &Omemo, gajim: &Gajim, encrypted: &Encrypted) -> Option<String> {
    let decrypted = xenia.decrypt(&jid(GAJIM), encrypted).await.expect("decrypts Gajim's message");
    assert_eq!(decrypted.sender_device, gajim.device_id);
    assert_eq!(decrypted.fingerprint, gajim.fingerprint());
    decrypted.plaintext.map(|text| String::from_utf8(text).expect("utf-8"))
}

#[tokio::test]
async fn xenia_starts_a_session_with_gajim_and_they_talk_both_ways() {
    let Some(mut gajim) = Gajim::start() else { return };
    let directory = Directory::default();
    let xenia = device(XENIA, &directory).await;
    gajim.meet(&xenia, &directory).await;

    let first = encrypt_for_gajim(&xenia, &gajim, "hello from xenia", &directory).await;
    assert!(first.header.keys[0].prekey);
    let (text, sent) = gajim.read(&first);
    assert_eq!(text.as_deref(), Some("hello from xenia"));
    for automatic in sent {
        assert_eq!(read_from_gajim(&xenia, &gajim, &automatic).await, None, "only key transport");
    }

    let reply = gajim.write("hello from gajim");
    assert_eq!(read_from_gajim(&xenia, &gajim, &reply).await.as_deref(), Some("hello from gajim"));

    for round in 0..3 {
        for index in 0..2 {
            let text = format!("xenia {round}.{index}");
            let message = encrypt_for_gajim(&xenia, &gajim, &text, &directory).await;
            assert_eq!(gajim.read(&message).0, Some(text));
        }
        for index in 0..2 {
            let text = format!("gajim {round}.{index}");
            let message = gajim.write(&text);
            assert_eq!(read_from_gajim(&xenia, &gajim, &message).await, Some(text));
        }
    }
}

#[tokio::test]
async fn gajim_starts_a_session_with_xenia_and_they_talk_both_ways() {
    let Some(mut gajim) = Gajim::start() else { return };
    let directory = Directory::default();
    let xenia = device(XENIA, &directory).await;
    gajim.meet(&xenia, &directory).await;

    let first = gajim.write("hello from gajim");
    assert!(first.header.keys.iter().all(|key| key.prekey));
    let received = xenia.decrypt(&jid(GAJIM), &first).await.expect("decrypts");
    assert!(received.new_session);
    assert!(received.republish_bundle);
    assert_eq!(received.plaintext.as_deref(), Some(&b"hello from gajim"[..]));
    assert_eq!(received.fingerprint, gajim.fingerprint());

    let reply = encrypt_for_gajim(&xenia, &gajim, "hello from xenia", &directory).await;
    assert!(!reply.header.keys[0].prekey, "xenia answers on Gajim's session");
    assert_eq!(gajim.read(&reply).0.as_deref(), Some("hello from xenia"));

    let key_transport =
        xenia.encrypt_key_transport(&[(jid(GAJIM), vec![gajim.device_id])], &[], &directory).await.expect("encrypts");
    assert_eq!(gajim.read(&key_transport.encrypted).0, None);

    for round in 0..3 {
        let text = format!("gajim {round}");
        let message = gajim.write(&text);
        assert_eq!(read_from_gajim(&xenia, &gajim, &message).await, Some(text));
        let text = format!("xenia {round}");
        let message = encrypt_for_gajim(&xenia, &gajim, &text, &directory).await;
        assert_eq!(gajim.read(&message).0, Some(text));
    }
}

async fn encrypt_v2_for_gajim(xenia: &Omemo, gajim: &Gajim, text: &str, directory: &Directory) -> v2::Encrypted {
    let mut rng = rand::TryRngCore::unwrap_err(rand::rngs::OsRng);
    let envelope = Envelope::body(text, &jid(XENIA), &jid(GAJIM)).seal(&mut rng);
    let outcome =
        xenia.encrypt_v2(&[(jid(GAJIM), vec![gajim.device_id])], &[], &envelope, directory).await.expect("encrypts");
    assert!(outcome.skipped.is_empty(), "{:?}", outcome.skipped);
    outcome.encrypted
}

async fn read_v2_from_gajim(xenia: &Omemo, gajim: &Gajim, encrypted: &v2::Encrypted) -> Option<String> {
    let decrypted = xenia.decrypt_v2(&jid(GAJIM), encrypted).await.expect("decrypts Gajim's message");
    assert_eq!(decrypted.sender_device, gajim.device_id);
    assert_eq!(decrypted.fingerprint, gajim.fingerprint(), "one fingerprint for both versions");
    let plaintext = decrypted.plaintext?;
    let envelope = Envelope::parse(&plaintext).expect("an SCE envelope");
    envelope.check(&jid(GAJIM), &jid(XENIA), false).expect("affixes match");
    envelope.body_text()
}

#[tokio::test]
async fn xenia_starts_an_omemo_2_session_with_gajim_and_they_talk_both_ways() {
    let Some(mut gajim) = Gajim::start() else { return };
    let directory = Directory::default();
    let xenia = device(XENIA, &directory).await;
    gajim.meet(&xenia, &directory).await;

    let first = encrypt_v2_for_gajim(&xenia, &gajim, "hello from xenia", &directory).await;
    assert!(first.keys[0].keys[0].kex);
    let (text, sent) = gajim.read_v2(&first);
    assert_eq!(text.as_deref(), Some("hello from xenia"));
    assert!(!sent.is_empty(), "python-omemo answers a key exchange with an empty message");
    for automatic in sent {
        assert_eq!(read_v2_from_gajim(&xenia, &gajim, &automatic).await, None, "only an empty message");
    }
    let second = encrypt_v2_for_gajim(&xenia, &gajim, "after the empty message", &directory).await;
    assert!(!second.keys[0].keys[0].kex, "the empty message confirmed the session");
    assert_eq!(gajim.read_v2(&second).0.as_deref(), Some("after the empty message"));

    for round in 0..3 {
        for index in 0..2 {
            let text = format!("xenia {round}.{index} <&>");
            let message = encrypt_v2_for_gajim(&xenia, &gajim, &text, &directory).await;
            assert_eq!(gajim.read_v2(&message).0, Some(text));
        }
        for index in 0..2 {
            let text = format!("gajim {round}.{index}");
            let message = gajim.write_v2(&text);
            assert_eq!(read_v2_from_gajim(&xenia, &gajim, &message).await, Some(text));
        }
    }
}

#[tokio::test]
async fn gajim_starts_an_omemo_2_session_with_xenia_and_they_talk_both_ways() {
    let Some(mut gajim) = Gajim::start() else { return };
    let directory = Directory::default();
    let xenia = device(XENIA, &directory).await;
    gajim.meet(&xenia, &directory).await;

    let first = gajim.write_v2("hello from gajim");
    assert!(first.keys.iter().flat_map(|group| &group.keys).all(|key| key.kex));
    let received = xenia.decrypt_v2(&jid(GAJIM), &first).await.expect("decrypts");
    assert!(received.new_session && received.republish_bundle && received.needs_reply);
    let envelope = Envelope::parse(received.plaintext.as_deref().expect("payload")).expect("envelope");
    assert_eq!(envelope.body_text().as_deref(), Some("hello from gajim"));

    let recipients = xenia_omemo::Recipients { v03: Vec::new(), v2: vec![(jid(GAJIM), vec![gajim.device_id])] };
    let empty = xenia.encrypt_empty(&recipients, &directory).await.expect("encrypts").v2.expect("element");
    assert_eq!(gajim.read_v2(&empty).0, None);

    // Past the heartbeat counter, and Gajim's own staleness answer.
    for round in 0..60 {
        let text = format!("gajim {round}");
        let message = gajim.write_v2(&text);
        assert_eq!(read_v2_from_gajim(&xenia, &gajim, &message).await, Some(text));
    }
    let text = "xenia after a long chain";
    let reply = encrypt_v2_for_gajim(&xenia, &gajim, text, &directory).await;
    assert!(!reply.keys[0].keys[0].kex);
    assert_eq!(gajim.read_v2(&reply).0.as_deref(), Some(text));
    let message = gajim.write_v2("and back");
    assert_eq!(read_v2_from_gajim(&xenia, &gajim, &message).await.as_deref(), Some("and back"));
}
