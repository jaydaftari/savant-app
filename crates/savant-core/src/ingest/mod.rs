//! Bringing data into the drive. Every importer files originals under
//! `/<vault>/<service>/<account>/…`, extracts searchable text, and remembers what it has already
//! brought in, so running it again only adds what's new.

pub mod apple_health;
pub mod archive;
pub mod bookmarks;
pub mod calendar;
pub mod cashapp;
pub mod chats;
pub mod chrome;
pub mod contacts;
pub mod dates;
pub mod deepseek;
pub mod discord;
pub mod doc;
pub mod doordash;
pub mod evernote;
pub mod facebook;
pub mod fitbit;
pub mod folder;
pub mod gemini;
pub mod goodreads;
pub mod google_drive;
pub mod google_maps;
pub mod google_pay;
pub mod google_tasks;
pub mod grok;
pub mod health;
pub mod instagram;
pub mod keep;
pub mod kindle;
pub mod ledger;
pub mod letterboxd;
pub mod linkedin;
pub mod mail;
pub mod mbox;
pub mod money;
pub mod netflix;
pub mod notion;
pub mod paypal;
pub mod pinterest;
pub mod reddit;
pub mod samsung_health;
pub mod slack;
pub mod splitwise;
pub mod spotify;
pub mod strava;
pub mod takeout;
pub mod telegram;
pub mod twitter;
pub mod venmo;
pub mod whatsapp;
pub mod whatsapp_mac;
pub mod wise;
pub mod youtube;

use std::fs;
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::extract::{self, Format, TextKind};
use crate::{Drive, Error, Result, VPath, naming};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Report {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    /// Documents whose text was extracted for search.
    pub texts_extracted: usize,
    /// Photos indexed for photo search (see [`crate::photos`]).
    #[serde(default)]
    pub photos_indexed: usize,
    pub bytes_written: u64,
    /// What happened, for the person (which parts of a Google Takeout were imported…).
    #[serde(default)]
    pub info: Vec<String>,
    /// Items skipped or only partly imported, with the reason.
    pub warnings: Vec<String>,
}

impl Report {
    /// e.g. `summary("email", "emails")` → "2 emails added, 1 updated, 40 already up to date."
    pub fn summary(&self, one: &str, many: &str) -> String {
        let noun = |n: usize| if n == 1 { one } else { many };
        let mut out = format!(
            "{} {} added, {} updated, {} already up to date.",
            self.added,
            noun(self.added),
            self.updated,
            self.unchanged
        );
        for line in &self.info {
            out.push_str(&format!("\n{line}"));
        }
        if self.texts_extracted > 0 {
            out.push_str(&format!(
                " Made {} document{} searchable (PDF, Word…).",
                self.texts_extracted,
                if self.texts_extracted == 1 { "" } else { "s" }
            ));
        }
        if self.photos_indexed > 0 {
            out.push_str(&format!(
                " Indexed {} photo{} for photo search.",
                self.photos_indexed,
                if self.photos_indexed == 1 { "" } else { "s" }
            ));
        }
        if !self.warnings.is_empty() {
            out.push_str(&format!("\n{} warning(s):", self.warnings.len()));
            for w in self.warnings.iter().take(20) {
                out.push_str(&format!("\n  - {w}"));
            }
            if self.warnings.len() > 20 {
                out.push_str(&format!("\n  … and {} more", self.warnings.len() - 20));
            }
        }
        out
    }
}

/// Writes an original into the drive (creating folders, replacing an older copy at the same path),
/// stamps when it was last changed, and makes its text searchable. Used by live sync.
pub fn store_file(drive: &Drive, path: &VPath, bytes: &[u8], modified: Option<i64>, report: &mut Report) -> Result<()> {
    drive.ensure_open()?;
    let _cache = crate::standins::lock(drive)?;
    // Deleted or moved away by the owner: not put back.
    if crate::removed::is_removed(drive, path) {
        report.unchanged += 1;
        return Ok(());
    }
    if crate::standins::same_content(drive, path, bytes.len() as u64, || {
        Ok(crate::location::provider_support::sha256(bytes))
    })? {
        report.unchanged += 1;
        return Ok(());
    }
    let os = drive.os_path(path);
    let existed = os.exists();
    crate::drive::write_atomic(&os, bytes)?;
    crate::standins::replaced(drive, path)?;
    quarantine(&os);
    if let Some(ts) = modified {
        naming::set_mtime(&os, ts);
    }
    report.bytes_written += bytes.len() as u64;
    if existed {
        report.updated += 1;
    } else {
        report.added += 1;
    }
    index_text(drive, path, report)?;
    Ok(())
}

/// A free path for a new item called `name` (made safe) inside `folder`: `name`, `name (2)`…
pub fn unique_child(drive: &Drive, folder: &VPath, name: &str) -> Result<VPath> {
    let folder_os = drive.os_path(folder);
    let candidate = naming::unique_path(&folder_os, &naming::sanitize(name, 150));
    let chosen = candidate.file_name().and_then(|n| n.to_str()).ok_or_else(|| Error::Import("bad file name".into()))?;
    folder.join(chosen)
}

/// Moves an original (and its extracted text) within the drive, e.g. when a file is moved upstream.
pub fn move_file(drive: &Drive, from: &VPath, to: &VPath) -> Result<()> {
    let to_os = drive.os_path(to);
    if let Some(parent) = to_os.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(drive.os_path(from), &to_os)?;
    let (old_text, new_text) = (drive.text_path(from), drive.text_path(to));
    if old_text.exists() {
        if let Some(parent) = new_text.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(old_text, new_text)?;
    }
    Ok(())
}

/// The folder `/<vault>/<service>/<account>` for an import, checking the vault exists.
pub fn source_folder(drive: &Drive, vault: &str, service: &str, account: &str) -> Result<VPath> {
    let config = drive.config()?;
    if config.vault(vault).is_none() {
        return Err(Error::UnknownVault(vault.to_owned()));
    }
    VPath::root().join(vault)?.join(service)?.join(&naming::sanitize(account, 120))
}

/// Extracts and stores the searchable text of a file in the drive, if it needs extracting.
/// Returns whether text was extracted.
pub(crate) fn index_text(drive: &Drive, path: &VPath, report: &mut Report) -> Result<bool> {
    // A stand-in has no pixels or text here: it was indexed before it left the Mac.
    if crate::standins::is_evicted(drive, path)? {
        return Ok(false);
    }
    // Faces too, when face search is on; a photo that can't be read is simply left out.
    let _ = crate::faces::index_photo(drive, path);
    // Photos are also indexed for photo search, when it's on; one that can't be is simply left out.
    if crate::photos::index_photo(drive, path).unwrap_or(false) {
        report.photos_indexed += 1;
    }
    let os = drive.os_path(path);
    let text_path = drive.text_path(path);
    let format = match extract::classify(&os) {
        TextKind::Extractable(format) => format,
        TextKind::Plain | TextKind::MaybeText => return convert_text(&os, &text_path),
        TextKind::Opaque => return Ok(false),
    };
    let size = fs::metadata(&os)?.len();
    // Recordings are transcribed from the file, however big; documents are read whole.
    let limit = if format == Format::Recording { MAX_RECORDING_BYTES } else { extract::MAX_EXTRACT_BYTES };
    if size > limit {
        report.warnings.push(format!("{path}: too large to extract text ({})", crate::format::bytes(size)));
        return Ok(false);
    }
    // A photo or recording without words Savant can read is no surprise; a document without any is.
    let media = matches!(format, Format::Picture | Format::Recording);
    match extract::extract_file(&os, format) {
        Ok(text) if !text.is_empty() => {
            write_file(&text_path, text.as_bytes())?;
            report.texts_extracted += 1;
            Ok(true)
        }
        Ok(_) => {
            remove_if_exists(&text_path)?;
            if !media {
                report.warnings.push(format!("{path}: no text found (scanned image?)"));
            }
            Ok(false)
        }
        Err(reason) => {
            remove_if_exists(&text_path)?;
            if !media {
                report.warnings.push(format!("{path}: {reason}"));
            }
            Ok(false)
        }
    }
}

/// Recordings bigger than this aren't transcribed.
const MAX_RECORDING_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Text saved as UTF-16 or in an older encoding (Latin-1, Windows-1252) gets a UTF-8 copy beside
/// the extracted texts, so search finds its words as they read; any other text needs none.
fn convert_text(os: &Path, copy: &Path) -> Result<bool> {
    let mut bytes = Vec::new();
    fs::File::open(os)?.take(extract::MAX_EXTRACT_BYTES).read_to_end(&mut bytes)?;
    if extract::is_binary(&bytes) || !extract::needs_decoding(&bytes) {
        remove_if_exists(copy)?;
        return Ok(false);
    }
    write_file(copy, extract::decode_text(&bytes).as_bytes())?;
    Ok(true)
}

/// Raised whenever Savant reads files better. A drive whose texts an older Savant made has them
/// made again, once, at the start of its next import.
const TEXT_VERSION: &str = "3";

/// Transcribes the drive's recordings left waiting for speech recognition, right after the user
/// allows it (an import would also do it).
pub fn transcribe_waiting(drive: &Drive) -> Result<()> {
    refresh_texts(drive, &mut Report::default())
}

/// Makes every file's searchable text again if an older Savant made it: documents it now reads
/// better (spreadsheets, slides, Word), kinds it couldn't read before (old Office, OpenDocument,
/// ebooks, zips, Pages…) and text in other encodings. Runs once per [`TEXT_VERSION`].
pub(crate) fn refresh_texts(drive: &Drive, report: &mut Report) -> Result<()> {
    let marker = drive.state_dir().join("text-version");
    // Recordings are transcribed once the user lets Savant use speech recognition, which may be
    // long after they were imported.
    let speech = if savant_apple::speech_allowed() { "+speech" } else { "" };
    let done = fs::read_to_string(&marker).unwrap_or_default();
    let done = done.trim();
    if done == format!("{TEXT_VERSION}{speech}") {
        return Ok(());
    }
    let only_recordings = done == TEXT_VERSION;
    drive.ensure_open()?;
    let mut again = Report::default();
    for (path, os, meta) in crate::tools::walk(drive, &crate::Access::Owner, &VPath::root()) {
        if !meta.is_file() || (only_recordings && extract::classify(&os) != TextKind::Extractable(Format::Recording)) {
            continue;
        }
        // One file Savant can't read again is no reason to stop.
        if index_text(drive, &path, &mut again).unwrap_or(false) {
            again.updated += 1;
        }
    }
    if again.updated > 0 {
        report.info.push(format!(
            "Read {} file{} already in your drive again, so more of {} can be searched.",
            again.updated,
            if again.updated == 1 { "" } else { "s" },
            if again.updated == 1 { "it" } else { "them" }
        ));
    }
    write_file(&marker, format!("{TEXT_VERSION}{speech}").as_bytes())?;
    Ok(())
}

/// Marks a file as downloaded from elsewhere (macOS quarantine), so Gatekeeper checks it before
/// anything in it can run. Used for email attachments and synced files.
pub fn quarantine(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let _ = xattr::set(path, "com.apple.quarantine", format!("0081;{stamp:x};Savant;").as_bytes());
    }
    #[cfg(windows)]
    {
        // Mark of the Web: Windows SmartScreen checks files from the internet zone before running them.
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let _ = fs::write(std::path::PathBuf::from(stream), "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = path;
}

/// A safe file or folder name for untrusted text (no separators, no names Windows reserves, at
/// most 150 bytes with the extension kept).
pub fn safe_name(name: &str) -> String {
    naming::sanitize(name, 150)
}

pub(crate) fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)?;
    Ok(())
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// `YYYY` and `MM` folder names plus `DD` for a date.
pub(crate) fn date_parts(date: chrono::NaiveDate) -> (String, String, String) {
    use chrono::Datelike;
    (format!("{:04}", date.year()), format!("{:02}", date.month()), format!("{:02}", date.day()))
}

/// Index a checked linked original without copying it or changing its contents.
pub(crate) fn index_linked(drive: &Drive, path: &VPath, os: &Path) -> Result<()> {
    crate::location::no_links(drive.root(), &crate::whole_mac::text_path(drive, path))?;
    let size = fs::metadata(os)?.len();
    if size > extract::MAX_EXTRACT_BYTES {
        return Ok(());
    }
    let text = match extract::classify(os) {
        TextKind::Plain | TextKind::MaybeText => {
            let bytes = fs::read(os)?;
            if extract::is_binary(&bytes) {
                return Ok(());
            }
            extract::decode_text(&bytes).into_owned()
        }
        TextKind::Extractable(Format::Picture) if !cfg!(target_os = "macos") => return Ok(()),
        TextKind::Extractable(format) => extract::extract_file(os, format).map_err(Error::Config)?,
        TextKind::Opaque => return Ok(()),
    };
    if !text.is_empty() {
        write_file(&crate::whole_mac::text_path(drive, path), text.as_bytes())?;
    }
    Ok(())
}
