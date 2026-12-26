//! Turning email subjects, chat titles and attachment names into safe file names that work on
//! macOS and Windows, without collisions.

use std::path::{Path, PathBuf};

const WINDOWS_RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "COM¹", "COM²",
    "COM³", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³", "CONIN$",
    "CONOUT$",
];

/// A file or folder name made from untrusted text: no path separators or characters Windows
/// forbids, no leading dots, trimmed, at most `max_bytes` long, never empty.
pub fn sanitize(name: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_space = false;
    for c in name.chars() {
        let c = match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => ' ',
            c if c.is_control() || c.is_whitespace() => ' ',
            c => c,
        };
        if c == ' ' {
            if !last_space && !out.is_empty() {
                out.push(' ');
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    let mut out = out.trim_start_matches(['.', ' ']).to_owned();
    if out.len() > max_bytes {
        // Shorten the name but keep a short extension, so "…long title.pdf" stays a PDF.
        let ext = out
            .rsplit_once('.')
            .map(|(_, e)| e)
            .filter(|e| !e.is_empty() && e.len() <= 10 && e.chars().all(char::is_alphanumeric))
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let mut cut = max_bytes.saturating_sub(ext.len()).max(1);
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out = format!("{}{ext}", out.trim_end_matches(['.', ' ']));
    }
    let out = out.trim_end_matches(['.', ' ']).to_owned();
    if out.is_empty() {
        return "untitled".to_owned();
    }
    // Windows reserves these names with any extension: "con.pdf" becomes "con_.pdf".
    let (stem, rest) = out.split_once('.').map_or((out.as_str(), ""), |(s, r)| (s, r));
    if WINDOWS_RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem.trim_end())) {
        let renamed = if rest.is_empty() { format!("{stem}_") } else { format!("{stem}_.{rest}") };
        // The "_" may push it one byte over: shorten what follows (the stem stays "con_").
        return if renamed.len() <= max_bytes { renamed } else { sanitize(&renamed, max_bytes) };
    }
    out
}

/// `dir/name`, or `dir/name (2)`, `dir/name (3)`… if taken. Extensions stay at the end.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.contains(' ') => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap_or(candidate)
}

/// Creates `dir/name` (or "name (2)", "name (3)"…) as a new folder that this call owns: unlike
/// `unique_path`, two imports running at once can never both get the same one. `reuse` is asked
/// about each folder that's already there and may clear it out and claim it (returning true).
pub fn create_unique_dir(dir: &Path, name: &str, mut reuse: impl FnMut(&Path) -> bool) -> std::io::Result<PathBuf> {
    let mut n = 1;
    loop {
        let candidate = if n == 1 { dir.join(name) } else { dir.join(format!("{name} ({n})")) };
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if reuse(&candidate) {
                    return Ok(candidate);
                }
            }
            Err(e) => return Err(e),
        }
        n += 1;
    }
}

/// Sets a file's modified time, so the drive shows when an email was sent, not when it was imported.
pub fn set_mtime(path: &Path, unix_seconds: i64) {
    let time = filetime::FileTime::from_unix_time(unix_seconds, 0);
    let _ = filetime::set_file_mtime(path, time);
}

/// FNV-1a: a small hash that is stable across Rust versions, for ids that must survive restarts.
pub fn stable_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, b| (hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects_become_safe_names() {
        assert_eq!(sanitize("Re: Seed timing / next steps?", 120), "Re Seed timing next steps");
        assert_eq!(sanitize("../../etc/passwd", 120), "etc passwd");
        assert_eq!(sanitize("   ", 120), "untitled");
        assert_eq!(sanitize("CON.txt", 120), "CON_.txt");
        assert_eq!(sanitize(&sanitize("nul", 120), 120), "nul_");
        assert_eq!(sanitize(&sanitize("aux.tar.gz", 120), 120), "aux_.tar.gz");
        let long = format!("con.{}", "x".repeat(200));
        assert!(sanitize(&long, 150).len() <= 150 && sanitize(&long, 150).starts_with("con_."));
        assert_eq!(sanitize(&sanitize(&long, 150), 150), sanitize(&long, 150));
    }

    #[test]
    fn long_names_are_cut_on_a_character_boundary() {
        let name = sanitize(&"é".repeat(100), 21);
        assert!(name.len() <= 21);
        assert!(name.chars().all(|c| c == 'é'));
    }

    #[test]
    fn shortened_names_keep_their_extension() {
        let name = sanitize(&format!("{}.pdf", "N".repeat(300)), 150);
        assert!(name.len() <= 150 && name.ends_with("N.pdf"), "{name}");
    }

    #[test]
    fn taken_names_get_a_number() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("Term_Sheet.pdf"), b"x").expect("write");
        assert_eq!(unique_path(dir.path(), "Term_Sheet.pdf"), dir.path().join("Term_Sheet (2).pdf"));
        assert_eq!(unique_path(dir.path(), "new.pdf"), dir.path().join("new.pdf"));
    }

    #[test]
    fn the_hash_is_stable() {
        assert_eq!(stable_hash(b"savant"), stable_hash(b"savant"));
        assert_ne!(stable_hash(b"savant"), stable_hash(b"Savant"));
    }
}
