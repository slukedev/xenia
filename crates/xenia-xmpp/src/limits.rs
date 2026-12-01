//! Bounds and sanitizers for everything that arrives from the network.
//!
//! Any contact, room or server can send anything, so every string that ends up in the database or
//! on screen passes through here first.

use std::net::IpAddr;

use reqwest::Url;

/// The longest message body we accept or send, in bytes.
pub const MAX_BODY_BYTES: usize = 32 * 1024;
/// Distinct reactions one person can have on one message.
pub const MAX_REACTIONS_PER_SENDER: usize = 32;
/// The longest single reaction, in bytes (a long emoji ZWJ sequence fits easily).
pub const MAX_REACTION_BYTES: usize = 64;
/// The most messages one archive page may return (XEP-0313 servers cap this too).
pub const MAX_MAM_PAGE: usize = 250;
/// How many pages one catch-up reads before stopping, so a huge backlog can't stall a connect.
pub const MAX_MAM_PAGES: usize = 40;
/// On a fresh sign-in, the archive is read back until this many conversations are known (or
/// [`MAX_MAM_PAGES`] pages were read, over as many launches as that takes).
pub const BACKFILL_CONVERSATIONS: usize = 50;
/// Contacts whose newest archived message is asked for one by one after that, so a chat older
/// than the pages read back still shows.
pub const MAX_ARCHIVE_PROBES: usize = 500;
/// Archive requests in flight at once while probing contacts.
pub const ARCHIVE_PROBE_CONCURRENCY: usize = 4;
/// Groups joined at once after a connect.
pub const ROOM_JOIN_CONCURRENCY: usize = 8;
/// Groups joined after a connect; the rest are listed as not joined.
pub const MAX_JOINED_ROOMS: usize = 1_000;
/// File names shown to people and sent to upload services, in characters.
pub const MAX_FILE_NAME_CHARS: usize = 128;
/// The largest avatar we fetch or publish.
pub const MAX_AVATAR_BYTES: usize = 512 * 1024;
/// Names: roster names, nicknames, room names.
pub const MAX_NAME_CHARS: usize = 128;
/// Room subjects and status messages.
pub const MAX_SUBJECT_CHARS: usize = 1024;
/// Stanza ids we keep and compare.
pub const MAX_ID_BYTES: usize = 256;
/// URLs in messages (out-of-band data, uploads).
pub const MAX_URL_BYTES: usize = 4096;
/// Roster groups per contact.
pub const MAX_GROUPS: usize = 32;
/// Contacts in a roster.
pub const MAX_ROSTER_ITEMS: usize = 10_000;
/// Occupants tracked per room.
pub const MAX_OCCUPANTS: usize = 5_000;

/// Characters that reorder text around them: a file named "photo\u{202E}gpj.exe" displays as
/// "photoexe.jpg".
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200B}' | '\u{2060}' | '\u{FEFF}')
}

/// A single line of text from someone else (a name, a subject): no control characters, no
/// reordering marks, trimmed, at most `max_chars`. Empty results become `None`.
pub fn clean_line(text: &str, max_chars: usize) -> Option<String> {
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|&c| !is_bidi_control(c) && !is_invisible(c))
        .take(max_chars)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// A message body: newlines and tabs stay, other control characters go. `None` when it's over
/// [`MAX_BODY_BYTES`] (the message is refused, not cut) or nothing is left.
pub fn clean_body(text: &str) -> Option<String> {
    if text.len() > MAX_BODY_BYTES {
        return None;
    }
    let cleaned: String = text
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .map(|c| if c == '\t' { ' ' } else { c })
        .collect();
    (!cleaned.trim().is_empty()).then_some(cleaned)
}

/// A file name safe to show and to save: only the last path component, without control or
/// reordering characters, not hidden, at most [`MAX_FILE_NAME_CHARS`] with its extension kept.
pub fn sanitize_file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = last
        .chars()
        .filter(|&c| !c.is_control() && !is_bidi_control(c) && !is_invisible(c))
        .map(|c| if matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.').trim();
    if trimmed.is_empty() {
        return "file".to_owned();
    }
    if trimmed.chars().count() <= MAX_FILE_NAME_CHARS {
        return trimmed.to_owned();
    }
    let (stem, ext) = match trimmed.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.chars().count() <= 16 => (stem, Some(ext)),
        _ => (trimmed, None),
    };
    let ext_len = ext.map_or(0, |e| e.chars().count() + 1);
    let stem: String = stem.chars().take(MAX_FILE_NAME_CHARS - ext_len).collect();
    match ext {
        Some(ext) => format!("{}.{ext}", stem.trim_end()),
        None => stem.trim_end().to_owned(),
    }
}

/// An id from a stanza we'll store and match on later.
pub fn clean_id(id: &str) -> Option<String> {
    let ok = !id.is_empty() && id.len() <= MAX_ID_BYTES && !id.chars().any(char::is_control);
    ok.then(|| id.to_owned())
}

/// A reaction: one short, visible string.
pub fn clean_reaction(emoji: &str) -> Option<String> {
    let trimmed = emoji.trim();
    let ok = !trimmed.is_empty()
        && trimmed.len() <= MAX_REACTION_BYTES
        && !trimmed.chars().any(|c| c.is_control() || is_bidi_control(c) || c.is_whitespace());
    ok.then(|| trimmed.to_owned())
}

/// Only https URLs leave or enter the app as links to files; plain http is allowed to a
/// loopback address when the account was set up for tests.
pub fn checked_url(text: &str, allow_loopback_http: bool) -> Option<Url> {
    if text.len() > MAX_URL_BYTES {
        return None;
    }
    let url = Url::parse(text.trim()).ok()?;
    let has_host = url.host_str().is_some_and(|h| !h.is_empty());
    if !has_host || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    match url.scheme() {
        "https" => Some(url),
        "http" if allow_loopback_http && is_loopback_host(url.host_str().unwrap_or_default()) => Some(url),
        _ => None,
    }
}

/// `localhost`, `127.0.0.0/8` or `::1`.
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Cuts `text` to at most `max` bytes without splitting a character.
pub fn truncate_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_lose_their_paths() {
        assert_eq!(sanitize_file_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name("C:\\Users\\me\\cat.jpg"), "cat.jpg");
        assert_eq!(sanitize_file_name("/"), "file");
    }

    #[test]
    fn file_names_lose_controls_and_reordering_marks() {
        assert_eq!(sanitize_file_name("photo\u{202E}gpj.exe"), "photogpj.exe");
        assert_eq!(sanitize_file_name("a\u{0}b\nc.txt"), "abc.txt");
        assert_eq!(sanitize_file_name("..hidden"), "hidden");
        assert_eq!(sanitize_file_name("what?.txt"), "what_.txt");
    }

    #[test]
    fn long_file_names_keep_their_extension() {
        let long = format!("{}.pdf", "a".repeat(400));
        let cleaned = sanitize_file_name(&long);
        assert_eq!(cleaned.chars().count(), MAX_FILE_NAME_CHARS);
        assert!(cleaned.ends_with(".pdf"));
    }

    #[test]
    fn bodies_over_the_limit_are_refused() {
        assert!(clean_body(&"x".repeat(MAX_BODY_BYTES + 1)).is_none());
        assert_eq!(clean_body("hi\nthere\u{7}").as_deref(), Some("hi\nthere"));
        assert!(clean_body("  \n ").is_none());
    }

    #[test]
    fn lines_are_single_and_bounded() {
        assert_eq!(clean_line(" Maya\nSmith\u{202E} ", 64).as_deref(), Some("Maya Smith"));
        assert_eq!(clean_line(&"y".repeat(500), 10).map(|s| s.len()), Some(10));
        assert!(clean_line("\u{200B}", 10).is_none());
    }

    #[test]
    fn only_https_urls_pass() {
        assert!(checked_url("https://upload.example.org/a/b.jpg", false).is_some());
        assert!(checked_url("http://upload.example.org/a/b.jpg", false).is_none());
        assert!(checked_url("http://127.0.0.1:5280/a", false).is_none());
        assert!(checked_url("http://127.0.0.1:5280/a", true).is_some());
        assert!(checked_url("http://example.org/a", true).is_none());
        assert!(checked_url("file:///etc/passwd", true).is_none());
        assert!(checked_url("https://user:pw@example.org/", false).is_none());
        assert!(checked_url("javascript:alert(1)", false).is_none());
    }

    #[test]
    fn reactions_are_short_and_visible() {
        assert_eq!(clean_reaction(" 👍 ").as_deref(), Some("👍"));
        assert!(clean_reaction("").is_none());
        assert!(clean_reaction(&"👍".repeat(40)).is_none());
        assert!(clean_reaction("a b").is_none());
    }

    #[test]
    fn ids_are_bounded() {
        assert!(clean_id("abc-123").is_some());
        assert!(clean_id("").is_none());
        assert!(clean_id(&"i".repeat(MAX_ID_BYTES + 1)).is_none());
        assert!(clean_id("a\nb").is_none());
    }

    #[test]
    fn truncation_respects_characters() {
        assert_eq!(truncate_bytes("héllo", 2), "h");
        assert_eq!(truncate_bytes("abc", 10), "abc");
    }
}
