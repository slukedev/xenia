//! Files: HTTP upload (XEP-0363 `urn:xmpp:http:upload:0`) and downloads, https only, through
//! reqwest with the account's TLS settings.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use jid::{BareJid, Jid};
use reqwest::{StatusCode, Url, header};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use xmpp_parsers::{
    http_upload::{SlotRequest, SlotResult},
    ns,
};

use crate::{
    XmppAccount,
    aesgcm::{self, FileKey, GcmStream, TAG_LEN},
    chat::SendOptions,
    config::AccountConfig,
    connection::IqFailure,
    error::{Result, XmppError},
    limits::{checked_url, sanitize_file_name},
    models::{Attachment, ConversationJid, EncryptionState, Message, TransferProgress},
    tls::TlsConfigs,
};

/// How much of a file is read and encrypted at a time.
const CHUNK: usize = 64 * 1024;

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

/// reqwest's own message says little ("error sending request"); the cause is further down. The
/// URL is left out: upload and download URLs carry tokens.
fn http_error(error: reqwest::Error) -> String {
    error_chain(&error.without_url())
}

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
    if let IqFailure::Stanza(error) = &failure
        && let Some(too_large) = error.other.as_ref().filter(|o| o.is("file-too-large", ns::HTTP_UPLOAD))
    {
        let max = too_large.get_child("max-file-size", ns::HTTP_UPLOAD).and_then(|m| m.text().trim().parse().ok());
        return XmppError::TooLarge { max_bytes: max };
    }
    failure.into_error()
}

/// Where a download is written until it's complete (and, for encrypted files, verified).
fn partial_path(destination: &Path) -> PathBuf {
    let name = destination.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    destination.with_file_name(format!(".{name}.{}.part", uuid::Uuid::new_v4().simple()))
}

/// What a download needs to write: the plain bytes, or the encrypted ones decrypted with the
/// tag held back until the end.
struct Sink {
    file: tokio::fs::File,
    decrypt: Option<(GcmStream, Vec<u8>)>,
}

impl Sink {
    async fn write(&mut self, chunk: &[u8]) -> std::io::Result<()> {
        match &mut self.decrypt {
            None => self.file.write_all(chunk).await,
            Some((gcm, tail)) => {
                tail.extend_from_slice(chunk);
                if tail.len() <= TAG_LEN {
                    return Ok(());
                }
                let ready = tail.len() - TAG_LEN;
                let mut plain: Vec<u8> = tail.drain(..ready).collect();
                gcm.decrypt(&mut plain);
                self.file.write_all(&plain).await
            }
        }
    }

    /// Flushes the file; for an encrypted one, whether the tag matched.
    async fn finish(mut self) -> std::io::Result<bool> {
        self.file.flush().await?;
        self.file.sync_all().await?;
        Ok(match self.decrypt {
            None => true,
            Some((gcm, tail)) => gcm.verify(&tail),
        })
    }
}

/// A slot to upload into: where to PUT, where it will be, and the headers the PUT needs.
struct Slot {
    put: Url,
    get: Url,
    headers: Vec<(String, String)>,
}

impl XmppAccount {
    async fn request_slot(&self, filename: &str, size: u64, mime: &str) -> Result<Slot> {
        let (service, max) = {
            let rt = self.inner.rt();
            (rt.server.upload_service.clone(), rt.server.upload_max_bytes)
        };
        let service: BareJid = service.ok_or(XmppError::Unsupported { feature: ns::HTTP_UPLOAD.into() })?;
        if max.is_some_and(|max| size > max) {
            return Err(XmppError::TooLarge { max_bytes: max });
        }
        let request = SlotRequest { filename: filename.to_owned(), size, content_type: Some(mime.to_owned()) };
        let answer = self.inner.link.iq_get_raw(Some(Jid::from(service)), request).await.map_err(slot_error)?;
        let slot = answer
            .and_then(|el| SlotResult::try_from(el).ok())
            .ok_or_else(|| XmppError::other("invalid upload slot"))?;
        let allow_http = self.inner.allow_loopback_http();
        let put = checked_url(&slot.put.url, allow_http)
            .ok_or_else(|| XmppError::InsecureServer { message: "upload URL isn't https".into() })?;
        let get = checked_url(&slot.get.url, allow_http)
            .ok_or_else(|| XmppError::InsecureServer { message: "download URL isn't https".into() })?;
        let headers =
            slot.put.headers.iter().map(|h| (h.name.as_str().to_owned(), h.value.replace(['\r', '\n'], ""))).collect();
        Ok(Slot { put, get, headers })
    }

    async fn put(&self, slot: &Slot, mime: header::HeaderValue, size: u64, body: reqwest::Body) -> Result<()> {
        let mut request = self
            .inner
            .http
            .put(slot.put.clone())
            .timeout(UPLOAD_TIMEOUT)
            // The same type as in the slot request: services check they match.
            .header(header::CONTENT_TYPE, mime)
            .header(header::CONTENT_LENGTH, size)
            .body(body);
        for (name, value) in &slot.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let response =
            request.send().await.map_err(|e| XmppError::unreachable(format!("upload: {}", http_error(e))))?;
        if !response.status().is_success() {
            return Err(status_error(response.status()));
        }
        Ok(())
    }

    async fn open_upload(path: &Path, mime: &str) -> Result<(tokio::fs::File, u64, header::HeaderValue)> {
        let file = tokio::fs::File::open(path).await.map_err(|e| XmppError::invalid(format!("file: {e}")))?;
        let size = file.metadata().await.map_err(|e| XmppError::invalid(format!("file: {e}")))?.len();
        if size == 0 {
            return Err(XmppError::invalid("empty file"));
        }
        let mime = mime.parse::<header::HeaderValue>().map_err(|_| XmppError::invalid("content type"))?;
        mime.to_str().map_err(|_| XmppError::invalid("content type"))?;
        Ok((file, size, mime))
    }

    /// Uploads a file to the server's upload service (XEP-0363) as it is and returns the
    /// attachment to send. For encrypted conversations use
    /// [`upload_file_encrypted`](Self::upload_file_encrypted), or [`send_file`](Self::send_file),
    /// which picks.
    pub async fn upload_file(&self, path: &Path, name: &str, mime: &str) -> Result<Attachment> {
        let (file, size, mime) = Self::open_upload(path, mime).await?;
        let mime_text = mime.to_str().unwrap_or_default().to_owned();
        let filename = sanitize_file_name(name);
        let slot = self.request_slot(&filename, size, &mime_text).await?;
        self.put(&slot, mime, size, reqwest::Body::from(file)).await?;
        Ok(Attachment {
            url: slot.get.to_string(),
            name: Some(filename),
            mime: Some(mime_text),
            size: Some(size),
            description: None,
        })
    }

    /// Encrypts a file with a fresh AES-256-GCM key while uploading it (XEP-0454) and returns an
    /// `aesgcm://` attachment, whose key only travels inside the encrypted message. The file is
    /// streamed, never held in memory whole.
    pub async fn upload_file_encrypted(&self, path: &Path, name: &str, mime: &str) -> Result<Attachment> {
        let (file, size, mime) = Self::open_upload(path, mime).await?;
        let mime_text = mime.to_str().unwrap_or_default().to_owned();
        let filename = sanitize_file_name(name);
        let encrypted_size = size + TAG_LEN as u64;
        // The upload service sees an opaque blob, not the file's type.
        let blob = header::HeaderValue::from_static("application/octet-stream");
        let slot = self.request_slot(&filename, encrypted_size, "application/octet-stream").await?;
        let key = FileKey::generate();
        let gcm = GcmStream::new(&key);
        let chunks = futures_util::stream::unfold(Some((file, gcm)), |state| async move {
            let (mut file, mut gcm) = state?;
            let mut buf = vec![0u8; CHUNK];
            match file.read(&mut buf).await {
                Ok(0) => Some((Ok::<Vec<u8>, std::io::Error>(gcm.tag().to_vec()), None)),
                Ok(n) => {
                    buf.truncate(n);
                    gcm.encrypt(&mut buf);
                    Some((Ok(buf), Some((file, gcm))))
                }
                Err(error) => Some((Err(error), None)),
            }
        });
        self.put(&slot, blob, encrypted_size, reqwest::Body::wrap_stream(chunks)).await?;
        Ok(Attachment {
            url: aesgcm::link(&slot.get, &key),
            name: Some(filename),
            mime: Some(mime_text),
            size: Some(size),
            description: None,
        })
    }

    /// Uploads a file and sends it to a conversation: encrypted end to end when the conversation
    /// is (XEP-0454), else pointed at with XEP-0066 and XEP-0447.
    pub async fn send_file(
        &self,
        to: &(impl ConversationJid + ?Sized),
        path: &Path,
        name: &str,
        mime: &str,
    ) -> Result<Message> {
        let to = to.conversation_jid();
        let attachment = match self.encryption_state(&to).await? {
            EncryptionState::On { .. } => self.upload_file_encrypted(path, name, mime).await?,
            EncryptionState::Off | EncryptionState::Unavailable => self.upload_file(path, name, mime).await?,
        };
        self.send_message(&to, "", SendOptions { attachment: Some(attachment), ..SendOptions::default() }).await
    }

    /// Downloads a file someone sent (https, or `aesgcm://`, decrypted on the way) to
    /// `destination`, streaming: at most `max_bytes` as served (encrypted files carry a 16-byte
    /// tag), reporting progress after each piece. The file only appears at `destination` once
    /// complete and, for encrypted files, authenticated; nothing is left behind on failure.
    /// Returns its size.
    pub async fn download_to(
        &self,
        url: &str,
        destination: &Path,
        max_bytes: u64,
        progress: Option<&(dyn Fn(TransferProgress) + Send + Sync)>,
    ) -> Result<u64> {
        let loopback = self.inner.allow_loopback_http();
        let (https, key) = match aesgcm::parse_link(url, loopback) {
            Some(link) => (link.https.clone(), Some(link.key.clone())),
            None => (checked_url(url, loopback).ok_or_else(|| XmppError::invalid("only https downloads"))?, None),
        };
        let mut response = self
            .inner
            .http
            .get(https)
            .timeout(UPLOAD_TIMEOUT)
            .send()
            .await
            .map_err(|e| XmppError::unreachable(format!("download: {}", http_error(e))))?;
        if !response.status().is_success() {
            return Err(status_error(response.status()));
        }
        let total = response.content_length();
        if total.is_some_and(|len| len > max_bytes) {
            return Err(XmppError::TooLarge { max_bytes: Some(max_bytes) });
        }
        let partial = partial_path(destination);
        let storage = |e: std::io::Error| XmppError::Storage { message: e.to_string() };
        let file = tokio::fs::File::create(&partial).await.map_err(storage)?;
        let decrypt = key.as_ref().map(|key| (GcmStream::new(key), Vec::with_capacity(2 * TAG_LEN)));
        let mut sink = Sink { file, decrypt };
        let outcome: Result<u64> = async {
            let mut received = 0u64;
            while let Some(chunk) =
                response.chunk().await.map_err(|e| XmppError::unreachable(format!("download: {}", http_error(e))))?
            {
                received += chunk.len() as u64;
                if received > max_bytes {
                    return Err(XmppError::TooLarge { max_bytes: Some(max_bytes) });
                }
                sink.write(&chunk).await.map_err(storage)?;
                if let Some(progress) = progress {
                    progress(TransferProgress { bytes: received, total });
                }
            }
            if !sink.finish().await.map_err(storage)? {
                return Err(XmppError::invalid("the file doesn't match its key: altered or damaged"));
            }
            let size = if key.is_some() { received.saturating_sub(TAG_LEN as u64) } else { received };
            tokio::fs::rename(&partial, destination).await.map_err(storage)?;
            Ok(size)
        }
        .await;
        if outcome.is_err() {
            let _ = tokio::fs::remove_file(&partial).await;
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_downloads_are_hidden_next_to_the_destination() {
        let partial = partial_path(Path::new("/tmp/files/photo.jpg"));
        assert_eq!(partial.parent(), Some(Path::new("/tmp/files")));
        let name = partial.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        assert!(name.starts_with(".photo.jpg.") && name.ends_with(".part"), "{name}");
    }
}
