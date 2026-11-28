//! What a message says about a file: out-of-band data (XEP-0066), stateless file sharing
//! (XEP-0447) with file metadata (XEP-0446), and encrypted `aesgcm://` links (XEP-0454).

use minidom::Element;
use xmpp_parsers::{message::Message, ns, oob::Oob};

use crate::{
    limits::{MAX_SUBJECT_CHARS, MAX_URL_BYTES, checked_url, clean_line, sanitize_file_name},
    models::Attachment,
    util::{payload, set_attr},
};

/// XEP-0447 Stateless File Sharing.
pub(crate) const NS_SFS: &str = "urn:xmpp:sfs:0";
/// XEP-0446 File Metadata Element.
pub(crate) const NS_FILE_METADATA: &str = "urn:xmpp:file:metadata:0";
/// XEP-0103 URL Address Information, the source XEP-0447 uses for https files.
pub(crate) const NS_URL_DATA: &str = "http://jabber.org/protocol/url-data";

/// The longest media type kept.
const MAX_MEDIA_TYPE_CHARS: usize = 128;

/// File metadata (XEP-0446), whatever subset the sender gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FileMetadata {
    pub name: Option<String>,
    pub media_type: Option<String>,
    pub size: Option<u64>,
    pub desc: Option<String>,
}

fn child_text(element: &Element, name: &str, max_chars: usize) -> Option<String> {
    element.get_child(name, NS_FILE_METADATA).and_then(|child| clean_line(&child.text(), max_chars))
}

pub(crate) fn parse_metadata(file: &Element) -> FileMetadata {
    FileMetadata {
        name: child_text(file, "name", crate::limits::MAX_FILE_NAME_CHARS).map(|n| sanitize_file_name(&n)),
        media_type: child_text(file, "media-type", MAX_MEDIA_TYPE_CHARS)
            .filter(|t| t.contains('/') && !t.contains(char::is_whitespace)),
        size: child_text(file, "size", 32).and_then(|s| s.parse().ok()),
        desc: child_text(file, "desc", MAX_SUBJECT_CHARS),
    }
}

/// A shared file (XEP-0447): its metadata and its first https source.
pub(crate) fn parse_sfs(message: &Message, allow_loopback_http: bool) -> Option<(FileMetadata, Option<String>)> {
    let sharing = message.payloads.iter().find(|p| p.is("file-sharing", NS_SFS))?;
    let metadata = sharing.get_child("file", NS_FILE_METADATA).map(parse_metadata).unwrap_or_default();
    let url = sharing.get_child("sources", NS_SFS).and_then(|sources| {
        sources
            .children()
            .filter(|s| s.is("url-data", NS_URL_DATA))
            .filter_map(|s| s.attr("target"))
            .filter(|t| t.len() <= MAX_URL_BYTES)
            .find_map(|t| checked_url(t, allow_loopback_http))
            .map(|u| u.to_string())
    });
    Some((metadata, url))
}

/// The `<file-sharing/>` element (XEP-0447) for a file uploaded to `url`.
pub(crate) fn sfs_element(attachment: &Attachment) -> Element {
    let mut file = Element::builder("file", NS_FILE_METADATA);
    let text = |name: &str, value: String| Element::builder(name, NS_FILE_METADATA).append(value).build();
    if let Some(mime) = &attachment.mime {
        file = file.append(text("media-type", mime.clone()));
    }
    if let Some(name) = &attachment.name {
        file = file.append(text("name", name.clone()));
    }
    if let Some(size) = attachment.size {
        file = file.append(text("size", size.to_string()));
    }
    if let Some(desc) = &attachment.description {
        file = file.append(text("desc", desc.clone()));
    }
    let mut source = Element::bare("url-data", NS_URL_DATA);
    set_attr(&mut source, "target", &attachment.url);
    let sources = Element::builder("sources", NS_SFS).append(source).build();
    let mut sharing = Element::builder("file-sharing", NS_SFS).append(file.build()).append(sources).build();
    set_attr(&mut sharing, "disposition", "inline");
    sharing
}

fn name_from_url(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let last = parsed.path_segments()?.next_back()?.to_owned();
    (!last.is_empty()).then(|| sanitize_file_name(&percent_decode(&last)))
}

/// The file a message carries, if any: an `aesgcm://` link as the whole (decrypted) body, a
/// XEP-0447 share, or a XEP-0066 link, with XEP-0446 metadata when the sender gave it.
pub(crate) fn attachment_of(message: &Message, body: Option<&str>, allow_loopback_http: bool) -> Option<Attachment> {
    if let Some(body) = body
        && crate::aesgcm::parse_link(body, allow_loopback_http).is_some()
    {
        let url = body.trim().to_owned();
        let name = url.split('#').next().and_then(|u| name_from_url(&u.replacen("aesgcm://", "https://", 1)));
        return Some(Attachment { url, name, mime: None, size: None, description: None });
    }
    let sfs = parse_sfs(message, allow_loopback_http);
    let oob = payload::<Oob>(&message.payloads, "x", ns::OOB);
    let oob_url = oob.as_ref().and_then(|o| checked_url(&o.url, allow_loopback_http)).map(|u| u.to_string());
    let (metadata, sfs_url) = sfs.unwrap_or_default();
    let url = sfs_url.or(oob_url)?;
    Some(Attachment {
        name: metadata.name.or_else(|| name_from_url(&url)),
        mime: metadata.media_type,
        size: metadata.size,
        description: metadata
            .desc
            .or_else(|| oob.as_ref().and_then(|o| o.desc.as_deref()).and_then(|d| clean_line(d, MAX_SUBJECT_CHARS))),
        url,
    })
}

pub(crate) fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(high << 4 | low);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message_with(xml: &str) -> Message {
        let mut message = Message::new(None);
        message.payloads.push(xml.parse().expect("parses"));
        message
    }

    #[test]
    fn percent_decoding_handles_bad_escapes() {
        assert_eq!(percent_decode("a%20b.jpg"), "a b.jpg");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
    }

    #[test]
    fn attachments_need_https() {
        let mut message = Message::new(None);
        message.payloads.push(Oob { url: "http://evil.example/x.jpg".into(), desc: None }.into());
        assert!(attachment_of(&message, None, false).is_none());
        let mut message = Message::new(None);
        message.payloads.push(Oob { url: "https://up.example/a/..%2F..%2Fphoto.jpg".into(), desc: None }.into());
        let attachment = attachment_of(&message, None, false).expect("https passes");
        assert_eq!(attachment.name.as_deref(), Some("photo.jpg"));
    }

    #[test]
    fn stateless_file_sharing_gives_name_type_size_and_description() {
        let message = message_with(
            "<file-sharing xmlns='urn:xmpp:sfs:0' disposition='inline'>\
               <file xmlns='urn:xmpp:file:metadata:0'><media-type>image/jpeg</media-type>\
               <name>summit\u{202E}gpj.exe</name><size>3032449</size><desc>The view</desc></file>\
               <sources><url-data xmlns='http://jabber.org/protocol/url-data' target='http://x.example/a'/>\
               <url-data xmlns='http://jabber.org/protocol/url-data' target='https://up.example/b/summit.jpg'/></sources>\
             </file-sharing>",
        );
        let attachment = attachment_of(&message, None, false).expect("shared");
        assert_eq!(attachment.url, "https://up.example/b/summit.jpg", "the first https source");
        assert_eq!(attachment.mime.as_deref(), Some("image/jpeg"));
        assert_eq!(attachment.size, Some(3_032_449));
        assert_eq!(attachment.description.as_deref(), Some("The view"));
        assert_eq!(attachment.name.as_deref(), Some("summitgpj.exe"), "no reordering marks");
    }

    #[test]
    fn our_share_element_reads_back() {
        let sent = Attachment {
            url: "https://up.example/c/notes.pdf".into(),
            name: Some("notes.pdf".into()),
            mime: Some("application/pdf".into()),
            size: Some(12),
            description: None,
        };
        let mut message = Message::new(None);
        message.payloads.push(sfs_element(&sent));
        assert_eq!(attachment_of(&message, None, false), Some(sent));
    }

    #[test]
    fn an_aesgcm_body_is_an_encrypted_file() {
        let link = format!("aesgcm://up.example/d/photo.jpg#{}", "ab".repeat(44));
        let attachment = attachment_of(&Message::new(None), Some(&link), false).expect("encrypted file");
        assert_eq!(attachment.url, link);
        assert_eq!(attachment.name.as_deref(), Some("photo.jpg"));
        assert!(attachment_of(&Message::new(None), Some("aesgcm://up.example/d#zz"), false).is_none());
    }
}
