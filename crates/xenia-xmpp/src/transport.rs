//! Getting from a domain to an authenticated XMPP stream: DNS (SRV, XEP-0368), TCP, TLS or
//! STARTTLS, and SASL. This is tokio-xmpp's [`ServerConnector`] extension point with our own TLS,
//! so certificates go through the OS trust store and failures keep their meaning.

use std::{
    borrow::Cow,
    collections::BTreeSet,
    fmt, io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use futures_util::{FutureExt, SinkExt, StreamExt};
use jid::{FullJid, Jid};
use rustls::pki_types::ServerName;
use sasl::common::{ChannelBinding, Credentials};
use tokio::{
    io::{AsyncRead, AsyncWrite, BufStream, ReadBuf},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};
use tokio_xmpp::{
    connect::{AsyncReadAndWrite, ServerConnector, ServerConnectorError},
    error::{AuthError, Error as XmppStreamError},
    parsers::{
        ns,
        sasl::DefinedCondition,
        starttls::{self, Request},
    },
    stanzastream::Connection,
    xmlstream::{self, PendingFeaturesRecv, ReadError, StreamHeader, Timeouts as StreamTimeouts, XmppStreamElement},
};

use crate::{
    config::{ServerAddress, Transport},
    error::XmppError,
    limits::is_loopback_host,
    tls::{TlsConfigs, classify_handshake_error},
};

/// A transport that can be cut from outside: reads and writes fail once its token is cancelled.
/// This is how the app's "the network changed" and "going to the background" reach a stream
/// the stanza stream owns, so the stream sees a broken connection and resumes it (XEP-0198).
pub(crate) struct Killable<S> {
    inner: S,
    killed: Pin<Box<WaitForCancellationFutureOwned>>,
}

impl<S> Killable<S> {
    fn new(inner: S, token: CancellationToken) -> Self {
        Self { inner, killed: Box::pin(token.cancelled_owned()) }
    }

    fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        match self.killed.as_mut().poll(cx) {
            Poll::Ready(()) => Err(io::Error::new(io::ErrorKind::ConnectionAborted, "connection closed locally")),
            Poll::Pending => Ok(()),
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Killable<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Killable<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        self.check(cx)?;
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Top-level elements waiting to be written between stanzas (nonzas such as XEP-0352's
/// `<active/>`), which tokio-xmpp's stanza stream has no way to send.
pub(crate) type NonzaQueue = Arc<std::sync::Mutex<std::collections::VecDeque<Vec<u8>>>>;

/// Follows the XML we write closely enough to know when we're between two top-level elements
/// of the stream: serialized output only, so no comments, CDATA or unescaped `<` in values.
#[derive(Debug, Default)]
pub(crate) struct DepthTracker {
    depth: u32,
    state: TagState,
    name: Vec<u8>,
    closing: bool,
    self_closing: bool,
    quote: Option<u8>,
}

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
enum TagState {
    #[default]
    Text,
    Open,
    Name,
    Attributes,
    Declaration,
}

impl DepthTracker {
    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            match self.state {
                TagState::Text => {
                    if b == b'<' {
                        self.state = TagState::Open;
                        self.name.clear();
                        self.closing = false;
                        self.self_closing = false;
                        self.quote = None;
                    }
                }
                TagState::Open => match b {
                    b'/' => self.closing = true,
                    b'?' | b'!' => self.state = TagState::Declaration,
                    _ => {
                        self.name.push(b);
                        self.state = TagState::Name;
                    }
                },
                TagState::Name => match b {
                    b'>' => self.end_tag(),
                    b'/' => {
                        self.self_closing = true;
                        self.state = TagState::Attributes;
                    }
                    b if b.is_ascii_whitespace() => self.state = TagState::Attributes,
                    _ => self.name.push(b),
                },
                TagState::Attributes => match (self.quote, b) {
                    (Some(q), b) if b == q => self.quote = None,
                    (Some(_), _) => {}
                    (None, b'"' | b'\'') => {
                        self.quote = Some(b);
                        self.self_closing = false;
                    }
                    (None, b'/') => self.self_closing = true,
                    (None, b'>') => self.end_tag(),
                    (None, b) if b.is_ascii_whitespace() => {}
                    (None, _) => self.self_closing = false,
                },
                TagState::Declaration => {
                    if b == b'>' {
                        self.state = TagState::Text;
                    }
                }
            }
        }
    }

    fn end_tag(&mut self) {
        let is_stream = self.name.ends_with(b"stream:stream") || self.name == b"stream";
        if self.closing {
            self.depth = self.depth.saturating_sub(1);
        } else if is_stream {
            // A new stream header (after STARTTLS or SASL) starts over at the stream's level.
            self.depth = 1;
        } else if !self.self_closing {
            self.depth += 1;
        }
        self.state = TagState::Text;
    }

    /// Between top-level elements of an open stream.
    pub fn at_boundary(&self) -> bool {
        self.state == TagState::Text && self.depth == 1
    }
}

/// The writing side of a stream that can slip queued nonzas in between stanzas.
pub(crate) struct Injector<S> {
    inner: S,
    tracker: DepthTracker,
    queue: NonzaQueue,
    current: Option<(Vec<u8>, usize)>,
}

impl<S: AsyncWrite + Unpin> Injector<S> {
    fn new(inner: S, queue: NonzaQueue) -> Self {
        Self { inner, tracker: DepthTracker::default(), queue, current: None }
    }

    fn poll_inject(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        loop {
            if self.current.is_none() {
                if !self.tracker.at_boundary() {
                    return Poll::Ready(Ok(()));
                }
                let next = self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pop_front();
                match next {
                    Some(bytes) => self.current = Some((bytes, 0)),
                    None => return Poll::Ready(Ok(())),
                }
            }
            if let Some((bytes, offset)) = self.current.as_mut() {
                while *offset < bytes.len() {
                    let n = ready_io(Pin::new(&mut self.inner).poll_write(cx, &bytes[*offset..]))?;
                    let Some(n) = n else { return Poll::Pending };
                    if n == 0 {
                        return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                    }
                    *offset += n;
                }
            }
            self.current = None;
        }
    }
}

fn ready_io<T>(poll: Poll<io::Result<T>>) -> io::Result<Option<T>> {
    match poll {
        Poll::Ready(Ok(v)) => Ok(Some(v)),
        Poll::Ready(Err(e)) => Err(e),
        Poll::Pending => Ok(None),
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Injector<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: tokio::io::AsyncBufRead + Unpin> tokio::io::AsyncBufRead for Injector<S> {
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        Pin::new(&mut self.get_mut().inner).poll_fill_buf(cx)
    }

    fn consume(mut self: Pin<&mut Self>, amt: usize) {
        Pin::new(&mut self.inner).consume(amt);
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Injector<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let this = &mut *self;
        if this.poll_inject(cx)?.is_pending() {
            return Poll::Pending;
        }
        let n = match Pin::new(&mut this.inner).poll_write(cx, buf) {
            Poll::Ready(Ok(n)) => n,
            other => return other,
        };
        this.tracker.feed(&buf[..n]);
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.poll_inject(cx)?.is_pending() {
            return Poll::Pending;
        }
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// One place to try connecting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub host: String,
    pub port: u16,
    pub transport: Transport,
    priority: u16,
    weight: u16,
}

/// Orders SRV targets: lowest priority first, heavier first within one, and direct TLS before
/// STARTTLS when they tie (it saves a round trip and never shows plain bytes).
pub(crate) fn order_targets(mut targets: Vec<Target>) -> Vec<Target> {
    targets.sort_by_key(|t| (t.priority, u16::MAX - t.weight, t.transport != Transport::DirectTls));
    targets.dedup_by(|a, b| a.host == b.host && a.port == b.port && a.transport == b.transport);
    targets
}

async fn srv_targets(domain: &str) -> Vec<Target> {
    // The system resolver can be missing in sandboxes (no resolv.conf on iOS); then only the
    // fallback port is tried.
    let resolver = match hickory_resolver::TokioResolver::builder_tokio().and_then(|b| b.build()) {
        Ok(resolver) => resolver,
        Err(error) => {
            tracing::debug!(%error, "no DNS resolver for SRV lookups");
            return Vec::new();
        }
    };
    let lookups = [("_xmpps-client._tcp", Transport::DirectTls), ("_xmpp-client._tcp", Transport::StartTls)];
    let results = futures_util::future::join_all(lookups.iter().map(|(service, transport)| {
        let name = format!("{service}.{domain}.");
        let resolver = resolver.clone();
        async move { (*transport, resolver.srv_lookup(name).await) }
    }))
    .await;
    let mut targets = Vec::new();
    for (transport, result) in results {
        let Ok(lookup) = result else { continue };
        for record in lookup.answers() {
            let hickory_resolver::proto::rr::RData::SRV(srv) = &record.data else { continue };
            let host = srv.target.to_ascii();
            let host = host.trim_end_matches('.');
            // "." means the service is decidedly not available (RFC 2782).
            if host.is_empty() {
                continue;
            }
            targets.push(Target {
                host: host.to_owned(),
                port: srv.port,
                transport,
                priority: srv.priority,
                weight: srv.weight,
            });
        }
    }
    order_targets(targets)
}

/// Where to connect for `domain`, in order.
pub(crate) async fn targets(domain: &str, fixed: Option<&ServerAddress>) -> Vec<Target> {
    if let Some(fixed) = fixed {
        return vec![Target {
            host: fixed.host.clone(),
            port: fixed.port,
            transport: fixed.transport,
            priority: 0,
            weight: 0,
        }];
    }
    let mut found = srv_targets(domain).await;
    if found.is_empty() {
        found.push(Target {
            host: domain.to_owned(),
            port: 5222,
            transport: Transport::StartTls,
            priority: 0,
            weight: 0,
        });
    }
    found
}

async fn tcp_connect(host: &str, port: u16, timeout: Duration) -> io::Result<TcpStream> {
    // The OS resolver (getaddrinfo) for addresses: it knows VPNs, NAT64 and the system's DNS.
    let addrs: Vec<SocketAddr> = tokio::time::timeout(timeout, tokio::net::lookup_host((host, port)))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "DNS timed out"))??
        .collect();
    if addrs.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "no addresses"));
    }
    // Happy eyeballs, simply: every address at once, the first to answer wins.
    let attempts = addrs.into_iter().map(|addr| TcpStream::connect(addr).boxed());
    match tokio::time::timeout(timeout, futures_util::future::select_ok(attempts)).await {
        Ok(Ok((stream, _))) => {
            stream.set_nodelay(true)?;
            Ok(stream)
        }
        Ok(Err(error)) => Err(error),
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "connect timed out")),
    }
}

/// A failure that keeps its meaning through tokio-xmpp's error type.
#[derive(Debug)]
pub(crate) struct ConnectFailure(pub XmppError);

impl fmt::Display for ConnectFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for ConnectFailure {}
impl ServerConnectorError for ConnectFailure {}

/// The stream type our connector hands to tokio-xmpp.
pub(crate) type BoxedStream = Box<dyn AsyncReadAndWrite + 'static>;

/// Connects to an XMPP server with our TLS settings.
#[derive(Clone)]
pub(crate) struct SecureConnector {
    pub tls: TlsConfigs,
    pub server: Option<ServerAddress>,
    pub allow_plaintext_loopback: bool,
    pub connect_timeout: Duration,
    /// Cancelled to cut the connection this connector makes next.
    pub kill: CancellationToken,
    /// Nonzas for the connection this connector makes next.
    pub nonzas: NonzaQueue,
}

impl fmt::Debug for SecureConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecureConnector").field("server", &self.server).finish_non_exhaustive()
    }
}

impl SecureConnector {
    async fn open(
        &self,
        target: &Target,
        jid: &Jid,
        timeouts: StreamTimeouts,
    ) -> Result<(PendingFeaturesRecv<BoxedStream>, ChannelBinding, bool), XmppError> {
        let domain = jid.domain().as_str();
        let tcp = tcp_connect(&target.host, target.port, self.connect_timeout).await.map_err(XmppError::unreachable)?;
        let tcp = Killable::new(tcp, self.kill.clone());
        let header = || StreamHeader {
            to: Some(Cow::Borrowed(domain)),
            from: Some(Cow::Owned(jid.to_bare().to_string())),
            id: None,
        };
        match target.transport {
            Transport::DirectTls => {
                let (tls, binding) = handshake(self.tls.direct.clone(), tcp, domain).await?;
                let stream: BoxedStream = Box::new(Injector::new(BufStream::new(tls), self.nonzas.clone()));
                let pending = xmlstream::initiate_stream(stream, ns::JABBER_CLIENT, header(), timeouts)
                    .await
                    .map_err(XmppError::unreachable)?;
                Ok((pending, binding, true))
            }
            Transport::StartTls => {
                let pending = xmlstream::initiate_stream(BufStream::new(tcp), ns::JABBER_CLIENT, header(), timeouts)
                    .await
                    .map_err(XmppError::unreachable)?;
                let (features, mut stream) = pending
                    .recv_features::<xmlstream::FallibleStreamElement>()
                    .await
                    .map_err(XmppError::unreachable)?;
                if !features.can_starttls() {
                    return Err(XmppError::InsecureServer { message: "the server doesn't offer STARTTLS".into() });
                }
                stream
                    .send(&XmppStreamElement::Starttls(starttls::Nonza::Request(Request)))
                    .await
                    .map_err(XmppError::unreachable)?;
                loop {
                    match stream.next().await.map(|item| item.and_then(|el| el.into_read_error())) {
                        Some(Ok(XmppStreamElement::Starttls(starttls::Nonza::Proceed(_)))) => break,
                        Some(Ok(_)) | Some(Err(ReadError::SoftTimeout)) => continue,
                        Some(Err(ReadError::HardError(e))) => return Err(XmppError::unreachable(e)),
                        Some(Err(ReadError::ParseError(e))) => return Err(XmppError::unreachable(e)),
                        Some(Err(ReadError::StreamFooterReceived)) | None => {
                            return Err(XmppError::unreachable("the server closed the stream before TLS"));
                        }
                    }
                }
                let tcp = stream.into_inner().into_inner();
                let (tls, binding) = handshake(self.tls.starttls.clone(), tcp, domain).await?;
                let stream: BoxedStream = Box::new(Injector::new(BufStream::new(tls), self.nonzas.clone()));
                let pending = xmlstream::initiate_stream(stream, ns::JABBER_CLIENT, header(), timeouts)
                    .await
                    .map_err(XmppError::unreachable)?;
                Ok((pending, binding, true))
            }
            Transport::Plaintext => {
                if !(self.allow_plaintext_loopback && is_loopback_host(&target.host)) {
                    return Err(XmppError::InsecureServer {
                        message: "plaintext is only allowed to loopback in tests".into(),
                    });
                }
                let stream: BoxedStream = Box::new(Injector::new(BufStream::new(tcp), self.nonzas.clone()));
                let pending = xmlstream::initiate_stream(stream, ns::JABBER_CLIENT, header(), timeouts)
                    .await
                    .map_err(XmppError::unreachable)?;
                Ok((pending, ChannelBinding::None, false))
            }
        }
    }

    /// Connects to the first target that answers; certificate and protocol failures stop the
    /// search (another address of the same domain won't be more trustworthy).
    pub(crate) async fn open_any(
        &self,
        jid: &Jid,
        timeouts: StreamTimeouts,
    ) -> Result<(PendingFeaturesRecv<BoxedStream>, ChannelBinding, bool), XmppError> {
        let mut last = XmppError::unreachable("no server address");
        for target in targets(jid.domain().as_str(), self.server.as_ref()).await {
            match self.open(&target, jid, timeouts).await {
                Ok(open) => return Ok(open),
                Err(error @ (XmppError::CertificateInvalid { .. } | XmppError::InsecureServer { .. })) => {
                    return Err(error);
                }
                Err(error) => {
                    tracing::debug!(host = %target.host, port = target.port, %error, "connection attempt failed");
                    last = error;
                }
            }
        }
        Err(last)
    }
}

impl ServerConnector for SecureConnector {
    type Stream = BoxedStream;

    async fn connect(
        &self,
        jid: &Jid,
        _ns: &'static str,
        timeouts: StreamTimeouts,
    ) -> Result<(PendingFeaturesRecv<Self::Stream>, ChannelBinding), XmppStreamError> {
        let (pending, binding, _) =
            self.open_any(jid, timeouts).await.map_err(|e| XmppStreamError::Connection(Box::new(ConnectFailure(e))))?;
        Ok((pending, binding))
    }
}

async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(
    config: Arc<rustls::ClientConfig>,
    stream: S,
    domain: &str,
) -> Result<(tokio_rustls::client::TlsStream<S>, ChannelBinding), XmppError> {
    // The certificate must be for the XMPP domain, not the SRV target (RFC 6120 §13.7.2.1).
    let name = ServerName::try_from(domain.to_owned()).map_err(|e| XmppError::invalid(format!("domain: {e}")))?;
    let tls = TlsConnector::from(config).connect(name, stream).await.map_err(|e| classify_handshake_error(&e))?;
    let (_, connection) = tls.get_ref();
    let binding = match connection.protocol_version() {
        Some(rustls::ProtocolVersion::TLSv1_3) => {
            let data = connection
                .export_keying_material(vec![0u8; 32], b"EXPORTER-Channel-Binding", None)
                .map_err(|e| XmppError::other(format!("channel binding: {e}")))?;
            ChannelBinding::TlsExporter(data)
        }
        _ => ChannelBinding::None,
    };
    Ok((tls, binding))
}

/// The SASL mechanism to use from what the server offers, strongest first. PLAIN only travels
/// inside TLS. Returns the name and the channel binding it needs.
pub(crate) fn choose_mechanism(
    offered: &BTreeSet<String>,
    binding: &ChannelBinding,
    encrypted: bool,
    allow_plain_unencrypted: bool,
) -> Option<(&'static str, ChannelBinding)> {
    let has_binding = matches!(binding, ChannelBinding::TlsExporter(_));
    let plain_binding = if has_binding { ChannelBinding::Unsupported } else { ChannelBinding::None };
    let candidates: [(&'static str, bool); 5] = [
        ("SCRAM-SHA-256-PLUS", true),
        ("SCRAM-SHA-256", false),
        ("SCRAM-SHA-1-PLUS", true),
        ("SCRAM-SHA-1", false),
        ("PLAIN", false),
    ];
    for (name, plus) in candidates {
        if !offered.contains(name) || (plus && !has_binding) {
            continue;
        }
        if name == "PLAIN" && !encrypted && !allow_plain_unencrypted {
            continue;
        }
        let binding = if plus { binding.clone() } else { plain_binding.clone() };
        return Some((name, binding));
    }
    None
}

fn classify_auth_error(error: XmppStreamError) -> XmppError {
    match error {
        XmppStreamError::Auth(AuthError::Fail(condition)) => match condition {
            DefinedCondition::AccountDisabled => XmppError::AccountDisabled,
            DefinedCondition::TemporaryAuthFailure | DefinedCondition::Aborted => {
                XmppError::unreachable("temporary authentication failure")
            }
            DefinedCondition::EncryptionRequired | DefinedCondition::MechanismTooWeak => {
                XmppError::InsecureServer { message: format!("{condition:?}") }
            }
            _ => XmppError::InvalidCredentials,
        },
        XmppStreamError::Auth(AuthError::NoMechanism) => {
            XmppError::InsecureServer { message: "no shared SASL mechanism".into() }
        }
        XmppStreamError::Auth(error) => XmppError::other(error),
        other => XmppError::unreachable(other),
    }
}

/// Opens, secures and authenticates a stream ready for resource binding.
pub(crate) async fn establish(
    connector: &SecureConnector,
    jid: &FullJid,
    password: &str,
    timeouts: StreamTimeouts,
) -> Result<Connection, XmppError> {
    let bare: Jid = jid.to_bare().into();
    let node = jid.node().ok_or_else(|| XmppError::invalid("the address has no user name"))?.as_str().to_owned();
    let (pending, binding, encrypted) = connector.open_any(&bare, timeouts).await?;
    let (features, stream) = pending.recv_features().await.map_err(XmppError::unreachable)?;
    let allow_plain = connector.allow_plaintext_loopback && !encrypted;
    let (mechanism, binding) = choose_mechanism(&features.sasl_mechanisms, &binding, encrypted, allow_plain)
        .ok_or_else(|| XmppError::InsecureServer { message: "no SASL mechanism we trust".into() })?;
    tracing::debug!(mechanism, "authenticating");
    let creds = Credentials::default().with_username(node).with_password(password).with_channel_binding(binding);
    let offered = BTreeSet::from([mechanism.to_owned()]);
    let stream = tokio_xmpp::client_login(stream, offered, creds).await.map_err(classify_auth_error)?;
    let stream = stream
        .send_header(StreamHeader { to: Some(Cow::Borrowed(jid.domain().as_str())), from: None, id: None })
        .await
        .map_err(XmppError::unreachable)?;
    let (features, stream) = stream.recv_features().await.map_err(XmppError::unreachable)?;
    Ok(Connection { stream: stream.box_stream(), features, identity: jid.clone().into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn plus_is_preferred_with_tls13_binding() {
        let binding = ChannelBinding::TlsExporter(vec![1; 32]);
        let chosen =
            choose_mechanism(&offered(&["PLAIN", "SCRAM-SHA-256", "SCRAM-SHA-256-PLUS"]), &binding, true, false);
        assert_eq!(chosen.map(|c| c.0), Some("SCRAM-SHA-256-PLUS"));
    }

    #[test]
    fn scram_says_binding_was_possible_when_plus_is_missing() {
        let binding = ChannelBinding::TlsExporter(vec![1; 32]);
        let chosen = choose_mechanism(&offered(&["PLAIN", "SCRAM-SHA-256"]), &binding, true, false);
        assert_eq!(chosen, Some(("SCRAM-SHA-256", ChannelBinding::Unsupported)));
    }

    #[test]
    fn plain_is_never_used_without_tls() {
        assert_eq!(choose_mechanism(&offered(&["PLAIN"]), &ChannelBinding::None, false, false), None);
        assert!(choose_mechanism(&offered(&["PLAIN"]), &ChannelBinding::None, true, false).is_some());
    }

    #[test]
    fn plus_needs_a_binding() {
        let chosen = choose_mechanism(&offered(&["SCRAM-SHA-256-PLUS"]), &ChannelBinding::None, true, false);
        assert_eq!(chosen, None);
    }

    fn target(port: u16, priority: u16, weight: u16, transport: Transport) -> Target {
        Target { host: "h".into(), port, transport, priority, weight }
    }

    #[test]
    fn targets_follow_priority_then_weight_then_direct_tls() {
        let ordered = order_targets(vec![
            target(1, 10, 0, Transport::StartTls),
            target(2, 5, 1, Transport::StartTls),
            target(3, 5, 1, Transport::DirectTls),
            target(4, 5, 9, Transport::StartTls),
        ]);
        let ports: Vec<u16> = ordered.iter().map(|t| t.port).collect();
        assert_eq!(ports, vec![4, 3, 2, 1]);
    }

    fn tracked(xml: &str) -> DepthTracker {
        let mut tracker = DepthTracker::default();
        tracker.feed(xml.as_bytes());
        tracker
    }

    #[test]
    fn boundaries_are_between_top_level_elements() {
        let header = "<?xml version='1.0'?><stream:stream xmlns='jabber:client' to='a' version='1.0'>";
        assert!(tracked(header).at_boundary());
        assert!(!tracked(&format!("{header}<message to='b'>")).at_boundary());
        assert!(!tracked(&format!("{header}<message to='b'><body>x</bo")).at_boundary());
        assert!(tracked(&format!("{header}<message to='b'><body>a/b > c</body></message>")).at_boundary());
        assert!(tracked(&format!("{header}<r xmlns='urn:xmpp:sm:3'/>")).at_boundary());
        assert!(tracked(&format!("{header}<iq id='a/>b' type='get'><ping/></iq>")).at_boundary());
        assert!(!tracked(&format!("{header}<iq id='a/>b'")).at_boundary());
    }

    #[test]
    fn a_new_stream_header_resets_the_depth() {
        let header = "<stream:stream xmlns='jabber:client'>";
        assert!(tracked(&format!("{header}<auth/>{header}")).at_boundary());
    }

    #[tokio::test]
    async fn nonzas_go_in_between_stanzas() {
        let queue: NonzaQueue = Arc::default();
        let (client, mut server) = tokio::io::duplex(4096);
        let mut injector = Injector::new(client, queue.clone());
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        injector.write_all(b"<stream:stream><message><bo").await.expect("writes");
        queue.lock().expect("lock").push_back(b"<inactive/>".to_vec());
        injector.write_all(b"dy/></message>").await.expect("writes");
        injector.flush().await.expect("flushes");
        drop(injector);
        let mut out = String::new();
        server.read_to_string(&mut out).await.expect("reads");
        assert_eq!(out, "<stream:stream><message><body/></message><inactive/>");
    }

    #[tokio::test]
    async fn a_killed_transport_fails_reads() {
        let (client, _server) = tokio::io::duplex(64);
        let token = CancellationToken::new();
        let mut killable = Killable::new(client, token.clone());
        token.cancel();
        let mut buf = [0u8; 4];
        let error = tokio::io::AsyncReadExt::read(&mut killable, &mut buf).await.expect_err("killed");
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    }
}
