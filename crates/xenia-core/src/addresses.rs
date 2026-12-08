//! Reading an address someone types (New Message's To line, an invitation): a whole one, tidied
//! as its network writes it, or nothing while it isn't one yet.

use crate::ids::Network;

/// A complete address as `network` writes them, tidied: `maya:matrix.org` gains its `@`, XMPP
/// addresses lose a resource and their case. `None` while it isn't one.
#[uniffi::export]
pub fn parse_address(network: Network, input: String) -> Option<String> {
    let text = input.trim();
    if !(3..=255).contains(&text.chars().count()) || text.chars().any(char::is_whitespace) {
        return None;
    }
    match network {
        Network::Matrix => {
            let body = text.strip_prefix('@').unwrap_or(text);
            let (local, server) = body.split_once(':')?;
            let valid = !local.is_empty() && !local.contains('@') && is_server(server, true);
            valid.then(|| format!("@{body}"))
        }
        Network::Xmpp => {
            let (local, rest) = text.split_once('@')?;
            let domain = rest.split('/').next().unwrap_or_default();
            let valid = !local.is_empty() && !local.contains(|c| "\"&'/:<>@".contains(c)) && is_server(domain, false);
            valid.then(|| format!("{local}@{domain}").to_lowercase())
        }
    }
}

fn is_server(text: &str, allows_port: bool) -> bool {
    let mut host = text;
    if allows_port
        && let Some(colon) = text.rfind(':')
        && (!text.starts_with('[') || text[..colon].ends_with(']'))
    {
        let port = &text[colon + 1..];
        if port.is_empty() || port.len() > 5 || !port.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        host = &text[..colon];
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return !inner.is_empty() && inner.chars().all(|c| c.is_ascii_hexdigit() || c == ':');
    }
    !host.is_empty()
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.starts_with('-')
        && !host.contains("..")
        && host.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matrix(text: &str) -> Option<String> {
        parse_address(Network::Matrix, text.to_owned())
    }

    fn xmpp(text: &str) -> Option<String> {
        parse_address(Network::Xmpp, text.to_owned())
    }

    #[test]
    fn matrix_ids_are_accepted_whole_with_or_without_the_at() {
        assert_eq!(matrix("@maya:matrix.org").as_deref(), Some("@maya:matrix.org"));
        assert_eq!(matrix("maya:matrix.org").as_deref(), Some("@maya:matrix.org"));
        assert_eq!(matrix("  @maya:localhost:8008 ").as_deref(), Some("@maya:localhost:8008"));
        assert_eq!(matrix("@sam:[::1]:8448").as_deref(), Some("@sam:[::1]:8448"));
    }

    #[test]
    fn partial_or_malformed_matrix_ids_are_nobody_yet() {
        for text in [
            "@maya",
            "@maya:",
            "@:matrix.org",
            "maya",
            "@maya:matrix.org:",
            "@maya:matrix.org:99999x",
            "@ma ya:matrix.org",
            "@maya:.org",
            "@maya:matrix..org",
            "maya@matrix.org",
            "@@maya:matrix.org",
        ] {
            assert_eq!(matrix(text), None, "{text}");
        }
    }

    #[test]
    fn xmpp_addresses_are_bare_and_lowercased() {
        assert_eq!(xmpp("maya@example.org").as_deref(), Some("maya@example.org"));
        assert_eq!(xmpp("Maya@Example.org/phone").as_deref(), Some("maya@example.org"));
        assert_eq!(xmpp("maya@localhost").as_deref(), Some("maya@localhost"));
    }

    #[test]
    fn partial_or_malformed_xmpp_addresses_are_nobody_yet() {
        for text in [
            "maya",
            "maya@",
            "@example.org",
            "@maya:matrix.org",
            "maya@exa mple.org",
            "ma:ya@example.org",
            "maya@example.org.",
        ] {
            assert_eq!(xmpp(text), None, "{text}");
        }
    }
}
