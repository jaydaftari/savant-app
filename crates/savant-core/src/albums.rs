//! Owner-created saved lists. An album stores references, never copies or downloads originals.
//! Readers must go through `tools::ls`: membership grants no access to the referenced files.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Read, Write};

use serde::{Deserialize, Serialize};

use crate::{Access, Drive, Error, Result, VPath, activity, location, naming, removed, standins, tools};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    #[serde(deserialize_with = "parse_path")]
    pub path: VPath,
    pub content_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Album {
    pub title: String,
    pub created: String,
    pub items: Vec<Item>,
}

fn parse_path<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<VPath, D::Error> {
    VPath::parse(&String::deserialize(d)?).map_err(serde::de::Error::custom)
}

pub fn is_album(path: &VPath) -> bool {
    path.name().is_some_and(|name| name.to_ascii_lowercase().ends_with(".album"))
}

fn problem(message: &str) -> Error {
    Error::NotAllowed(message.into())
}

fn lock(drive: &Drive) -> Result<File> {
    drive.ensure_open()?;
    let path = drive.internal_dir().join("albums.lock");
    location::no_links(drive.root(), &path)?;
    let file = File::options().create(true).truncate(false).read(true).write(true).open(path)?;
    file.lock()?;
    Ok(file)
}

/// Parse untrusted album JSON only after checking access and resolving every path component.
/// Raw manifests are not exposed as files by tools: they could contain hidden item names.
pub(crate) fn load(drive: &Drive, access: &Access, requested: &VPath) -> Result<Album> {
    let path = tools::resolve(drive, requested).ok_or_else(|| Error::NotFound(requested.to_string()))?;
    if !access.can_read_in(drive, &path) {
        return Err(Error::NotFound(requested.to_string()));
    }
    if !is_album(&path) || !drive.os_path(&path).is_file() {
        return Err(problem("Choose an album."));
    }
    let mut bytes = Vec::new();
    File::open(drive.os_path(&path))?.take(16 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err(problem("This album is too large to open."));
    }
    serde_json::from_slice(&bytes).map_err(|_| problem("This album could not be read."))
}

fn bytes(album: &Album) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(album).map_err(|_| problem("This album could not be saved."))?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err(problem("This album is too large. Save fewer files in each album."));
    }
    Ok(bytes)
}

fn save(drive: &Drive, path: &VPath, album: &Album) -> Result<()> {
    let real = tools::resolve(drive, path).ok_or_else(|| Error::NotFound(path.to_string()))?;
    if removed::is_removed(drive, &real) {
        return Err(Error::NotFound(path.to_string()));
    }
    crate::drive::write_atomic(&drive.os_path(&real), &bytes(album)?)
}

fn content_id(drive: &Drive, path: &VPath) -> Result<String> {
    // A cloud placeholder already has its content hash. Never fetch an original to save a list.
    if let Some(saved) = standins::record(drive, path)? {
        return Ok(saved.hash);
    }
    location::content_id(&drive.os_path(path))
}

fn collect(drive: &Drive, paths: &[VPath]) -> Result<Vec<Item>> {
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    for requested in paths {
        let path = tools::resolve(drive, requested).ok_or_else(|| Error::NotFound(requested.to_string()))?;
        let candidates = if drive.os_path(&path).is_dir() {
            tools::walk(drive, &Access::Owner, &path)
                .filter(|(path, _, meta)| meta.is_file() && !is_album(path))
                .map(|(path, _, _)| path)
                .collect()
        } else if is_album(&path) {
            tools::ls(drive, &Access::Owner, &path)?.into_iter().map(|entry| entry.path).collect()
        } else {
            vec![path]
        };
        for path in candidates {
            if !Access::Owner.can_read_in(drive, &path) {
                return Err(Error::NotFound(path.to_string()));
            }
            if seen.insert(path.clone()) {
                items.push(Item { content_id: content_id(drive, &path)?, path });
            }
        }
    }
    Ok(items)
}

/// Create one small JSON file. The default people folder is made on demand; other folders
/// must already exist. Names are sanitized, and collisions receive a number, never overwrite.
pub fn create(drive: &Drive, folder: &VPath, name: &str, paths: &[VPath]) -> Result<VPath> {
    let _cache = standins::lock(drive)?;
    let _lock = lock(drive)?;
    let title = naming::sanitize(name.trim().trim_end_matches(".album"), 140);
    if name.trim().is_empty() || title.is_empty() || title.starts_with('.') {
        return Err(problem("Give the album a name."));
    }
    let album = Album { title: title.clone(), created: chrono::Utc::now().to_rfc3339(), items: collect(drive, paths)? };
    if *folder == VPath::parse("/personal/people")? && tools::resolve(drive, folder).is_none() {
        if std::fs::symlink_metadata(drive.os_path(folder)).is_ok() {
            return Err(Error::NotFound(folder.to_string()));
        }
        crate::manage::new_folder(drive, &VPath::parse("/personal")?, "people")?;
    }
    let folder = tools::resolve(drive, folder).ok_or_else(|| Error::NotFound(folder.to_string()))?;
    if folder.parts().is_empty() || !drive.os_path(&folder).is_dir() || crate::live::mount_of(drive, &folder).is_some()
    {
        return Err(problem("Choose a folder in a vault."));
    }
    let vault = &folder.parts()[0];
    if drive.config()?.vault(vault).is_none() {
        return Err(Error::UnknownVault(vault.clone()));
    }
    let bytes = bytes(&album)?;
    let path = crate::ingest::unique_child(drive, &folder, &format!("{title}.album"))?;
    let mut file = File::options().write(true).create_new(true).open(drive.os_path(&path))?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    // This is an explicit owner addition, like manage::create_file, not an import.
    removed::unmark(drive, &path)?;
    let _ = activity::record(drive, activity::Event::owner("create_album", format!("Created album {path}"), &[&path]));
    Ok(path)
}

pub fn add(drive: &Drive, path: &VPath, paths: &[VPath]) -> Result<()> {
    let _cache = standins::lock(drive)?;
    let _lock = lock(drive)?;
    let mut album = load(drive, &Access::Owner, path)?;
    let mut seen: BTreeSet<_> = album.items.iter().map(|item| item.path.clone()).collect();
    for item in collect(drive, paths)? {
        if seen.insert(item.path.clone()) {
            album.items.push(item);
        }
    }
    save(drive, path, &album)
}

/// Remove references only. The originals, their modes and their cache pins stay untouched.
pub fn remove(drive: &Drive, path: &VPath, paths: &[VPath]) -> Result<()> {
    let _lock = lock(drive)?;
    let mut album = load(drive, &Access::Owner, path)?;
    album.items.retain(|item| !paths.iter().any(|path| item.path.starts_with_folded(path)));
    save(drive, path, &album)
}

/// Called around owner moves/trash while the originals cache lock is held. Prepare all edits
/// before changing the original; a failed move/trash leaves every album unchanged. Only the
/// moved path's content identity follows it, not another identical copy elsewhere in the drive.
pub(crate) fn change(
    drive: &Drive,
    from: &VPath,
    to: Option<&VPath>,
    action: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let _lock = lock(drive)?;
    let from = tools::resolve(drive, from).ok_or_else(|| Error::NotFound(from.to_string()))?;
    let from = &from;
    let to = to
        .map(|path| {
            let parent = path.parent().ok_or_else(|| problem("Choose a folder in a vault."))?;
            let parent = tools::resolve(drive, &parent).ok_or_else(|| Error::NotFound(parent.to_string()))?;
            parent.join(path.name().unwrap_or_default())
        })
        .transpose()?;
    let to = to.as_ref();
    let mut changes = Vec::new();
    let remap = |path: &VPath, to: &VPath| {
        path.parts()[from.parts().len()..].iter().try_fold(to.clone(), |parent, name| parent.join(name))
    };
    for (path, _, meta) in tools::walk(drive, &Access::Owner, &VPath::root()) {
        if !meta.is_file() || !is_album(&path) || (to.is_none() && path.starts_with(from)) {
            continue;
        }
        let mut album = match load(drive, &Access::Owner, &path) {
            Ok(album) => album,
            // Imports and AI file additions can contain arbitrary .album files. A malformed
            // list has no usable references and must not disable the owner's file manager.
            Err(Error::NotAllowed(_)) => continue,
            Err(error) => return Err(error),
        };
        let mut changed = false;
        let mut items = Vec::new();
        for mut item in album.items {
            if item.path.starts_with(from) {
                changed = true;
                let Some(to) = to else { continue };
                // Stale entries must not attach to a replacement file at the old path.
                if tools::resolve(drive, &item.path).is_none() || content_id(drive, &item.path)? != item.content_id {
                    continue;
                }
                item.path = remap(&item.path, to)?;
            }
            items.push(item);
        }
        album.items = items;
        if path == *from
            && let Some(to) = to
        {
            album.title = to.name().unwrap_or_default().trim_end_matches(".album").to_owned();
            changed = true;
        }
        if changed {
            let destination = match to {
                Some(to) if path.starts_with(from) => remap(&path, to)?,
                _ => path,
            };
            changes.push((destination, album));
        }
    }
    action()?;
    for (path, album) in changes {
        save(drive, &path, &album)?;
    }
    Ok(())
}

/// Fetch and pin the real files, with aggregate progress (including already-local originals).
/// Completed pins survive an error so retrying safely continues where it stopped.
pub fn download(drive: &Drive, path: &VPath, progress: &dyn Fn(location::Progress)) -> Result<()> {
    if drive.config()?.storage.location != crate::config::StorageLocation::Cloud {
        return Err(problem("Download originals is available when your drive is in Cloud."));
    }
    load(drive, &Access::Owner, path)?;
    let entries = tools::ls(drive, &Access::Owner, path)?;
    let mut total = location::Progress {
        files_total: entries.len() as u64,
        bytes_total: entries.iter().filter_map(|e| e.size).sum(),
        ..Default::default()
    };
    progress(total.clone());
    for entry in entries {
        standins::pin(drive, &entry.path, true, &|part| {
            let mut current = total.clone();
            current.bytes_done += part.bytes_done.min(entry.size.unwrap_or(0));
            progress(current);
        })?;
        total.files_done += 1;
        total.bytes_done += entry.size.unwrap_or(0);
        progress(total.clone());
    }
    Ok(())
}
