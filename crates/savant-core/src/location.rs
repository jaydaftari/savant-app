//! Owner-only portability: encrypted object storage and passphrase-protected drive exports.
//! Never exposed as an AI app tool. Originals use the permission-aware tool walker; only the
//! explicitly listed bookkeeping below is included from `.savant`. Keys belong to the caller.
//! Cloud files are immutable 4 MiB chunks. Publishing the encrypted manifest is the commit point:
//! previous chunks survive until the new manifest and all its objects have been verified.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use chrono::{Datelike, Timelike};
use ring::{
    aead, digest, hkdf, hmac, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};

use crate::{Access, Drive, Error, Result, VPath, config::StorageLocation, drive::write_atomic, tools};

const CHUNK: usize = 4 * 1024 * 1024;
const MANIFEST: &str = "a4cf2f70f6594e100d4f47d230cd067b66a7c2680dc083b99e7f96df0c548508";
const EXPORT_MAGIC: &[u8; 8] = b"SAVANT01";
const INTERNAL_FILES: &[&str] = &["config.toml", "removed.json", "activity.jsonl"];
const DEVICE_HEAD: &str = "78e9cdd6025a4bad9189248d72e7baae";
const INTERNAL_FOLDERS: &[&str] = &["chats", "state", "previews"];

fn problem(message: impl Into<String>) -> Error {
    Error::Import(message.into())
}
fn json_error(e: impl std::fmt::Display) -> Error {
    problem(format!("Could not read the drive copy: {e}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Object {
    pub key: String,
    pub size: u64,
    /// SHA-256 of the stored (encrypted) bytes.
    pub hash: String,
}

/// A dedicated bucket for one drive. Writes replace one whole object, never a partial object.
/// Implementations must return errors for incomplete listings; a missing key is `NotFound`.
pub trait ObjectStore {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<()>;
    /// Upload and check the provider's receipt before publishing a reference to these bytes.
    /// Local providers compare their own stored hash; network providers override this to
    /// validate the upload response without downloading the object.
    fn put_verified(&self, key: &str, bytes: &[u8]) -> Result<()> {
        self.put(key, bytes)?;
        if self.list(key)?.iter().any(|stored| *stored == object(key, bytes)) {
            Ok(())
        } else {
            Err(problem("The cloud copy could not be verified. Your drive has not been moved."))
        }
    }
    fn get(&self, key: &str) -> Result<Vec<u8>>;
    /// Metadata only when available. An empty hash means the provider did not supply SHA-256.
    /// Never use an empty hash as proof of content integrity.
    fn inventory(&self, prefix: &str) -> Result<Vec<Object>> {
        self.list(prefix)
    }
    fn list(&self, prefix: &str) -> Result<Vec<Object>>;
    fn delete(&self, key: &str) -> Result<()>;
}

/// A local bucket stand-in; no cloud account or network service is used yet.
pub struct StandIn {
    root: PathBuf,
}
impl StandIn {
    pub fn new(root: &Path) -> Result<Self> {
        fs::create_dir_all(root)?;
        no_links(root, root)?;
        Ok(Self { root: root.to_owned() })
    }
    fn path(&self, key: &str) -> Result<PathBuf> {
        if key.len() != 64 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(problem("The cloud object name is invalid."));
        }
        let path = VPath::root().join(key)?.to_os(&self.root);
        no_links(&self.root, &path)?;
        Ok(path)
    }
}
impl ObjectStore for StandIn {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<()> {
        // Atomic whole-object replacement is a bucket PUT, not a drive rename/move.
        write_atomic(&self.path(key)?, bytes)
    }
    fn put_verified(&self, key: &str, bytes: &[u8]) -> Result<()> {
        self.put(key, bytes)?;
        // This provider owns the local file, so its receipt is a hash of the stored bytes.
        if object(key, &fs::read(self.path(key)?)?) != object(key, bytes) {
            return Err(problem("The cloud copy could not be verified. Your drive has not been moved."));
        }
        Ok(())
    }
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        match fs::read(self.path(key)?) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Error::NotFound(key.into())),
            other => Ok(other?),
        }
    }
    fn list(&self, prefix: &str) -> Result<Vec<Object>> {
        no_links(&self.root, &self.root)?;
        let mut objects = Vec::new();
        for item in fs::read_dir(&self.root)? {
            let item = item?;
            let name = item.file_name().to_string_lossy().into_owned();
            if name.contains('.') {
                continue;
            } // Interrupted atomic PUTs aren't objects.
            let path = self.path(&name)?;
            if name.starts_with(prefix) {
                let bytes = fs::read(path)?;
                objects.push(object(&name, &bytes));
            }
        }
        objects.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(objects)
    }
    fn delete(&self, key: &str) -> Result<()> {
        match fs::remove_file(self.path(key)?) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Progress {
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SavedFile {
    pub path: String,
    pub size: u64,
    pub modified: i64,
    pub hash: String,
    pub directory: bool,
    pub objects: Vec<Object>,
    #[serde(default)]
    pub text: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    synced: String,
    files: Vec<SavedFile>,
    #[serde(default)]
    changes: BTreeMap<String, Vec<Change>>,
}

pub fn new_key() -> Result<[u8; 32]> {
    random()
}
pub fn new_drive_id() -> Result<String> {
    Ok(hex(&random::<16>()?))
}
pub fn recovery_key(key: &[u8; 32]) -> String {
    hex(key).as_bytes().chunks(8).map(|s| String::from_utf8_lossy(s).into_owned()).collect::<Vec<_>>().join("-")
}
pub fn parse_recovery_key(text: &str) -> Result<[u8; 32]> {
    let digits: String = text.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    if digits.len() != 64 || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(problem("The recovery key must have 64 hex digits."));
    }
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digits[i * 2..i * 2 + 2], 16).map_err(json_error)?;
    }
    Ok(key)
}

pub fn last_synced(drive: &Drive) -> Result<Option<String>> {
    let path = drive.internal_dir().join("cloud.json");
    no_links(drive.root(), &path)?;
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice::<Manifest>(&bytes).map_err(json_error)?.synced)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Push a complete snapshot, reusing unchanged chunks and deleting unreferenced objects only
/// after verification. Hash every file even if its size and timestamp are unchanged.
pub fn push(drive: &Drive, store: &dyn ObjectStore, key: &[u8; 32], progress: &dyn Fn(Progress)) -> Result<()> {
    if !store.inventory(DEVICE_HEAD)?.is_empty() {
        return sync(drive, store, key, progress);
    }
    drive.ensure_open()?;
    let _lock = crate::standins::lock(drive)?;
    crate::standins::check_paths(drive)?;
    // Authenticate an existing bucket before writing anything (especially with a wrong key).
    let previous = remote_manifest(store, key)?;
    let manifest = snapshot(drive, store, key, previous.as_ref(), progress)?;
    let encryption_key = derive_key(key, b"encryption")?;
    let encrypted = seal(&encryption_key, MANIFEST.as_bytes(), &serde_json::to_vec(&manifest).map_err(json_error)?)?;
    store.put_verified(MANIFEST, &encrypted)?;
    let keep: BTreeSet<_> =
        manifest.files.iter().flat_map(|f| &f.objects).map(|o| o.key.as_str()).chain([MANIFEST]).collect();
    for o in store.inventory("")? {
        if !keep.contains(o.key.as_str()) && !crate::pairing::is_object(&o.key) {
            store.delete(&o.key)?;
        }
    }
    drive.ensure_open()?;
    let local = drive.internal_dir().join("cloud.json");
    no_links(drive.root(), &local)?;
    write_atomic(&local, &serde_json::to_vec(&manifest).map_err(json_error)?)
}

fn snapshot(
    drive: &Drive,
    store: &dyn ObjectStore,
    key: &[u8; 32],
    previous: Option<&Manifest>,
    progress: &dyn Fn(Progress),
) -> Result<Manifest> {
    let mut previous_objects: BTreeMap<_, _> =
        previous.iter().flat_map(|m| &m.files).flat_map(|f| &f.objects).map(|o| (o.key.clone(), o.clone())).collect();
    // Device sync trusts authenticated references already seen. New uploads are checked
    // against provider receipts; incoming content is authenticated when read.
    let device_sync = previous.is_some_and(|m| m.version == 3);
    let listed: BTreeMap<_, _> = if device_sync {
        previous_objects.clone()
    } else {
        store.inventory("")?.into_iter().map(|o| (o.key.clone(), o)).collect()
    };
    let naming_key = derive_key(key, b"content names")?;
    let encryption_key = derive_key(key, b"encryption")?;
    let paths = included(drive)?;
    let mut p = totals(&paths);
    progress(p.clone());
    let mut files = Vec::new();
    let mut uploaded: BTreeMap<String, Object> = BTreeMap::new();
    for (path, os, meta) in paths {
        no_links(drive.root(), &os)?;
        if !path.starts_with(".savant/")
            && meta.is_file()
            && let Some(saved) = crate::standins::record(drive, &VPath::parse(&path)?)?
        {
            let remote = previous.as_ref().and_then(|m| {
                m.files.iter().find(|f| f.hash == saved.hash && f.size == saved.size && f.objects == saved.objects)
            });
            if !remote.is_some_and(|f| f.hash == saved.hash && f.size == saved.size && f.objects == saved.objects)
                && !previous.is_some_and(|m| m.version == 3)
            {
                return Err(problem("The cloud copy changed. Restore this original before syncing."));
            }
            p.files_done += 1;
            files.push(saved);
            progress(p.clone());
            continue;
        }
        let mut saved = SavedFile {
            path: path.clone(),
            size: 0,
            modified: filetime::FileTime::from_last_modification_time(&meta).unix_seconds(),
            hash: String::new(),
            directory: meta.is_dir(),
            objects: Vec::new(),
            text: meta.is_file() && crate::extract::is_text(&os),
        };
        let mut hash = digest::Context::new(&digest::SHA256);
        if !saved.directory {
            let mut file = File::open(&os)?;
            loop {
                let bytes = read_chunk(&mut file)?;
                if bytes.is_empty() {
                    break;
                }
                hash.update(&bytes);
                let name = hex(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &naming_key), &bytes).as_ref());
                let reused = previous_objects
                    .get(&name)
                    .filter(|o| listed.get(&name).is_some_and(|listed| metadata_matches(listed, o)));
                let stored = if let Some(o) = reused {
                    o.clone()
                } else if let Some(o) = uploaded.get(&name) {
                    o.clone()
                } else if let Some(o) = listed.get(&name) {
                    let encrypted = store.get(&name)?;
                    if metadata_matches(o, &object(&name, &encrypted))
                        && open(&encryption_key, name.as_bytes(), &encrypted).is_ok_and(|plain| plain == bytes)
                    {
                        object(&name, &encrypted)
                    } else {
                        // The authenticated local original can repair a damaged content object.
                        let encrypted = seal_content(&encryption_key, &name, &bytes)?;
                        store.put_verified(&name, &encrypted)?;
                        let repaired = object(&name, &encrypted);
                        uploaded.insert(name.clone(), repaired.clone());
                        repaired
                    }
                } else {
                    // Another device may already have uploaded the same content. Preserve its
                    // immutable envelope, including envelopes written by older Savant versions.
                    let existing = if device_sync {
                        match store.get(&name) {
                            Ok(encrypted) => Some(encrypted),
                            Err(Error::NotFound(_)) => None,
                            Err(e) => return Err(e),
                        }
                    } else {
                        None
                    };
                    let encrypted = match existing {
                        Some(encrypted)
                            if open(&encryption_key, name.as_bytes(), &encrypted).is_ok_and(|plain| plain == bytes) =>
                        {
                            encrypted
                        }
                        _ => {
                            let encrypted = seal_content(&encryption_key, &name, &bytes)?;
                            store.put_verified(&name, &encrypted)?;
                            encrypted
                        }
                    };
                    let o = object(&name, &encrypted);
                    uploaded.insert(name.clone(), o.clone());
                    o
                };
                previous_objects.insert(name, stored.clone());
                saved.objects.push(stored);
                saved.size += bytes.len() as u64;
                p.bytes_done += bytes.len() as u64;
                progress(p.clone());
            }
            // Refuse to publish a file that changed while it was being copied.
            let after = fs::metadata(&os)?;
            if after.len() != meta.len() || after.modified()? != meta.modified()? || saved.size != meta.len() {
                return Err(problem("A file changed while copying. Please sync again."));
            }
            p.files_done += 1;
        }
        saved.hash = hex(hash.finish().as_ref());
        files.push(saved);
        progress(p.clone());
    }
    Ok(Manifest { version: 2, synced: chrono::Utc::now().to_rfc3339(), files, changes: BTreeMap::new() })
}

pub fn move_to_cloud(
    drive: &Drive,
    store: &dyn ObjectStore,
    key: &[u8; 32],
    progress: &dyn Fn(Progress),
) -> Result<()> {
    push(drive, store, key, progress)?;
    let mut config = drive.config()?;
    config.storage.location = StorageLocation::Cloud;
    drive.save_config(&config)
}
/// Switch to the complete local copy without opening or contacting a provider.
pub fn use_local_copy(drive: &Drive) -> Result<()> {
    let _cache = crate::standins::lock(drive)?;
    switch_to_mac(drive)
}
fn switch_to_mac(drive: &Drive) -> Result<()> {
    require_originals(drive)?;
    let mut config = drive.config()?;
    config.storage.location = StorageLocation::Mac;
    drive.save_config(&config)
}
pub fn move_to_mac(drive: &Drive, store: &dyn ObjectStore, delete_cloud: bool) -> Result<()> {
    let _cache = crate::standins::lock(drive)?;
    switch_to_mac(drive)?;
    if delete_cloud {
        // Remove the manifest first so an interrupted deletion is never advertised as restorable.
        store.delete(MANIFEST)?;
        for o in store.inventory(DEVICE_HEAD)? {
            store.delete(&o.key)?;
        }
        for o in store.inventory("")? {
            store.delete(&o.key)?;
        }
        let local = drive.internal_dir().join("cloud.json");
        no_links(drive.root(), &local)?;
        match fs::remove_file(local) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

/// Restore into an empty folder, staging and validating the entire copy before publishing it.
/// This is an explicit owner restore, not an importer: it recreates the saved removed-path ledger
/// along with the snapshot, and never merges into or overwrites an existing drive.
pub fn pull(store: &dyn ObjectStore, key: &[u8; 32], destination: &Path, progress: &dyn Fn(Progress)) -> Result<Drive> {
    let manifest = remote_manifest(store, key)?.ok_or_else(|| problem("There is no cloud copy to restore."))?;
    let encryption_key = if manifest.version == 1 { *key } else { derive_key(key, b"encryption")? };
    let staged = staging(destination)?;
    let mut p = Progress {
        files_total: manifest.files.iter().filter(|f| !f.directory).count() as u64,
        bytes_total: manifest.files.iter().map(|f| f.size).sum(),
        ..Default::default()
    };
    progress(p.clone());
    for saved in manifest.files {
        let path = restore_path(staged.path(), &saved.path)?;
        if saved.directory {
            fs::create_dir_all(path)?;
            continue;
        }
        fs::create_dir_all(path.parent().ok_or_else(|| problem("Invalid saved folder."))?)?;
        let mut file = File::options().write(true).create_new(true).open(&path)?;
        let mut hash = digest::Context::new(&digest::SHA256);
        let mut size = 0;
        for o in saved.objects {
            let encrypted = store.get(&o.key)?;
            if object(&o.key, &encrypted) != o {
                return Err(problem("The cloud copy is damaged. Please sync again."));
            }
            let bytes = open(&encryption_key, o.key.as_bytes(), &encrypted)?;
            hash.update(&bytes);
            file.write_all(&bytes)?;
            size += bytes.len() as u64;
            p.bytes_done += bytes.len() as u64;
            progress(p.clone());
        }
        if size != saved.size || hex(hash.finish().as_ref()) != saved.hash {
            return Err(problem("The cloud file is incomplete."));
        }
        file.sync_all()?;
        filetime::set_file_mtime(&path, filetime::FileTime::from_unix_time(saved.modified, 0))?;
        p.files_done += 1;
        progress(p.clone());
    }
    publish(staged, destination)
}

/// Export a ZIP inside a versioned, chunk-encrypted envelope. The passphrase is never saved.
/// PBKDF2-HMAC-SHA256 uses a random 128-bit salt and 600,000 iterations.
pub fn export_drive(drive: &Drive, destination: &Path, passphrase: &str, progress: &dyn Fn(Progress)) -> Result<()> {
    let _cache = crate::standins::lock(drive)?;
    require_originals(drive)?;
    if passphrase.is_empty() {
        return Err(problem("Type a passphrase. Without it this export cannot be opened."));
    }
    let paths = included(drive)?;
    let mut p = totals(&paths);
    progress(p.clone());
    let mut zip = zip::ZipWriter::new(tempfile::tempfile()?);
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (path, os, meta) in paths {
        no_links(drive.root(), &os)?;
        if meta.is_dir() {
            zip.add_directory(path, options).map_err(json_error)?;
            continue;
        }
        let date: chrono::DateTime<chrono::Utc> = meta.modified()?.into();
        let stamp = zip::DateTime::from_date_and_time(
            date.year().clamp(1980, 2107) as u16,
            date.month() as u8,
            date.day() as u8,
            date.hour() as u8,
            date.minute() as u8,
            date.second() as u8,
        )
        .unwrap_or_default();
        zip.start_file(path, options.last_modified_time(stamp)).map_err(json_error)?;
        let mut file = File::open(&os)?;
        loop {
            let bytes = read_chunk(&mut file)?;
            if bytes.is_empty() {
                break;
            }
            zip.write_all(&bytes)?;
            p.bytes_done += bytes.len() as u64;
            progress(p.clone());
        }
        let after = fs::metadata(&os)?;
        if after.len() != meta.len() || after.modified()? != meta.modified()? {
            return Err(problem("A file changed during export. Please export again."));
        }
        p.files_done += 1;
        progress(p.clone());
    }
    let mut zip = zip.finish().map_err(json_error)?;
    zip.rewind()?;
    let salt = random::<16>()?;
    let key = passphrase_key(passphrase, &salt)?;
    let mut output =
        tempfile::NamedTempFile::new_in(destination.parent().ok_or_else(|| problem("Choose an export folder."))?)?;
    output.write_all(EXPORT_MAGIC)?;
    output.write_all(&salt)?;
    for index in 0u64.. {
        let bytes = read_chunk(&mut zip)?;
        let encrypted = seal(&key, &index.to_le_bytes(), &bytes)?;
        output.write_all(&(encrypted.len() as u32).to_le_bytes())?;
        output.write_all(&encrypted)?;
        if bytes.is_empty() {
            break;
        } // Authenticated end marker prevents truncation.
    }
    output.as_file().sync_all()?;
    output.persist_noclobber(destination).map_err(|e| problem(format!("Could not save the export: {}", e.error)))?;
    Ok(())
}

pub fn import_drive(source: &Path, destination: &Path, passphrase: &str, progress: &dyn Fn(Progress)) -> Result<Drive> {
    let staged = staging(destination)?;
    let mut input = File::open(source)?;
    let mut magic = [0; 8];
    input.read_exact(&mut magic)?;
    if &magic != EXPORT_MAGIC {
        return Err(problem("This is not a supported Savant export."));
    }
    let mut salt = [0; 16];
    input.read_exact(&mut salt)?;
    let key = passphrase_key(passphrase, &salt)?;
    let mut plain = tempfile::tempfile()?;
    for index in 0u64.. {
        let mut length = [0; 4];
        input.read_exact(&mut length).map_err(|_| problem("The export is incomplete."))?;
        let length = u32::from_le_bytes(length) as usize;
        if !(28..=CHUNK + 28).contains(&length) {
            return Err(problem("The export is damaged."));
        }
        let mut bytes = vec![0; length];
        input.read_exact(&mut bytes)?;
        let bytes = open(&key, &index.to_le_bytes(), &bytes)
            .map_err(|_| problem("The passphrase is wrong or the export is damaged."))?;
        if bytes.is_empty() {
            if input.read(&mut [0])? != 0 {
                return Err(problem("The export has unexpected extra data."));
            }
            break;
        }
        plain.write_all(&bytes)?;
    }
    plain.rewind()?;
    let mut zip = zip::ZipArchive::new(plain).map_err(json_error)?;
    let mut p = Progress::default();
    for i in 0..zip.len() {
        let file = zip.by_index(i).map_err(json_error)?;
        if !file.is_dir() {
            p.files_total += 1;
            p.bytes_total += file.size();
        }
    }
    progress(p.clone());
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(json_error)?;
        let path = restore_path(staged.path(), entry.name().trim_end_matches('/'))?;
        if entry.is_symlink() {
            return Err(problem("An export cannot contain links."));
        }
        if entry.is_dir() {
            fs::create_dir_all(path)?;
            continue;
        }
        fs::create_dir_all(path.parent().ok_or_else(|| problem("Invalid saved folder."))?)?;
        let mut file = File::options().write(true).create_new(true).open(&path)?;
        loop {
            let bytes = read_chunk(&mut entry)?;
            if bytes.is_empty() {
                break;
            }
            file.write_all(&bytes)?;
            p.bytes_done += bytes.len() as u64;
            progress(p.clone());
        }
        file.sync_all()?;
        if let Some(stamp) = entry.last_modified()
            && let Some(date) =
                chrono::NaiveDate::from_ymd_opt(stamp.year().into(), stamp.month().into(), stamp.day().into())
            && let Some(time) = date.and_hms_opt(stamp.hour().into(), stamp.minute().into(), stamp.second().into())
        {
            filetime::set_file_mtime(&path, filetime::FileTime::from_unix_time(time.and_utc().timestamp(), 0))?;
        }
        p.files_done += 1;
        progress(p.clone());
    }
    publish(staged, destination)
}

/// Rebuild only derived text after a restore. Never imports or rewrites an original.
pub fn rebuild_text(drive: &Drive) -> Result<crate::ingest::Report> {
    let mut report = crate::ingest::Report::default();
    crate::ingest::refresh_texts(drive, &mut report)?;
    Ok(report)
}

type Included = (String, PathBuf, fs::Metadata);
fn included(drive: &Drive) -> Result<Vec<Included>> {
    drive.ensure_open()?;
    let mut paths = Vec::new();
    // The existing walker handles all visible originals, never linked folders or remote mounts.
    for (path, os, meta) in tools::walk(drive, &Access::Owner, &VPath::root()) {
        if meta.is_dir() {
            fs::read_dir(&os)?.collect::<std::io::Result<Vec<_>>>()?;
        }
        if meta.is_file() {
            let text = drive.text_path(&path);
            no_links(drive.root(), &text)?;
            if let Ok(text_meta) = fs::symlink_metadata(&text) {
                if !text_meta.is_file() {
                    return Err(problem("Saved text is not a regular file."));
                }
                paths.push((format!(".savant/text{}.txt", path), text, text_meta));
            }
        }
        paths.push((path.to_string().trim_start_matches('/').into(), os, meta));
    }
    fs::read_dir(drive.root())?.collect::<std::io::Result<Vec<_>>>()?;
    // Explicit owner bookkeeping, not another tool walker: chats and state are flat stores.
    // Unknown hidden content (including caches, models, and any future secret file) stays out.
    add_internal(drive, "index/photos.sqlite", &mut paths)?;
    add_internal(drive, "index/faces.sqlite", &mut paths)?;
    for name in INTERNAL_FILES {
        add_internal(drive, name, &mut paths)?;
    }
    for folder in INTERNAL_FOLDERS {
        let dir = drive.internal_dir().join(folder);
        no_links(drive.root(), &dir)?;
        if !dir.exists() {
            continue;
        }
        for item in fs::read_dir(dir)? {
            let item = item?;
            let name = item.file_name().into_string().map_err(|_| problem("A saved file has an unreadable name."))?;
            if name == "text-version" || name.ends_with(".lock") || name.ends_with(".tmp") {
                continue;
            }
            let relative = VPath::root().join(folder)?.join(&name)?;
            add_internal(drive, relative.to_string().trim_start_matches('/'), &mut paths)?;
        }
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(paths)
}
fn add_internal(drive: &Drive, name: &str, paths: &mut Vec<Included>) -> Result<()> {
    let path = VPath::parse(name)?.to_os(&drive.internal_dir());
    no_links(drive.root(), &path)?;
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => paths.push((format!(".savant/{name}"), path, meta)),
        Ok(_) => return Err(problem("A saved settings or conversation file is not a regular file.")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}
fn totals(paths: &[Included]) -> Progress {
    Progress {
        files_total: paths.iter().filter(|(_, _, m)| m.is_file()).count() as u64,
        bytes_total: paths.iter().filter(|(_, _, m)| m.is_file()).map(|(_, _, m)| m.len()).sum(),
        ..Default::default()
    }
}
fn restore_path(root: &Path, name: &str) -> Result<PathBuf> {
    let path = if let Some(internal) = name.strip_prefix(".savant/") {
        let vpath = VPath::parse(internal)?;
        if vpath.to_string().trim_start_matches('/') != internal {
            return Err(problem("The copy contains an invalid private file path."));
        }
        let parts = vpath.parts();
        if !matches!(internal, "index/photos.sqlite" | "index/faces.sqlite")
            && !(parts.len() >= 2 && parts[0] == "text" && internal.ends_with(".txt"))
            && !INTERNAL_FILES.contains(&internal)
            && !(parts.len() == 2
                && INTERNAL_FOLDERS.contains(&parts[0].as_str())
                && parts[1] != "text-version"
                && !parts[1].ends_with(".lock"))
        {
            return Err(problem("The copy contains an unsupported private file."));
        }
        vpath.to_os(&root.join(".savant"))
    } else {
        let vpath = VPath::parse(name)?;
        if vpath.is_root() || vpath.to_string().trim_start_matches('/') != name {
            return Err(problem("The copy contains an invalid file path."));
        }
        vpath.to_os(root)
    };
    no_links(root, &path)?;
    Ok(path)
}
pub(crate) fn no_links(root: &Path, path: &Path) -> Result<()> {
    let relative = path.strip_prefix(root).map_err(|_| problem("The file is outside the drive folder."))?;
    let mut current = root.to_owned();
    for part in std::iter::once(None).chain(relative.components().map(Some)) {
        if let Some(part) = part {
            current.push(part);
        }
        match fs::symlink_metadata(&current) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(problem("Drive copies cannot read or write through links."));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}
fn empty(destination: &Path) -> Result<()> {
    no_links(destination, destination)?;
    if destination.exists() && fs::read_dir(destination)?.next().is_some() {
        return Err(problem("Choose an empty folder. Existing files will never be replaced."));
    }
    Ok(())
}
fn staging(destination: &Path) -> Result<tempfile::TempDir> {
    empty(destination)?;
    Ok(tempfile::tempdir_in(destination.parent().ok_or_else(|| problem("Choose a drive folder."))?)?)
}
fn publish(staged: tempfile::TempDir, destination: &Path) -> Result<Drive> {
    Drive::open(staged.path())?.config()?; // Validate before touching the destination.
    empty(destination)?;
    if destination.exists() {
        fs::remove_dir(destination)?;
    }
    fs::rename(staged.path(), destination)?;
    Drive::open(destination)
}
fn metadata_matches(listed: &Object, expected: &Object) -> bool {
    listed.key == expected.key
        && listed.size == expected.size
        && (listed.hash.is_empty() || listed.hash == expected.hash)
}

fn verify<'a>(store: &dyn ObjectStore, objects: impl IntoIterator<Item = &'a Object>) -> Result<()> {
    for expected in objects {
        if object(&expected.key, &store.get(&expected.key)?) != *expected {
            return Err(problem("The cloud copy could not be verified. Your drive has not been moved."));
        }
    }
    Ok(())
}

/// Explicit owner-requested full read check, independent of upload receipts.
pub fn verify_cloud_copy(store: &dyn ObjectStore, key: &[u8; 32]) -> Result<()> {
    let manifest = remote_manifest(store, key)?.ok_or_else(|| problem("There is no cloud copy to verify."))?;
    verify(store, manifest.files.iter().flat_map(|file| &file.objects))
}

fn remote_manifest(store: &dyn ObjectStore, key: &[u8; 32]) -> Result<Option<Manifest>> {
    let mut manifest = match store.get(MANIFEST) {
        Ok(bytes) => Some(decode_manifest(key, &bytes)?),
        Err(Error::NotFound(_)) => None,
        Err(e) => return Err(e),
    };
    for head in store.inventory(DEVICE_HEAD)? {
        let bytes = store.get(&head.key)?;
        let other: Manifest =
            serde_json::from_slice(&open(&derive_key(key, b"encryption")?, head.key.as_bytes(), &bytes)?)
                .map_err(json_error)?;
        if other.version != 3 {
            return Err(problem("This cloud copy needs a newer Savant."));
        }
        manifest = Some(match manifest {
            Some(current) => merge(current, other)?,
            None => other,
        });
    }
    Ok(manifest)
}

fn decode_manifest(key: &[u8; 32], bytes: &[u8]) -> Result<Manifest> {
    let manifest: Manifest = serde_json::from_slice(
        &open(&derive_key(key, b"encryption")?, MANIFEST.as_bytes(), bytes)
            .or_else(|_| open(key, MANIFEST.as_bytes(), bytes))?,
    )
    .map_err(json_error)?;
    if !matches!(manifest.version, 1..=3) {
        return Err(problem("This cloud copy needs a newer Savant."));
    }
    Ok(manifest)
}

/// Copy a verified snapshot between providers. The source remains available for recovery.
/// A nonempty destination must already belong to this key.
pub fn copy_provider(source: &dyn ObjectStore, destination: &dyn ObjectStore, key: &[u8; 32]) -> Result<()> {
    if !source.inventory(DEVICE_HEAD)?.is_empty() {
        remote_manifest(source, key)?.ok_or_else(|| problem("The cloud copy is missing."))?;
        if remote_manifest(destination, key)?.is_none() && !destination.inventory("")?.is_empty() {
            return Err(problem("Choose an empty bucket folder for this drive."));
        }
        // Content first, then heads. Retain every referenced revision for offline devices.
        let mut objects = source.inventory("")?;
        objects.sort_by_key(|o| o.key == MANIFEST || o.key.starts_with(DEVICE_HEAD));
        for o in objects {
            if crate::pairing::is_object(&o.key) {
                continue;
            }
            let bytes = source.get(&o.key)?;
            if !metadata_matches(&o, &object(&o.key, &bytes)) {
                return Err(problem("The cloud copy changed while copying. Try again."));
            }
            destination.put_verified(&o.key, &bytes)?;
        }
        return Ok(());
    }
    // Keep the exact authenticated manifest: a concurrent source sync must not change the
    // snapshot we publish after copying its objects.
    let manifest_bytes = source.get(MANIFEST)?;
    let manifest = decode_manifest(key, &manifest_bytes)?;
    let objects: BTreeMap<_, _> = manifest.files.iter().flat_map(|f| &f.objects).map(|o| (&o.key, o)).collect();
    if remote_manifest(destination, key)?.is_none()
        && destination.inventory("")?.iter().any(|o| !objects.contains_key(&o.key))
    {
        return Err(problem("Choose an empty bucket folder for this drive."));
    }
    // A failed earlier copy may have left a subset of these objects without a manifest.
    // They can be safely replaced while retrying; the source is still the authoritative copy.
    for o in objects.values() {
        let bytes = source.get(&o.key)?;
        if object(&o.key, &bytes) != **o {
            return Err(problem("The cloud copy is damaged. Please sync again."));
        }
        destination.put_verified(&o.key, &bytes)?;
    }
    destination.put_verified(MANIFEST, &manifest_bytes)
}

/// Explicit owner connection check; no drive contents or reusable key leave this computer.
pub fn test_connection(store: &dyn ObjectStore) -> Result<()> {
    let key = new_key()?;
    let name = hex(&random::<32>()?);
    let bytes = seal(&key, name.as_bytes(), b"Savant connection check")?;
    store.put(&name, &bytes)?;
    let checked = store.get(&name).and_then(|read| {
        if read == bytes { Ok(()) } else { Err(problem("The bucket did not return the file we sent.")) }
    });
    let deleted = store.delete(&name);
    checked.and(deleted)
}

fn derive_key(key: &[u8; 32], purpose: &[u8]) -> Result<[u8; 32]> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, b"Savant cloud v2").extract(key);
    let info = [purpose];
    let mut derived = [0; 32];
    prk.expand(&info, hkdf::HKDF_SHA256)
        .and_then(|okm| okm.fill(&mut derived))
        .map_err(|_| problem("Could not prepare the encryption key."))?;
    Ok(derived)
}

fn object(key: &str, bytes: &[u8]) -> Object {
    Object { key: key.into(), size: bytes.len() as u64, hash: sha(bytes) }
}
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn sha(bytes: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, bytes).as_ref())
}
pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new().fill(&mut bytes).map_err(|_| problem("Could not make a secure encryption key."))?;
    Ok(bytes)
}
fn cipher(key: &[u8; 32]) -> Result<aead::LessSafeKey> {
    aead::UnboundKey::new(&aead::AES_256_GCM, key)
        .map(aead::LessSafeKey::new)
        .map_err(|_| problem("The encryption key is invalid."))
}
// A content id identifies exactly one plaintext. A keyed nonce makes concurrent uploads of
// that same content byte-identical; distinct content has a distinct nonce with overwhelming
// probability. General envelopes still use fresh random nonces.
fn seal_content(key: &[u8; 32], name: &str, bytes: &[u8]) -> Result<Vec<u8>> {
    let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), name.as_bytes());
    let nonce: [u8; 12] = tag.as_ref()[..12].try_into().map_err(json_error)?;
    let mut encrypted = bytes.to_vec();
    cipher(key)?
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(name.as_bytes()),
            &mut encrypted,
        )
        .map_err(|_| problem("Could not encrypt the drive copy."))?;
    Ok([nonce.as_slice(), &encrypted].concat())
}
pub(crate) fn seal(key: &[u8; 32], context: &[u8], bytes: &[u8]) -> Result<Vec<u8>> {
    let nonce = random::<12>()?;
    let mut encrypted = bytes.to_vec();
    cipher(key)?
        .seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(context), &mut encrypted)
        .map_err(|_| problem("Could not encrypt the drive copy."))?;
    Ok([nonce.as_slice(), &encrypted].concat())
}
pub(crate) fn open(key: &[u8; 32], context: &[u8], bytes: &[u8]) -> Result<Vec<u8>> {
    let wrong = || problem("The recovery key is wrong or the cloud copy is damaged.");
    if bytes.len() < 28 {
        return Err(wrong());
    }
    let nonce: [u8; 12] = bytes[..12].try_into().map_err(|_| wrong())?;
    let mut encrypted = bytes[12..].to_vec();
    let plain = cipher(key)?
        .open_in_place(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(context), &mut encrypted)
        .map_err(|_| wrong())?;
    Ok(plain.to_vec())
}
pub(crate) fn passphrase_key(passphrase: &str, salt: &[u8]) -> Result<[u8; 32]> {
    let mut key = [0; 32];
    let rounds = NonZeroU32::new(600_000).ok_or_else(|| problem("Invalid passphrase settings."))?;
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, rounds, salt, passphrase.as_bytes(), &mut key);
    Ok(key)
}
fn read_chunk(reader: &mut impl Read) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(CHUNK);
    reader.take(CHUNK as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Small primitives shared by cloud providers. Kept here so providers use the drive's existing
/// crypto and XML dependencies; no provider can accidentally use a different hash algorithm.
pub mod provider_support {
    use super::{Result, problem};
    use quick_xml::{Reader, events::Event};
    use ring::hmac;

    pub fn sha256(bytes: &[u8]) -> String {
        super::sha(bytes)
    }
    pub fn hmac_sha256(key: &[u8], bytes: &[u8]) -> Vec<u8> {
        hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), bytes).as_ref().to_vec()
    }
    pub fn escape_xml(text: &str) -> String {
        quick_xml::escape::escape(text).into_owned()
    }
    #[derive(Default)]
    pub struct Xml {
        pub name: String,
        pub text: String,
        pub children: Vec<Xml>,
    }
    impl Xml {
        pub fn value(&self, name: &str) -> Option<&str> {
            self.children.iter().find(|n| n.name == name).map(|n| n.text.as_str())
        }
    }
    pub fn parse_xml(bytes: &[u8]) -> Result<Xml> {
        let bad = || problem("The bucket returned an unreadable response.");
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(bad());
        }
        let text = std::str::from_utf8(bytes).map_err(|_| bad())?;
        let mut reader = Reader::from_str(text);
        let mut stack = vec![Xml::default()];
        loop {
            match reader.read_event().map_err(|_| bad())? {
                Event::Start(e) => {
                    if stack.len() >= 32 {
                        return Err(bad());
                    }
                    stack.push(Xml { name: e.local_name().as_ref().to_owned(), ..Default::default() });
                }
                Event::Empty(e) => stack
                    .last_mut()
                    .ok_or_else(bad)?
                    .children
                    .push(Xml { name: e.local_name().as_ref().to_owned(), ..Default::default() }),
                Event::Text(e) => stack.last_mut().ok_or_else(bad)?.text.push_str(&e.xml10_content()),
                Event::CData(e) => stack.last_mut().ok_or_else(bad)?.text.push_str(&e.xml10_content()),
                Event::GeneralRef(e) => {
                    let reference = format!("&{};", e.xml10_content());
                    stack
                        .last_mut()
                        .ok_or_else(bad)?
                        .text
                        .push_str(&quick_xml::escape::unescape(&reference).map_err(|_| bad())?);
                }
                Event::End(_) => {
                    let child = stack.pop().ok_or_else(bad)?;
                    stack.last_mut().ok_or_else(bad)?.children.push(child);
                }
                Event::DocType(_) => return Err(bad()),
                Event::Eof => break,
                _ => {}
            }
        }
        if stack.len() != 1 || stack[0].children.len() != 1 {
            return Err(bad());
        }
        stack.pop().and_then(|mut x| x.children.pop()).ok_or_else(bad)
    }
}

fn require_originals(drive: &Drive) -> Result<()> {
    crate::standins::check_paths(drive)?;
    for (path, _, meta) in tools::walk(drive, &Access::Owner, &VPath::root()) {
        if meta.is_file() && crate::standins::is_evicted(drive, &path)? {
            return Err(problem("Download the originals before exporting or moving to This Mac."));
        }
    }
    Ok(())
}
pub(crate) fn saved_file(drive: &Drive, path: &VPath) -> Result<Option<SavedFile>> {
    let local = drive.internal_dir().join("cloud.json");
    no_links(drive.root(), &local)?;
    let bytes = match fs::read(local) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(json_error)?;
    Ok(manifest.files.into_iter().find(|f| f.path == path.to_string().trim_start_matches('/')))
}
pub(crate) fn content_id(path: &Path) -> Result<String> {
    let mut input = File::open(path)?;
    let mut hash = digest::Context::new(&digest::SHA256);
    loop {
        let bytes = read_chunk(&mut input)?;
        if bytes.is_empty() {
            break;
        }
        hash.update(&bytes);
    }
    Ok(hex(hash.finish().as_ref()))
}
pub(crate) fn verified_file(
    drive: &Drive,
    path: &VPath,
    store: &dyn ObjectStore,
    key: &[u8; 32],
) -> Result<Option<SavedFile>> {
    let os = drive.os_path(path);
    no_links(drive.root(), &os)?;
    let Some(manifest) = remote_manifest(store, key)? else {
        return Ok(None);
    };
    let Some(saved) =
        manifest.files.into_iter().find(|f| f.path == path.to_string().trim_start_matches('/') && !f.directory)
    else {
        return Ok(None);
    };
    if saved.size != fs::metadata(&os)?.len() || saved.hash != content_id(&os)? {
        return Ok(None);
    }
    verify(store, &saved.objects)?;
    Ok(Some(saved))
}
pub(crate) fn fetch_saved(
    drive: &Drive,
    path: &VPath,
    saved: &SavedFile,
    store: &dyn ObjectStore,
    key: &[u8; 32],
    progress: &dyn Fn(Progress),
) -> Result<()> {
    let os = drive.os_path(path);
    no_links(drive.root(), &os)?;
    if crate::removed::is_removed(drive, path) {
        return Err(Error::NotFound(path.to_string()));
    }
    let manifest = remote_manifest(store, key)?.ok_or_else(|| problem("The cloud copy is missing."))?;
    let remote = manifest
        .files
        .iter()
        .find(|f| f.hash == saved.hash && f.size == saved.size && f.objects == saved.objects)
        .ok_or_else(|| problem("The cloud original changed. Your local file was kept."))?;
    let encryption_key = if manifest.version == 1 { *key } else { derive_key(key, b"encryption")? };
    let mut file = tempfile::NamedTempFile::new_in(os.parent().ok_or_else(|| problem("Invalid folder."))?)?;
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut p = Progress { files_total: 1, bytes_total: saved.size, ..Default::default() };
    progress(p.clone());
    for object_info in &remote.objects {
        let encrypted = store.get(&object_info.key)?;
        if object(&object_info.key, &encrypted) != *object_info {
            return Err(problem("The cloud original is damaged."));
        }
        let bytes = open(&encryption_key, object_info.key.as_bytes(), &encrypted)?;
        hash.update(&bytes);
        file.write_all(&bytes)?;
        p.bytes_done += bytes.len() as u64;
        progress(p.clone());
    }
    if p.bytes_done != saved.size || hex(hash.finish().as_ref()) != saved.hash {
        return Err(problem("The cloud original is incomplete."));
    }
    file.as_file().sync_all()?;
    drive.ensure_open()?;
    no_links(drive.root(), &os)?;
    if crate::removed::is_removed(drive, path) || crate::standins::record(drive, path)?.is_none() {
        return Err(problem("The file changed while downloading. Your local file was kept."));
    }
    let stamp = filetime::FileTime::from_last_modification_time(&fs::metadata(&os)?);
    filetime::set_file_mtime(file.path(), stamp)?;
    file.persist(&os).map_err(|e| e.error)?;
    p.files_done = 1;
    progress(p);
    Ok(())
}

// Each device owns one encrypted head. Heads carry per-path version vectors, so simultaneous
// PUTs never overwrite another device's work. Old chunks are retained: an offline device or an
// in-flight reader may still need them. Garbage collection needs device acknowledgements.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Change {
    clock: BTreeMap<String, u64>,
    at: i64,
    device: String,
    file: Option<SavedFile>,
}
#[derive(Serialize, Deserialize)]
struct Device {
    id: String,
    name: String,
}

/// A local identity, deliberately excluded from exports and cloud snapshots.
pub fn set_device_name(drive: &Drive, name: &str) -> Result<()> {
    let mut device = device(drive)?;
    device.name = crate::naming::sanitize(name, 48);
    write_private(drive, "device.json", &device)
}
fn device(drive: &Drive) -> Result<Device> {
    let path = drive.internal_dir().join("device.json");
    no_links(drive.root(), &path)?;
    match fs::read(path) {
        Ok(bytes) => {
            let device: Device = serde_json::from_slice(&bytes).map_err(json_error)?;
            if device.id.len() != 32 || !device.id.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(problem("This Mac's device identity is damaged."));
            }
            Ok(device)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let id = new_drive_id()?;
            let device = Device { name: format!("Mac {}", &id[..6]), id };
            write_private(drive, "device.json", &device)?;
            Ok(device)
        }
        Err(e) => Err(e.into()),
    }
}
fn write_private(drive: &Drive, name: &str, value: &impl Serialize) -> Result<()> {
    drive.ensure_open()?;
    let path = VPath::parse(name)?.to_os(&drive.internal_dir());
    no_links(drive.root(), &path)?;
    write_atomic(&path, &serde_json::to_vec(value).map_err(json_error)?)
}
fn baseline(drive: &Drive) -> Result<Option<Manifest>> {
    let path = drive.internal_dir().join("cloud.json");
    no_links(drive.root(), &path)?;
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).map_err(json_error)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn seed_changes(manifest: &mut Manifest) {
    if manifest.version < 3 {
        for file in &manifest.files {
            manifest.changes.insert(
                file.path.clone(),
                vec![Change {
                    clock: BTreeMap::new(),
                    at: file.modified.saturating_mul(1_000_000_000),
                    device: "another Mac".into(),
                    file: Some(file.clone()),
                }],
            );
        }
        manifest.version = 3;
    }
}
fn dominates(a: &Change, b: &Change) -> bool {
    b.clock.iter().all(|(id, count)| a.clock.get(id).copied().unwrap_or(0) >= *count)
}
fn same_file(a: Option<&SavedFile>, b: Option<&SavedFile>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.directory == b.directory && a.hash == b.hash && a.size == b.size,
        (None, None) => true,
        _ => false,
    }
}
fn conflict_path(file: &SavedFile, device: &str, suffix: &str) -> Result<String> {
    let internal = file.path.strip_prefix(".savant/");
    let path = VPath::parse(internal.unwrap_or(&file.path))?;
    let name = path.name().unwrap_or("file");
    let (stem, ext) = name.rsplit_once('.').map_or((name, String::new()), |(s, e)| (s, format!(".{e}")));
    let name = format!(
        "{} (conflict from {}){suffix}{ext}",
        crate::naming::sanitize(stem, 100),
        crate::naming::sanitize(device, 48)
    );
    let parent = if internal.is_some() && (path.parts().len() == 1 || path.parts()[0] == "index") {
        VPath::parse("state")?
    } else {
        path.parent().unwrap_or(VPath::root())
    };
    let path = parent.join(&name)?.to_string().trim_start_matches('/').to_owned();
    Ok(if internal.is_some() { format!(".savant/{path}") } else { path })
}
fn render_changes(manifest: &mut Manifest) -> Result<()> {
    let mut files = BTreeMap::new();
    let existing = manifest.changes.clone();
    let mut conflicts = Vec::new();
    for (path, changes) in &mut manifest.changes {
        changes.sort_by(|a, b| (a.at, &a.device, &a.clock).cmp(&(b.at, &b.device, &b.clock)));
        let Some(winner) = changes.last() else { continue };
        if let Some(file) = &winner.file {
            files.insert(path.clone(), file.clone());
        }
        for change in &changes[..changes.len() - 1] {
            let Some(file) = &change.file else { continue };
            if file.directory || merged_records(path) || same_file(Some(file), winner.file.as_ref()) {
                continue;
            }
            let mut copy = file.clone();
            let mut candidate = conflict_path(file, &change.device, "")?;
            if existing.get(&candidate).is_some_and(|copies| copies.iter().any(|copy| dominates(copy, change))) {
                continue;
            }
            if existing.contains_key(&candidate) || files.contains_key(&candidate) {
                candidate = conflict_path(
                    file,
                    &change.device,
                    &format!(" {}", &sha(&serde_json::to_vec(change).map_err(json_error)?)[..12]),
                )?;
            }
            copy.path = candidate.clone();
            if existing.get(&candidate).is_some_and(|copies| copies.iter().any(|copy| dominates(copy, change))) {
                continue;
            }
            conflicts.push((candidate.clone(), Change { file: Some(copy.clone()), ..change.clone() }));
            files.insert(candidate, copy);
        }
    }
    for (path, change) in conflicts {
        manifest.changes.entry(path).or_default().push(change);
    }
    // A surviving child also keeps its folder. Empty folders still have their own version.
    let children: Vec<_> = files.values().filter(|f| !f.path.starts_with(".savant/")).cloned().collect();
    for child in children {
        let mut parent = VPath::parse(&child.path)?.parent();
        while let Some(path) = parent.filter(|p| !p.is_root()) {
            let name = path.to_string().trim_start_matches('/').to_owned();
            files.entry(name.clone()).or_insert(SavedFile {
                path: name,
                size: 0,
                modified: child.modified,
                hash: sha(&[]),
                directory: true,
                objects: vec![],
                text: false,
            });
            parent = path.parent();
        }
    }
    manifest.files = files.into_values().collect();
    Ok(())
}
fn merge(mut left: Manifest, mut right: Manifest) -> Result<Manifest> {
    seed_changes(&mut left);
    seed_changes(&mut right);
    for (path, incoming) in right.changes {
        let changes = left.changes.entry(path).or_default();
        for change in incoming {
            if changes.iter().any(|old| dominates(old, &change)) {
                continue;
            }
            changes.retain(|old| !dominates(&change, old));
            changes.push(change);
        }
    }
    left.synced = left.synced.max(right.synced);
    render_changes(&mut left)?;
    Ok(left)
}

/// Reconcile this Mac with all device heads. New originals remain stand-ins; ordinary text,
/// extracted text, previews, chats and settings are installed locally. Never invoked by AI tools.
pub fn sync(drive: &Drive, store: &dyn ObjectStore, key: &[u8; 32], progress: &dyn Fn(Progress)) -> Result<()> {
    let _lock = crate::standins::lock(drive)?;
    crate::standins::check_paths(drive)?;
    let remote = remote_manifest(store, key)?;
    let mut base = baseline(drive)?.unwrap_or(Manifest {
        version: 3,
        synced: String::new(),
        files: vec![],
        changes: BTreeMap::new(),
    });
    let migrate_encryption = base.version == 1;
    seed_changes(&mut base);
    let local = snapshot(drive, store, key, Some(&base), progress)?;
    let device = device(drive)?;
    let old: BTreeMap<_, _> = base.files.iter().map(|f| (f.path.clone(), f)).collect();
    let current: BTreeMap<_, _> = local.files.iter().map(|f| (f.path.clone(), f)).collect();
    let paths: BTreeSet<_> = old.keys().chain(current.keys()).cloned().collect();
    let next = remote
        .iter()
        .chain([&base])
        .flat_map(|m| m.changes.values())
        .flatten()
        .filter_map(|c| c.clock.get(&device.id))
        .max()
        .copied()
        .unwrap_or(0)
        + 1;
    let mut changed = base.clone();
    for path in paths {
        let file = current.get(&path).copied();
        if same_file(file, old.get(&path).copied()) && !migrate_encryption {
            continue;
        }
        let mut clock = BTreeMap::new();
        for change in base.changes.get(&path).into_iter().flatten() {
            for (id, count) in &change.clock {
                let value = clock.entry(id.clone()).or_insert(0);
                *value = (*value).max(*count);
            }
        }
        clock.insert(device.id.clone(), next);
        let at = if file.is_some() {
            let meta = fs::metadata(restore_path(drive.root(), &path)?)?;
            let stamp = filetime::FileTime::from_last_modification_time(&meta);
            stamp.unix_seconds().saturating_mul(1_000_000_000).saturating_add(i64::from(stamp.nanoseconds()))
        } else {
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(i64::MAX)
        };
        changed.changes.insert(path, vec![Change { clock, at, device: device.name.clone(), file: file.cloned() }]);
    }
    changed.synced = chrono::Utc::now().to_rfc3339();
    render_changes(&mut changed)?;
    let merged = match remote {
        Some(remote) => merge(remote, changed)?,
        None => changed,
    };
    // Authenticate and stage all incoming data before publishing or replacing local files.
    let staged = tempfile::tempdir_in(drive.internal_dir())?;
    stage_changes(store, key, &merged, Some(&local), staged.path(), progress)?;
    still_local(drive, &local)?;
    let head = format!("{DEVICE_HEAD}{}", device.id);
    let bytes =
        seal(&derive_key(key, b"encryption")?, head.as_bytes(), &serde_json::to_vec(&merged).map_err(json_error)?)?;
    store.put_verified(&head, &bytes)?;
    // Retire the old single-writer protocol after a device head is durable. Older versions
    // must reject version 3 instead of garbage-collecting heads they do not understand.
    let needs_marker = match store.get(MANIFEST) {
        Ok(bytes) => decode_manifest(key, &bytes)?.version < 3,
        Err(Error::NotFound(_)) => true,
        Err(e) => return Err(e),
    };
    if needs_marker {
        let marker = Manifest { version: 3, synced: merged.synced.clone(), files: vec![], changes: BTreeMap::new() };
        store.put_verified(
            MANIFEST,
            &seal(
                &derive_key(key, b"encryption")?,
                MANIFEST.as_bytes(),
                &serde_json::to_vec(&marker).map_err(json_error)?,
            )?,
        )?;
    }
    install_changes(drive, &local, &merged, staged.path())?;
    write_private(drive, "cloud.json", &merged)?;
    let devices: BTreeSet<_> = merged.changes.values().flatten().map(|c| c.device.as_str()).collect();
    crate::activity::record(
        drive,
        crate::activity::Event::owner(
            "cloud_sync",
            format!("Synced {} with {}", device.name, devices.into_iter().collect::<Vec<_>>().join(", ")),
            &[],
        ),
    )?;
    if let Some(id) = drive.config()?.storage.drive_id {
        crate::pairing::expire(store, &id, chrono::Utc::now().timestamp())?;
    }
    Ok(())
}

fn lightweight(saved: &SavedFile) -> bool {
    // Text originals (mail, chat exports, notes, code) are already their own searchable text.
    // Everything else, including unknown binary extensions, starts as a stand-in.
    saved.directory
        || saved.path.starts_with(".savant/")
        || saved.text
        || matches!(crate::extract::classify(Path::new(&saved.path)), crate::extract::TextKind::Plain)
}
fn merged_records(path: &str) -> bool {
    matches!(path, ".savant/activity.jsonl" | ".savant/removed.json")
}
fn record_versions<'a>(manifest: &'a Manifest, saved: &'a SavedFile) -> Vec<&'a SavedFile> {
    if merged_records(&saved.path) {
        let files: Vec<_> =
            manifest.changes.get(&saved.path).into_iter().flatten().filter_map(|c| c.file.as_ref()).collect();
        if files.len() > 1 {
            return files;
        }
    }
    vec![saved]
}
fn combine_records(store: &dyn ObjectStore, encryption_key: &[u8; 32], files: &[&SavedFile]) -> Result<Vec<u8>> {
    let mut records = BTreeSet::new();
    for saved in files {
        let mut plain = Vec::new();
        for o in &saved.objects {
            let bytes = store.get(&o.key)?;
            if object(&o.key, &bytes) != *o {
                return Err(problem("The cloud copy is damaged."));
            }
            plain.extend(open(encryption_key, o.key.as_bytes(), &bytes)?);
        }
        if plain.len() as u64 != saved.size || sha(&plain) != saved.hash {
            return Err(problem("The cloud file is incomplete."));
        }
        if saved.path.ends_with("removed.json") {
            records.extend(serde_json::from_slice::<Vec<String>>(&plain).map_err(json_error)?);
        } else {
            records.extend(String::from_utf8(plain).map_err(json_error)?.lines().map(str::to_owned));
        }
    }
    if files[0].path.ends_with("removed.json") {
        Ok(serde_json::to_vec(&records).map_err(json_error)?)
    } else {
        Ok((records.into_iter().collect::<Vec<_>>().join("\n") + "\n").into_bytes())
    }
}
fn stage_changes(
    store: &dyn ObjectStore,
    key: &[u8; 32],
    manifest: &Manifest,
    local: Option<&Manifest>,
    root: &Path,
    progress: &dyn Fn(Progress),
) -> Result<()> {
    let encryption_key = if manifest.version == 1 { *key } else { derive_key(key, b"encryption")? };
    let old: BTreeMap<_, _> = local.into_iter().flat_map(|m| &m.files).map(|f| (&f.path, f)).collect();
    let incoming: Vec<_> = manifest
        .files
        .iter()
        .filter(|f| !same_file(Some(f), old.get(&f.path).copied()) || record_versions(manifest, f).len() > 1)
        .collect();
    let mut p = Progress {
        files_total: incoming.iter().filter(|f| !f.directory).count() as u64,
        bytes_total: incoming
            .iter()
            .filter(|f| lightweight(f))
            .flat_map(|f| record_versions(manifest, f))
            .map(|f| f.size)
            .sum(),
        ..Default::default()
    };
    progress(p.clone());
    for saved in incoming {
        let path = restore_path(root, &saved.path)?;
        if saved.directory {
            fs::create_dir_all(path)?;
            continue;
        }
        fs::create_dir_all(path.parent().ok_or_else(|| problem("Invalid folder."))?)?;
        let mut file = File::options().write(true).create_new(true).open(&path)?;
        let versions = record_versions(manifest, saved);
        if versions.len() > 1 {
            file.write_all(&combine_records(store, &encryption_key, &versions)?)?;
            p.bytes_done += versions.iter().map(|f| f.size).sum::<u64>();
        } else if lightweight(saved) {
            let mut hash = digest::Context::new(&digest::SHA256);
            let mut size = 0;
            for o in &saved.objects {
                let encrypted = store.get(&o.key)?;
                if object(&o.key, &encrypted) != *o {
                    return Err(problem("The cloud copy is damaged."));
                }
                let bytes = open(&encryption_key, o.key.as_bytes(), &encrypted)?;
                hash.update(&bytes);
                file.write_all(&bytes)?;
                size += bytes.len() as u64;
                p.bytes_done += bytes.len() as u64;
                progress(p.clone());
            }
            if size != saved.size || hex(hash.finish().as_ref()) != saved.hash {
                return Err(problem("The cloud file is incomplete."));
            }
        }
        file.sync_all()?;
        filetime::set_file_mtime(&path, filetime::FileTime::from_unix_time(saved.modified, 0))?;
        p.files_done += 1;
        progress(p.clone());
    }
    Ok(())
}
fn save_standins(drive: &Drive, index: &crate::standins::Index) -> Result<()> {
    write_private(drive, "evicted.json", index)
}
fn still_local(drive: &Drive, local: &Manifest) -> Result<()> {
    let paths = included(drive)?;
    if paths.len() != local.files.len() {
        return Err(problem("A file changed while syncing. Please sync again."));
    }
    let saved: BTreeMap<_, _> = local.files.iter().map(|f| (&f.path, f)).collect();
    for (path, os, meta) in paths {
        let Some(file) = saved.get(&path) else {
            return Err(problem("A file changed while syncing. Please sync again."));
        };
        let unchanged = if meta.is_dir() {
            file.directory
        } else if !path.starts_with(".savant/")
            && let Some(record) = crate::standins::record(drive, &VPath::parse(&path)?)?
        {
            same_file(Some(file), Some(&record))
        } else {
            !file.directory && meta.len() == file.size && content_id(&os)? == file.hash
        };
        if !unchanged {
            return Err(problem("A file changed while syncing. Please sync again."));
        }
    }
    Ok(())
}
fn removed_paths(drive: &Drive) -> Result<Vec<VPath>> {
    let path = drive.internal_dir().join("removed.json");
    no_links(drive.root(), &path)?;
    match fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice::<Vec<String>>(&bytes).map_err(json_error)?.iter().map(|p| VPath::parse(p)).collect()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}
fn preserve_removals(drive: &Drive, manifest: &Manifest, previous: &[VPath]) -> Result<()> {
    // A concurrent update of removed.json must never forget another Mac's deletion. The
    // per-path tombstones are authoritative even when this Mac never had the deleted file.
    let present: BTreeSet<_> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    for path in previous {
        crate::removed::mark(drive, path)?;
    }
    for path in manifest.changes.keys().filter(|p| !p.starts_with(".savant/") && !present.contains(p.as_str())) {
        crate::removed::mark(drive, &VPath::parse(path)?)?;
    }
    Ok(())
}
fn install_changes(drive: &Drive, local: &Manifest, merged: &Manifest, staged: &Path) -> Result<()> {
    let old: BTreeMap<_, _> = local.files.iter().map(|f| (&f.path, f)).collect();
    let new: BTreeMap<_, _> = merged.files.iter().map(|f| (&f.path, f)).collect();
    let storage = drive.config()?.storage;
    let local_removed = removed_paths(drive)?;
    let mut index = crate::standins::load(drive)?;
    // Remove files first, then empty directories from deepest to shallowest. Never recursively
    // delete a folder: a concurrent new file or an untracked hidden item must survive.
    for saved in local.files.iter().rev() {
        if new.contains_key(&saved.path) {
            continue;
        }
        let path = restore_path(drive.root(), &saved.path)?;
        if saved.directory {
            match fs::remove_dir(&path) {
                Err(e) if matches!(e.kind(), std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::NotFound) => {}
                result => result?,
            }
        } else {
            if !saved.path.starts_with(".savant/") {
                let vpath = VPath::parse(&saved.path)?;
                index.evicted.remove(&vpath);
                crate::removed::mark(drive, &vpath)?;
            }
            match fs::remove_file(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                result => result?,
            }
        }
    }
    save_standins(drive, &index)?;
    for saved in &merged.files {
        if same_file(Some(saved), old.get(&saved.path).copied()) && record_versions(merged, saved).len() == 1 {
            continue;
        }
        let path = restore_path(drive.root(), &saved.path)?;
        if saved.directory {
            fs::create_dir_all(&path)?;
            continue;
        }
        if !saved.path.starts_with(".savant/") {
            let vpath = VPath::parse(&saved.path)?;
            if (crate::removed::is_removed(drive, &vpath) || local_removed.iter().any(|p| vpath.starts_with(p)))
                && !path.exists()
            {
                continue;
            }
            index.evicted.remove(&vpath);
            if !lightweight(saved) {
                index.evicted.insert(vpath, saved.clone());
            }
            // Ledger first: an interrupted installation never loses the cloud content id.
            save_standins(drive, &index)?;
        }
        fs::create_dir_all(path.parent().ok_or_else(|| problem("Invalid folder."))?)?;
        let source = restore_path(staged, &saved.path)?;
        let mut output = tempfile::NamedTempFile::new_in(path.parent().ok_or_else(|| problem("Invalid folder."))?)?;
        std::io::copy(&mut File::open(source)?, output.as_file_mut())?;
        filetime::set_file_mtime(output.path(), filetime::FileTime::from_unix_time(saved.modified, 0))?;
        output.as_file().sync_all()?;
        output.persist(&path).map_err(|e| e.error)?;
    }
    preserve_removals(drive, merged, &local_removed)?;
    // Provider choices are local to this Mac; receiving settings cannot redirect its keychain adapter.
    let mut config = drive.config()?;
    if config.storage != storage {
        config.storage = storage;
        drive.save_config(&config)?;
    }
    Ok(())
}

/// Authenticate a candidate key before replacing a keychain entry.
pub fn check_cloud_key(store: &dyn ObjectStore, key: &[u8; 32]) -> Result<()> {
    remote_manifest(store, key)?.ok_or_else(|| problem("There is no cloud copy to restore."))?;
    Ok(())
}

/// New-device setup downloads searchable data and zero-byte original placeholders, atomically.
/// The caller restores the key to its SecretStore and selects this Mac's provider settings.
pub fn pull_standins(
    store: &dyn ObjectStore,
    key: &[u8; 32],
    destination: &Path,
    progress: &dyn Fn(Progress),
) -> Result<Drive> {
    let manifest = remote_manifest(store, key)?.ok_or_else(|| problem("There is no cloud copy to restore."))?;
    if manifest.version == 1 {
        return Err(problem("Restore this older cloud copy in full, then sync it before adding another Mac."));
    }
    let staged = staging(destination)?;
    stage_changes(store, key, &manifest, None, staged.path(), progress)?;
    let drive = Drive::open(staged.path())?;
    let mut index = crate::standins::Index::default();
    for saved in &manifest.files {
        if !lightweight(saved) {
            index.evicted.insert(VPath::parse(&saved.path)?, saved.clone());
        }
    }
    save_standins(&drive, &index)?;
    preserve_removals(&drive, &manifest, &[])?;
    let mut config = drive.config()?;
    config.storage.location = StorageLocation::Cloud;
    drive.save_config(&config)?;
    write_private(&drive, "cloud.json", &manifest)?;
    publish(staged, destination)
}

#[cfg(test)]
mod verification_tests {
    use super::*;

    struct MetadataStore {
        inner: StandIn,
        reads: std::cell::RefCell<Vec<String>>,
    }
    impl ObjectStore for MetadataStore {
        fn put(&self, key: &str, bytes: &[u8]) -> Result<()> {
            self.inner.put(key, bytes)
        }
        fn put_verified(&self, key: &str, bytes: &[u8]) -> Result<()> {
            self.inner.put_verified(key, bytes)
        }
        fn get(&self, key: &str) -> Result<Vec<u8>> {
            self.reads.borrow_mut().push(key.into());
            self.inner.get(key)
        }
        fn inventory(&self, prefix: &str) -> Result<Vec<Object>> {
            Ok(self
                .inner
                .list(prefix)?
                .into_iter()
                .map(|mut object| {
                    object.hash.clear();
                    object
                })
                .collect())
        }
        fn list(&self, _: &str) -> Result<Vec<Object>> {
            panic!("a push must use metadata, not full reads")
        }
        fn delete(&self, key: &str) -> Result<()> {
            self.inner.delete(key)
        }
    }

    #[test]
    fn pushing_with_metadata_only_never_reads_back_uploads_or_unchanged_chunks() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(&tmp.path().join("drive")).expect("drive");
        fs::write(drive.root().join("personal/note.txt"), b"original").expect("original");
        let store = MetadataStore {
            inner: StandIn::new(&tmp.path().join("bucket")).expect("store"),
            reads: Default::default(),
        };
        let key = [8; 32];
        push(&drive, &store, &key, &|_| {}).expect("push");
        push(&drive, &store, &key, &|_| {}).expect("repeat push");
        assert!(store.reads.borrow().iter().all(|key| key == MANIFEST));
        verify_cloud_copy(&store, &key).expect("explicit verification");
        assert!(store.reads.borrow().iter().any(|key| key != MANIFEST));
    }

    #[test]
    fn reused_orphan_objects_keep_their_content_hash_when_listings_have_only_metadata() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(&tmp.path().join("drive")).expect("drive");
        fs::write(drive.root().join("personal/note.txt"), b"original").expect("original");
        let store = MetadataStore {
            inner: StandIn::new(&tmp.path().join("bucket")).expect("store"),
            reads: Default::default(),
        };
        let key = [8; 32];
        push(&drive, &store, &key, &|_| {}).expect("push");
        store.delete(MANIFEST).expect("simulate an unpublished snapshot");
        push(&drive, &store, &key, &|_| {}).expect("retry");
        let manifest = remote_manifest(&store, &key).expect("manifest").expect("present");
        assert!(manifest.files.iter().flat_map(|file| &file.objects).all(|object| object.hash.len() == 64));
        verify_cloud_copy(&store, &key).expect("explicit verification");
    }

    #[test]
    fn an_explicit_cloud_check_reads_content_and_detects_corruption() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(&tmp.path().join("drive")).expect("drive");
        fs::write(drive.root().join("personal/note.txt"), b"original").expect("original");
        let store = StandIn::new(&tmp.path().join("bucket")).expect("store");
        let key = [9; 32];
        push(&drive, &store, &key, &|_| {}).expect("push");
        verify_cloud_copy(&store, &key).expect("verified");
        let manifest = remote_manifest(&store, &key).expect("manifest").expect("present");
        let saved = manifest.files.iter().find(|file| file.path == "personal/note.txt").expect("file");
        store.put(&saved.objects[0].key, b"damaged").expect("damage");
        assert!(verify_cloud_copy(&store, &key).is_err());
    }
}
