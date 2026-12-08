//! How the lists are organized: all accounts in one list (Together) or a page per account (By
//! Account), and the categories the person sorts accounts into (Work, Personal, their own).
//!
//! Kept in the data folder as `organize.json`, written whole or not at all. Which category an
//! account is in is the account's (`AccountInfo::category_id`); a category that goes takes its
//! accounts out with it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::warn;

/// How the conversation list is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum OrganizeMode {
    /// One list across every account; with categories, buttons at the top filter it to one.
    #[default]
    Together,
    /// A page per account, side by side.
    ByAccount,
}

/// A group of accounts, like Work or Personal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct Category {
    /// Made by the core when the category is added; never shown.
    pub id: String,
    pub name: String,
    /// Into the app's palette of `AVATAR_COLOR_COUNT` colors.
    pub color: u32,
    /// The app's own symbol name; empty means the app's default.
    pub symbol: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, uniffi::Record)]
pub struct OrganizeSettings {
    pub mode: OrganizeMode,
    /// In the order the buttons show them. None until the person makes one.
    pub categories: Vec<Category>,
}

/// A category to offer when the person makes their first: the app words it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CategorySuggestion {
    Work,
    Personal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct SuggestedCategory {
    pub kind: CategorySuggestion,
    pub color: u32,
}

/// The most categories a person can have; more wouldn't fit as buttons above the list.
pub(crate) const MAX_CATEGORIES: usize = 12;
/// The longest category name kept, in characters.
const MAX_NAME: usize = 40;
const FILE: &str = "organize.json";
const VERSION: u32 = 1;

/// Work and Personal, offered until the person has a category of their own.
pub(crate) fn suggestions(settings: &OrganizeSettings) -> Vec<SuggestedCategory> {
    if !settings.categories.is_empty() {
        return Vec::new();
    }
    // Blue and green: apart from each other, and from red, which reads as an alert.
    vec![
        SuggestedCategory { kind: CategorySuggestion::Work, color: 4 },
        SuggestedCategory { kind: CategorySuggestion::Personal, color: 2 },
    ]
}

impl OrganizeSettings {
    /// The settings as the core keeps them: names trimmed and shortened, empty names and repeated
    /// IDs dropped, colors in the palette, at most `MAX_CATEGORIES`.
    pub(crate) fn normalized(mut self) -> Self {
        let mut seen = std::collections::HashSet::new();
        self.categories.retain_mut(|category| {
            category.name = category.name.trim().chars().take(MAX_NAME).collect::<String>().trim_end().to_owned();
            category.id = category.id.trim().to_owned();
            category.color %= crate::text::AVATAR_COLOR_COUNT;
            !category.name.is_empty() && !category.id.is_empty() && seen.insert(category.id.clone())
        });
        self.categories.truncate(MAX_CATEGORIES);
        self
    }

    pub(crate) fn has_category(&self, id: &str) -> bool {
        self.categories.iter().any(|c| c.id == id)
    }

    /// A category to add, with a new ID.
    pub(crate) fn new_category(name: &str, color: u32, symbol: &str) -> Category {
        Category { id: uuid::Uuid::new_v4().to_string(), name: name.to_owned(), color, symbol: symbol.to_owned() }
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    #[serde(flatten)]
    settings: OrganizeSettings,
}

fn path(data_dir: &str) -> PathBuf {
    Path::new(data_dir).join(FILE)
}

/// The saved settings, or the defaults when there are none or they can't be read. Blocking.
pub(crate) fn load(data_dir: &str) -> OrganizeSettings {
    let Some(bytes) = crate::files::read(&path(data_dir)) else { return OrganizeSettings::default() };
    match serde_json::from_slice::<Stored>(&bytes) {
        Ok(stored) if stored.version == VERSION => stored.settings.normalized(),
        Ok(_) => OrganizeSettings::default(),
        Err(error) => {
            warn!("The organize settings couldn't be read: {error}");
            OrganizeSettings::default()
        }
    }
}

/// Saves the settings whole or not at all. Blocking.
pub(crate) fn save(data_dir: &str, settings: &OrganizeSettings) -> std::io::Result<()> {
    let bytes =
        serde_json::to_vec(&Stored { version: VERSION, settings: settings.clone() }).map_err(std::io::Error::other)?;
    crate::files::write_atomic(&path(data_dir), &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn category(id: &str, name: &str) -> Category {
        Category { id: id.into(), name: name.into(), color: 1, symbol: String::new() }
    }

    #[test]
    fn starts_together_with_no_categories() {
        let dir = tempfile::tempdir().unwrap();
        let settings = load(&dir.path().to_string_lossy());
        assert_eq!(settings, OrganizeSettings { mode: OrganizeMode::Together, categories: vec![] });
    }

    #[test]
    fn suggests_work_and_personal_only_before_the_first_category() {
        let kinds: Vec<_> = suggestions(&OrganizeSettings::default()).iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [CategorySuggestion::Work, CategorySuggestion::Personal]);
        let settings = OrganizeSettings { categories: vec![category("a", "Family")], ..Default::default() };
        assert!(suggestions(&settings).is_empty());
    }

    #[test]
    fn round_trips_through_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_string_lossy().into_owned();
        let settings = OrganizeSettings {
            mode: OrganizeMode::ByAccount,
            categories: vec![category("w", "Work"), category("p", "Personal")],
        };
        save(&data, &settings).unwrap();
        assert_eq!(load(&data), settings);
    }

    #[test]
    fn a_damaged_or_newer_file_reads_as_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_string_lossy().into_owned();
        std::fs::write(path(&data), b"{nope").unwrap();
        assert_eq!(load(&data), OrganizeSettings::default());
        std::fs::write(path(&data), br#"{"version":2,"mode":"by_account","categories":[]}"#).unwrap();
        assert_eq!(load(&data), OrganizeSettings::default());
    }

    #[test]
    fn normalizing_cleans_names_and_drops_what_cant_be_shown() {
        let long = "x".repeat(100);
        let mut wide = category("c", &long);
        wide.color = 40;
        let settings = OrganizeSettings {
            mode: OrganizeMode::Together,
            categories: vec![
                category("a", "  Work  "),
                category("a", "Again"),
                category("b", "   "),
                category(" ", "No ID"),
                wide,
            ],
        }
        .normalized();
        let names: Vec<_> = settings.categories.iter().map(|c| c.name.chars().count()).collect();
        assert_eq!(settings.categories[0].name, "Work");
        assert_eq!(names, [4, MAX_NAME]);
        assert!(settings.categories[1].color < crate::text::AVATAR_COLOR_COUNT);

        let many = OrganizeSettings {
            mode: OrganizeMode::Together,
            categories: (0..20).map(|i| category(&i.to_string(), "C")).collect(),
        };
        assert_eq!(many.normalized().categories.len(), MAX_CATEGORIES);
    }
}
