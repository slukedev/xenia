//! A real Quark server for integration tests in other crates (the `testkit` feature): its binary
//! started on free loopback ports in a temporary folder, with a certificate from a throwaway CA
//! that accounts trust through [`TestServer::trust`], so TLS is checked as in production. A
//! stand-in push gateway ([`PushGateway`]) records the wake-ups Quark's push app server signs.
//!
//! Set `QUARK_BIN` to the binary (default `/home/user/quark/target/release/quark`); without one,
//! [`TestServer::start`] returns `None` and the test should pass without running.

use std::{
    collections::HashMap,
    net::{SocketAddr, TcpListener},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use jid::BareJid;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, KeyUsagePurpose};
use rustls::{RootCertStore, client::WebPkiServerVerifier, pki_types::CertificateDer};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Child,
};

use crate::config::{AccountConfig, SecretStore, ServerAddress, Timeouts, Transport, TrustPolicy};

pub const DOMAIN: &str = "quark.test";
/// The push app server's address on the test server.
pub const PUSH_SERVICE: &str = "push.quark.test";
pub const PASSWORD: &str = "correct horse battery";
/// The key id and secret Quark signs wake-ups with, as the gateway knows them.
pub const GATEWAY_KEY_ID: &str = "quark-test";
pub const GATEWAY_SECRET: &str = "a-long-shared-secret-for-the-test-gateway";
/// How long any single expected thing may take before a test fails.
pub const WAIT: Duration = Duration::from_secs(20);

/// The Quark binary, or `None` (with a note) when tests should skip.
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

/// A CA and a leaf certificate for the test domain and its components.
struct TestCa {
    ca_der: CertificateDer<'static>,
    leaf_pem: String,
    leaf_key_pem: String,
}

impl TestCa {
    fn new(names: &[&str]) -> Self {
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

    fn verifier(&self) -> TrustPolicy {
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

/// How the server is set up.
#[derive(Clone, Default)]
pub struct Options {
    /// `open` (the default), `invite` or `closed`.
    pub sign_up: Option<&'static str>,
    /// Turns the push app server on `push.quark.test` on, waking devices through this gateway
    /// URL (`http://127.0.0.1:…`, which Quark allows for loopback).
    pub push_gateway: Option<String>,
}

/// A running Quark server. Killed when dropped.
pub struct TestServer {
    pub dir: tempfile::TempDir,
    pub config_path: PathBuf,
    pub bin: PathBuf,
    ca: TestCa,
    pub c2s: u16,
    pub c2s_tls: u16,
    pub https: u16,
    child: Option<Child>,
}

impl TestServer {
    pub async fn start() -> Option<Self> {
        Self::start_with(Options::default()).await
    }

    pub async fn start_with(options: Options) -> Option<Self> {
        let bin = quark_bin()?;
        let dir = tempfile::tempdir().expect("temp dir");
        let data = dir.path().join("data");
        let certs = dir.path().join("certs");
        std::fs::create_dir_all(&certs).expect("certs dir");
        let names = [DOMAIN, "rooms.quark.test", "upload.quark.test", PUSH_SERVICE, "localhost"];
        let ca = TestCa::new(&names);
        std::fs::write(certs.join(format!("{DOMAIN}.crt")), &ca.leaf_pem).expect("cert");
        std::fs::write(certs.join(format!("{DOMAIN}.key")), &ca.leaf_key_pem).expect("key");
        // A port picked as free can be taken before Quark binds it (other tests' servers run in
        // parallel); Quark then exits, and we try again with other ports.
        for _ in 0..8 {
            let ports = (free_port(), free_port(), free_port(), free_port());
            let config_path = write_config(dir.path(), &data, &certs, &options, ports);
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
                return Some(Self { dir, config_path, bin, ca, c2s, c2s_tls, https, child: Some(child) });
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

    /// A single-use account invite (an `xmpp:…?register;preauth=…` link) made by the admin.
    pub async fn account_invite(&self) -> String {
        let invite = self
            .ctl(
                "invite.create",
                serde_json::json!({ "host": DOMAIN, "username": null, "role": "member", "days": 1, "reusable": false }),
            )
            .await;
        invite["uri"].as_str().expect("uri").to_owned()
    }

    pub fn jid(&self, user: &str) -> BareJid {
        BareJid::new(&format!("{user}@{DOMAIN}")).expect("jid")
    }

    /// The server's certificates, as accounts must trust them.
    pub fn trust(&self) -> TrustPolicy {
        self.ca.verifier()
    }

    /// Where accounts connect instead of looking the domain up.
    pub fn address(&self) -> ServerAddress {
        ServerAddress { host: "127.0.0.1".into(), port: self.c2s, transport: Transport::StartTls }
    }

    /// The HTTPS host overrides that reach this server's uploads and invite pages.
    pub fn http_resolve(&self) -> Vec<(String, SocketAddr)> {
        vec![(DOMAIN.into(), SocketAddr::from(([127, 0, 0, 1], self.https)))]
    }

    /// Short timeouts, so a failing test fails quickly.
    pub fn timeouts() -> Timeouts {
        Timeouts { request: Duration::from_secs(10), connect: Duration::from_secs(10), ..Timeouts::default() }
    }

    /// Points `config` at this server, trusting its CA.
    pub fn adjust(&self, config: &mut AccountConfig) {
        config.trust = self.trust();
        config.server = Some(self.address());
        config.http_resolve = self.http_resolve();
        config.timeouts = Self::timeouts();
        config.resource_tag = "test".into();
    }

    /// An account config for `user` pointing at this server.
    pub fn config(&self, user: &str, data_dir: &Path, secrets: Arc<dyn SecretStore>) -> AccountConfig {
        let mut config = AccountConfig::new(data_dir, self.jid(user), secrets);
        self.adjust(&mut config);
        config
    }

    /// Stops the server (as a crash would).
    pub async fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
        }
    }
}

fn write_config(dir: &Path, data: &Path, certs: &Path, options: &Options, ports: (u16, u16, u16, u16)) -> PathBuf {
    let (c2s, c2s_tls, http, https) = ports;
    let sign_up = options.sign_up.unwrap_or("open");
    let (push_setting, gateway) = match &options.push_gateway {
        Some(url) => (
            format!("push_server = {{ on = true, host = \"{PUSH_SERVICE}\", federated = false }}\n"),
            format!("[push_gateway]\nurl = \"{url}\"\nkey_id = \"{GATEWAY_KEY_ID}\"\nsecret = \"{GATEWAY_SECRET}\"\n"),
        ),
        None => (String::new(), String::new()),
    };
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
{push_setting}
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

{gateway}"#
    );
    let path = dir.join("quark.toml");
    std::fs::write(&path, config).expect("config");
    path
}

/// A stand-in for Xenia's push gateway: answers every POST with 200 and keeps its JSON body.
pub struct PushGateway {
    pub url: String,
    received: Arc<Mutex<Vec<serde_json::Value>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for PushGateway {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl PushGateway {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("binds");
        let url = format!("http://{}/api/xmpp", listener.local_addr().expect("addr"));
        let received: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
        let store = Arc::clone(&received);
        let task = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let store = Arc::clone(&store);
                tokio::spawn(async move {
                    if let Some(body) = read_request(&mut socket).await {
                        if let Ok(json) = serde_json::from_slice(&body) {
                            store.lock().expect("lock").push(json);
                        }
                        let _ = socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}").await;
                    }
                });
            }
        });
        Self { url, received, task }
    }

    /// Every wake-up so far.
    pub fn received(&self) -> Vec<serde_json::Value> {
        self.received.lock().expect("lock").clone()
    }

    /// Waits for at least `n` wake-ups and returns them.
    pub async fn wait_for(&self, n: usize) -> Vec<serde_json::Value> {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let got = self.received();
            if got.len() >= n {
                return got;
            }
            assert!(tokio::time::Instant::now() < deadline, "the gateway got {} of {n} wake-ups", got.len());
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

/// One HTTP/1.1 request's body (Content-Length framing; Quark sends nothing else).
async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<Vec<u8>> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..n]);
        if let Some(at) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        if buffer.len() > 64 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_ascii_lowercase();
    let length: usize =
        head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    while buffer.len() < header_end + length {
        let n = socket.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..n]);
    }
    Some(buffer[header_end..buffer.len().min(header_end + length)].to_vec())
}
