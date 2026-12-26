//! Folders and browsers on this computer, read where they are instead of copied (see
//! [`crate::config::Link`]):
//!
//! ```text
//! /personal/local/Documents          ~/Documents, as it is right now
//! /personal/chrome/me/history/…      Chrome's history by month, and its bookmarks
//! ```
//!
//! Both are live sources (see [`crate::live`]): the tools read them like any folder, nothing is
//! copied into the drive. Linked folders can keep derived text and metadata in the local
//! [`crate::whole_mac`] index. They need no account, so they work with or without `savant-sync`.

mod browser;
mod folder;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::config::BROWSERS;
use crate::live::{LiveSource, Mount};
use crate::{Config, Drive, Error, Link, LinkKind, Result};

pub use browser::FULL_DISK_ACCESS;
pub(crate) use browser::TempCopy;
pub use folder::MAX_FILE_BYTES;

/// The live sources for the drive's links.
pub fn mounts(drive: &Drive, config: &Config) -> Vec<Mount> {
    let drive_id = FileId::of(drive.root());
    config
        .links
        .iter()
        .filter_map(|link| {
            let at = link.mount_path().ok()?;
            let source: Arc<dyn LiveSource> = match link.kind {
                LinkKind::Folder => {
                    let folder = expand(&link.path);
                    if folder.ancestors().any(|p| fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())) {
                        return None;
                    }
                    let folder = fs::canonicalize(&folder).unwrap_or(folder);
                    // A folder inside the drive (settings edited by hand) would show the drive in
                    // itself, and a Savant folder its settings and sign-ins.
                    if drive_id.as_ref().is_some_and(|d| within(&folder, d)) || in_savant_folder(&folder) {
                        return None;
                    }
                    crate::whole_mac::source(
                        drive,
                        link,
                        config,
                        folder.clone(),
                        Arc::new(folder::FolderSource::new(folder, drive_id.clone())),
                    )
                }
                LinkKind::Browser => {
                    let browser = link.browser.as_deref().filter(|b| BROWSERS.contains(b))?;
                    let profile =
                        if link.path.trim().is_empty() { default_profile(browser)? } else { expand(&link.path) };
                    Arc::new(browser::BrowserSource::new(browser, profile))
                }
            };
            if link.kind == LinkKind::Folder && source.real_names(&[]).is_none() {
                return None;
            }
            Some(Mount { at, source })
        })
        .collect()
}

/// A name for a new link under `/<vault>/<service>/` that nothing there has yet (a link or a
/// copied folder): `wanted`, else "wanted (2)", "wanted (3)"…
pub fn free_name(drive: &Drive, vault: &str, service: &str, wanted: &str) -> String {
    let taken = |name: &str| {
        let Ok(at) = crate::VPath::root().join(vault).and_then(|p| p.join(service)).and_then(|p| p.join(name)) else {
            return true;
        };
        crate::tools::resolve(drive, &at).is_some()
            || drive.config().is_ok_and(|c| {
                c.links.iter().any(|l| {
                    l.mount_path()
                        .is_ok_and(|m| crate::vpath::fold(&m.to_string()) == crate::vpath::fold(&at.to_string()))
                })
            })
    };
    let wanted = crate::naming::sanitize(wanted.trim(), 100);
    (1..1000)
        .map(|n| if n == 1 { wanted.clone() } else { format!("{wanted} ({n})") })
        .find(|name| !taken(name))
        .unwrap_or(wanted)
}

/// The browsers on this computer whose history can be read: (id, name, usual profile folder),
/// e.g. ("chrome", "Chrome", ~/Library/Application Support/Google/Chrome/Default).
pub fn installed_browsers() -> Vec<(String, String, PathBuf)> {
    BROWSERS
        .iter()
        .filter_map(|id| {
            let profile = default_profile(id)?;
            profile.is_dir().then(|| ((*id).to_owned(), browser_name(id).to_owned(), profile))
        })
        .collect()
}

/// A browser's name as people know it: "chrome" → "Chrome".
pub fn browser_name(id: &str) -> &'static str {
    match id {
        "chrome" => "Chrome",
        "arc" => "Arc",
        "brave" => "Brave",
        "edge" => "Edge",
        "safari" => "Safari",
        _ => "Browser",
    }
}

/// Where a browser keeps its usual profile on this computer (whether or not it's there).
pub fn default_profile(id: &str) -> Option<PathBuf> {
    let home = std::env::home_dir()?;
    if cfg!(target_os = "macos") {
        let support = home.join("Library/Application Support");
        return Some(match id {
            "chrome" => support.join("Google/Chrome/Default"),
            "arc" => support.join("Arc/User Data/Default"),
            "brave" => support.join("BraveSoftware/Brave-Browser/Default"),
            "edge" => support.join("Microsoft Edge/Default"),
            "safari" => home.join("Library/Safari"),
            _ => return None,
        });
    }
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
        return match id {
            "chrome" => Some(local.join("Google/Chrome/User Data/Default")),
            "brave" => Some(local.join("BraveSoftware/Brave-Browser/User Data/Default")),
            "edge" => Some(local.join("Microsoft/Edge/User Data/Default")),
            // Arc is a Store app: its folder is named after the package.
            "arc" => fs::read_dir(local.join("Packages"))
                .ok()?
                .flatten()
                .find(|e| e.file_name().to_string_lossy().starts_with("TheBrowserCompany.Arc"))
                .map(|e| e.path().join("LocalCache/Local/Arc/User Data/Default")),
            _ => None,
        };
    }
    let config = home.join(".config");
    match id {
        "chrome" => Some(config.join("google-chrome/Default")),
        "brave" => Some(config.join("BraveSoftware/Brave-Browser/Default")),
        "edge" => Some(config.join("microsoft-edge/Default")),
        _ => None,
    }
}

/// A link made ready to save (see [`Drive::add_link`]): the folder is there and outside the
/// drive (and the drive isn't inside it), or the browser is installed; nothing is linked twice.
pub(crate) fn checked(drive: &Drive, config: &Config, mut link: Link) -> Result<Link> {
    if config.vault(&link.vault).is_none() {
        return Err(Error::UnknownVault(link.vault));
    }
    link.name = link.name.trim().to_owned();
    if link.name.is_empty() {
        return Err(Error::Config("give the link a name".into()));
    }
    match link.kind {
        LinkKind::Folder => {
            link.browser = None;
            let folder = expand(&link.path);
            if link.path.trim().is_empty() || !folder.is_dir() {
                return Err(Error::Config(format!("{} isn't a folder on this computer", folder.display())));
            }
            let folder = fs::canonicalize(&folder)?;
            let drive_root = fs::canonicalize(drive.root())?;
            let (Some(folder_id), Some(drive_id)) = (FileId::of(&folder), FileId::of(&drive_root)) else {
                return Err(Error::Config(format!("{} can't be read", folder.display())));
            };
            // By what each folder is, not how its path is spelled: another spelling (a firmlink,
            // other case) of the drive or a folder around it is still that folder.
            if within(&folder, &drive_id) {
                return Err(Error::Config("that folder is inside your Savant drive".into()));
            }
            if in_savant_folder(&folder) {
                return Err(Error::Config("that's a Savant drive's own folder, with its settings and sign-ins".into()));
            }
            if within(&drive_root, &folder_id) && !config.reading.whole_mac {
                return Err(Error::Config("your Savant drive is inside that folder: link a folder within it".into()));
            }
            // A folder shows up once: in two places (two vaults, or a folder and one inside it),
            // a vault kept apart from the others would show its files in another.
            for other in config.links.iter().filter(|l| l.kind == LinkKind::Folder) {
                let other_folder = expand(&other.path);
                let Some(other_id) = FileId::of(&other_folder) else { continue };
                let at = other.mount_path()?;
                if other_id == folder_id {
                    return Err(Error::Config(format!("that folder is linked already, at {at}")));
                }
                if within(&folder, &other_id) {
                    return Err(Error::Config(format!("that folder is inside one linked already, at {at}")));
                }
                if within(&fs::canonicalize(&other_folder).unwrap_or(other_folder), &folder_id) {
                    return Err(Error::Config(format!("that folder holds one linked already, at {at}")));
                }
            }
            link.path = folder.to_string_lossy().into_owned();
        }
        LinkKind::Browser => {
            let browser = link.browser.as_deref().map(|b| b.trim().to_lowercase()).unwrap_or_default();
            if !BROWSERS.contains(&browser.as_str()) {
                return Err(Error::Config(format!("the browser is one of {}", BROWSERS.join(", "))));
            }
            let profile =
                if link.path.trim().is_empty() { default_profile(&browser) } else { Some(expand(&link.path)) };
            if !profile.as_ref().is_some_and(|p| p.is_dir()) {
                return Err(Error::Config(match link.path.trim() {
                    "" => format!("{} isn't installed on this computer", browser_name(&browser)),
                    path => format!("there's no {} profile at {path}", browser_name(&browser)),
                }));
            }
            link.browser = Some(browser);
        }
    }
    let at = link.mount_path()?;
    let key = crate::vpath::fold(&at.to_string());
    if config.links.iter().any(|l| l.mount_path().is_ok_and(|p| crate::vpath::fold(&p.to_string()) == key)) {
        return Err(Error::Config(format!("{at} is linked already")));
    }
    Ok(link)
}

/// Which of the settings' links `name` is (see [`Drive::remove_link`]). A browser's can also be
/// given as "chrome/me", for when two browsers have one called "me".
pub(crate) fn position(config: &Config, vault: &str, name: &str, kind: LinkKind) -> Result<usize> {
    let name = name.trim();
    let wanted = |link: &Link, name: &str| crate::vpath::fold(&link.name) == crate::vpath::fold(name);
    let found: Vec<usize> = config
        .links
        .iter()
        .enumerate()
        .filter(|(_, l)| l.vault == vault && l.kind == kind)
        .filter(|(_, l)| match (kind, name.split_once('/')) {
            (LinkKind::Browser, Some((browser, rest))) => {
                l.browser.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(browser.trim())) && wanted(l, rest)
            }
            _ => wanted(l, name),
        })
        .map(|(i, _)| i)
        .collect();
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err(Error::NotFound(format!("no link called {name:?} in {vault}"))),
        _ => {
            Err(Error::Config(format!("more than one browser has a link called {name:?}: say which, as chrome/{name}")))
        }
    }
}

/// `~/Documents` → the home folder's Documents.
pub(crate) fn expand(path: &str) -> PathBuf {
    let path = path.trim();
    match (path.strip_prefix('~'), std::env::home_dir()) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with(['/', '\\']) => home.join(&rest[1..]),
        _ => PathBuf::from(path),
    }
}

/// A file or folder as the disk knows it, whatever path leads there (another spelling, a
/// firmlink, other case): its disk and number on Unix; elsewhere its real path, case-folded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileId(Key);

#[cfg(unix)]
type Key = (u64, u64);
#[cfg(not(unix))]
type Key = PathBuf;

impl FileId {
    pub(crate) fn of(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        {
            Self::from_meta(&fs::metadata(path).ok()?, path)
        }
        #[cfg(not(unix))]
        {
            Some(Self(folded(&fs::canonicalize(path).ok()?)))
        }
    }

    /// Of an item already looked at: its metadata, and the path to it.
    pub(crate) fn from_meta(meta: &fs::Metadata, path: &Path) -> Option<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let _ = path;
            Some(Self((meta.dev(), meta.ino())))
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            Self::of(path)
        }
    }
}

/// Whether `path` is the item `id` or inside it, by what each folder on the way is.
pub(crate) fn within(path: &Path, id: &FileId) -> bool {
    path.ancestors().any(|a| FileId::of(a).as_ref() == Some(id))
}

/// Whether `path` is a Savant drive's hidden folder or inside one (settings, sign-ins).
fn in_savant_folder(path: &Path) -> bool {
    path.components().any(|c| crate::vpath::fold(&c.as_os_str().to_string_lossy()) == crate::drive::INTERNAL_DIR)
}

/// A path with every name case-folded, for "is this the same folder?" checks without file numbers.
#[cfg(not(unix))]
fn folded(path: &Path) -> PathBuf {
    path.components().map(|c| crate::vpath::fold(&c.as_os_str().to_string_lossy())).collect()
}
