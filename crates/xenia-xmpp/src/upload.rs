//! Files: HTTP upload (XEP-0363 `urn:xmpp:http:upload:0`) and downloads, https only, through
//! reqwest with the account's TLS settings.

use std::{path::Path, time::Duration};

use jid::{BareJid, Jid};
use reqwest::{StatusCode, header};
use xmpp_parsers::{
    http_upload::{SlotRequest, SlotResult},
    ns,
};

use crate::{
    XmppAccount,
    chat::SendOptions,
    config::AccountConfig,
    connection::IqFailure,
    error::{Result, XmppError},
    limits::{checked_url, sanitize_file_name},
    models::{Attachment, Message},
    tls::TlsConfigs,
};

/// A slot is good for a few minutes; the whole PUT must fit in that (XEP-0363 §4).
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(600);

pub(crate) fn http_client(config: &AccountConfig, tls: &TlsConfigs) -> Result<reqwest::Client> {
    let agent = &config.user_agent;
    let mut builder = reqwest::Client::builder()
        .tls_backend_preconfigured(tls.http.clone())
        .https_only(!config.allow_plaintext_loopback)
        .user_agent(format!("{}/{}", agent.software, agent.version))
        .connect_timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::limited(3));
    for (host, addr) in &config.http_resolve {
        builder = builder.resolve(host, *addr);
    }
    if !config.http_resolve.is_empty() {
        // Fixed addresses mean "connect there", not through whatever proxy the environment names.
        builder = builder.no_proxy();
    }
    builder.build().map_err(|e| XmppError::other(format!("HTTP client: {e}")))
}

/// reqwest's own message says little ("error sending request"); the cause is further down.
fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

fn status_error(status: StatusCode) -> XmppError {
    match status {
        StatusCode::PAYLOAD_TOO_LARGE => XmppError::TooLarge { max_bytes: None },
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => XmppError::Forbidden { message: status.to_string() },
        StatusCode::NOT_FOUND | StatusCode::GONE => XmppError::NotFound,
        StatusCode::TOO_MANY_REQUESTS => XmppError::RateLimited,
        other => XmppError::other(format!("HTTP {other}")),
    }
}

fn slot_error(failure: IqFailure) -> XmppError {
    if let IqFailure::Stanza(error) = &failure {
        if let Some(too_large) = error.other.as_ref().filter(|o| o.is("file-too-large", ns::HTTP_UPLOAD)) {
            let max = too_large.get_child("max-file-size", ns::HTTP_UPLOAD).and_then(|m| m.text().trim().parse().ok());
            return XmppError::TooLarge { max_bytes: max };
        }
    }
    failure.into_error()
}

impl XmppAccount {
    /// Uploads a file to the server's upload service and returns the attachment to send.
    pub async fn upload_file(&self, path: &Path, name: &str, mime: &str) -> Result<Attachment> {
        let (service, max) = {
            let rt = self.inner.rt();
            (rt.server.upload_service.clone(), rt.server.upload_max_bytes)
        };
        let service: BareJid = service.ok_or(XmppError::Unsupported { feature: ns::HTTP_UPLOAD.into() })?;
        let file = tokio::fs::File::open(path).await.map_err(|e| XmppError::invalid(format!("file: {e}")))?;
        let size = file.metadata().await.map_err(|e| XmppError::invalid(format!("file: {e}")))?.len();
        if size == 0 {
            return Err(XmppError::invalid("empty file"));
        }
        if max.is_some_and(|max| size > max) {
            return Err(XmppError::TooLarge { max_bytes: max });
        }
        let filename = sanitize_file_name(name);
        let mime = mime.parse::<reqwest::header::HeaderValue>().map_err(|_| XmppError::invalid("content type"))?;
        let mime_text = mime.to_str().map_err(|_| XmppError::invalid("content type"))?.to_owned();
        let request = SlotRequest { filename: filename.clone(), size, content_type: Some(mime_text.clone()) };
        let answer = self.inner.link.iq_get_raw(Some(Jid::from(service)), request).await.map_err(slot_error)?;
        let slot = answer
            .and_then(|el| SlotResult::try_from(el).ok())
            .ok_or_else(|| XmppError::other("invalid upload slot"))?;
        let allow_http = self.inner.allow_loopback_http();
        let put = checked_url(&slot.put.url, allow_http)
            .ok_or_else(|| XmppError::InsecureServer { message: "upload URL isn't https".into() })?;
        let get = checked_url(&slot.get.url, allow_http)
            .ok_or_else(|| XmppError::InsecureServer { message: "download URL isn't https".into() })?;
        let mut request = self
            .inner
            .http
            .put(put)
            .timeout(UPLOAD_TIMEOUT)
            // The same type as in the slot request: services check they match.
            .header(header::CONTENT_TYPE, mime)
            .header(header::CONTENT_LENGTH, size)
            .body(reqwest::Body::from(file));
        for h in &slot.put.headers {
            let value = h.value.replace(['\r', '\n'], "");
            request = request.header(h.name.as_str(), value);
        }
        let response =
            request.send().await.map_err(|e| XmppError::unreachable(format!("upload: {}", error_chain(&e))))?;
        if !response.status().is_success() {
            return Err(status_error(response.status()));
        }
        Ok(Attachment {
            url: get.to_string(),
            name: Some(filename),
            mime: Some(mime_text),
            size: Some(size),
            description: None,
        })
    }

    /// Uploads a file and sends it to a conversation (XEP-0066 points at it).
    pub async fn send_file(&self, to: &BareJid, path: &Path, name: &str, mime: &str) -> Result<Message> {
        let attachment = self.upload_file(path, name, mime).await?;
        self.send_message(to, "", SendOptions { attachment: Some(attachment), ..SendOptions::default() }).await
    }

    /// Downloads a file someone sent, at most `max_bytes`. Only https.
    pub async fn download(&self, url: &str, max_bytes: u64) -> Result<Vec<u8>> {
        let url = checked_url(url, self.inner.allow_loopback_http())
            .ok_or_else(|| XmppError::invalid("only https downloads"))?;
        let mut response = self
            .inner
            .http
            .get(url)
            .timeout(UPLOAD_TIMEOUT)
            .send()
            .await
            .map_err(|e| XmppError::unreachable(format!("download: {}", error_chain(&e))))?;
        if !response.status().is_success() {
            return Err(status_error(response.status()));
        }
        if response.content_length().is_some_and(|len| len > max_bytes) {
            return Err(XmppError::TooLarge { max_bytes: Some(max_bytes) });
        }
        let mut out = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| XmppError::unreachable(format!("download: {e}")))? {
            if out.len() as u64 + chunk.len() as u64 > max_bytes {
                return Err(XmppError::TooLarge { max_bytes: Some(max_bytes) });
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
}
