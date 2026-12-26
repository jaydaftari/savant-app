//! Copying a folder from your computer into the drive, e.g. `~/Documents` →
//! `/personal/local/Documents`. Re-running copies only files that changed.

use std::fs;
use std::path::{Path, PathBuf};

use crate::ingest::{Report, index_text, refresh_texts};
use crate::{Drive, Error, Result, VPath};

pub fn import_folder(drive: &Drive, source: &Path, dest: &VPath) -> Result<Report> {
    let config = drive.config()?;
    match dest.vault() {
        Some(vault) if config.vault(vault).is_some() => {}
        Some(vault) => return Err(Error::UnknownVault(vault.to_owned())),
        None => {
            return Err(Error::Import("choose a folder inside a vault, e.g. /personal/local/Documents".into()));
        }
    }
    let source = std::path::absolute(source)?;
    if !source.is_dir() {
        return Err(Error::Import(format!("{} is not a folder", source.display())));
    }
    // Compare real locations, ignoring case: on macOS and Windows "/Users/me/HOME" is "/Users/me/home".
    let source = fs::canonicalize(&source)?;
    let drive_root = folded(&fs::canonicalize(drive.root())?);
    // Also by identity, so another spelling of the same place (a firmlink like
    // /System/Volumes/Data/…, a link) can't slip the drive in.
    let drive_id = file_id(drive.root());
    if folded(&source).starts_with(&drive_root)
        || source.ancestors().any(|a| file_id(a).is_some() && file_id(a) == drive_id)
    {
        return Err(Error::Import("that folder is already inside your Savant drive".into()));
    }
    // One source per destination folder, and no import inside another one (or around it), so two
    // different "Documents" never overwrite each other.
    if let Some((at, earlier)) = conflicting_source(drive, dest, &source) {
        return Err(already_holds(&at, &earlier));
    }
    remember_source(drive, dest, &source)?;

    let mut report = Report::default();
    // Files already in the drive are read again first if an older Savant read them.
    refresh_texts(drive, &mut report)?;
    crate::photos::catch_up(drive, &mut report)?;
    let mut walker = ignore::WalkBuilder::new(&source);
    // Copies everything except hidden files (.git, .DS_Store…) — no .gitignore rules, so nothing
    // is skipped silently. Never follows links, and never walks into the drive itself (importing
    // your home folder must not copy the drive into itself).
    walker.standard_filters(false).hidden(true).follow_links(false).sort_by_file_name(|a, b| a.cmp(b)).filter_entry(
        move |e| !folded(e.path()).starts_with(&drive_root) && (drive_id.is_none() || file_id(e.path()) != drive_id),
    );

    for item in walker.build() {
        let item = match item {
            Ok(item) => item,
            Err(e) => {
                report.warnings.push(e.to_string());
                continue;
            }
        };
        if item.file_type().is_some_and(|t| t.is_symlink()) {
            report.warnings.push(format!("{}: skipped (it's a link)", item.path().display()));
            continue;
        }
        if !item.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(rel) = item.path().strip_prefix(&source) else {
            continue;
        };
        let target = match rel_to_vpath(dest, rel) {
            Ok(target) => target,
            Err(e) => {
                report.warnings.push(format!("{}: skipped ({e})", item.path().display()));
                continue;
            }
        };
        if let Err(e) = copy_one(drive, item.path(), &target, &mut report) {
            report.warnings.push(format!("{}: {e}", item.path().display()));
        }
    }
    Ok(report)
}

/// The folder on this computer that a drive folder was copied from, if any.
/// Where to import `source` under `parent`: `parent/name`, or "name (2)", "name (3)"… when another
/// folder is already there. An import in a folder above `parent` can't be avoided by renaming, so
/// that's an error.
pub fn free_destination(drive: &Drive, parent: &VPath, name: &str, source: &Path) -> Result<VPath> {
    let mut dest = parent.join(name)?;
    for n in 2..=1000 {
        match conflicting_source(drive, &dest, source) {
            None => return Ok(dest),
            Some((at, earlier)) if !at.starts_with_folded(&dest) => {
                return Err(Error::Import(format!(
                    "{at} already holds {}, so nothing else can be imported inside it. Import this folder \
                     somewhere else with `savant import folder … --to`, or remove that folder from the drive first.",
                    earlier.display()
                )));
            }
            Some(_) => dest = parent.join(&format!("{name} ({n})"))?,
        }
    }
    Err(Error::Import(format!("too many folders called {name:?} in {parent}; choose another name")))
}

fn already_holds(at: &VPath, earlier: &Path) -> Error {
    Error::Import(format!("{at} already holds {}; choose another folder name in the drive", earlier.display()))
}

/// An earlier import that importing `source` into `dest` would collide with: a different folder
/// at the same place, or any import in a folder above or inside `dest`. Re-importing the same
/// folder to the same place is fine.
pub fn conflicting_source(drive: &Drive, dest: &VPath, source: &Path) -> Option<(VPath, PathBuf)> {
    let source = fs::canonicalize(source).unwrap_or_else(|_| source.to_owned());
    recorded_sources(drive, dest).into_iter().find(|(at, earlier)| {
        let same_place = at.starts_with_folded(dest) && dest.starts_with_folded(at);
        let overlaps = at.starts_with_folded(dest) || dest.starts_with_folded(at);
        overlaps && !(same_place && *earlier == source)
    })
}

/// Every folder imported so far: where it went in the drive, and where it came from. (Records from
/// before destinations were saved are only known by their file name, so only `dest`'s own is read,
/// matched the way the disk matches names.)
fn recorded_sources(drive: &Drive, dest: &VPath) -> Vec<(VPath, PathBuf)> {
    let own = crate::vpath::fold(&legacy_source_name(dest));
    let Ok(entries) = fs::read_dir(drive.state_dir()) else { return Vec::new() };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !name.starts_with("folder ") || !name.ends_with(".json") {
                return None;
            }
            let state: serde_json::Value = serde_json::from_str(&fs::read_to_string(entry.path()).ok()?).ok()?;
            let source = PathBuf::from(state.get("source")?.as_str()?);
            match state.get("dest").and_then(|d| d.as_str()) {
                Some(at) => Some((VPath::parse(at).ok()?, source)),
                None => (own == crate::vpath::fold(&name)).then(|| (dest.clone(), source)),
            }
        })
        .collect()
}

fn remember_source(drive: &Drive, dest: &VPath, source: &Path) -> Result<()> {
    let json = serde_json::json!({ "dest": dest.to_string(), "source": source }).to_string();
    crate::drive::write_atomic(&source_file(drive, dest), json.as_bytes())
}

/// One record per destination, named by a hash so no two destinations ever share one (cleaned-up
/// names could: "Notes?" and "Notes*", or long names cut to the same length).
fn source_file(drive: &Drive, dest: &VPath) -> PathBuf {
    let key = crate::vpath::fold(&dest.to_string());
    drive.state_dir().join(format!("folder {:016x}.json", crate::naming::stable_hash(key.as_bytes())))
}

/// How earlier versions named the record.
fn legacy_source_name(dest: &VPath) -> String {
    format!("folder {}.json", crate::naming::sanitize(&dest.to_string(), 150))
}

/// Device and inode on Unix (which folder this really is, whatever path reached it).
fn file_id(path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// A path with every name case-folded and Unicode-normalized, for "is this inside that?" checks.
fn folded(path: &Path) -> PathBuf {
    path.components().map(|c| crate::vpath::fold(&c.as_os_str().to_string_lossy())).collect()
}

fn rel_to_vpath(dest: &VPath, rel: &Path) -> Result<VPath> {
    let mut path = dest.clone();
    for component in rel.components() {
        let name = component.as_os_str().to_str().ok_or_else(|| Error::Import("name is not valid text".into()))?;
        path = path.join(name)?;
    }
    Ok(path)
}

fn copy_one(drive: &Drive, source: &Path, target: &VPath, report: &mut Report) -> Result<()> {
    let _cache = crate::standins::lock(drive)?;
    // Deleted or moved away by the owner: not put back.
    if crate::removed::is_removed(drive, target) {
        report.unchanged += 1;
        return Ok(());
    }
    let src_meta = fs::metadata(source)?;
    if crate::standins::same_content(drive, target, src_meta.len(), || crate::location::content_id(source))? {
        report.unchanged += 1;
        return Ok(());
    }
    let mtime = filetime::FileTime::from_last_modification_time(&src_meta);
    let os = drive.os_path(target);
    let existed = match fs::metadata(&os) {
        Ok(meta) => {
            // Seconds only: some file systems store coarser times than the source.
            let same_time =
                filetime::FileTime::from_last_modification_time(&meta).unix_seconds() == mtime.unix_seconds();
            if !crate::standins::is_evicted(drive, target)? && meta.len() == src_meta.len() && same_time {
                report.unchanged += 1;
                return Ok(());
            }
            true
        }
        Err(_) => false,
    };
    drive.ensure_open()?;
    if let Some(parent) = os.parent() {
        fs::create_dir_all(parent)?;
    }
    let pending = tempfile::NamedTempFile::new_in(os.parent().ok_or_else(|| Error::Import("Invalid folder.".into()))?)?;
    fs::copy(source, pending.path())?;
    pending.as_file().sync_all()?;
    pending.persist(&os).map_err(|e| e.error)?;
    crate::standins::replaced(drive, target)?;
    filetime::set_file_mtime(&os, mtime)?;
    report.bytes_written += src_meta.len();
    if existed {
        report.updated += 1;
    } else {
        report.added += 1;
    }
    index_text(drive, target, report)?;
    Ok(())
}
