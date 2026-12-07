//! TLS settings shared by the XMPP connection and HTTP uploads: TLS 1.2 or newer, aws-lc-rs
//! (hybrid post-quantum key exchange first), and certificates checked by the operating system
//! (or a verifier the host injects).

use std::{io, sync::Arc};

use rustls::{ClientConfig, crypto::CryptoProvider, version};

use crate::{config::TrustPolicy, error::XmppError};

/// ALPN for XMPP over direct TLS (XEP-0368).
const ALPN_XMPP_CLIENT: &[u8] = b"xmpp-client";

/// The TLS configurations an account uses, built once per account.
#[derive(Clone, Debug)]
pub(crate) struct TlsConfigs {
    /// Direct TLS to an XMPP server.
    pub direct: Arc<ClientConfig>,
    /// TLS after `<starttls/>`.
    pub starttls: Arc<ClientConfig>,
    /// HTTPS for uploads and downloads.
    pub http: ClientConfig,
}

impl TlsConfigs {
    pub fn new(trust: &TrustPolicy) -> Result<Self, XmppError> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let base = base_config(trust, &provider)?;
        let mut direct = base.clone();
        direct.alpn_protocols = vec![ALPN_XMPP_CLIENT.to_vec()];
        let mut http = base.clone();
        http.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Self { direct: Arc::new(direct), starttls: Arc::new(base), http })
    }
}

fn base_config(trust: &TrustPolicy, provider: &Arc<CryptoProvider>) -> Result<ClientConfig, XmppError> {
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&version::TLS13, &version::TLS12])
        .map_err(|e| XmppError::other(format!("TLS setup: {e}")))?;
    let verifier: Arc<dyn rustls::client::danger::ServerCertVerifier> = match trust {
        TrustPolicy::Platform => Arc::new(
            rustls_platform_verifier::Verifier::new(provider.clone())
                .map_err(|e| XmppError::other(format!("TLS trust store: {e}")))?,
        ),
        TrustPolicy::Custom(verifier) => verifier.clone(),
    };
    Ok(builder.dangerous().with_custom_certificate_verifier(verifier).with_no_client_auth())
}

/// What a failed handshake means: an untrusted certificate, a server too old to talk to safely,
/// or just a broken connection.
pub(crate) fn classify_handshake_error(error: &io::Error) -> XmppError {
    let tls = error.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>());
    match tls {
        Some(
            e @ (rustls::Error::InvalidCertificate(_)
            | rustls::Error::NoCertificatesPresented
            | rustls::Error::InvalidCertRevocationList(_)),
        ) => XmppError::CertificateInvalid { message: e.to_string() },
        Some(e @ rustls::Error::PeerIncompatible(_)) => XmppError::InsecureServer { message: e.to_string() },
        Some(e @ rustls::Error::AlertReceived(rustls::AlertDescription::ProtocolVersion)) => {
            XmppError::InsecureServer { message: e.to_string() }
        }
        Some(e) => XmppError::unreachable(format!("TLS: {e}")),
        None => XmppError::unreachable(format!("TLS: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificate_failures_are_told_apart() {
        let bad_cert = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        );
        assert!(matches!(classify_handshake_error(&bad_cert), XmppError::CertificateInvalid { .. }));
        let old = io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::PeerIncompatible(rustls::PeerIncompatible::Tls12NotOffered),
        );
        assert!(matches!(classify_handshake_error(&old), XmppError::InsecureServer { .. }));
        let reset = io::Error::new(io::ErrorKind::ConnectionReset, "reset");
        assert!(matches!(classify_handshake_error(&reset), XmppError::ServerUnreachable { .. }));
    }

    #[test]
    fn direct_tls_announces_xmpp_alpn() {
        let configs = TlsConfigs::new(&TrustPolicy::Custom(Arc::new(NoVerify))).expect("builds");
        assert_eq!(configs.direct.alpn_protocols, vec![ALPN_XMPP_CLIENT.to_vec()]);
        assert!(configs.starttls.alpn_protocols.is_empty());
    }

    #[test]
    fn key_exchange_prefers_hybrid_post_quantum() {
        let configs = TlsConfigs::new(&TrustPolicy::Custom(Arc::new(NoVerify))).expect("builds");
        for config in [&*configs.direct, &*configs.starttls, &configs.http] {
            let first = config.crypto_provider().kx_groups.first().map(|group| group.name());
            assert_eq!(first, Some(rustls::NamedGroup::X25519MLKEM768));
        }
    }

    #[derive(Debug)]
    struct NoVerify;

    impl rustls::client::danger::ServerCertVerifier for NoVerify {
        fn verify_server_cert(
            &self,
            _: &rustls::pki_types::CertificateDer<'_>,
            _: &[rustls::pki_types::CertificateDer<'_>],
            _: &rustls::pki_types::ServerName<'_>,
            _: &[u8],
            _: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Err(rustls::Error::General("unused".into()))
        }
        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &rustls::pki_types::CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Err(rustls::Error::General("unused".into()))
        }
        fn verify_tls13_signature(
            &self,
            _: &[u8],
            _: &rustls::pki_types::CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Err(rustls::Error::General("unused".into()))
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            Vec::new()
        }
    }
}
