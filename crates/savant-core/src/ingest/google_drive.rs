//! Google Drive from Google Takeout: the `Drive` folder's files, filed where a live Drive sync
//! files them, so the two meet in one place:
//!
//! ```text
//! /personal/drive/alex@gmail.com/Projects/Budget.xlsx
//! ```
//!
//! Takeout converts Docs, Sheets and Slides to Word, Excel and PowerPoint by default; their text is
//! made searchable like any document. With "Include additional info" ticked, each file comes with
//! a `<name>-info.json` saying when it was last changed, which becomes the file's date; those
//! files themselves aren't copied. Comments come as `<name>-comments.html` and are kept, searchable.
//! Very large files are copied as they stream, never held in memory whole.

use std::collections::HashMap;
use std::fs;
use std::io::Write;

use chrono::DateTime;
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::Archive;
use crate::ingest::doc::put_file;
use crate::ingest::takeout::{Holds, in_folder_named};
use crate::ingest::{Report, index_text, quarantine, source_folder};
use crate::{Drive, Error, Result, VPath, naming};

pub const INFO: Connector = Connector {
    id: "google-drive",
    name: "Google Drive",
    category: Category::Google,
    service: "drive",
    brings: "Your Drive's files and folders, Docs, Sheets and Slides as Word, Excel and PowerPoint.",
    steps: &[
        "Sign in with Google under Connections to keep Drive in sync, or:",
        "Go to takeout.google.com, choose Drive (tick “Include additional info” under Advanced settings to keep the dates), and download it.",
        "Download every part into one folder and import that folder (or the .zip if there's only one part).",
    ],
    url: Some("https://takeout.google.com/"),
    accepts: &["zip"],
    live: Some("google"),
    default_vault: "personal",
    unit: ("file", "files"),
};

/// Files bigger than this are streamed to the drive rather than read whole.
const STREAM_ABOVE: u64 = 256 << 20;

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let files: Vec<(&str, Vec<String>)> = export
        .names()
        .filter(|n| in_folder_named(n, Holds::Drive))
        .filter_map(|n| inside_drive(n).map(|rel| (n, rel)))
        .collect();
    if files.is_empty() {
        return Err(Error::Import(
            "this doesn't look like Drive in a Google Takeout: choose Drive on takeout.google.com and pick the takeout-….zip (or the folder with all its parts)".into(),
        ));
    }
    // The dates in the -info.json files, by the folder and name they describe.
    let mut dates: HashMap<(Vec<String>, String), i64> = HashMap::new();
    for (name, rel) in &files {
        let Some(described) = sidecar_of(rel.last().map(String::as_str).unwrap_or_default()) else { continue };
        let Ok(json) = export.read_json(name) else { continue };
        let when = ["content_last_modified", "last_modified_by_any_user", "last_modified_by_me", "created"]
            .iter()
            .filter_map(|k| json.get(*k).and_then(Value::as_str))
            .find_map(|t| DateTime::parse_from_rfc3339(t).ok())
            .map(|t| t.timestamp());
        let Some(when) = when else { continue };
        let folder = rel[..rel.len() - 1].to_vec();
        dates.insert((folder.clone(), described.to_lowercase()), when);
        if let Some(title) = json.get("title").and_then(Value::as_str) {
            dates.insert((folder, title.to_lowercase()), when);
        }
    }

    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    for (name, rel) in files {
        let Some(file) = rel.last() else { continue };
        let at_root = rel.len() == 1;
        if sidecar_of(file).is_some() || at_root && file.to_lowercase().starts_with("workspaces") {
            continue;
        }
        let folder = rel[..rel.len() - 1].to_vec();
        let stem = file.rsplit_once('.').map_or(file.as_str(), |(s, _)| s);
        let mtime = dates
            .get(&(folder.clone(), file.to_lowercase()))
            .or_else(|| dates.get(&(folder, stem.to_lowercase())))
            .copied();
        let mut path = base.clone();
        for part in &rel {
            path = path.join(&naming::sanitize(part, 150))?;
        }
        match export.size(name) {
            Some(size) if size > STREAM_ABOVE => copy_streaming(drive, export, name, &path, size, mtime, &mut report)?,
            _ => put_file(drive, &path, &export.read(name)?, mtime, &mut report)?,
        }
    }
    Ok(report)
}

/// The path inside the `Drive` folder: `Takeout/Drive/Projects/Budget.xlsx` → `Projects/Budget.xlsx`.
fn inside_drive(name: &str) -> Option<Vec<String>> {
    let parts: Vec<&str> = name.split('/').collect();
    let at = parts.iter().position(|p| crate::ingest::takeout::holds_by_name(p) == Some(Holds::Drive))?;
    let rel: Vec<String> = parts[at + 1..].iter().map(|p| (*p).to_owned()).collect();
    (!rel.is_empty()).then_some(rel)
}

/// The file an info file describes: `photo.jpg-info.json` → `photo.jpg`, `Budget-info(1).json` → `Budget`.
fn sidecar_of(file: &str) -> Option<&str> {
    let lower = file.to_lowercase();
    if !lower.ends_with(".json") {
        return None;
    }
    let at = lower.rfind("-info")?;
    let tail = &lower[at + 5..lower.len() - 5];
    let numbered = tail.is_empty() || tail.starts_with('(') && tail.ends_with(')');
    numbered.then(|| &file[..at])
}

/// Copies a big file as it streams, unless the same size is already there.
fn copy_streaming(
    drive: &Drive,
    export: &Archive,
    name: &str,
    path: &VPath,
    size: u64,
    mtime: Option<i64>,
    report: &mut Report,
) -> Result<()> {
    drive.ensure_open()?;
    let os = drive.os_path(path);
    match fs::metadata(&os) {
        Ok(meta) if meta.len() == size => {
            report.unchanged += 1;
            return Ok(());
        }
        Ok(_) => report.updated += 1,
        Err(_) => report.added += 1,
    }
    if let Some(parent) = os.parent() {
        fs::create_dir_all(parent)?;
    }
    let partial = os.with_extension("savant-partial");
    let written = export.stream(name, |reader| {
        let mut out = fs::File::create(&partial)?;
        let n = std::io::copy(reader, &mut out)?;
        out.flush()?;
        Ok(n)
    });
    let written = match written {
        Ok(n) => n,
        Err(e) => {
            let _ = fs::remove_file(&partial);
            return Err(e);
        }
    };
    fs::rename(&partial, &os)?;
    quarantine(&os);
    if let Some(ts) = mtime {
        naming::set_mtime(&os, ts);
    }
    report.bytes_written += written;
    index_text(drive, path, report)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_files_say_which_file_they_describe() {
        assert_eq!(sidecar_of("photo.jpg-info.json"), Some("photo.jpg"));
        assert_eq!(sidecar_of("Budget-info.json"), Some("Budget"));
        assert_eq!(sidecar_of("file-info(1).json"), Some("file"));
        assert_eq!(sidecar_of("settings.json"), None);
        assert_eq!(sidecar_of("my-information.json"), None);
    }
}
