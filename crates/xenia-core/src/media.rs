//! Photos, avatars and files. The SDK authenticates, decrypts and caches; apps get bytes or a
//! file on disk.
//!
//! A media handle is either an `mxc://` URL (avatars) or the JSON of a message's media source,
//! which may be encrypted. Apps treat both as opaque strings.

use std::path::{Path, PathBuf};

use matrix_sdk::{
    Client,
    media::{MediaFormat, MediaRequestParameters, MediaThumbnailSettings},
    ruma::{OwnedMxcUri, api::client::media::get_content_thumbnail::v3::Method, events::room::MediaSource},
};

use crate::{
    client::MatrixAccount,
    error::{Result, XeniaError},
    runtime::run,
};
use tracing::warn;

pub(crate) fn source_handle(source: &MediaSource) -> String {
    serde_json::to_string(source).unwrap_or_default()
}

fn parse_source(handle: &str) -> Result<MediaSource> {
    let handle = handle.trim();
    if handle.starts_with("mxc://") {
        return Ok(MediaSource::Plain(OwnedMxcUri::from(handle)));
    }
    serde_json::from_str(handle).map_err(|_| XeniaError::NotFound)
}

/// Where every account's saved files live, each account in a folder named by its ID.
pub(crate) fn saved_files_root(cache_dir: &str) -> PathBuf {
    Path::new(cache_dir).join("files")
}

/// Where one account's files saved for Quick Look, sharing and dragging out live. Decrypted
/// copies, so they go when the account's session ends, and only that account's.
pub(crate) fn saved_files_dir(cache_dir: &str, account: &crate::ids::AccountId) -> PathBuf {
    saved_files_root(cache_dir).join(account.as_str())
}

/// A file name that's safe on every file system: no separators, and short enough for one (most
/// allow 255 bytes), keeping its extension.
fn safe_file_name(name: &str) -> String {
    const MAX_BYTES: usize = 200;
    let cleaned: String = name
        .chars()
        // Bidirectional overrides would let "invoice\u{202E}fdp.command" pass for a PDF.
        .filter(|c| !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'))
        .map(|c| if matches!(c, '/' | '\\' | ':') || c.is_control() { '-' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.');
    if trimmed.is_empty() {
        return "file".to_owned();
    }
    if trimmed.len() <= MAX_BYTES {
        return trimmed.to_owned();
    }
    let ext = Path::new(trimmed).extension().and_then(|e| e.to_str()).filter(|e| e.len() <= 16);
    let keep = MAX_BYTES - ext.map_or(0, |e| e.len() + 1);
    let mut end = keep;
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    let stem = trimmed[..end].trim_end();
    match ext {
        Some(ext) => format!("{stem}.{ext}"),
        None => stem.to_owned(),
    }
}

/// Names a source's cache folder. Cryptographic, so nobody can craft a source that lands in
/// another file's folder.
fn stable_hash(text: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(text.as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// A square avatar thumbnail, `size_px` on a side, or the photo itself when the server can't
/// make one. Some media repositories answer 404 for a thumbnail of an image smaller than the
/// size asked for, or have thumbnails turned off; the app scales what arrives either way.
pub(crate) async fn avatar_bytes(client: &Client, mxc_url: String, size_px: u32) -> Result<Vec<u8>> {
    let uri = OwnedMxcUri::from(mxc_url);
    if !uri.is_valid() {
        warn!("Not an avatar URL: {uri:?}");
        return Err(XeniaError::NotFound);
    }
    let source = MediaSource::Plain(uri.clone());
    let settings = MediaThumbnailSettings::with_method(Method::Crop, size_px.into(), size_px.into());
    let request = MediaRequestParameters { source: source.clone(), format: MediaFormat::Thumbnail(settings) };
    let thumbnail_error = match client.media().get_media_content(&request, true).await {
        Ok(bytes) => return Ok(bytes),
        Err(error) => error,
    };
    let request = MediaRequestParameters { source, format: MediaFormat::File };
    client.media().get_media_content(&request, true).await.map_err(|error| {
        warn!("Couldn't load the avatar {uri}: {error} (its thumbnail: {thumbnail_error})");
        XeniaError::from(error)
    })
}

/// A photo scaled to fit, or whole when the server can't scale it (encrypted).
pub(crate) async fn thumbnail_bytes(client: &Client, source: String, width_px: u32, height_px: u32) -> Result<Vec<u8>> {
    let source = parse_source(&source)?;
    if let MediaSource::Plain(_) = source {
        let settings = MediaThumbnailSettings::with_method(Method::Scale, width_px.into(), height_px.into());
        let request = MediaRequestParameters { source: source.clone(), format: MediaFormat::Thumbnail(settings) };
        if let Ok(bytes) = client.media().get_media_content(&request, true).await {
            return Ok(bytes);
        }
        // A photo still uploading (the send queue's local copy) or a server that can't
        // thumbnail it: fall back to the file itself.
    }
    let request = MediaRequestParameters { source, format: MediaFormat::File };
    Ok(client.media().get_media_content(&request, true).await?)
}

/// `avatar_bytes`, refusing more than `max` bytes.
pub(crate) async fn capped_avatar_bytes(client: &Client, mxc_url: String, size_px: u32, max: u64) -> Result<Vec<u8>> {
    let uri = OwnedMxcUri::from(mxc_url);
    if !uri.is_valid() {
        return Err(XeniaError::NotFound);
    }
    let source = MediaSource::Plain(uri);
    let scale = Scale { width_px: size_px, height_px: size_px, crop: true };
    match capped_bytes(client, &source, Some(scale), max).await {
        Ok(bytes) => Ok(bytes),
        Err(XeniaError::TooLarge) => Err(XeniaError::TooLarge),
        Err(_) => capped_bytes(client, &source, None, max).await,
    }
}

/// `thumbnail_bytes`, refusing more than `max` bytes.
pub(crate) async fn capped_thumbnail_bytes(
    client: &Client,
    source: String,
    width_px: u32,
    height_px: u32,
    max: u64,
) -> Result<Vec<u8>> {
    let source = parse_source(&source)?;
    if let MediaSource::Plain(_) = source {
        let scale = Scale { width_px, height_px, crop: false };
        match capped_bytes(client, &source, Some(scale), max).await {
            Ok(bytes) => return Ok(bytes),
            Err(XeniaError::TooLarge) => return Err(XeniaError::TooLarge),
            Err(_) => {}
        }
    }
    capped_bytes(client, &source, None, max).await
}

/// How a capped download asks the server to scale a picture.
pub(crate) struct Scale {
    pub width_px: u32,
    pub height_px: u32,
    pub crop: bool,
}

/// Downloads at most `max` bytes of `source`, scaled when the server can (never encrypted
/// media), and fails with `TooLarge` past that. A sender can claim any size, and the
/// notification extension is killed long before a big file fits in its memory.
pub(crate) async fn capped_bytes(
    client: &Client,
    source: &MediaSource,
    scale: Option<Scale>,
    max: u64,
) -> Result<Vec<u8>> {
    let (uri, encrypted) = match source {
        MediaSource::Plain(uri) => (uri, None),
        MediaSource::Encrypted(file) => (&file.url, Some(file)),
    };
    let (server, media_id) = uri.parts().map_err(|_| XeniaError::NotFound)?;
    let scale = scale.filter(|_| encrypted.is_none());
    let homeserver = client.homeserver();
    let mut token = client.access_token();
    let mut authenticated = true;
    let mut refreshed = false;
    let bytes = loop {
        let url = media_url(&homeserver, server.as_str(), media_id, scale.as_ref(), authenticated)?;
        let mut request = client.http_client().raw().get(url);
        if authenticated && let Some(token) = &token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.map_err(XeniaError::generic)?;
        let status = response.status().as_u16();
        // An expired token: the SDK refreshes it for its own requests, never for this raw one.
        if authenticated && status == 401 && !refreshed {
            refreshed = true;
            if client.access_token() == token && client.refresh_access_token().await.is_err() {
                return Err(XeniaError::NotFound);
            }
            token = client.access_token();
            continue;
        }
        // Servers from before authenticated media don't know its paths.
        if authenticated && matches!(status, 400 | 404 | 405) {
            authenticated = false;
            continue;
        }
        if !response.status().is_success() {
            return Err(XeniaError::NotFound);
        }
        break read_capped(response, max).await?;
    };
    match encrypted {
        None => Ok(bytes),
        Some(file) => {
            use std::io::Read;
            let mut cursor = std::io::Cursor::new(bytes);
            let mut reader = matrix_sdk_base::crypto::AttachmentDecryptor::new(&mut cursor, (**file).clone().into())
                .map_err(XeniaError::generic)?;
            let mut decrypted = Vec::new();
            reader.read_to_end(&mut decrypted).map_err(XeniaError::generic)?;
            Ok(decrypted)
        }
    }
}

fn media_url(
    homeserver: &url::Url,
    server: &str,
    media_id: &str,
    scale: Option<&Scale>,
    authenticated: bool,
) -> Result<url::Url> {
    let base = if authenticated { "_matrix/client/v1/media" } else { "_matrix/media/v3" };
    let kind = if scale.is_some() { "thumbnail" } else { "download" };
    let mut url = homeserver.clone();
    url.path_segments_mut()
        .map_err(|()| XeniaError::NotFound)?
        .pop_if_empty()
        .extend(base.split('/'))
        .extend([kind, server, media_id]);
    if let Some(scale) = scale {
        url.query_pairs_mut()
            .append_pair("width", &scale.width_px.to_string())
            .append_pair("height", &scale.height_px.to_string())
            .append_pair("method", if scale.crop { "crop" } else { "scale" });
    }
    Ok(url)
}

/// The body, refused as soon as it says or shows it's over `max` bytes.
async fn read_capped(mut response: matrix_sdk::reqwest::Response, max: u64) -> Result<Vec<u8>> {
    if response.content_length().is_some_and(|length| length > max) {
        return Err(XeniaError::TooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(XeniaError::generic)? {
        if bytes.len() as u64 + chunk.len() as u64 > max {
            return Err(XeniaError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

impl MatrixAccount {
    /// A square avatar thumbnail, `size_px` on a side (ask for 2x or 3x the point size).
    pub(crate) async fn load_avatar(&self, mxc_url: String, size_px: u32) -> Result<Vec<u8>> {
        let core = self.core().await?;
        run(async move { avatar_bytes(&core.client, mxc_url, size_px).await }).await
    }

    /// A photo scaled to fit `width_px` by `height_px`. Encrypted photos can't be thumbnailed by
    /// the server, so they come at full size.
    pub(crate) async fn load_thumbnail(&self, source: String, width_px: u32, height_px: u32) -> Result<Vec<u8>> {
        let core = self.core().await?;
        run(async move { thumbnail_bytes(&core.client, source, width_px, height_px).await }).await
    }

    /// What a link shows, read by the homeserver so the site never sees this device. `None`
    /// when the page has nothing to show.
    pub(crate) async fn link_preview(&self, url: String) -> Result<Option<LinkPreview>> {
        let core = self.core().await?;
        run(async move {
            use matrix_sdk::ruma::api::client::authenticated_media::get_media_preview::v1::Request;
            let response = core.client.send(Request::new(url.clone())).await?;
            let Some(data) = response.data else { return Ok(None) };
            let json: serde_json::Value = serde_json::from_str(data.get()).unwrap_or_default();
            Ok(link_preview(&url, &json))
        })
        .await
    }

    /// The whole file behind a message, decrypted.
    pub(crate) async fn load_media(&self, source: String) -> Result<Vec<u8>> {
        let core = self.core().await?;
        run(async move {
            let request = MediaRequestParameters { source: parse_source(&source)?, format: MediaFormat::File };
            Ok(core.client.media().get_media_content(&request, true).await?)
        })
        .await
    }

    /// Saves the file behind a message under its own name in the cache, for Quick Look, sharing
    /// and dragging out. Returns its path.
    pub(crate) async fn save_media(&self, source: String, filename: String) -> Result<String> {
        let core = self.core().await?;
        let files = saved_files_dir(&self.cache_dir(), self.account_id_ref());
        run(async move {
            let dir = files.join(stable_hash(&source));
            let path = dir.join(safe_file_name(&filename));
            if !path.exists() {
                let request = MediaRequestParameters { source: parse_source(&source)?, format: MediaFormat::File };
                let bytes = core.client.media().get_media_content(&request, true).await?;
                tokio::fs::create_dir_all(&dir).await?;
                // Written aside and moved into place, so a write cut short is never served.
                let partial = dir.join(format!(".partial-{}", uuid::Uuid::new_v4().simple()));
                if let Err(error) = tokio::fs::write(&partial, bytes).await {
                    let _ = tokio::fs::remove_file(&partial).await;
                    return Err(error.into());
                }
                if let Err(error) = tokio::fs::rename(&partial, &path).await {
                    let _ = tokio::fs::remove_file(&partial).await;
                    return Err(error.into());
                }
            }
            Ok(path.to_string_lossy().into_owned())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_avatar_without_a_thumbnail_comes_whole() {
        use crate::account::tests::{MockServer, block_on_foreign, signed_in};
        // A media repository that won't thumbnail a small image.
        let server = MockServer::start(|method, path| match (method, path) {
            ("GET", "/_matrix/client/v1/media/download/localhost/face") => (200, "{\"jpeg\":1}".to_owned()),
            _ => (404, r#"{"errcode":"M_NOT_FOUND","error":"Not found"}"#.to_owned()),
        });
        let client = signed_in(&server);
        let bytes =
            block_on_foreign(run(async move { avatar_bytes(&client, "mxc://localhost/face".to_owned(), 128).await }));
        assert_eq!(bytes, Ok(b"{\"jpeg\":1}".to_vec()));
        assert!(server.asked("GET /_matrix/client/v1/media/thumbnail/localhost/face"));

        let client = signed_in(&server);
        let missing = block_on_foreign(run(async move { avatar_bytes(&client, "".to_owned(), 128).await }));
        assert_eq!(missing, Err(XeniaError::NotFound));
    }

    #[test]
    fn a_capped_download_refuses_a_file_over_the_limit() {
        use crate::account::tests::{MockServer, block_on_foreign, signed_in};
        let server = MockServer::start(|method, path| match (method, path) {
            ("GET", "/_matrix/client/v1/media/download/localhost/big") => (200, "x".repeat(4096)),
            _ => (404, r#"{"errcode":"M_NOT_FOUND","error":"Not found"}"#.to_owned()),
        });
        let source = MediaSource::Plain(OwnedMxcUri::from("mxc://localhost/big"));
        let client = signed_in(&server);
        let (small, large) = (source.clone(), source);
        let refused = block_on_foreign(run(async move { capped_bytes(&client, &small, None, 1000).await }));
        assert_eq!(refused, Err(XeniaError::TooLarge));
        let client = signed_in(&server);
        let fits = block_on_foreign(run(async move { capped_bytes(&client, &large, None, 8192).await }));
        assert_eq!(fits.map(|b| b.len()), Ok(4096));
    }

    #[test]
    fn a_capped_download_refreshes_an_expired_token() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        use crate::account::tests::{MockServer, block_on_foreign};
        let refreshed = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&refreshed);
        let server = MockServer::start(move |method, path| match (method, path) {
            ("POST", "/_matrix/client/v3/refresh") => {
                seen.store(true, Ordering::SeqCst);
                (200, r#"{"access_token":"fresh","refresh_token":"next","expires_in_ms":60000}"#.to_owned())
            }
            ("GET", "/_matrix/client/v1/media/download/localhost/pic") if seen.load(Ordering::SeqCst) => {
                (200, "picture".to_owned())
            }
            ("GET", "/_matrix/client/v1/media/download/localhost/pic") => {
                (401, r#"{"errcode":"M_UNKNOWN_TOKEN","error":"expired","soft_logout":true}"#.to_owned())
            }
            _ => (404, r#"{"errcode":"M_NOT_FOUND","error":"Not found"}"#.to_owned()),
        });
        let url = server.url.clone();
        let bytes = block_on_foreign(run(async move {
            let client = Client::builder().homeserver_url(&url).build().await.expect("a client");
            let session: matrix_sdk::authentication::matrix::MatrixSession =
                serde_json::from_value(serde_json::json!({
                    "user_id": "@me:localhost", "device_id": "DEVICE",
                    "access_token": "stale", "refresh_token": "refresh",
                }))
                .expect("a session");
            client.restore_session(session).await.expect("restored");
            let source = MediaSource::Plain(OwnedMxcUri::from("mxc://localhost/pic"));
            capped_bytes(&client, &source, None, 1000).await
        }));
        assert_eq!(bytes, Ok(b"picture".to_vec()));
        assert!(refreshed.load(Ordering::SeqCst));
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(safe_file_name("a/b:c.pdf"), "a-b-c.pdf");
        assert_eq!(safe_file_name("..hidden"), "hidden");
        assert_eq!(safe_file_name("  "), "file");
        assert_eq!(safe_file_name("invoice\u{202E}fdp.command"), "invoicefdp.command");
        assert_eq!(safe_file_name("two\nlines.txt"), "two-lines.txt");
        let long = format!("{}.pdf", "é".repeat(150));
        let short = safe_file_name(&long);
        assert!(short.len() <= 200 && short.ends_with(".pdf"), "{short}");
    }

    #[test]
    fn handles_round_trip() {
        let source = MediaSource::Plain(OwnedMxcUri::from("mxc://localhost/abc"));
        let handle = source_handle(&source);
        assert!(matches!(parse_source(&handle).unwrap(), MediaSource::Plain(u) if u.as_str() == "mxc://localhost/abc"));
        assert!(matches!(parse_source("mxc://localhost/abc").unwrap(), MediaSource::Plain(_)));
    }
}

/// A link's preview, as the homeserver read it from the page.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LinkPreview {
    pub url: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub site_name: Option<String>,
    /// The page's image, kept on the homeserver: pass to the media loader.
    pub image: Option<String>,
    pub image_width: u32,
    pub image_height: u32,
}

/// The fields worth showing from the homeserver's OpenGraph data; `None` when there's no title
/// and no image.
fn link_preview(url: &str, data: &serde_json::Value) -> Option<LinkPreview> {
    let text = |key: &str| {
        data.get(key).and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
    };
    let number = |key: &str| {
        let value = data.get(key)?;
        value.as_u64().or_else(|| value.as_str()?.trim().parse().ok()).and_then(|n| u32::try_from(n).ok())
    };
    // Only media the homeserver keeps, never a web address that would reach the site.
    let image = text("og:image").filter(|i| i.starts_with("mxc://"));
    let title = text("og:title");
    if title.is_none() && image.is_none() {
        return None;
    }
    Some(LinkPreview {
        url: url.to_owned(),
        title,
        description: text("og:description"),
        site_name: text("og:site_name"),
        image,
        image_width: number("og:image:width").unwrap_or(0),
        image_height: number("og:image:height").unwrap_or(0),
    })
}

#[cfg(test)]
mod link_preview_tests {
    use super::link_preview;
    use serde_json::json;

    #[test]
    fn keeps_what_a_card_shows() {
        let data = json!({
            "og:title": " Apple ",
            "og:site_name": "Apple",
            "og:image": "mxc://example.org/abc",
            "og:image:width": 1200,
            "og:image:height": "630",
            "matrix:image:size": 1000,
        });
        let preview = link_preview("https://apple.com", &data).expect("preview");
        assert_eq!(preview.title.as_deref(), Some("Apple"));
        assert_eq!(preview.image.as_deref(), Some("mxc://example.org/abc"));
        assert_eq!((preview.image_width, preview.image_height), (1200, 630), "sizes come as numbers or text");
    }

    #[test]
    fn drops_pages_with_nothing_to_show_and_images_from_the_web() {
        assert!(link_preview("https://a.b", &json!({ "og:description": "Only a description" })).is_none());
        let preview =
            link_preview("https://a.b", &json!({ "og:title": "T", "og:image": "https://tracker.example/i.png" }));
        assert_eq!(preview.and_then(|p| p.image), None);
    }
}
