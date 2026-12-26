//! Changes the owner makes to the drive by hand, in the app, the way they would in Finder: rename,
//! move, copy, new folder, add files from this computer, move to the Trash. AI apps can't do any
//! of this (they only add, see [`crate::notes`]); these are for the person whose drive it is.
//!
//! The drive's own bookkeeping follows along: extracted text moves or goes with its file, photos
//! are indexed again where they land, and what's moved away or trashed is remembered
//! ([`crate::removed`]) so a later import or sync doesn't put it back. Nothing is ever overwritten:
//! an item landing next to one with the same name gets a number, "Report (2).pdf". Accounts read
//! live from a service, the vaults themselves and the folders where Savant keeps each service
//! aren't changed here.

use std::fs;
use std::path::{Path, PathBuf};

use crate::ingest::{self, Report};
use crate::{Drive, Error, Result, VPath, activity, connectors, live, naming, removed};

/// Folders directly in a vault that Savant keeps for itself as well as the services' own.
const KEPT_FOLDERS: &[&str] = &["notes", "local"];

fn refuse(message: impl Into<String>) -> Error {
    Error::NotAllowed(message.into())
}

/// Every folder from the drive's top down to `path` (and `path` itself) is a real one, not a link
/// that could lead outside the drive, and none is hidden.
fn plain_path(drive: &Drive, path: &VPath) -> Result<PathBuf> {
    let mut os = drive.root().to_path_buf();
    for part in path.parts() {
        if part.starts_with('.') {
            return Err(Error::NotFound(path.to_string()));
        }
        os.push(part);
        match fs::symlink_metadata(&os) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(refuse(format!("{path} is a link to somewhere else, so Savant leaves it alone")));
            }
            Ok(_) => {}
            Err(_) => return Err(Error::NotFound(path.to_string())),
        }
    }
    Ok(os)
}

/// The folder where Savant keeps one service in a vault (`/personal/gmail`): syncs and imports
/// write there, so it isn't renamed, moved or trashed by hand.
fn kept_by_savant(path: &VPath) -> bool {
    let parts = path.parts();
    parts.len() == 2
        && (KEPT_FOLDERS.contains(&parts[1].as_str()) || connectors::all().iter().any(|c| c.id == parts[1]))
}

/// An item the owner may change, and where it is on disk.
fn changeable(drive: &Drive, path: &VPath) -> Result<PathBuf> {
    drive.ensure_open()?;
    match path.parts().len() {
        0 => return Err(refuse("That's the whole drive.")),
        1 => return Err(refuse("Vaults are renamed and deleted from their own page.")),
        _ => {}
    }
    if kept_by_savant(path) {
        return Err(refuse(format!(
            "{path} is where Savant keeps that service. To remove it, disconnect it under Connections."
        )));
    }
    if live::mount_of(drive, path).is_some() {
        return Err(refuse(format!("{path} is read live from the service: change it there.")));
    }
    plain_path(drive, path)
}

/// A folder things may be put in, and where it is on disk.
fn destination(drive: &Drive, folder: &VPath) -> Result<PathBuf> {
    drive.ensure_open()?;
    let Some(vault) = folder.parts().first() else {
        return Err(refuse("Things go inside a vault, not at the top of the drive."));
    };
    if drive.config()?.vault(vault).is_none() {
        return Err(Error::UnknownVault(vault.clone()));
    }
    if live::mount_of(drive, folder).is_some() {
        return Err(refuse(format!("{folder} is read live from the service, so nothing can be put there.")));
    }
    let os = plain_path(drive, folder)?;
    if !os.is_dir() {
        return Err(Error::NotAFolder(folder.to_string()));
    }
    Ok(os)
}

fn name_of(path: &VPath) -> Result<String> {
    path.parts().last().cloned().ok_or_else(|| refuse("That's the whole drive."))
}

/// Where the extracted text of `path` and everything inside it is kept: its own `.txt`, and, for
/// a folder, a folder of them.
fn text_of(drive: &Drive, path: &VPath) -> (PathBuf, PathBuf) {
    let file = drive.text_path(path);
    let mut dir = drive.internal_dir().join("text");
    dir.extend(path.parts());
    (file, dir)
}

fn move_text(drive: &Drive, from: &VPath, to: &VPath) -> Result<()> {
    let (old_file, old_dir) = text_of(drive, from);
    let (new_file, new_dir) = text_of(drive, to);
    for (old, new) in [(old_file, new_file), (old_dir, new_dir)] {
        if old.exists() {
            if let Some(parent) = new.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::rename(old, new)?;
        }
    }
    Ok(())
}

fn forget_text(drive: &Drive, path: &VPath) {
    let (file, dir) = text_of(drive, path);
    let _ = fs::remove_file(file);
    let _ = fs::remove_dir_all(dir);
}

/// Moves (or renames) `from` to `to`, which must be free, with its extracted text, remembering
/// that `from` was moved away.
fn relocate(drive: &Drive, from: &VPath, to: &VPath) -> Result<()> {
    let _cache = crate::standins::lock(drive)?;
    crate::albums::change(drive, from, Some(to), || {
        crate::modes::relocate(drive, from, to, || {
            crate::standins::change(drive, from, Some(to), false, || {
                fs::rename(drive.os_path(from), drive.os_path(to))?;
                Ok(())
            })
        })?;
        removed::unmark(drive, to)
    })?;
    move_text(drive, from, to)?;
    removed::mark(drive, from)?;
    removed::unmark(drive, to)?;
    // Photo search knows photos by where they are.
    let _ = crate::photos::moved(drive, from, to);
    let _ = crate::faces::moved(drive, from, to);
    Ok(())
}

/// Calls `f` with every file at or under `path` (not following links, skipping hidden ones).
fn for_each_file(drive: &Drive, path: &VPath, f: &mut dyn FnMut(&VPath)) {
    let os = drive.os_path(path);
    match fs::symlink_metadata(&os) {
        Ok(meta) if meta.is_file() => f(path),
        Ok(meta) if meta.is_dir() => {
            let Ok(entries) = fs::read_dir(&os) else { return };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                if let Ok(child) = path.join(&name) {
                    for_each_file(drive, &child, f);
                }
            }
        }
        _ => {}
    }
}

/// Renames `path` to `name` in the same folder. Refuses a name another item there already has.
pub fn rename(drive: &Drive, path: &VPath, name: &str) -> Result<VPath> {
    changeable(drive, path)?;
    let clean = naming::sanitize(name.trim(), 150);
    let clean = if crate::albums::is_album(path) && !clean.to_ascii_lowercase().ends_with(".album") {
        format!("{clean}.album")
    } else {
        clean
    };
    if name.trim().is_empty() || clean.starts_with('.') {
        return Err(refuse("Give it a name."));
    }
    let parent = path.parent().ok_or_else(|| refuse("That's the whole drive."))?;
    let to = parent.join(&clean)?;
    if to == *path {
        return Ok(to);
    }
    // A change of case only ("report" to "Report") is the same item on a Mac's disk.
    let same_item = name_of(path)?.to_lowercase() == clean.to_lowercase();
    if !same_item && fs::symlink_metadata(drive.os_path(&to)).is_ok() {
        return Err(refuse(format!("There's already something called \"{clean}\" in {parent}.")));
    }
    relocate(drive, path, &to)?;
    let _ = activity::record(drive, activity::Event::owner("rename", format!("Renamed {path} to {to}"), &[path, &to]));
    Ok(to)
}

/// Moves `path` into `folder`, keeping its name (or adding a number if that's taken).
pub fn move_into(drive: &Drive, path: &VPath, folder: &VPath) -> Result<VPath> {
    changeable(drive, path)?;
    destination(drive, folder)?;
    if path.parent().as_ref() == Some(folder) {
        return Ok(path.clone());
    }
    if folder.parts().starts_with(path.parts()) {
        return Err(refuse(format!("{path} can't go inside itself.")));
    }
    let to = ingest::unique_child(drive, folder, &name_of(path)?)?;
    relocate(drive, path, &to)?;
    let _ = activity::record(drive, activity::Event::owner("move", format!("Moved {path} to {to}"), &[path, &to]));
    Ok(to)
}

/// Copies `path` into `folder` (as "<name> (2)" when the name is taken, as in the same folder).
/// Its extracted text is copied along, and photos are indexed where they land.
pub fn copy_into(drive: &Drive, path: &VPath, folder: &VPath) -> Result<VPath> {
    let source = plain_path(drive, path)?;
    if path.parts().len() < 2 {
        return Err(refuse("Vaults can't be copied; copy what's inside instead."));
    }
    if live::mount_of(drive, path).is_some() {
        return Err(refuse(format!("{path} is read live from the service; open it to save a copy.")));
    }
    destination(drive, folder)?;
    if folder.parts().starts_with(path.parts()) {
        return Err(refuse(format!("{path} can't be copied inside itself.")));
    }
    let to = ingest::unique_child(drive, folder, &name_of(path)?)?;
    let _cache = crate::standins::lock(drive)?;
    crate::standins::change(drive, path, Some(&to), true, || copy_tree(&source, &drive.os_path(&to)))?;
    removed::unmark(drive, &to)?;
    for_each_file(drive, &to, &mut |file| {
        let Ok(relative) = file.parts().get(to.parts().len()..).map(<[String]>::to_vec).ok_or(()) else { return };
        let mut original = path.clone();
        for part in &relative {
            match original.join(part) {
                Ok(next) => original = next,
                Err(_) => return,
            }
        }
        let (from_text, to_text) = (drive.text_path(&original), drive.text_path(file));
        if from_text.exists() {
            if let Some(parent) = to_text.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::copy(&from_text, &to_text);
        }
        let _ = crate::photos::index_photo(drive, file);
        let _ = crate::faces::index_photo(drive, file);
    });
    crate::photos::copied(drive, path, &to)?;
    let _ = activity::record(drive, activity::Event::owner("copy", format!("Copied {path} to {to}"), &[path, &to]));
    Ok(to)
}

/// Copies a file or folder from this computer (outside the drive) into `folder`, and makes it
/// searchable like an import: text extracted, photos indexed. The original stays where it was.
pub fn add_from_computer(drive: &Drive, source: &Path, folder: &VPath) -> Result<VPath> {
    destination(drive, folder)?;
    let meta = fs::symlink_metadata(source).map_err(|_| Error::NotFound(source.display().to_string()))?;
    if meta.file_type().is_symlink() {
        return Err(refuse(format!("{} is a link; add what it points to instead.", source.display())));
    }
    if let Ok(real) = source.canonicalize()
        && let Ok(root) = drive.root().canonicalize()
        && real.starts_with(&root)
    {
        return Err(refuse("That's already in your drive."));
    }
    let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if name.is_empty() {
        return Err(refuse(format!("{} can't be added.", source.display())));
    }
    let to = ingest::unique_child(drive, folder, &name)?;
    copy_tree(source, &drive.os_path(&to))?;
    removed::unmark(drive, &to)?;
    let mut report = Report::default();
    for_each_file(drive, &to, &mut |file| {
        let _ = ingest::index_text(drive, file, &mut report);
    });
    let _ =
        activity::record(drive, activity::Event::owner("add_file", format!("Added {to} from this computer"), &[&to]));
    Ok(to)
}

/// A new file called `name` in `folder` holding `bytes` (with a number if the name is taken; never
/// over another file), made searchable at once.
pub fn create_file(drive: &Drive, folder: &VPath, name: &str, bytes: &[u8]) -> Result<VPath> {
    destination(drive, folder)?;
    let clean = naming::sanitize(name.trim(), 150);
    if name.trim().is_empty() || clean.starts_with('.') {
        return Err(refuse("Give the file a name."));
    }
    let to = ingest::unique_child(drive, folder, &clean)?;
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(drive.os_path(&to))?;
    std::io::Write::write_all(&mut file, bytes)?;
    file.sync_all()?;
    removed::unmark(drive, &to)?;
    let _ = ingest::index_text(drive, &to, &mut Report::default());
    let _ = activity::record(drive, activity::Event::owner("create_file", format!("Created {to}"), &[&to]));
    Ok(to)
}

/// A new, empty folder called `name` in `parent` (with a number if the name is taken).
pub fn new_folder(drive: &Drive, parent: &VPath, name: &str) -> Result<VPath> {
    destination(drive, parent)?;
    let name = if name.trim().is_empty() { "untitled folder" } else { name.trim() };
    let to = ingest::unique_child(drive, parent, name)?;
    fs::create_dir(drive.os_path(&to))?;
    removed::unmark(drive, &to)?;
    let _ = activity::record(drive, activity::Event::owner("new_folder", format!("Created folder {to}"), &[&to]));
    Ok(to)
}

/// Moves `path` to this computer's Trash, where it can still be put back, forgets its extracted
/// text, and remembers it was removed so no import or sync brings it back.
pub fn trash(drive: &Drive, path: &VPath) -> Result<()> {
    trash_with(drive, path, to_trash)
}

pub(crate) fn trash_with(drive: &Drive, path: &VPath, send: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    // Storage can remove the local copy of an account that also reads live. The connection
    // remains; this never touches the remote originals. Other live items still stay read-only.
    let os = if path.parts().len() == 3 && live::mount_of(drive, path).is_some_and(|(_, rel)| rel.is_empty()) {
        drive.ensure_open()?;
        plain_path(drive, path)?
    } else {
        changeable(drive, path)?
    };
    let _cache = crate::standins::lock(drive)?;
    crate::albums::change(drive, path, None, || crate::standins::change(drive, path, None, false, || send(&os)))?;
    forget_text(drive, path);
    let _ = crate::photos::forget(drive, path);
    let _ = crate::faces::forget(drive, path);
    removed::mark(drive, path)?;
    crate::modes::forget(drive, path)?;
    let _ = activity::record(drive, activity::Event::owner("trash", format!("Moved {path} to the Trash"), &[path]));
    Ok(())
}

#[cfg(target_os = "macos")]
fn to_trash(os: &Path) -> Result<()> {
    use trash::macos::{DeleteMethod, TrashContextExtMacos};
    // The file manager directly: asking Finder would run a script.
    let mut context = trash::TrashContext::default();
    context.set_delete_method(DeleteMethod::NsFileManager);
    context.delete(os).map_err(|e| refuse(format!("Couldn't move it to the Trash: {e}")))
}

#[cfg(not(target_os = "macos"))]
fn to_trash(os: &Path) -> Result<()> {
    trash::delete(os).map_err(|e| refuse(format!("Couldn't move it to the Recycle Bin: {e}")))
}

/// The drive path of a file or folder on this computer, if it's inside the drive (a file copied in
/// Finder from the drive's folder and pasted in the app).
pub fn in_drive(drive: &Drive, os: &Path) -> Option<VPath> {
    let real = os.canonicalize().ok()?;
    let root = drive.root().canonicalize().ok()?;
    let relative = real.strip_prefix(&root).ok()?;
    let mut path = VPath::root();
    for part in relative.components() {
        let part = part.as_os_str().to_str()?;
        if part.starts_with('.') {
            return None;
        }
        path = path.join(part).ok()?;
    }
    Some(path)
}

/// Copies a file, or a folder and everything in it, to `to`, which mustn't exist. Links and hidden
/// files (`.DS_Store`) are left out.
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)?.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            copy_tree(&entry.path(), &to.join(&name))?;
        }
    } else if meta.is_file() {
        // create_new, then copy: never onto an existing file.
        fs::OpenOptions::new().write(true).create_new(true).open(to)?;
        fs::copy(from, to)?;
        if let Ok(modified) = meta.modified() {
            let _ = filetime::set_file_mtime(to, filetime::FileTime::from_system_time(modified));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn trash_drops_stand_ins_and_cloud_chunks_survive_until_the_last_reference_is_gone() {
        use crate::{
            location::{self, ObjectStore, StandIn},
            standins,
        };
        let dir = tempfile::tempdir().unwrap();
        let drive = Drive::init(&dir.path().join("drive")).unwrap();
        let path = VPath::parse("/personal/original.pdf").unwrap();
        fs::write(drive.os_path(&path), b"unique original bytes").unwrap();
        let store = StandIn::new(&dir.path().join("bucket")).unwrap();
        location::move_to_cloud(&drive, &store, &[1; 32], &|_| {}).unwrap();
        let snapshot: serde_json::Value =
            serde_json::from_slice(&fs::read(drive.internal_dir().join("cloud.json")).unwrap()).unwrap();
        let object = snapshot["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == "personal/original.pdf")
            .unwrap()["objects"][0]["key"]
            .as_str()
            .unwrap()
            .to_owned();
        standins::configure(&drive, standins::Settings { optimize: true, limit_bytes: 0 }).unwrap();
        standins::enforce(&drive, &store, &[1; 32], None).unwrap();
        let copied = copy_into(&drive, &path, &VPath::parse("/personal").unwrap()).unwrap();
        trash_with(&drive, &path, |os| Ok(fs::rename(os, dir.path().join("trashed-first"))?)).unwrap();
        assert!(!standins::load(&drive).unwrap().evicted.contains_key(&path));
        location::push(&drive, &store, &[1; 32], &|_| {}).unwrap();
        assert!(store.get(&object).is_ok());
        assert!(standins::is_evicted(&drive, &copied).unwrap());
        trash_with(&drive, &copied, |os| Ok(fs::rename(os, dir.path().join("trashed-last"))?)).unwrap();
        assert!(store.get(&object).is_ok(), "trash itself never contacts the provider");
        location::push(&drive, &store, &[1; 32], &|_| {}).unwrap();
        assert!(matches!(store.get(&object), Err(Error::NotFound(_))));
        assert!(standins::load(&drive).unwrap().evicted.is_empty());
        let mut report = Report::default();
        ingest::store_file(&drive, &path, b"unique original bytes", None, &mut report).unwrap();
        assert_eq!(report.unchanged, 1);
        assert!(!drive.os_path(&path).exists(), "trashed originals never return during sync");
    }

    #[test]
    fn trashed_items_go_with_their_text_and_stay_gone() {
        let dir = tempfile::tempdir().unwrap();
        let drive = Drive::init(&dir.path().join("Savant")).unwrap();
        let folder = VPath::parse("/personal/trips").unwrap();
        fs::create_dir_all(drive.os_path(&folder)).unwrap();
        let file = folder.join("lisbon.pdf").unwrap();
        fs::write(drive.os_path(&file), b"%PDF-1.4").unwrap();
        let text = drive.text_path(&file);
        fs::create_dir_all(text.parent().unwrap()).unwrap();
        fs::write(&text, "Lisbon in May").unwrap();

        crate::modes::set_mode(&drive, &file, crate::modes::Mode::Excluded).unwrap();

        let album =
            crate::albums::create(&drive, &VPath::parse("/personal").unwrap(), "Trips", std::slice::from_ref(&file))
                .unwrap();

        // A stand-in for the Trash, so tests don't fill the real one.
        let bin = dir.path().join("Trash");
        fs::create_dir_all(&bin).unwrap();
        trash_with(&drive, &file, |os| Ok(fs::rename(os, bin.join("lisbon.pdf"))?)).unwrap();
        assert!(!drive.os_path(&file).exists() && bin.join("lisbon.pdf").exists());
        assert!(!text.exists(), "its searchable text goes too");
        assert!(crate::tools::ls(&drive, &crate::Access::Owner, &album).unwrap().is_empty());
        assert!(crate::albums::load(&drive, &crate::Access::Owner, &album).unwrap().items.is_empty());
        assert_eq!(crate::modes::mode_of(&drive, &file).unwrap(), crate::modes::Mode::Active);
        assert!(removed::is_removed(&drive, &file), "and an import won't bring it back");
        assert!(trash_with(&drive, &VPath::parse("/personal").unwrap(), |_| Ok(())).is_err(), "not a whole vault");
        let events = activity::recent(&drive, None, 100).unwrap();
        let trashed: Vec<_> = events.iter().filter(|event| event.tool == "trash").collect();
        assert_eq!(trashed.len(), 1);
        assert_eq!(trashed[0].actor, activity::Actor::You);
        assert_eq!(trashed[0].paths, [file.to_string()]);
        assert_eq!(trashed[0].detail, format!("Moved {file} to the Trash"));
    }
    #[test]
    fn deleting_a_stored_live_account_keeps_the_connection_and_does_not_restore_its_files() {
        use crate::live::{LiveDoc, LiveEntry, LiveHit, LiveQuery, LiveSource, Mount, MountProvider};
        use std::sync::Arc;
        struct Source;
        impl LiveSource for Source {
            fn name(&self) -> String {
                "test account".into()
            }
            fn list(&self, _: &[String]) -> Result<Vec<LiveEntry>> {
                Ok(Vec::new())
            }
            fn read(&self, _: &[String]) -> Result<LiveDoc> {
                panic!("deleting a local copy never reads the service")
            }
            fn search(&self, _: &LiveQuery) -> Result<Vec<LiveHit>> {
                Ok(Vec::new())
            }
        }
        struct Provider(VPath);
        impl MountProvider for Provider {
            fn mounts(&self, _: &Drive) -> Vec<Mount> {
                vec![Mount { at: self.0.clone(), source: Arc::new(Source) }]
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let drive = Drive::init(&dir.path().join("Savant")).unwrap();
        let account = VPath::parse("/personal/gmail/alex@example.com").unwrap();
        fs::create_dir_all(drive.os_path(&account)).unwrap();
        let file = account.join("message.md").unwrap();
        fs::write(drive.os_path(&file), "mail").unwrap();
        let text = drive.text_path(&file);
        fs::create_dir_all(text.parent().unwrap()).unwrap();
        fs::write(&text, "mail").unwrap();
        crate::modes::set_mode(&drive, &account, crate::modes::Mode::Excluded).unwrap();
        live::install(drive.root(), Arc::new(Provider(account.clone())));
        let config_before = drive.config().unwrap().to_toml().unwrap();
        let bin = dir.path().join("Trash");
        trash_with(&drive, &account, |os| Ok(fs::rename(os, &bin)?)).unwrap();
        assert!(bin.join("message.md").is_file());
        assert!(!text.exists());
        assert_eq!(drive.config().unwrap().to_toml().unwrap(), config_before);
        assert!(live::mount_of(&drive, &account).is_some());
        assert!(removed::is_removed(&drive, &file));
        assert_eq!(crate::modes::mode_of(&drive, &file).unwrap(), crate::modes::Mode::Active);
    }
}
