//! How a platform cases its titles, buttons and menu items. Copy is written in title case, as
//! the SwiftUI app has it; Android and Windows set it in sentence case, and Android drops the
//! trailing ellipsis Material leaves out.

use super::{Platform, platform};

/// A platform's casing of titles, buttons and menu items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Casing {
    /// "New Message": Apple's and GNOME's.
    Title,
    /// "New message": Material's and Fluent's.
    Sentence,
}

impl Platform {
    /// How this platform cases titles, buttons and menu items.
    pub fn casing(self) -> Casing {
        match self {
            Platform::Android | Platform::Windows => Casing::Sentence,
            Platform::Ios | Platform::MacOs | Platform::Gnome => Casing::Title,
        }
    }
}

/// Words that keep their capital in sentence case.
const PROPER: [&str; 18] = [
    "I",
    "Matrix",
    "Xenia",
    "Android",
    "Windows",
    "GNOME",
    "Linux",
    "Mac",
    "iPhone",
    "iPad",
    "Face",
    "Touch",
    "Jabber",
    "Google",
    "Apple",
    "Microsoft",
    "Element",
    "Signal",
];

/// `title` (a title, button or menu item written in title case) as the drawn platform sets it.
/// Reading it in a binding follows the platform.
pub fn cased(title: &str) -> String {
    cased_for(platform(), title)
}

/// `template` cased for the drawn platform, its `{}` then filled with `value` as written (a name
/// keeps its capitals).
pub fn cased_with(template: &str, value: &str) -> String {
    cased(template).replacen("{}", value, 1)
}

/// `title` as `platform` sets it.
pub fn cased_for(platform: Platform, title: &str) -> String {
    let title = if platform == Platform::Android {
        title.trim_end_matches('\u{2026}').trim_end_matches("...").trim_end()
    } else {
        title
    };
    match platform.casing() {
        Casing::Title => title.to_owned(),
        Casing::Sentence => sentence(title),
    }
}

fn sentence(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut starts = true;
    for (i, word) in title.split(' ').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if starts || keeps_capital(word) {
            out.push_str(word);
        } else {
            let mut chars = word.chars();
            if let Some(first) = chars.next() {
                out.extend(first.to_lowercase());
                out.push_str(chars.as_str());
            }
        }
        if !word.is_empty() {
            starts = word.ends_with(['.', ':', '?', '!']);
        }
    }
    out
}

/// Acronyms, names written with inner capitals ("iCloud", "OMEMO") and proper nouns.
fn keeps_capital(word: &str) -> bool {
    let bare = word.trim_matches(|c: char| !c.is_alphanumeric());
    PROPER.contains(&bare) || bare.chars().skip(1).any(char::is_uppercase)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_and_gnome_keep_title_case() {
        for p in [Platform::Ios, Platform::MacOs, Platform::Gnome] {
            assert_eq!(cased_for(p, "New Message"), "New Message");
            assert_eq!(cased_for(p, "Mark as Read\u{2026}"), "Mark as Read\u{2026}");
        }
    }

    #[test]
    fn android_and_windows_use_sentence_case() {
        for p in [Platform::Android, Platform::Windows] {
            assert_eq!(cased_for(p, "New Message"), "New message");
            assert_eq!(cased_for(p, "Add Matrix Account"), "Add Matrix account");
            assert_eq!(cased_for(p, "Show QR Code"), "Show QR code");
            assert_eq!(cased_for(p, "Verify OMEMO Keys"), "Verify OMEMO keys");
            assert_eq!(cased_for(p, "Encryption: Turn On"), "Encryption: Turn on");
            assert_eq!(cased_for(p, "Create"), "Create");
            assert_eq!(cased_for(p, ""), "");
        }
    }

    #[test]
    fn a_name_put_in_keeps_its_capitals() {
        let filled = |p: Platform| cased_for(p, "Block {}\u{2026}").replacen("{}", "Maya Chen", 1);
        assert_eq!(filled(Platform::Android), "Block Maya Chen");
        assert_eq!(filled(Platform::Windows), "Block Maya Chen\u{2026}");
        assert_eq!(filled(Platform::Ios), "Block Maya Chen\u{2026}");
        let keys = cased_for(Platform::Windows, "{}\u{2019}s Keys Changed. Verify Again\u{2026}");
        assert_eq!(keys.replacen("{}", "Maya", 1), "Maya\u{2019}s keys changed. Verify again\u{2026}");
    }

    #[test]
    fn only_android_drops_the_trailing_ellipsis() {
        assert_eq!(cased_for(Platform::Android, "Report\u{2026}"), "Report");
        assert_eq!(cased_for(Platform::Android, "Save As..."), "Save as");
        assert_eq!(cased_for(Platform::Windows, "Report\u{2026}"), "Report\u{2026}");
        assert_eq!(cased_for(Platform::Gnome, "Report\u{2026}"), "Report\u{2026}");
    }
}
