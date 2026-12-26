//! Paths inside the drive, written from the drive root with forward slashes on every OS:
//! `/work/gmail/alex@fieldstone.io/2026/05`. Parsing is the security boundary: a `VPath` can never
//! point outside the drive or into Savant's hidden `.savant` folder.

use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use serde::{Serialize, Serializer};
use unicode_normalization::UnicodeNormalization;

use crate::{Error, Result};

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VPath {
    parts: Vec<String>,
}

impl VPath {
    pub fn root() -> Self {
        Self::default()
    }

    /// Accepts `/`, `work/gmail`, `/work/gmail/` and repeated slashes. Rejects `.`/`..`, hidden
    /// names, backslashes, colons and control characters in any component.
    pub fn parse(input: &str) -> Result<Self> {
        let mut parts = Vec::new();
        for part in input.split('/').filter(|p| !p.is_empty()) {
            check_component(input, part)?;
            parts.push(part.to_owned());
        }
        Ok(Self { parts })
    }

    /// The child `name` of this path. `name` must be a single component.
    pub fn join(&self, name: &str) -> Result<Self> {
        if name.is_empty() || name.contains('/') {
            return Err(Error::InvalidPath { path: name.to_owned(), reason: "expected a single name" });
        }
        check_component(name, name)?;
        let mut parts = self.parts.clone();
        parts.push(name.to_owned());
        Ok(Self { parts })
    }

    pub fn parts(&self) -> &[String] {
        &self.parts
    }

    pub fn is_root(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn name(&self) -> Option<&str> {
        self.parts.last().map(String::as_str)
    }

    pub fn parent(&self) -> Option<Self> {
        let (_, rest) = self.parts.split_last()?;
        Some(Self { parts: rest.to_vec() })
    }

    /// Component-wise prefix test: `/work` is a prefix of `/work/gmail` but not of `/workshop`.
    pub fn starts_with(&self, prefix: &VPath) -> bool {
        self.parts.len() >= prefix.parts.len() && self.parts[..prefix.parts.len()] == prefix.parts[..]
    }

    /// Prefix test that treats different Unicode spellings of the same name ("café" composed or
    /// decomposed) as equal, the way macOS and Windows do.
    pub fn starts_with_nfc(&self, prefix: &VPath) -> bool {
        self.parts.len() >= prefix.parts.len() && self.parts.iter().zip(&prefix.parts).all(|(a, b)| nfc(a) == nfc(b))
    }

    /// Prefix test that also ignores letter case. Used for deny rules, which must never be dodged
    /// by typing a hidden folder's name in different case.
    pub fn starts_with_folded(&self, prefix: &VPath) -> bool {
        self.parts.len() >= prefix.parts.len() && self.parts.iter().zip(&prefix.parts).all(|(a, b)| fold(a) == fold(b))
    }

    /// The vault this path lives in (its first component).
    pub fn vault(&self) -> Option<&str> {
        self.parts.first().map(String::as_str)
    }

    pub fn to_os(&self, root: &Path) -> PathBuf {
        let mut path = root.to_path_buf();
        path.extend(&self.parts);
        path
    }

    /// The drive path of `path`, if it lies under `root` and every component is a valid name.
    pub fn from_os(root: &Path, path: &Path) -> Option<Self> {
        let rel = path.strip_prefix(root).ok()?;
        let mut parts = Vec::new();
        for component in rel.components() {
            let Component::Normal(name) = component else {
                return None;
            };
            let name = name.to_str()?;
            check_component(name, name).ok()?;
            parts.push(name.to_owned());
        }
        Some(Self { parts })
    }
}

/// A name in Unicode composed form (NFC).
pub fn nfc(name: &str) -> String {
    name.nfc().collect()
}

/// A name as case-insensitive file systems compare it: composed form, lowercase.
pub fn fold(name: &str) -> String {
    nfc(name).to_lowercase()
}

fn check_component(path: &str, part: &str) -> Result<()> {
    let reason = if part == "." || part == ".." {
        Some("`.` and `..` are not allowed")
    } else if part.starts_with('.') {
        Some("hidden names are not part of the drive")
    } else if part.contains(['\\', ':']) || part.chars().any(char::is_control) {
        Some("contains a character that is not allowed in names")
    } else if part.ends_with(['.', ' ']) {
        // Windows silently drops these, so "gmail." would open "gmail".
        Some("names can't end with a dot or a space")
    } else {
        None
    };
    match reason {
        Some(reason) => Err(Error::InvalidPath { path: path.to_owned(), reason }),
        None => Ok(()),
    }
}

impl fmt::Display for VPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.parts.is_empty() {
            return f.write_str("/");
        }
        for part in &self.parts {
            write!(f, "/{part}")?;
        }
        Ok(())
    }
}

impl FromStr for VPath {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

impl Serialize for VPath {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> VPath {
        VPath::parse(s).expect("valid path")
    }

    #[test]
    fn slashes_are_normalised() {
        assert_eq!(p("work//gmail/").to_string(), "/work/gmail");
        assert_eq!(p("").to_string(), "/");
        assert!(p("/").is_root());
    }

    #[test]
    fn paths_cannot_climb_out_of_the_drive() {
        assert!(VPath::parse("/work/../../etc").is_err());
        assert!(VPath::parse("./work").is_err());
    }

    #[test]
    fn savants_hidden_folder_cannot_be_named() {
        assert!(VPath::parse("/.savant/config.toml").is_err());
        assert!(VPath::root().join(".savant").is_err());
    }

    #[test]
    fn windows_style_escapes_are_rejected() {
        assert!(VPath::parse("/work/..\\..\\secret").is_err());
        assert!(VPath::parse("/C:/Windows").is_err());
    }

    #[test]
    fn names_windows_would_rewrite_are_rejected() {
        assert!(VPath::parse("/work/gmail./x").is_err());
        assert!(VPath::parse("/work/gmail /x").is_err());
    }

    #[test]
    fn unicode_spellings_and_case_can_be_compared() {
        let composed = p("/work/caf\u{e9}");
        let decomposed = p("/work/cafe\u{301}");
        assert!(decomposed.starts_with_nfc(&composed));
        assert!(!p("/work/CAFE\u{301}").starts_with_nfc(&composed));
        assert!(p("/work/CAFE\u{301}/notes").starts_with_folded(&composed));
    }

    #[test]
    fn prefix_matching_is_by_whole_folder_names() {
        assert!(p("/work/gmail").starts_with(&p("/work")));
        assert!(!p("/workshop").starts_with(&p("/work")));
        assert!(p("/anything").starts_with(&VPath::root()));
    }

    #[test]
    fn os_paths_round_trip() {
        let root = Path::new("/drive");
        let vp = p("/startup/drive/Legal");
        assert_eq!(VPath::from_os(root, &vp.to_os(root)), Some(vp));
        assert_eq!(VPath::from_os(root, Path::new("/elsewhere/file")), None);
    }
}
