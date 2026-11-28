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
    config::{ServerAddress, SrvRecord, SrvResolver, Transport},
    error::XmppError,
    limits::is_loopback_host,
    nesting::DepthLimit,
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
    /// A guess rather than an advertised service (5223 without SRV records): a firewall that
    /// drops it must not hold up the next target for a whole connect timeout.
    probe: bool,
}

/// How long a guessed target may take to accept TCP.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Orders SRV targets: lowest priority first, heavier first within one, and direct TLS before
/// STARTTLS when they tie (it saves a round trip and never shows plain bytes).
pub(crate) fn order_targets(mut targets: Vec<Target>) -> Vec<Target> {
    targets.sort_by_key(|t| (t.priority, u16::MAX - t.weight, t.transport != Transport::DirectTls));
    targets.dedup_by(|a, b| a.host == b.host && a.port == b.port && a.transport == b.transport);
    targets
}

/// The default SRV resolver: hickory with the system's DNS configuration.
pub(crate) struct HickoryResolver;

impl SrvResolver for HickoryResolver {
    fn lookup_srv<'a>(&'a self, name: &'a str) -> futures_util::future::BoxFuture<'a, io::Result<Vec<SrvRecord>>> {
        Box::pin(async move {
            // The system resolver can be missing in sandboxes (no resolv.conf on iOS); then
            // the domain itself is tried.
            let resolver = hickory_resolver::TokioResolver::builder_tokio()
                .and_then(|b| b.build())
                .map_err(|e| io::Error::other(e.to_string()))?;
            let lookup = resolver.srv_lookup(name).await.map_err(|e| io::Error::other(e.to_string()))?;
            Ok(lookup
                .answers()
                .iter()
                .filter_map(|record| match &record.data {
                    hickory_resolver::proto::rr::RData::SRV(srv) => Some(SrvRecord {
                        target: srv.target.to_ascii(),
                        port: srv.port,
                        priority: srv.priority,
                        weight: srv.weight,
                    }),
                    _ => None,
                })
                .collect())
        })
    }
}

/// At most this many records per service are tried, however many the DNS answer holds.
const MAX_SRV_RECORDS: usize = 16;

fn targets_from_records(records: Vec<(Transport, Vec<SrvRecord>)>) -> Vec<Target> {
    let mut targets = Vec::new();
    for (transport, found) in records {
        for record in found.into_iter().take(MAX_SRV_RECORDS) {
            let host = record.target.trim_end_matches('.');
            // "." means the service is decidedly not available (RFC 2782).
            if host.is_empty() || record.port == 0 {
                continue;
            }
            targets.push(Target {
                host: host.to_owned(),
                port: record.port,
                transport,
                priority: record.priority,
                weight: record.weight,
                probe: false,
            });
        }
    }
    order_targets(targets)
}

async fn srv_targets(domain: &str, resolver: &dyn SrvResolver) -> Vec<Target> {
    let lookups = [("_xmpps-client._tcp", Transport::DirectTls), ("_xmpp-client._tcp", Transport::StartTls)];
    let results = futures_util::future::join_all(lookups.iter().map(|(service, transport)| async move {
        let name = format!("{service}.{domain}.");
        match resolver.lookup_srv(&name).await {
            Ok(records) => (*transport, records),
            Err(error) => {
                tracing::debug!(%error, service, "SRV lookup failed");
                (*transport, Vec::new())
            }
        }
    }))
    .await;
    targets_from_records(results)
}

/// Without SRV records: the domain itself, direct TLS on 5223 first (XEP-0368 prefers it on a
/// tie), then STARTTLS on the standard port.
fn fallback_targets(domain: &str) -> Vec<Target> {
    vec![
        Target {
            host: domain.to_owned(),
            port: 5223,
            transport: Transport::DirectTls,
            priority: 0,
            weight: 0,
            probe: true,
        },
        Target {
            host: domain.to_owned(),
            port: 5222,
            transport: Transport::StartTls,
            priority: 0,
            weight: 0,
            probe: false,
        },
    ]
}

/// Where to connect for `domain`, in order.
pub(crate) async fn targets(domain: &str, fixed: Option<&ServerAddress>, resolver: &dyn SrvResolver) -> Vec<Target> {
    if let Some(fixed) = fixed {
        return vec![Target {
            host: fixed.host.clone(),
            port: fixed.port,
            transport: fixed.transport,
            priority: 0,
            weight: 0,
            probe: false,
        }];
    }
    let found = srv_targets(domain, resolver).await;
    if found.is_empty() { fallback_targets(domain) } else { found }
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
    /// SRV lookups.
    pub resolver: Arc<dyn SrvResolver>,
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
        let tcp = self.reach(target).await?;
        self.open_on(tcp, target, jid, timeouts).await
    }

    /// The TCP connection to a target.
    async fn reach(&self, target: &Target) -> Result<TcpStream, XmppError> {
        let timeout = if target.probe { self.connect_timeout.min(PROBE_TIMEOUT) } else { self.connect_timeout };
        tcp_connect(&target.host, target.port, timeout).await.map_err(XmppError::unreachable)
    }

    /// Secures a connection to a target and opens the XMPP stream on it.
    async fn open_on(
        &self,
        tcp: TcpStream,
        target: &Target,
        jid: &Jid,
        timeouts: StreamTimeouts,
    ) -> Result<(PendingFeaturesRecv<BoxedStream>, ChannelBinding, bool), XmppError> {
        let domain = jid.domain().as_str();
        let tcp = Killable::new(tcp, self.kill.clone());
        let header = || StreamHeader {
            to: Some(Cow::Borrowed(domain)),
            from: Some(Cow::Owned(jid.to_bare().to_string())),
            id: None,
        };
        match target.transport {
            Transport::DirectTls => {
                let (tls, binding) = handshake(self.tls.direct.clone(), tcp, domain).await?;
                let stream: BoxedStream =
                    Box::new(Injector::new(DepthLimit::new(BufStream::new(tls)), self.nonzas.clone()));
                let pending = xmlstream::initiate_stream(stream, ns::JABBER_CLIENT, header(), timeouts)
                    .await
                    .map_err(XmppError::unreachable)?;
                Ok((pending, binding, true))
            }
            Transport::StartTls => {
                let pending = xmlstream::initiate_stream(
                    DepthLimit::new(BufStream::new(tcp)),
                    ns::JABBER_CLIENT,
                    header(),
                    timeouts,
                )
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
                let tcp = stream.into_inner().into_inner().into_inner();
                let (tls, binding) = handshake(self.tls.starttls.clone(), tcp, domain).await?;
                let stream: BoxedStream =
                    Box::new(Injector::new(DepthLimit::new(BufStream::new(tls)), self.nonzas.clone()));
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
                let stream: BoxedStream =
                    Box::new(Injector::new(DepthLimit::new(BufStream::new(tcp)), self.nonzas.clone()));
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
        for target in targets(jid.domain().as_str(), self.server.as_ref(), self.resolver.as_ref()).await {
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

/// What a server answered when asked for its stream features, before any credentials.
#[derive(Debug)]
pub(crate) enum Probe {
    /// A secure XMPP stream opened: its features, and whether a SASL mechanism we'd use is
    /// offered.
    Features { features: tokio_xmpp::parsers::stream_features::StreamFeatures, can_authenticate: bool },
    /// Something answered on every address that did, but not as an XMPP server.
    NotXmpp,
    /// No address answered.
    Unreachable(XmppError),
    /// The certificate or the connection's security failed, as signing in would.
    Refused(XmppError),
}

impl SecureConnector {
    /// Opens a stream to the domain as signing in would (the same targets, TLS and checks), reads
    /// its features and closes it. Nothing about the account is sent.
    pub(crate) async fn probe(&self, domain: &Jid, timeouts: StreamTimeouts) -> Probe {
        let mut answered = false;
        let mut last = XmppError::unreachable("no server address");
        for target in targets(domain.domain().as_str(), self.server.as_ref(), self.resolver.as_ref()).await {
            let tcp = match self.reach(&target).await {
                Ok(tcp) => tcp,
                Err(error) => {
                    last = error;
                    continue;
                }
            };
            let opened = match self.open_on(tcp, &target, domain, timeouts).await {
                Ok(opened) => opened,
                Err(error @ (XmppError::CertificateInvalid { .. } | XmppError::InsecureServer { .. })) => {
                    return Probe::Refused(error);
                }
                Err(error) => {
                    tracing::debug!(host = %target.host, port = target.port, %error, "not an XMPP stream");
                    answered = true;
                    continue;
                }
            };
            let (pending, binding, encrypted) = opened;
            match pending.recv_features::<xmlstream::FallibleStreamElement>().await {
                Ok((features, mut stream)) => {
                    let allow_plain = self.allow_plaintext_loopback && !encrypted;
                    let can_authenticate =
                        choose_mechanism(&features.sasl_mechanisms, &binding, encrypted, allow_plain).is_some();
                    let _ =
                        tokio::time::timeout(Duration::from_secs(2), SinkExt::<&XmppStreamElement>::close(&mut stream))
                            .await;
                    return Probe::Features { features, can_authenticate };
                }
                Err(error) => {
                    tracing::debug!(host = %target.host, port = target.port, %error, "no stream features");
                    answered = true;
                }
            }
        }
        if answered { Probe::NotXmpp } else { Probe::Unreachable(last) }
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

    struct FixedResolver(io::Result<Vec<SrvRecord>>, io::Result<Vec<SrvRecord>>);

    impl SrvResolver for FixedResolver {
        fn lookup_srv<'a>(&'a self, name: &'a str) -> futures_util::future::BoxFuture<'a, io::Result<Vec<SrvRecord>>> {
            let answer = if name.starts_with("_xmpps-client") { &self.0 } else { &self.1 };
            let answer = match answer {
                Ok(records) => Ok(records.clone()),
                Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
            };
            Box::pin(async move { answer })
        }
    }

    fn record(target: &str, port: u16) -> SrvRecord {
        SrvRecord { target: target.into(), port, priority: 0, weight: 0 }
    }

    #[tokio::test]
    async fn without_srv_records_both_ports_are_tried_direct_tls_first() {
        let failing = FixedResolver(Err(io::ErrorKind::NotFound.into()), Err(io::ErrorKind::NotFound.into()));
        let found = targets("example.org", None, &failing).await;
        let tried: Vec<(u16, Transport)> = found.iter().map(|t| (t.port, t.transport)).collect();
        assert_eq!(tried, vec![(5223, Transport::DirectTls), (5222, Transport::StartTls)]);
        assert!(found.iter().all(|t| t.host == "example.org"));
    }

    #[tokio::test]
    async fn an_injected_resolver_decides_the_targets() {
        let resolver =
            FixedResolver(Ok(vec![record("tls.example.org.", 443)]), Ok(vec![record("xmpp.example.org", 5222)]));
        let found = targets("example.org", None, &resolver).await;
        let tried: Vec<(&str, u16)> = found.iter().map(|t| (t.host.as_str(), t.port)).collect();
        assert_eq!(tried, vec![("tls.example.org", 443), ("xmpp.example.org", 5222)]);
    }

    #[tokio::test]
    async fn a_dot_target_means_no_service() {
        let resolver = FixedResolver(Ok(vec![record(".", 0)]), Ok(vec![record(".", 0)]));
        let found = targets("example.org", None, &resolver).await;
        assert_eq!(found.len(), 2, "falls back to the domain: {found:?}");
    }

    fn target(port: u16, priority: u16, weight: u16, transport: Transport) -> Target {
        Target { host: "h".into(), port, transport, priority, weight, probe: false }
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
