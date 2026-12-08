//! Xenia's design tokens: one palette, type scale, metric set and motion set per platform dialect
//! (`DESIGN.md`). Raw values live only in `palettes/*.json` and the tables of this module; the `ui`
//! layer reads roles from here and never a color, size or duration of its own.

mod casing;
pub mod dates;
mod metrics;
mod motion;
mod typography;

pub use casing::{Casing, cased, cased_for, cased_with};
pub use dates::DateStyle;
pub use metrics::{Metrics, for_platform as metrics_for, metrics};
pub use motion::{Ease, MotionDuration, MotionTokens, Moves, enter_motion, motion_tokens, transition_ms};
pub use typography::{TextRole, TypeSpec, Typeset, type_spec};

use nsh_base::{Theme, theme, theme_overrides};
use nsh_core::platform::Os;
use nsh_core::prelude::*;

/// A platform's design language. Chosen from [`os`] at start; the gallery can preview another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform {
    /// iOS and iPadOS 27, Liquid Glass.
    Ios,
    /// macOS 27.
    MacOs,
    /// Android, Material 3 Expressive.
    Android,
    /// Windows 11, Fluent 2.
    Windows,
    /// GNOME, libadwaita. Also other Linux desktops and the web.
    Gnome,
}

impl Platform {
    /// Every dialect, in the gallery's order.
    pub const ALL: [Platform; 5] =
        [Platform::Ios, Platform::MacOs, Platform::Android, Platform::Windows, Platform::Gnome];

    /// The dialect of the platform the app runs on.
    pub fn native() -> Platform {
        match os() {
            Os::Ios => Platform::Ios,
            Os::MacOs => Platform::MacOs,
            Os::Android => Platform::Android,
            Os::Windows => Platform::Windows,
            _ => Platform::Gnome,
        }
    }

    /// Its name as people know it.
    pub fn name(self) -> &'static str {
        match self {
            Platform::Ios => "iOS",
            Platform::MacOs => "macOS",
            Platform::Android => "Android",
            Platform::Windows => "Windows",
            Platform::Gnome => "GNOME",
        }
    }

    /// Apple's two dialects share shapes, glass and springs.
    pub fn is_apple(self) -> bool {
        matches!(self, Platform::Ios | Platform::MacOs)
    }

    /// Mobile dialects: touch targets, sheets, swipe actions, haptics.
    pub fn is_mobile(self) -> bool {
        matches!(self, Platform::Ios | Platform::Android)
    }

    fn palette(self) -> (&'static str, &'static str) {
        match self {
            Platform::Ios => (include_str!("palettes/ios.json"), include_str!("palettes/ios-contrast.json")),
            Platform::MacOs => (include_str!("palettes/macos.json"), include_str!("palettes/macos-contrast.json")),
            Platform::Android => {
                (include_str!("palettes/android.json"), include_str!("palettes/android-contrast.json"))
            }
            Platform::Windows => {
                (include_str!("palettes/windows.json"), include_str!("palettes/windows-contrast.json"))
            }
            Platform::Gnome => (include_str!("palettes/gnome.json"), include_str!("palettes/gnome-contrast.json")),
        }
    }
}

/// The look the app is drawn with: the dialect (`None`: the native one) and Increase Contrast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Look {
    platform: Option<Platform>,
    contrast: bool,
}

/// The dialect drawn now (reading it subscribes).
pub fn platform() -> Platform {
    global::<Look>().get().platform.unwrap_or_else(Platform::native)
}

/// Whether the Increase Contrast overlay is on (reading it subscribes).
pub fn contrast() -> bool {
    global::<Look>().get().contrast
}

/// Draws the app with its native dialect's tokens. Call once from the root component.
pub fn install() {
    #[cfg(debug_assertions)]
    if let Some(forced) = forced_platform() {
        global::<Look>().update(|l| l.platform = l.platform.or(Some(forced)));
    }
    apply(global::<Look>().get_untracked());
}

/// Debug builds only: `XENIA_PLATFORM` (`ios`, `macos`, `android`, `windows`, `gnome`) draws
/// another platform's dialect, for screenshots (`scripts/demo.sh --platform`).
#[cfg(debug_assertions)]
fn forced_platform() -> Option<Platform> {
    let name = std::env::var("XENIA_PLATFORM").ok()?;
    Platform::ALL.into_iter().find(|p| p.name().eq_ignore_ascii_case(&name))
}

/// Turns the Increase Contrast overlay on or off. NSH 0.8 reports no system contrast setting,
/// so this follows the app's own Accessibility setting.
pub fn set_contrast(on: bool) {
    let look = global::<Look>();
    look.update(|l| l.contrast = on);
    apply(look.get_untracked());
}

/// Draws the app in `platform`'s dialect (`None`: the native one). For previews and tests.
pub fn set_platform(platform: Option<Platform>) {
    let look = global::<Look>();
    look.update(|l| l.platform = platform);
    apply(look.get_untracked());
}

fn apply(look: Look) {
    let platform = look.platform.unwrap_or_else(Platform::native);
    match tokens_for(platform, look.contrast) {
        Ok(tokens) => set_tokens(tokens),
        Err(e) => log::error!("theme {}: {e}", platform.name()),
    }
}

/// The tokens of `platform`'s palette, with its contrast overlay when `contrast` is on.
pub fn tokens_for(platform: Platform, contrast: bool) -> Result<Tokens, nsh_base::ThemeError> {
    let (base, overlay) = platform.palette();
    let tokens: Tokens = Theme::from_json(base)?.into();
    if !contrast {
        return Ok(tokens);
    }
    Ok(theme_overrides(overlay)?.over(&tokens))
}

/// A color role. shadcn's roles are [`Theme`]'s fields; these are Xenia's own, from the palettes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Background,
    Foreground,
    GroupedBackground,
    Layer,
    Card,
    CardForeground,
    Popover,
    PopoverForeground,
    Primary,
    PrimaryForeground,
    Secondary,
    SecondaryForeground,
    Muted,
    MutedForeground,
    Accent,
    AccentForeground,
    Destructive,
    DestructiveForeground,
    Border,
    Separator,
    Input,
    Ring,
    FocusOuter,
    FocusInner,
    Hover,
    Pressed,
    Selection,
    SelectionForeground,
    BubbleIn,
    BubbleInForeground,
    BubbleOut,
    Link,
    /// Text in the accent color: its readable tone on the background (libadwaita's
    /// `accent_color`, Fluent's `AccentTextFillColorPrimary`).
    AccentText,
    Success,
    Warning,
    Unread,
    GlassTint,
    Scrim,
    Skeleton,
    MonogramTop,
    MonogramBottom,
    Sidebar,
    SidebarForeground,
}

impl Role {
    /// The token's name in the palettes.
    pub fn token(self) -> &'static str {
        match self {
            Role::Background => "background",
            Role::Foreground => "foreground",
            Role::GroupedBackground => "grouped-background",
            Role::Layer => "layer",
            Role::Card => "card",
            Role::CardForeground => "card-foreground",
            Role::Popover => "popover",
            Role::PopoverForeground => "popover-foreground",
            Role::Primary => "primary",
            Role::PrimaryForeground => "primary-foreground",
            Role::Secondary => "secondary",
            Role::SecondaryForeground => "secondary-foreground",
            Role::Muted => "muted",
            Role::MutedForeground => "muted-foreground",
            Role::Accent => "accent",
            Role::AccentForeground => "accent-foreground",
            Role::Destructive => "destructive",
            Role::DestructiveForeground => "destructive-foreground",
            Role::Border => "border",
            Role::Separator => "separator",
            Role::Input => "input",
            Role::Ring => "ring",
            Role::FocusOuter => "focus-outer",
            Role::FocusInner => "focus-inner",
            Role::Hover => "hover",
            Role::Pressed => "pressed",
            Role::Selection => "selection",
            Role::SelectionForeground => "selection-foreground",
            Role::BubbleIn => "bubble-in",
            Role::BubbleInForeground => "bubble-in-foreground",
            Role::BubbleOut => "bubble-out",
            Role::Link => "link",
            Role::AccentText => "accent-text",
            Role::Success => "success",
            Role::Warning => "warning",
            Role::Unread => "unread",
            Role::GlassTint => "glass-tint",
            Role::Scrim => "scrim",
            Role::Skeleton => "skeleton",
            Role::MonogramTop => "monogram-top",
            Role::MonogramBottom => "monogram-bottom",
            Role::Sidebar => "sidebar",
            Role::SidebarForeground => "sidebar-foreground",
        }
    }
}

/// The color of `role` (reading it subscribes to the theme). A role a palette lacks draws in
/// `foreground`, which stands out in review.
pub fn color(role: Role) -> AdaptiveColor {
    let theme = theme();
    theme.color(role.token()).unwrap_or(theme.foreground)
}

/// A binding of `role`'s color, for any color setter: `.bg(tone(Role::Card))`.
pub fn tone(role: Role) -> impl Fn() -> AdaptiveColor + Clone + 'static {
    move || color(role)
}

/// The nine person and account colors, in the core's order: red, orange, green, teal, blue, indigo,
/// purple, pink, brown.
pub const PERSON_COLORS: usize = 9;

/// Person or account color `index` (wrapping).
pub fn person_color(index: usize) -> AdaptiveColor {
    const NAMES: [&str; PERSON_COLORS] =
        ["person-0", "person-1", "person-2", "person-3", "person-4", "person-5", "person-6", "person-7", "person-8"];
    let theme = theme();
    theme.color(NAMES[index % PERSON_COLORS]).unwrap_or(theme.primary)
}

/// The person color every dialect's accent is: blue. People never wear it, so a face never
/// reads as a control or as my own messages.
pub const ACCENT_PERSON_COLOR: usize = 4;

/// A stable color index for a person's or room's id, so they keep one color everywhere. Seeded
/// as the core's `avatar_color_index` (Java's string hash, stable across runs and platforms) and
/// spread over every person color but the accent's.
pub fn person_index(key: &str) -> usize {
    let mut hash: i32 = 0;
    for unit in key.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    // Ids differ mostly in a few middle characters; mixing spreads them over the palette.
    let mut mixed = hash.unsigned_abs();
    mixed ^= mixed >> 16;
    mixed = mixed.wrapping_mul(0x85eb_ca6b);
    mixed ^= mixed >> 13;
    mixed = mixed.wrapping_mul(0xc2b2_ae35);
    mixed ^= mixed >> 16;
    let index = mixed as usize % (PERSON_COLORS - 1);
    if index >= ACCENT_PERSON_COLOR { index + 1 } else { index }
}

/// Radius token `name` in points (`radius-control`, `radius-card`, ...).
pub fn radius(name: RadiusRole) -> Length {
    let points = theme().number(name.token()).unwrap_or(8.0);
    px(points).into()
}

/// A radius role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RadiusRole {
    Control,
    Field,
    Card,
    Popup,
    Sheet,
    Row,
    Bubble,
    BubbleJoined,
}

impl RadiusRole {
    fn token(self) -> &'static str {
        match self {
            RadiusRole::Control => "radius-control",
            RadiusRole::Field => "radius-field",
            RadiusRole::Card => "radius-card",
            RadiusRole::Popup => "radius-popup",
            RadiusRole::Sheet => "radius-sheet",
            RadiusRole::Row => "radius-row",
            RadiusRole::Bubble => "radius-bubble",
            RadiusRole::BubbleJoined => "radius-bubble-joined",
        }
    }
}

/// A binding of a radius role, for `.rounded(..)`.
pub fn corner(role: RadiusRole) -> impl Fn() -> Length + Clone + 'static {
    move || radius(role)
}

/// The text on a [`readable_fill`]: white, in both appearances.
pub fn readable_ink() -> AdaptiveColor {
    AdaptiveColor { light: Hsla::white(), dark: Hsla::white() }
}

/// The color white text needs on `fill` to reach `target` contrast: `fill` darkened in steps until
/// it does. My bubbles in a light account color stay readable this way.
pub fn readable_fill(fill: Hsla, target: f32) -> Hsla {
    let white = Hsla::white();
    let mut out = fill;
    for _ in 0..20 {
        if out.contrast_ratio(white) >= target {
            break;
        }
        out.l = (out.l - 0.03).max(0.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_palette_parses_with_and_without_contrast() {
        for platform in Platform::ALL {
            for contrast in [false, true] {
                let tokens = tokens_for(platform, contrast);
                assert!(tokens.is_ok(), "{platform:?} {contrast}");
            }
        }
    }

    #[test]
    fn every_palette_has_every_role_and_radius() {
        for platform in Platform::ALL {
            let Ok(tokens) = tokens_for(platform, false) else {
                panic!("{platform:?} parses");
            };
            for role in ALL_ROLES {
                assert!(tokens.color(role.token()).is_some(), "{platform:?} {role:?}");
            }
            for i in 0..PERSON_COLORS {
                assert!(tokens.color(&format!("person-{i}")).is_some());
            }
            for r in [
                RadiusRole::Control,
                RadiusRole::Field,
                RadiusRole::Card,
                RadiusRole::Popup,
                RadiusRole::Sheet,
                RadiusRole::Row,
                RadiusRole::Bubble,
                RadiusRole::BubbleJoined,
            ] {
                assert!(tokens.number(r.token()).is_some(), "{platform:?} {r:?}");
            }
        }
    }

    #[test]
    fn contrast_overlay_changes_secondary_text() {
        for platform in Platform::ALL {
            let (Ok(base), Ok(high)) = (tokens_for(platform, false), tokens_for(platform, true)) else {
                panic!("{platform:?} parses");
            };
            assert_ne!(base.color("muted-foreground"), high.color("muted-foreground"), "{platform:?}");
        }
    }

    // An overlay key set for one appearance replaces both, so each must name both.
    #[test]
    fn contrast_overlays_set_both_appearances() {
        for platform in Platform::ALL {
            let (_, overlay) = platform.palette();
            let Ok(json) = serde_json::from_str::<serde_json::Value>(overlay) else {
                panic!("{platform:?} overlay parses");
            };
            let keys = |mode: &str| -> Vec<String> {
                let mut keys: Vec<String> =
                    json["cssVars"][mode].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
                keys.sort();
                keys
            };
            assert_eq!(keys("light"), keys("dark"), "{platform:?}");
        }
    }

    #[test]
    fn text_on_primary_reads() {
        for (platform, contrast) in Platform::ALL.into_iter().flat_map(|p| [(p, false), (p, true)]) {
            let Ok(tokens) = tokens_for(platform, contrast) else {
                panic!("{platform:?} parses");
            };
            for (bg, fg) in [
                ("primary", "primary-foreground"),
                ("destructive", "destructive-foreground"),
                ("background", "foreground"),
                ("bubble-in", "bubble-in-foreground"),
            ] {
                let filled = bg;
                let (Some(bg), Some(fg)) = (tokens.color(bg), tokens.color(fg)) else {
                    panic!("{platform:?} {bg}");
                };
                // iOS fills with systemBlue itself, as Apple does: white on it is 4.0:1 (3.7:1 in
                // dark), under labels of 17 points semibold. Increase Contrast darkens it.
                let floor = if platform == Platform::Ios && !contrast && filled == "primary" { 3.5 } else { 4.5 };
                for (b, f) in [(bg.light, fg.light), (bg.dark, fg.dark)] {
                    let ratio = b.contrast_ratio(b.blend(f));
                    assert!(ratio >= floor, "{platform:?} contrast {contrast} {bg:?}: {ratio}");
                }
            }
        }
    }

    /// Text roles set small (footnotes, times, status words), and what they sit on.
    const SMALL_TEXT: [&str; 6] = ["muted-foreground", "accent-text", "link", "destructive", "success", "warning"];
    const SURFACES: [&str; 6] = ["background", "grouped-background", "card", "layer", "sidebar", "popover"];

    /// The lowest contrast of `fg` over each surface, in light and dark.
    fn lowest(tokens: &Tokens, fg: &str) -> f32 {
        lowest_on(tokens, fg, &SURFACES)
    }

    fn lowest_on(tokens: &Tokens, fg: &str, surfaces: &[&str]) -> f32 {
        let (Some(base), Some(ink)) = (tokens.color("background"), tokens.color(fg)) else {
            panic!("{fg}");
        };
        let mut low = f32::MAX;
        for surface in surfaces {
            let Some(s) = tokens.color(surface) else { continue };
            for (b, s, f) in [(base.light, s.light, ink.light), (base.dark, s.dark, ink.dark)] {
                let under = b.blend(s);
                low = low.min(under.contrast_ratio(under.blend(f)));
            }
        }
        low
    }

    #[test]
    fn small_text_reads_with_increase_contrast() {
        for platform in Platform::ALL {
            let Ok(tokens) = tokens_for(platform, true) else { panic!("{platform:?} parses") };
            for fg in SMALL_TEXT {
                let ratio = lowest(&tokens, fg);
                assert!(ratio >= 4.5, "{platform:?} {fg}: {ratio}");
            }
        }
    }

    // Apple's secondary label and systemBlue sit under 4.5:1 on white by design; elsewhere the
    // native values reach it on the content surfaces (libadwaita's accent text is 4.0:1 on its
    // sidebar).
    #[test]
    fn secondary_and_accent_text_read_where_native_values_allow() {
        for platform in [Platform::Android, Platform::Windows, Platform::Gnome] {
            let Ok(tokens) = tokens_for(platform, false) else { panic!("{platform:?} parses") };
            for fg in ["muted-foreground", "accent-text"] {
                let ratio = lowest_on(&tokens, fg, &["background", "grouped-background", "card", "popover"]);
                assert!(ratio >= 4.5, "{platform:?} {fg}: {ratio}");
            }
        }
    }

    #[test]
    fn apple_and_gnome_accents_are_their_own() {
        let accent = |p, role: &str| tokens_for(p, false).ok().and_then(|t| t.color(role));
        let hex = |c: Option<AdaptiveColor>| c.map(|c| (c.light.to_hex(), c.dark.to_hex()));
        let blue = Some(("#007AFF".to_owned(), "#0A84FF".to_owned()));
        assert_eq!(hex(accent(Platform::Ios, "primary")), blue);
        assert_eq!(hex(accent(Platform::Ios, "link")), blue);
        assert_eq!(hex(accent(Platform::Ios, "person-4")), blue);
        assert_eq!(hex(accent(Platform::Gnome, "accent-text")).map(|c| c.1), Some("#78AEED".to_owned()));
    }

    #[test]
    fn readable_fill_reaches_its_target() {
        let Ok(tokens) = tokens_for(Platform::Ios, false) else {
            panic!("parses");
        };
        for i in 0..PERSON_COLORS {
            let Some(c) = tokens.color(&format!("person-{i}")) else {
                panic!("person-{i}");
            };
            let fill = readable_fill(c.light, 4.5);
            assert!(fill.contrast_ratio(Hsla::white()) >= 4.5, "person-{i}");
        }
    }

    #[test]
    fn person_index_is_stable() {
        assert_eq!(person_index("@alice:example.org"), person_index("@alice:example.org"));
        assert!(person_index("x") < PERSON_COLORS);
    }

    #[test]
    fn people_spread_over_the_colors_but_the_accent() {
        let ids: Vec<String> = ["mom", "dad", "theo", "nina", "luke", "maya", "sam", "priya", "alex", "zoe"]
            .iter()
            .flat_map(|n| [format!("@{n}:localhost"), format!("{n}@localhost"), format!("!{n}room:localhost")])
            .collect();
        let mut used = [0_usize; PERSON_COLORS];
        for id in &ids {
            used[person_index(id)] += 1;
        }
        assert_eq!(used[ACCENT_PERSON_COLOR], 0, "{used:?}");
        let colors = used.iter().filter(|n| **n > 0).count();
        assert_eq!(colors, PERSON_COLORS - 1, "{used:?}");
        assert!(used.iter().all(|n| *n <= ids.len() / 4), "{used:?}");
        let family = ["@mom:localhost", "@theo:localhost", "!family:localhost"].map(person_index);
        assert!(family[0] != family[1] || family[1] != family[2], "{family:?}");
    }

    const ALL_ROLES: [Role; 43] = [
        Role::Background,
        Role::Foreground,
        Role::GroupedBackground,
        Role::Layer,
        Role::Card,
        Role::CardForeground,
        Role::Popover,
        Role::PopoverForeground,
        Role::Primary,
        Role::PrimaryForeground,
        Role::Secondary,
        Role::SecondaryForeground,
        Role::Muted,
        Role::MutedForeground,
        Role::Accent,
        Role::AccentForeground,
        Role::Destructive,
        Role::DestructiveForeground,
        Role::Border,
        Role::Separator,
        Role::Input,
        Role::Ring,
        Role::FocusOuter,
        Role::FocusInner,
        Role::Hover,
        Role::Pressed,
        Role::Selection,
        Role::SelectionForeground,
        Role::BubbleIn,
        Role::BubbleInForeground,
        Role::BubbleOut,
        Role::Link,
        Role::AccentText,
        Role::Success,
        Role::Warning,
        Role::Unread,
        Role::GlassTint,
        Role::Scrim,
        Role::Skeleton,
        Role::MonogramTop,
        Role::MonogramBottom,
        Role::Sidebar,
        Role::SidebarForeground,
    ];
}
