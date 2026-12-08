//! Which links Xenia opens, and opening them: web, Matrix and XMPP addresses only, and a link
//! whose words name another place first says where it goes.

use nsh_core::prelude::*;

use crate::ui::{ButtonVariant, dialog_action, dialog_card};

const SCHEMES: [&str; 4] = ["https://", "http://", "matrix:", "xmpp:"];

/// Whether `url` has a scheme Xenia opens, and nothing that could hide where it goes. A
/// backslash is refused: browsers read it as a slash, so `https://evil.example\\@bank.example`
/// would go to `evil.example`.
pub fn is_openable(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    let has_scheme = SCHEMES.iter().any(|s| lower.starts_with(s) && lower.len() > s.len());
    has_scheme
        && !url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        && (!lower.starts_with("http") || url::Url::parse(url).is_ok_and(|u| u.host_str().is_some()))
}

/// The host a link goes to, for the question before opening it: the parser's own reading (the
/// one the browser will make), in ASCII, so a look-alike name shows as its punycode.
pub fn host(url: &str) -> String {
    let Ok(parsed) = url::Url::parse(url) else { return url.to_owned() };
    if let Some(host) = parsed.host_str() {
        return host.to_owned();
    }
    // `matrix:u/maya:example.org`, `xmpp:maya@example.org`: what follows the scheme.
    let rest = parsed.path();
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let shown = &rest[..end];
    if shown.is_ascii() { shown.to_owned() } else { url.to_owned() }
}

/// Hands `url` to the system, if it is one Xenia opens.
pub fn open(url: &str) {
    if crate::integrations::open_link(url) {
        return;
    }
    if is_openable(url) {
        let url = url.to_owned();
        // The root's: the dialog that asked closes as the link opens.
        crate::integrations::run_task(async move {
            open_url(url).await;
        });
    }
}

/// The question shown before opening a link whose words name another place: its host as the
/// title, the whole address under it.
pub fn confirm_dialog(pending: Signal<Option<String>>) -> impl IntoElement {
    when(
        move || pending.with(Option::is_some),
        move || {
            let url = untracked(|| pending.get()).unwrap_or_default();
            let go = url.clone();
            let body = text(url.clone()).select_text();
            dialog_card(
                format!("Open {}?", host(&url)),
                body,
                vec![
                    dialog_action("Cancel", ButtonVariant::Secondary, move || pending.set(None)),
                    dialog_action("Open", ButtonVariant::Primary, move || {
                        pending.set(None);
                        open(&go);
                    }),
                ],
                move || pending.set(None),
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(host("https://example.org/a?b"), "example.org");
        assert_eq!(host("https://user@example.org"), "example.org");
        assert_eq!(host("matrix:u/maya:example.org"), "u");
        assert!(!is_openable("https://"));
        assert!(!is_openable("https://exa mple.org"));
    }

    #[test]
    fn a_backslash_never_hides_the_host() {
        assert!(!is_openable("https://evil.example\\@bank.example"));
        assert_eq!(host("https://evil.example/@bank.example"), "evil.example");
        assert_eq!(host("https://bank.example@evil.example/"), "evil.example");
    }

    #[test]
    fn look_alike_hosts_show_as_punycode() {
        assert_eq!(host("https://\u{0430}pple.com/"), "xn--pple-43d.com");
    }
}
