//! The type scale per dialect (`DESIGN.md`, "Typography"). Sizes are points at the default text
//! size; the engine scales them by the user's setting.

use nsh_core::LineHeight;
use nsh_core::prelude::*;

use super::{Platform, platform};

/// A text role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextRole {
    Display,
    Title,
    Headline,
    Body,
    Callout,
    Subhead,
    Footnote,
    Caption,
    /// A list row's preview line, as the platform's own mail and messages lists set it.
    ListPreview,
    /// A list row's time.
    ListTime,
}

/// A role's size, weight and line height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TypeSpec {
    pub size: f32,
    pub weight: FontWeight,
    pub line_height: f32,
}

/// `role` in `platform`'s dialect.
pub fn type_spec(platform: Platform, role: TextRole) -> TypeSpec {
    use TextRole::*;
    let n = FontWeight::NORMAL;
    let m = FontWeight::MEDIUM;
    let s = FontWeight::SEMIBOLD;
    let b = FontWeight::BOLD;
    let (size, weight, line_height) = match platform {
        Platform::Ios => match role {
            Display => (34.0, b, 41.0),
            Title => (22.0, b, 28.0),
            Headline => (17.0, s, 22.0),
            Body => (17.0, n, 22.0),
            Callout => (16.0, n, 21.0),
            Subhead => (15.0, n, 20.0),
            Footnote => (13.0, n, 18.0),
            Caption => (12.0, n, 16.0),
            ListPreview => (15.0, n, 20.0),
            ListTime => (15.0, n, 20.0),
        },
        Platform::MacOs => match role {
            Display => (26.0, b, 32.0),
            Title => (17.0, b, 22.0),
            Headline => (13.0, b, 16.0),
            Body => (13.0, n, 16.0),
            Callout => (12.0, n, 15.0),
            Subhead => (11.0, n, 14.0),
            Footnote => (10.0, n, 13.0),
            Caption => (10.0, n, 13.0),
            ListPreview => (13.0, n, 16.0),
            ListTime => (12.0, n, 15.0),
        },
        Platform::Android => match role {
            Display => (32.0, n, 40.0),
            Title => (22.0, n, 28.0),
            Headline => (16.0, m, 24.0),
            Body => (16.0, n, 24.0),
            Callout => (14.0, n, 20.0),
            Subhead => (14.0, m, 20.0),
            Footnote => (12.0, n, 16.0),
            Caption => (11.0, m, 16.0),
            ListPreview => (14.0, n, 20.0),
            ListTime => (12.0, n, 16.0),
        },
        Platform::Windows => match role {
            Display => (28.0, s, 36.0),
            Title => (20.0, s, 28.0),
            Headline => (14.0, s, 20.0),
            Body => (14.0, n, 20.0),
            Callout => (14.0, n, 20.0),
            Subhead => (12.0, n, 16.0),
            Footnote => (12.0, n, 16.0),
            Caption => (12.0, n, 16.0),
            ListPreview => (12.0, n, 16.0),
            ListTime => (12.0, n, 16.0),
        },
        Platform::Gnome => match role {
            Display => (26.0, FontWeight::EXTRA_BOLD, 32.0),
            Title => (20.0, b, 26.0),
            Headline => (15.0, b, 20.0),
            Body => (15.0, n, 21.0),
            Callout => (15.0, n, 21.0),
            Subhead => (13.0, n, 18.0),
            Footnote => (12.0, n, 16.0),
            Caption => (12.0, n, 16.0),
            ListPreview => (13.0, n, 18.0),
            ListTime => (12.0, n, 16.0),
        },
    };
    TypeSpec { size, weight, line_height }
}

/// Sets an element's text in a role of the current dialect.
pub trait Typeset: Styled + Sized {
    /// Size, line height and weight of `role`.
    fn typeset(self, role: TextRole) -> Self {
        let weight = untracked(|| type_spec(platform(), role).weight);
        self.typeset_weight(role, weight)
    }

    /// Size and line height of `role`, in `weight`.
    fn typeset_weight(self, role: TextRole, weight: FontWeight) -> Self {
        self.text_size(move || -> Length { px(type_spec(platform(), role).size).into() })
            .line_height(move || LineHeight::Points(px(type_spec(platform(), role).line_height)))
            .font_weight(weight)
    }
}

impl<T: Styled + Sized> Typeset for T {}

#[cfg(test)]
mod tests {
    use super::*;

    // Messages, Mail, Google Messages, Outlook and Fractal set their lists' previews and times so.
    #[test]
    fn list_lines_match_each_platforms_own_lists() {
        let sizes = |p| (type_spec(p, TextRole::ListPreview).size, type_spec(p, TextRole::ListTime).size);
        assert_eq!(sizes(Platform::Ios), (15.0, 15.0));
        assert_eq!(sizes(Platform::MacOs), (type_spec(Platform::MacOs, TextRole::Body).size, 12.0));
        assert_eq!(sizes(Platform::MacOs).1, type_spec(Platform::MacOs, TextRole::Callout).size);
        assert_eq!(sizes(Platform::Android), (14.0, 12.0));
        assert_eq!(sizes(Platform::Windows), (12.0, 12.0));
        assert_eq!(sizes(Platform::Gnome), (13.0, 12.0));
        for p in Platform::ALL {
            assert_eq!(type_spec(p, TextRole::ListPreview).weight, FontWeight::NORMAL, "{p:?}");
        }
    }
}
