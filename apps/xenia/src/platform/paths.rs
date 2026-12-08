//! Where Xenia keeps its files on each platform.
//!
//! The data folder holds the accounts' stores (sessions, encryption keys, the search index) and
//! lives in NSH's data directory for the app, the platform's place for an app's own data:
//! `$XDG_DATA_HOME/<id>` on Linux, `Application Support/<id>` on Apple platforms,
//! `%LOCALAPPDATA%\<id>` on Windows (never the roaming profile: stores and keys stay on this
//! computer), `filesDir/nsh/<id>` on Android. The cache folder holds what the
//! system may clear (media) and follows each platform's cache convention.

use std::path::{Path, PathBuf};

/// The app's id, as in `nsh.json`.
pub const APP_ID: &str = "dev.xenia.app";

/// The folders the core is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoragePaths {
    pub data: PathBuf,
    pub cache: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathsError {
    #[error("this platform keeps no files for the app")]
    NoDataDirectory,
    #[error("the app's folders can't be made")]
    Unwritable,
}

impl StoragePaths {
    /// The folders under NSH's data directory for the app (`nsh_core::data_dir()`, read on the
    /// engine thread) and the platform's cache directory.
    pub fn for_app(nsh_data_dir: Option<PathBuf>) -> Result<Self, PathsError> {
        // NSH's directory on Windows is the roaming profile, copied to other computers on a
        // domain: the stores (and their keys) stay in the local one instead.
        #[cfg(target_os = "windows")]
        let nsh_data_dir = local_data_dir(nsh_data_dir);
        let root = nsh_data_dir.or_else(fallback_data_dir).ok_or(PathsError::NoDataDirectory)?;
        let cache = cache_dir(&root).unwrap_or_else(|| root.join("cache"));
        Ok(Self { data: root.join("stores"), cache })
    }

    /// Makes both folders, readable only by this user where the platform has permissions.
    pub fn create(&self) -> Result<(), PathsError> {
        for dir in [&self.data, &self.cache] {
            create_private_dir(dir).map_err(|_| PathsError::Unwritable)?;
        }
        Ok(())
    }
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

/// `%LOCALAPPDATA%\<id>`, with stores an earlier build left in the roaming folder moved over;
/// the roaming folder still, if they can't move.
#[cfg(target_os = "windows")]
fn local_data_dir(roaming: Option<PathBuf>) -> Option<PathBuf> {
    let local = directories::BaseDirs::new()?.data_local_dir().join(APP_ID);
    if let Some(roaming) = roaming
        && roaming.join("stores").is_dir()
        && !local.join("stores").exists()
        && (std::fs::create_dir_all(&local).is_err()
            || std::fs::rename(roaming.join("stores"), local.join("stores")).is_err())
    {
        log::warn!("the stores couldn't move out of the roaming profile");
        return Some(roaming);
    }
    Some(local)
}

/// The same place NSH would use, for code running before an engine (or without one).
fn fallback_data_dir() -> Option<PathBuf> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        directories::BaseDirs::new().map(|dirs| dirs.data_local_dir().join(APP_ID))
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// The platform's cache folder for the app.
fn cache_dir(data_root: &Path) -> Option<PathBuf> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        let _ = data_root;
        directories::BaseDirs::new().map(|dirs| dirs.cache_dir().join(APP_ID))
    }
    #[cfg(target_os = "ios")]
    {
        // `<container>/Library/Application Support/<id>` → `<container>/Library/Caches/<id>`.
        let library = data_root.parent()?.parent()?;
        Some(library.join("Caches").join(APP_ID))
    }
    #[cfg(target_os = "android")]
    {
        android_cache_dir(data_root)
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "windows",
        target_os = "ios",
        target_os = "android"
    )))]
    {
        let _ = data_root;
        None
    }
}

/// `<app>/files/nsh/<id>` → `<app>/cache/nsh/<id>`, the folder Android clears under storage
/// pressure.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn android_cache_dir(data_root: &Path) -> Option<PathBuf> {
    let id = data_root.file_name()?;
    let nsh = data_root.parent()?;
    let files = nsh.parent()?;
    if nsh.file_name()? != "nsh" || files.file_name()? != "files" {
        return None;
    }
    Some(files.parent()?.join("cache").join("nsh").join(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_live_under_the_apps_data_directory() {
        let paths = StoragePaths::for_app(Some("/home/a/.local/share/dev.xenia.app".into())).expect("paths");
        assert_eq!(paths.data, PathBuf::from("/home/a/.local/share/dev.xenia.app/stores"));
        assert!(paths.cache.ends_with(APP_ID) || paths.cache.ends_with("cache"));
    }

    #[test]
    fn android_cache_sits_beside_files() {
        let data = Path::new("/data/user/0/dev.xenia.app/files/nsh/dev.xenia.app");
        assert_eq!(android_cache_dir(data), Some(PathBuf::from("/data/user/0/dev.xenia.app/cache/nsh/dev.xenia.app")));
        assert_eq!(android_cache_dir(Path::new("/elsewhere/dev.xenia.app")), None);
    }

    #[cfg(unix)]
    #[test]
    fn folders_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().expect("temp dir");
        let paths = StoragePaths { data: temp.path().join("d/stores"), cache: temp.path().join("c") };
        paths.create().expect("created");
        let mode = std::fs::metadata(&paths.data).expect("made").permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}
