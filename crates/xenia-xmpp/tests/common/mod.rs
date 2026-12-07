//! A real Quark server for integration tests: its binary started on free loopback ports in a
//! temporary folder, with a certificate from a test CA that the accounts trust through the
//! injectable verifier, so TLS is validated as in production.
//!
//! Set `QUARK_BIN` to the binary (default `/home/user/quark/target/release/quark`); without it
//! the tests skip.

#![allow(dead_code)]

use std::{
    collections::HashMap,
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, KeyUsagePurpose};
use rustls::{RootCertStore, client::WebPkiServerVerifier, pki_types::CertificateDer};
use tokio::{io::AsyncWriteExt, process::Child, sync::broadcast};
use xenia_xmpp::{
    AccountConfig, BareJid, ConnectionState, SecretStore, ServerAddress, Timeouts, Transport, TrustPolicy, XmppAccount,
    XmppEvent,
};

pub const DOMAIN: &str = "quark.test";
pub const PASSWORD: &str = "correct horse battery";
/// How long any single expected thing may take before the test fails.
pub const WAIT: Duration = Duration::from_secs(20);

/// The Quark binary, or `None` (with a note) when the tests should skip.
pub fn quark_bin() -> Option<PathBuf> {
    let path = std::env::var_os("QUARK_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/home/user/quark/target/release/quark"));
    if path.is_file() {
        Some(path)
    } else {
        eprintln!("skipping: no Quark binary at {} (set QUARK_BIN)", path.display());
        None
    }
}

/// Skips the test when Quark isn't available.
#[macro_export]
macro_rules! quark_or_skip {
    () => {
        match common::TestServer::start().await {
            Some(server) => server,
            None => return,
        }
    };
    ($options:expr) => {
        match common::TestServer::start_with($options).await {
            Some(server) => server,
            None => return,
        }
    };
}

/// A CA and a leaf certificate for the test domain and its components.
pub struct TestCa {
    pub ca_der: CertificateDer<'static>,
    pub leaf_pem: String,
    pub leaf_key_pem: String,
}

impl TestCa {
    pub fn new(names: &[&str]) -> Self {
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("ca params");
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params.distinguished_name.push(DnType::CommonName, "Xenia Test CA");
        ca_params.key_usages =
            vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign, KeyUsagePurpose::DigitalSignature];
        let ca_key = KeyPair::generate().expect("ca key");
        let ca = CertifiedIssuer::self_signed(ca_params, ca_key).expect("ca cert");
        let leaf_params =
            CertificateParams::new(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>()).expect("leaf params");
        let leaf_key = KeyPair::generate().expect("leaf key");
        let leaf = leaf_params.signed_by(&leaf_key, &ca).expect("leaf cert");
        Self {
            ca_der: ca.der().clone(),
            leaf_pem: format!("{}{}", leaf.pem(), ca.pem()),
            leaf_key_pem: leaf_key.serialize_pem(),
        }
    }

    pub fn verifier(&self) -> TrustPolicy {
        let mut roots = RootCertStore::empty();
        roots.add(self.ca_der.clone()).expect("root");
        let verifier = WebPkiServerVerifier::builder_with_provider(
            Arc::new(roots),
            Arc::new(rustls::crypto::aws_lc_rs::default_provider()),
        )
        .build()
        .expect("verifier");
        TrustPolicy::Custom(verifier)
    }
}

/// Secrets in memory, as the Keychain would hold them.
#[derive(Default)]
pub struct MemorySecrets(Mutex<HashMap<String, String>>);

impl SecretStore for MemorySecrets {
    fn load(&self, key: &str) -> Option<String> {
        self.0.lock().expect("lock").get(key).cloned()
    }
    fn save(&self, key: &str, value: &str) -> bool {
        self.0.lock().expect("lock").insert(key.to_owned(), value.to_owned());
        true
    }
    fn delete(&self, key: &str) {
        self.0.lock().expect("lock").remove(key);
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").expect("bind").local_addr().expect("addr").port()
}

#[derive(Clone, Default)]
pub struct Options {
    /// `open`, `invite` or `closed`.
    pub sign_up: Option<&'static str>,
}

pub struct TestServer {
    pub dir: tempfile::TempDir,
    pub config_path: PathBuf,
    pub bin: PathBuf,
    pub ca: TestCa,
    pub c2s: u16,
    pub c2s_tls: u16,
    pub https: u16,
    child: Option<Child>,
    /// One secret store per device (data folder), surviving restarts like the Keychain.
    secrets: Mutex<HashMap<PathBuf, Arc<MemorySecrets>>>,
}

impl TestServer {
    pub async fn start() -> Option<Self> {
        Self::start_with(Options::default()).await
    }

    pub async fn start_with(options: Options) -> Option<Self> {
        // RUST_LOG=xenia_xmpp=debug shows the engine's side of a failing test.
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .try_init();
        let bin = quark_bin()?;
        let dir = tempfile::tempdir().expect("temp dir");
        let data = dir.path().join("data");
        let certs = dir.path().join("certs");
        std::fs::create_dir_all(&certs).expect("certs dir");
        let names = [DOMAIN, "rooms.quark.test", "upload.quark.test", "localhost"];
        let ca = TestCa::new(&names);
        std::fs::write(certs.join(format!("{DOMAIN}.crt")), &ca.leaf_pem).expect("cert");
        std::fs::write(certs.join(format!("{DOMAIN}.key")), &ca.leaf_key_pem).expect("key");
        let sign_up = options.sign_up.unwrap_or("open");
        // A port picked as free can be taken before Quark binds it (other tests' servers and
        // clients run in parallel); Quark then exits, and we try again with other ports.
        for _ in 0..8 {
            let ports = (free_port(), free_port(), free_port(), free_port());
            let config_path = write_config(dir.path(), &data, &certs, sign_up, ports);
            let log = std::fs::File::create(dir.path().join("quark.log")).expect("log");
            let mut child = tokio::process::Command::new(&bin)
                .arg("--config")
                .arg(&config_path)
                .stdout(Stdio::from(log.try_clone().expect("log")))
                .stderr(Stdio::from(log))
                .kill_on_drop(true)
                .spawn()
                .expect("quark starts");
            // Quark opens its admin socket only after every listener is bound.
            let socket = data.join("admin.sock");
            let deadline = tokio::time::Instant::now() + WAIT;
            let started = loop {
                if socket.exists() {
                    break true;
                }
                if child.try_wait().expect("status").is_some() {
                    break false;
                }
                assert!(tokio::time::Instant::now() < deadline, "Quark didn't start");
                tokio::time::sleep(Duration::from_millis(25)).await;
            };
            if started {
                let (c2s, c2s_tls, _, https) = ports;
                return Some(Self {
                    dir,
                    config_path,
                    bin,
                    ca,
                    c2s,
                    c2s_tls,
                    https,
                    child: Some(child),
                    secrets: Mutex::default(),
                });
            }
        }
        panic!(
            "Quark kept failing to start: {}",
            std::fs::read_to_string(dir.path().join("quark.log")).unwrap_or_default()
        );
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("quark.log")).unwrap_or_default()
    }

    /// Runs one admin command and returns its `value`, panicking when Quark refused.
    pub async fn ctl(&self, cmd: &str, args: serde_json::Value) -> serde_json::Value {
        let answer = self.ctl_raw(cmd, args).await;
        assert_eq!(answer["ok"], serde_json::Value::Bool(true), "{cmd} refused: {answer}");
        answer["value"].clone()
    }

    pub async fn ctl_raw(&self, cmd: &str, args: serde_json::Value) -> serde_json::Value {
        let request = serde_json::json!({ "cmd": cmd, "args": args }).to_string();
        let mut child = tokio::process::Command::new(&self.bin)
            .arg("--config")
            .arg(&self.config_path)
            .arg("ctl")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("ctl runs");
        let mut stdin = child.stdin.take().expect("stdin");
        stdin.write_all(request.as_bytes()).await.expect("writes");
        drop(stdin);
        let output = child.wait_with_output().await.expect("ctl finishes");
        serde_json::from_slice(&output.stdout).expect("ctl prints JSON")
    }

    pub async fn create_user(&self, user: &str) {
        self.ctl(
            "account.create",
            serde_json::json!({ "host": DOMAIN, "user": user, "password": PASSWORD, "role": "member" }),
        )
        .await;
    }

    pub fn jid(&self, user: &str) -> BareJid {
        BareJid::new(&format!("{user}@{DOMAIN}")).expect("jid")
    }

    /// An account config pointing at this server, trusting its CA.
    pub fn config(&self, user: &str, data_dir: &Path) -> AccountConfig {
        let secrets = self.secrets.lock().expect("lock").entry(data_dir.to_owned()).or_default().clone();
        let mut config = AccountConfig::new(data_dir, self.jid(user), secrets);
        config.trust = self.ca.verifier();
        config.server =
            Some(ServerAddress { host: "127.0.0.1".into(), port: self.c2s, transport: Transport::StartTls });
        config.http_resolve = vec![(DOMAIN.into(), SocketAddr::from(([127, 0, 0, 1], self.https)))];
        config.timeouts =
            Timeouts { request: Duration::from_secs(10), connect: Duration::from_secs(10), ..Timeouts::default() };
        config.resource_tag = "test".into();
        config
    }

    /// Opens and connects an existing user's account in its own data folder.
    pub async fn connect(&self, user: &str) -> Client {
        self.connect_device(user, user).await
    }

    /// Like [`connect`](Self::connect), for one of several devices of the same user.
    pub async fn connect_device(&self, user: &str, device: &str) -> Client {
        let data = self.dir.path().join("clients").join(device);
        self.connect_in(user, &data).await
    }

    pub async fn connect_in(&self, user: &str, data: &Path) -> Client {
        self.connect_with(user, data, |_| {}).await
    }

    /// Like [`connect_in`](Self::connect_in), with the account config adjusted first.
    pub async fn connect_with(&self, user: &str, data: &Path, adjust: impl FnOnce(&mut AccountConfig)) -> Client {
        let mut config = self.config(user, data);
        adjust(&mut config);
        let account = XmppAccount::open(config).await.expect("opens");
        let events = account.subscribe();
        account.set_password(PASSWORD).expect("password");
        account.connect().await.expect("connects");
        let mut client = Client { account, events };
        client.wait_until_synced().await;
        client
    }

    /// Stops the server (as a crash would).
    pub async fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
        }
    }
}

/// An account and its event stream.
pub struct Client {
    pub account: XmppAccount,
    pub events: broadcast::Receiver<XmppEvent>,
}

impl Client {
    pub fn jid(&self) -> BareJid {
        self.account.jid().clone()
    }

    /// Waits for an event matching `pick`, failing the test after [`WAIT`].
    pub async fn wait_for<T>(&mut self, what: &str, mut pick: impl FnMut(&XmppEvent) -> Option<T>) -> T {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            match tokio::time::timeout_at(deadline, self.events.recv()).await {
                Ok(Ok(event)) => {
                    if let Some(found) = pick(&event) {
                        return found;
                    }
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) => panic!("events closed waiting for {what}"),
                Err(_) => panic!("timed out waiting for {what}"),
            }
        }
    }

    /// Waits until the own archive has been caught up after connecting.
    pub async fn wait_until_synced(&mut self) {
        let me = self.jid();
        self.wait_for("archive sync", |e| {
            matches!(e, XmppEvent::HistorySynced { archive } if *archive == me).then_some(())
        })
        .await;
    }

    /// Waits for a new message with `body` in `conversation`.
    pub async fn wait_for_body(&mut self, conversation: &BareJid, body: &str) -> xenia_xmpp::Message {
        self.wait_for_body_in(&xenia_xmpp::Jid::from(conversation.clone()), body).await
    }

    /// Waits for a new message with `body` in `conversation`, a room occupant's for private
    /// messages.
    pub async fn wait_for_body_in(&mut self, conversation: &xenia_xmpp::Jid, body: &str) -> xenia_xmpp::Message {
        let what = format!("message {body:?}");
        self.wait_for(&what, |e| match e {
            XmppEvent::MessagesAdded { conversation: c, messages } if c == conversation => {
                messages.iter().find(|m| m.body.as_deref() == Some(body)).cloned()
            }
            _ => None,
        })
        .await
    }

    /// Waits for an update to message `id` that satisfies `check`.
    pub async fn wait_for_update(
        &mut self,
        what: &str,
        id: xenia_xmpp::MessageId,
        mut check: impl FnMut(&xenia_xmpp::Message) -> bool,
    ) -> xenia_xmpp::Message {
        self.wait_for(what, |e| match e {
            XmppEvent::MessagesUpdated { messages, .. } | XmppEvent::MessagesAdded { messages, .. } => {
                messages.iter().find(|m| m.id == id && check(m)).cloned()
            }
            _ => None,
        })
        .await
    }

    /// Waits for a new message in `conversation` that `check` accepts.
    pub async fn wait_for_message(
        &mut self,
        what: &str,
        conversation: &BareJid,
        mut check: impl FnMut(&xenia_xmpp::Message) -> bool,
    ) -> xenia_xmpp::Message {
        self.wait_for(what, |e| match e {
            XmppEvent::MessagesAdded { conversation: c, messages } if c == conversation => {
                messages.iter().find(|m| check(m)).cloned()
            }
            _ => None,
        })
        .await
    }

    /// Waits until nothing in `conversation` is unread, as when another device read it.
    pub async fn wait_until_read(&self, conversation: &BareJid, what: &str) {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let conversation = self.account.conversation(conversation).await.expect("reads");
            if conversation.is_some_and(|c| c.unread_count == 0) {
                return;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The server's read position (XEP-0490) for `conversation`, as a stanza-id and its `by`.
    pub async fn read_position(&self, conversation: &BareJid) -> Option<(String, String)> {
        let items = self
            .account
            .pep_items(None, "urn:xmpp:mds:displayed:0", Some(conversation.as_str()))
            .await
            .unwrap_or_default();
        items.iter().find(|(id, _)| id.as_deref() == Some(conversation.as_str())).and_then(|(_, displayed)| {
            let sid = displayed.get_child("stanza-id", "urn:xmpp:sid:0")?;
            Some((sid.attr("id")?.to_owned(), sid.attr("by")?.to_owned()))
        })
    }

    /// Waits until the server has `stanza_id` as the read position of `conversation`.
    pub async fn wait_for_read_position(&self, conversation: &BareJid, stanza_id: &str) {
        let deadline = tokio::time::Instant::now() + WAIT;
        while self.read_position(conversation).await.is_none_or(|(id, _)| id != stanza_id) {
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for the read position {stanza_id}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn wait_connected(&mut self) {
        if self.account.connection_state() == ConnectionState::Connected {
            return;
        }
        let mut state = self.account.watch_connection();
        tokio::time::timeout(WAIT, state.wait_for(|s| *s == ConnectionState::Connected))
            .await
            .expect("reconnects in time")
            .expect("state channel");
    }
}

/// Makes two users contacts with mutual presence subscriptions, through the real protocol.
pub async fn befriend(a: &mut Client, b: &mut Client) {
    let (a_jid, b_jid) = (a.jid(), b.jid());
    a.account.add_contact(&b_jid, None).await.expect("adds contact");
    b.wait_for("subscription request", |e| {
        matches!(e, XmppEvent::SubscriptionRequest(r) if r.from == a_jid).then_some(())
    })
    .await;
    b.account.accept_subscription(&a_jid).await.expect("accepts");
    a.wait_for("their request back", |e| {
        matches!(e, XmppEvent::SubscriptionRequest(r) if r.from == b_jid).then_some(())
    })
    .await;
    a.account.accept_subscription(&b_jid).await.expect("accepts back");
    for (client, other) in [(&mut *a, b_jid.clone()), (&mut *b, a_jid.clone())] {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let contact = client.account.contact(&other).await.expect("roster");
            if contact.is_some_and(|c| c.subscription == xenia_xmpp::Subscription::Both) {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "subscription never became mutual");
            let _ = tokio::time::timeout(Duration::from_secs(1), client.events.recv()).await;
        }
    }
}

fn write_config(dir: &Path, data: &Path, certs: &Path, sign_up: &str, ports: (u16, u16, u16, u16)) -> PathBuf {
    let (c2s, c2s_tls, http, https) = ports;
    let config = format!(
        r#"[server]
data_dir = {data:?}
log = "quark=warn"

[[host]]
domain = "{DOMAIN}"
admins = ["admin@{DOMAIN}"]
[host.settings]
sign_up = "{sign_up}"
min_password = {{ on = true, length = 8 }}

[listen]
c2s = ["127.0.0.1:{c2s}"]
c2s_tls = ["127.0.0.1:{c2s_tls}"]
s2s = []
s2s_tls = []
http = ["127.0.0.1:{http}"]
https = ["127.0.0.1:{https}"]

[limits]
auth_failures_per_minute = 1000
registrations_per_hour = 1000

[tls]
cert_dir = {certs:?}

[http]
public_url = "https://{DOMAIN}:{https}"

[turn]
enabled = false
"#
    );
    let path = dir.join("quark.toml");
    std::fs::write(&path, config).expect("config");
    path
}
