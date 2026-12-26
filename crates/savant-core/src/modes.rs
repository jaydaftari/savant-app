//! How the owner keeps files: Active by default, Archive for optional searches, and Excluded
//! from every AI reader. Settings in `.savant/modes.json` apply to descendants; the nearest wins.
//! Active clears settings at and below a path, returning it to its parent's mode.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::{Access, Drive, Error, Result, VPath, activity, tools};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Active,
    Archive,
    Excluded,
}

#[derive(Clone, Serialize, Deserialize)]
struct Setting {
    path: String,
    mode: Mode,
}

type Settings = Vec<(VPath, Mode)>;
type Cached = (PathBuf, Option<(SystemTime, u64)>, Arc<Settings>);
static CACHE: LazyLock<Mutex<Vec<Cached>>> = LazyLock::new(|| Mutex::new(Vec::new()));
static WRITER: Mutex<()> = Mutex::new(());

fn file(drive: &Drive) -> PathBuf {
    drive.internal_dir().join("modes.json")
}

fn stamp(file: &PathBuf) -> Result<Option<(SystemTime, u64)>> {
    match fs::metadata(file) {
        Ok(meta) => Ok(Some((meta.modified()?, meta.len()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn load(drive: &Drive) -> Result<Arc<Settings>> {
    let file = file(drive);
    let modified = stamp(&file)?;
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, _, list)) = cache.iter().find(|(f, m, _)| *f == file && *m == modified) {
        return Ok(Arc::clone(list));
    }
    // Invalid or unreadable settings must never silently enable AI access.
    let list = if modified.is_some() {
        let settings: Vec<Setting> = serde_json::from_slice(&fs::read(&file)?)
            .map_err(|e| Error::Config(format!("Couldn't read storage modes: {e}")))?;
        settings.into_iter().map(|s| Ok((VPath::parse(&s.path)?, s.mode))).collect::<Result<Settings>>()?
    } else {
        Vec::new()
    };
    let list = Arc::new(list);
    cache.retain(|(f, _, _)| *f != file);
    cache.push((file, modified, Arc::clone(&list)));
    Ok(list)
}

fn save(drive: &Drive, list: Settings) -> Result<()> {
    let file = file(drive);
    let partial = file.with_extension("json.partial");
    let settings: Vec<_> = list.iter().map(|(path, mode)| Setting { path: path.to_string(), mode: *mode }).collect();
    let bytes = serde_json::to_vec_pretty(&settings).map_err(|e| Error::Config(e.to_string()))?;
    fs::write(&partial, bytes)?;
    fs::rename(&partial, &file)?;
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache.retain(|(f, _, _)| *f != file);
    cache.push((file.clone(), stamp(&file)?, Arc::new(list)));
    Ok(())
}

fn effective(list: &Settings, path: &VPath) -> Mode {
    list.iter()
        .filter(|(at, _)| path.starts_with_folded(at))
        .max_by_key(|(at, _)| at.parts().len())
        .map_or(Mode::Active, |(_, mode)| *mode)
}

pub fn mode_of(drive: &Drive, path: &VPath) -> Result<Mode> {
    Ok(effective(load(drive)?.as_ref(), path))
}

/// Explicit exceptions below a folder, used to avoid pruning a nearer setting in live search.
pub(crate) fn settings_below(drive: &Drive, path: &VPath) -> Result<Vec<VPath>> {
    Ok(load(drive)?.iter().filter(|(at, _)| at.starts_with_folded(path)).map(|(at, _)| at.clone()).collect())
}

/// Owner-only operation. Changes the whole selection, clearing any settings inside it.
/// Active removes the setting; a surrounding folder's setting still applies.
pub fn set_mode(drive: &Drive, path: &VPath, mode: Mode) -> Result<()> {
    drive.ensure_open()?;
    let path = tools::stat(drive, &Access::Owner, path)?.path;
    let _writer = WRITER.lock().unwrap_or_else(PoisonError::into_inner);
    let mut list = (*load(drive)?).clone();
    list.retain(|(at, _)| !at.starts_with_folded(&path));
    if mode != Mode::Active {
        list.push((path.clone(), mode));
    }
    save(drive, list)?;
    let action = match mode {
        Mode::Active => "Cleared storage settings for",
        Mode::Archive => "Archived",
        Mode::Excluded => "Excluded from AI:",
    };
    let _ = activity::record(drive, activity::Event::owner("storage_mode", format!("{action} {path}"), &[&path]));
    Ok(())
}

/// Carries explicit settings and the source's inherited mode to its new location.
pub(crate) fn relocate(drive: &Drive, from: &VPath, to: &VPath, move_file: impl FnOnce() -> Result<()>) -> Result<()> {
    let _writer = WRITER.lock().unwrap_or_else(PoisonError::into_inner);
    let mut list = (*load(drive)?).clone();
    let original = list.clone();
    let inherited = effective(&list, from);
    let mut moved = Vec::new();
    for (at, mode) in &list {
        if at.starts_with_folded(from) {
            let path = at.parts()[from.parts().len()..].iter().try_fold(to.clone(), |p, part| p.join(part))?;
            moved.push((path, *mode));
        }
    }
    list.retain(|(at, _)| !at.starts_with_folded(to));
    if inherited != Mode::Active && !moved.iter().any(|(at, _)| at == to) {
        moved.push((to.clone(), inherited));
    }
    list.extend(moved);
    // Protect both names before moving the original. A failed metadata write cannot expose it
    // at the destination, and an interrupted move leaves conservative settings at both names.
    save(drive, list.clone())?;
    if let Err(error) = move_file() {
        save(drive, original)?;
        return Err(error);
    }
    if !from.starts_with_folded(to) {
        list.retain(|(at, _)| !at.starts_with_folded(from));
    }
    save(drive, list)
}

pub(crate) fn forget(drive: &Drive, path: &VPath) -> Result<()> {
    let _writer = WRITER.lock().unwrap_or_else(PoisonError::into_inner);
    let mut list = (*load(drive)?).clone();
    list.retain(|(at, _)| !at.starts_with_folded(path));
    save(drive, list)
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct Totals {
    pub active: u64,
    pub archive: u64,
    pub excluded: u64,
}

/// Original bytes only, for the drive, a vault, a service, or a single item. No links or hidden data.
pub fn totals(drive: &Drive, scope: &VPath) -> Result<Totals> {
    let stat = tools::stat(drive, &Access::Owner, scope)?;
    let list = load(drive)?;
    let mut totals = Totals::default();
    let mut add = |path: &VPath, size| match effective(&list, path) {
        Mode::Active => totals.active += size,
        Mode::Archive => totals.archive += size,
        Mode::Excluded => totals.excluded += size,
    };
    if stat.kind == tools::Kind::File {
        add(&stat.path, stat.size.unwrap_or_default());
    } else {
        for (path, _, meta) in tools::walk(drive, &Access::Owner, &stat.path) {
            if meta.is_file() {
                add(&path, meta.len());
            }
        }
    }
    Ok(totals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_move_keeps_the_original_mode_and_removes_the_prepared_destination() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        let from = VPath::parse("/personal/private.txt").expect("path");
        let to = VPath::parse("/personal/moved.txt").expect("path");
        fs::write(drive.os_path(&from), "private").expect("write");
        set_mode(&drive, &from, Mode::Excluded).expect("exclude");
        let result = relocate(&drive, &from, &to, || Err(Error::NotAllowed("move failed".into())));
        assert!(result.is_err());
        assert_eq!(mode_of(&drive, &from).expect("source mode"), Mode::Excluded);
        assert_eq!(mode_of(&drive, &to).expect("destination mode"), Mode::Active);
    }
}
