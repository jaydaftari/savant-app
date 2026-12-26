//! What the owner deleted, or moved away, by hand: imports and syncs don't put it back. Without
//! this, an email moved to the Trash would come back with the next full sync of the mailbox, and a
//! file renamed in the drive would be written again under its old name.
//!
//! Kept as a list of drive paths in `.savant/removed.json`. A folder covers everything inside it.
//! Putting something at a removed path by hand (moving a file back) takes that path off the list.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::SystemTime;

use crate::{Drive, Result, VPath};

fn list_file(drive: &Drive) -> PathBuf {
    drive.internal_dir().join("removed.json")
}

/// A drive's list as last read: its file, the file's modification time, and the paths.
type Read = (PathBuf, Option<SystemTime>, BTreeSet<String>);

/// The list as last read, per drive: imports ask about every file they write, and the list
/// rarely changes.
static CACHE: LazyLock<Mutex<Vec<Read>>> = LazyLock::new(|| Mutex::new(Vec::new()));

fn load(drive: &Drive) -> BTreeSet<String> {
    let file = list_file(drive);
    let modified = fs::metadata(&file).and_then(|m| m.modified()).ok();
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, _, list)) = cache.iter().find(|(f, m, _)| *f == file && *m == modified) {
        return list.clone();
    }
    let list: BTreeSet<String> = fs::read(&file)
        .ok()
        .and_then(|data| serde_json::from_slice::<Vec<String>>(&data).ok())
        .unwrap_or_default()
        .into_iter()
        .collect();
    cache.retain(|(f, _, _)| *f != file);
    cache.push((file, modified, list.clone()));
    list
}

fn save(drive: &Drive, list: &BTreeSet<String>) -> Result<()> {
    let file = list_file(drive);
    let partial = file.with_extension("json.partial");
    fs::write(&partial, serde_json::to_vec_pretty(&list.iter().collect::<Vec<_>>()).unwrap_or_default())?;
    fs::rename(&partial, &file)?;
    // Remember what was just written, so a second change within the same clock tick isn't missed.
    let modified = fs::metadata(&file).and_then(|m| m.modified()).ok();
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache.retain(|(f, _, _)| *f != file);
    cache.push((file, modified, list.clone()));
    Ok(())
}

/// Whether `path` (or a folder it's in) was removed by the owner.
pub fn is_removed(drive: &Drive, path: &VPath) -> bool {
    let list = load(drive);
    if list.is_empty() {
        return false;
    }
    let mut prefix = String::new();
    path.parts().iter().any(|part| {
        prefix.push('/');
        prefix.push_str(part);
        list.contains(&prefix)
    })
}

/// Notes that the owner removed `path`, so nothing puts it back.
pub fn mark(drive: &Drive, path: &VPath) -> Result<()> {
    let mut list = load(drive);
    let key = path.to_string();
    // A folder covers what's inside it.
    list.retain(|p| !p.starts_with(&format!("{key}/")));
    if list.insert(key) {
        save(drive, &list)?;
    }
    Ok(())
}

/// Takes `path`, and anything inside it, off the list: the owner put something there again.
pub fn unmark(drive: &Drive, path: &VPath) -> Result<()> {
    let mut list = load(drive);
    let key = path.to_string();
    let before = list.len();
    list.retain(|p| *p != key && !p.starts_with(&format!("{key}/")));
    if list.len() != before {
        save(drive, &list)?;
    }
    Ok(())
}
