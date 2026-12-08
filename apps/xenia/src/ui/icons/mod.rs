//! The app's one icon family, Phosphor (MIT, `PHOSPHOR-LICENSE`), as inline SVG colored by
//! `currentColor`: the element's text color, so icons follow the theme like text does.

mod glyphs;

use std::cell::RefCell;
use std::collections::HashMap;

use nsh_core::element::{ImageSrc, layout_rtl};
use nsh_core::prelude::*;

pub use glyphs::Icon;

use crate::theme::metrics;

/// An icon's size class (`DESIGN.md`, "Icons"); the points follow the dialect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum IconSize {
    /// Inline with text and in rows.
    #[default]
    Inline,
    /// Toolbars, app bars, tab bars.
    Bar,
    /// Empty states.
    Hero,
}

impl IconSize {
    /// The size in points for the dialect drawn now (reading it subscribes).
    pub fn points(self) -> f32 {
        let m = metrics();
        match self {
            IconSize::Inline => m.icon[0],
            IconSize::Bar => m.icon[1],
            IconSize::Hero => m.icon[2],
        }
    }
}

thread_local! {
    /// Each icon's source, made once: `svg_markup` encodes the whole document on every call.
    static SOURCES: RefCell<HashMap<(Icon, bool), ImageSrc>> = RefCell::new(HashMap::new());
}

fn source(icon: Icon, filled: bool) -> ImageSrc {
    SOURCES.with_borrow_mut(|sources| {
        sources
            .entry((icon, filled))
            .or_insert_with(|| ImageSrc::svg_markup(if filled { glyphs::filled(icon) } else { glyphs::regular(icon) }))
            .clone()
    })
}

/// `icon` in the regular weight at `size`, in the text color around it. Decorative: the control
/// that holds it carries the name screen readers say.
pub fn icon(icon: Icon, size: IconSize) -> Svg {
    sized(svg(source(icon, false)), size)
}

/// `icon` in the fill weight: selected tabs, status.
pub fn icon_filled(icon: Icon, size: IconSize) -> Svg {
    sized(svg(source(icon, true)), size)
}

/// `icon` in the fill weight while `filled` holds, else regular: a tab that fills when selected.
pub fn icon_when(icon: Icon, size: IconSize, filled: impl Fn() -> bool + 'static) -> Svg {
    sized(svg(move || source(icon, filled())), size)
}

/// `icon` at an exact size in points (avatars' badges, which scale with the avatar).
pub fn icon_points(icon: Icon, points: f32, filled: bool) -> Svg {
    svg(source(icon, filled)).size(px(points)).flex_shrink_0().accessibility_elements_hidden(true)
}

fn sized(el: Svg, size: IconSize) -> Svg {
    el.size(move || -> Length { px(size.points()).into() }).flex_shrink_0().accessibility_elements_hidden(true)
}

impl Icon {
    /// The icon for an SF Symbol name stored in account settings (Apple builds of Xenia store
    /// symbols by name). Unknown names draw a chat bubble.
    pub fn from_symbol(name: &str) -> Icon {
        match name {
            "bubble.left.and.bubble.right.fill" | "bubble.left.and.bubble.right" => Icon::Chats,
            "bubble.left.fill" | "bubble.left" => Icon::Chat,
            "briefcase.fill" | "briefcase" => Icon::Briefcase,
            "house.fill" | "house" => Icon::House,
            "person.2.fill" | "person.2" => Icon::People,
            "heart.fill" | "heart" => Icon::Heart,
            "star.fill" | "star" => Icon::Star,
            "building.2.fill" | "building.2" => Icon::Building,
            "graduationcap.fill" | "graduationcap" => Icon::GraduationCap,
            "gamecontroller.fill" | "gamecontroller" => Icon::GameController,
            "globe" => Icon::Globe,
            "leaf.fill" | "leaf" => Icon::Leaf,
            "book.fill" | "book" => Icon::Book,
            "hammer.fill" | "hammer" => Icon::Hammer,
            "music.note" => Icon::MusicNote,
            "airplane" => Icon::Airplane,
            "square.grid.2x2.fill" | "square.grid.2x2" => Icon::Grid,
            "number" => Icon::Hash,
            _ => Icon::Chat,
        }
    }
}

/// The chevron for "goes deeper", mirrored in right-to-left layouts.
pub fn disclosure() -> Icon {
    if layout_rtl() { Icon::ChevronLeft } else { Icon::ChevronRight }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_has_both_weights() {
        for &icon in Icon::ALL {
            for markup in [glyphs::regular(icon), glyphs::filled(icon)] {
                assert!(markup.starts_with("<svg"), "{icon:?}");
                assert!(markup.contains("currentColor"), "{icon:?}");
                assert!(markup.contains("<path"), "{icon:?}");
            }
        }
    }

    #[test]
    fn account_symbols_map_to_icons() {
        for name in [
            "bubble.left.and.bubble.right.fill",
            "bubble.left.fill",
            "briefcase.fill",
            "house.fill",
            "person.2.fill",
            "heart.fill",
            "star.fill",
            "building.2.fill",
            "graduationcap.fill",
            "gamecontroller.fill",
            "globe",
            "leaf.fill",
            "book.fill",
            "hammer.fill",
            "music.note",
            "airplane",
            "square.grid.2x2.fill",
        ] {
            assert!(name.starts_with("bubble.left.fill") || Icon::from_symbol(name) != Icon::Chat, "{name}");
        }
    }
}
