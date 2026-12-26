//! Local originals cache. The encrypted cloud manifest remains the source of truth; a stand-in
//! is a zero-byte regular file with its original timestamp. Text and previews are never evicted.
//! The ledger is written before eviction, so a crash cannot strand an original without its id.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

use crate::location::{self, ObjectStore, Progress, SavedFile};
use crate::{Access, Drive, Error, Result, VPath, tools};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    pub optimize: bool,
    pub limit_bytes: u64,
}
impl Default for Settings {
    fn default() -> Self {
        Self { optimize: false, limit_bytes: 10 * 1024 * 1024 * 1024 }
    }
}
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Index {
    pub settings: Settings,
    #[serde(deserialize_with = "paths_map")]
    pub evicted: BTreeMap<VPath, SavedFile>,
    #[serde(deserialize_with = "paths_set")]
    pub pins: BTreeSet<VPath>,
    #[serde(deserialize_with = "paths_map")]
    pub opened: BTreeMap<VPath, u64>,
    pub clock: u64,
}

fn problem(text: impl Into<String>) -> Error {
    Error::Import(text.into())
}

pub(crate) fn lock(drive: &Drive) -> Result<File> {
    drive.ensure_open()?;
    let path = drive.internal_dir().join("originals.lock");
    location::no_links(drive.root(), &path)?;
    let file = File::options().create(true).truncate(false).read(true).write(true).open(path)?;
    file.lock()?;
    Ok(file)
}
pub(crate) fn load(drive: &Drive) -> Result<Index> {
    let path = drive.internal_dir().join("evicted.json");
    location::no_links(drive.root(), &path)?;
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| problem("The originals index could not be read.")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Index::default()),
        Err(e) => Err(e.into()),
    }
}
fn save(drive: &Drive, index: &Index) -> Result<()> {
    drive.ensure_open()?;
    let path = drive.internal_dir().join("evicted.json");
    location::no_links(drive.root(), &path)?;
    crate::drive::write_atomic(&path, &serde_json::to_vec(index).map_err(|e| problem(e.to_string()))?)
}

pub(crate) fn record(drive: &Drive, path: &VPath) -> Result<Option<SavedFile>> {
    let os = drive.os_path(path);
    location::no_links(drive.root(), &os)?;
    let meta = match fs::symlink_metadata(os) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() || meta.len() != 0 {
        return Ok(None);
    }
    Ok(load(drive)?
        .evicted
        .remove(path)
        .filter(|saved| filetime::FileTime::from_last_modification_time(&meta).unix_seconds() == saved.modified))
}

pub fn is_evicted(drive: &Drive, path: &VPath) -> Result<bool> {
    Ok(record(drive, path)?.is_some())
}
pub fn size(drive: &Drive, path: &VPath, local_size: u64) -> u64 {
    if local_size != 0 {
        return local_size;
    }
    record(drive, path).ok().flatten().map_or(local_size, |s| s.size)
}

pub fn eligible(path: &VPath) -> bool {
    let name = path.name().unwrap_or_default();
    let ext = name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "webp"
            | "bmp"
            | "tif"
            | "tiff"
            | "heic"
            | "heif"
            | "avif"
            | "dng"
            | "cr2"
            | "cr3"
            | "nef"
            | "arw"
            | "raf"
            | "orf"
            | "rw2"
            | "mp4"
            | "mov"
            | "m4v"
            | "webm"
            | "avi"
            | "mkv"
            | "pdf"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "odt"
            | "ods"
            | "odp"
            | "pages"
            | "numbers"
            | "key"
    )
}
fn pinned(index: &Index, path: &VPath) -> bool {
    index.pins.iter().any(|pin| path.starts_with(pin))
}

#[derive(Serialize)]
pub struct Status {
    pub settings: Settings,
    pub pins: BTreeSet<VPath>,
    pub local_bytes: u64,
    pub evicted_bytes: u64,
    pub freeable_bytes: u64,
}
pub fn status(drive: &Drive) -> Result<Status> {
    let index = load(drive)?;
    let mut status = Status {
        settings: index.settings.clone(),
        pins: index.pins.clone(),
        local_bytes: 0,
        evicted_bytes: 0,
        freeable_bytes: 0,
    };
    for (path, _, meta) in tools::walk(drive, &Access::Owner, &VPath::root()) {
        if !meta.is_file() || !eligible(&path) {
            continue;
        }
        if let Some(saved) = record(drive, &path)? {
            status.evicted_bytes += saved.size;
        } else {
            status.local_bytes += meta.len();
            if !pinned(&index, &path) && location::saved_file(drive, &path)?.is_some() {
                status.freeable_bytes += meta.len();
            }
        }
    }
    status.freeable_bytes = status.freeable_bytes.min(status.local_bytes.saturating_sub(index.settings.limit_bytes));
    Ok(status)
}
pub fn configure(drive: &Drive, settings: Settings) -> Result<()> {
    let _lock = lock(drive)?;
    let mut index = load(drive)?;
    index.settings = settings;
    save(drive, &index)
}

/// Register the host's provider/keychain adapter. The core never stores a cloud key. Hosts must
/// reread location and credentials for each fetch; tests can supply an in-memory provider.
pub type FetchOriginal = fn(&Drive, &VPath, &dyn Fn(Progress)) -> Result<()>;
static FETCH: OnceLock<RwLock<Option<FetchOriginal>>> = OnceLock::new();
pub fn set_fetcher(fetch: FetchOriginal) {
    if let Ok(mut slot) = FETCH.get_or_init(|| RwLock::new(None)).write() {
        *slot = Some(fetch);
    }
}
pub fn ensure_local(drive: &Drive, path: &VPath, progress: &dyn Fn(Progress)) -> Result<()> {
    if eligible(path) && fs::metadata(drive.os_path(path))?.len() == 0 {
        check_paths(drive)?;
    }
    if is_evicted(drive, path)? {
        if drive.config()?.storage.location != crate::config::StorageLocation::Cloud {
            return Err(problem("This original needs its cloud copy. Restore it before switching to This Mac."));
        }
        let fetch = *FETCH
            .get_or_init(|| RwLock::new(None))
            .read()
            .map_err(|_| problem("Restart Savant to open this file."))?;
        fetch.ok_or_else(|| problem("Open Savant to download this original from your cloud storage."))?(
            drive, path, progress,
        )?;
    }
    if eligible(path) {
        let _lock = lock(drive)?;
        let mut index = load(drive)?;
        index.clock += 1;
        index.opened.insert(path.clone(), index.clock);
        save(drive, &index)?;
    }
    Ok(())
}

/// Fetch only after the caller has checked Access. Installation is atomic, and happens only
/// after all chunks, the complete content hash, and the still-present placeholder are verified.
pub fn fetch(
    drive: &Drive,
    path: &VPath,
    store: &dyn ObjectStore,
    key: &[u8; 32],
    progress: &dyn Fn(Progress),
) -> Result<()> {
    let _lock = lock(drive)?;
    if drive.config()?.storage.location != crate::config::StorageLocation::Cloud {
        return Ok(());
    }
    let Some(saved) = record(drive, path)? else {
        return Ok(());
    };
    let mut index = load(drive)?;
    location::fetch_saved(drive, path, &saved, store, key, progress)?;
    index.evicted.remove(path);
    index.clock += 1;
    index.opened.insert(path.clone(), index.clock);
    save(drive, &index)
}

/// Enforce the local limit after a sync or fetch. The file just opened is protected until a
/// later operation, even when it alone exceeds the budget. Pins can also exceed the budget.
pub fn enforce(drive: &Drive, store: &dyn ObjectStore, key: &[u8; 32], protect: Option<&VPath>) -> Result<u64> {
    let _lock = lock(drive)?;
    let mut index = load(drive)?;
    if drive.config()?.storage.location != crate::config::StorageLocation::Cloud || !index.settings.optimize {
        return Ok(0);
    }
    let mut candidates = Vec::new();
    let mut total = 0u64;
    for (path, _, meta) in tools::walk(drive, &Access::Owner, &VPath::root()) {
        if !meta.is_file() || !eligible(&path) || meta.len() == 0 {
            continue;
        }
        total += meta.len();
        if !pinned(&index, &path) && protect != Some(&path) {
            candidates.push((index.opened.get(&path).copied().unwrap_or(0), path, meta));
        }
    }
    candidates.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let mut freed = 0;
    for (_, path, meta) in candidates {
        if total <= index.settings.limit_bytes {
            break;
        }
        let Some(mut saved) = location::verified_file(drive, &path, store, key)? else {
            continue;
        };
        let os = drive.os_path(&path);
        location::no_links(drive.root(), &os)?;
        if crate::removed::is_removed(drive, &path) {
            continue;
        }
        saved.modified = filetime::FileTime::from_last_modification_time(&meta).unix_seconds();
        // Ledger first. An interrupted eviction with a nonempty original is harmless.
        index.evicted.insert(path.clone(), saved);
        save(drive, &index)?;
        let empty = tempfile::NamedTempFile::new_in(os.parent().ok_or_else(|| problem("Invalid folder."))?)?;
        filetime::set_file_mtime(empty.path(), filetime::FileTime::from_last_modification_time(&meta))?;
        empty.as_file().sync_all()?;
        location::no_links(drive.root(), &os)?;
        let now = fs::metadata(&os)?;
        if now.len() != meta.len() || now.modified()? != meta.modified()? {
            return Err(problem("A file changed while freeing space. Try again."));
        }
        empty.persist(&os).map_err(|e| e.error)?;
        freed += meta.len();
        total -= meta.len();
    }
    Ok(freed)
}

/// Owner pin: save the pin before downloading so concurrent cache trimming cannot evict it.
pub fn pin(drive: &Drive, requested: &VPath, keep: bool, progress: &dyn Fn(Progress)) -> Result<()> {
    let path = tools::resolve(drive, requested).ok_or_else(|| Error::NotFound(requested.to_string()))?;
    let was_kept = {
        let _lock = lock(drive)?;
        let mut index = load(drive)?;
        let was_kept = index.pins.contains(&path);
        if keep {
            index.pins.insert(path.clone());
        } else {
            index.pins.remove(&path);
        }
        save(drive, &index)?;
        was_kept
    };
    if keep && let Err(error) = materialize(drive, &path, progress) {
        if !was_kept {
            let _lock = lock(drive)?;
            let mut index = load(drive)?;
            index.pins.remove(&path);
            save(drive, &index)?;
        }
        return Err(error);
    }
    Ok(())
}
pub fn materialize(drive: &Drive, path: &VPath, progress: &dyn Fn(Progress)) -> Result<()> {
    let path = tools::resolve(drive, path).ok_or_else(|| Error::NotFound(path.to_string()))?;
    if drive.os_path(&path).is_file() {
        return ensure_local(drive, &path, progress);
    }
    for (child, _, meta) in tools::walk(drive, &Access::Owner, &path) {
        if meta.is_file() && is_evicted(drive, &child)? {
            ensure_local(drive, &child, progress)?;
        }
    }
    Ok(())
}

fn paths_map<'de, D, T>(deserializer: D) -> std::result::Result<BTreeMap<VPath, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    BTreeMap::<String, T>::deserialize(deserializer)?
        .into_iter()
        .map(|(path, value)| VPath::parse(&path).map(|p| (p, value)).map_err(serde::de::Error::custom))
        .collect()
}
fn paths_set<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<BTreeSet<VPath>, D::Error> {
    BTreeSet::<String>::deserialize(deserializer)?
        .into_iter()
        .map(|path| VPath::parse(&path).map_err(serde::de::Error::custom))
        .collect()
}

/// Until an owner operation has materialized or transferred a stand-in's ledger entry, never
/// publish a snapshot that could collect its only cloud objects. External file managers can
/// also move a placeholder without telling Savant, so fail closed in that case.
pub(crate) fn check_paths(drive: &Drive) -> Result<()> {
    for path in load(drive)?.evicted.keys() {
        if tools::resolve(drive, path).is_none() {
            return Err(problem(
                "A cloud original was moved or removed outside the originals cache. Restore its cloud copy before syncing or exporting.",
            ));
        }
    }
    Ok(())
}

pub type TrimOriginals = fn(&Drive, &VPath) -> Result<()>;
static TRIM: OnceLock<RwLock<Option<TrimOriginals>>> = OnceLock::new();
pub fn set_trimmer(trim: TrimOriginals) {
    if let Ok(mut slot) = TRIM.get_or_init(|| RwLock::new(None)).write() {
        *slot = Some(trim);
    }
}
pub(crate) fn finish_open(drive: &Drive, path: &VPath) {
    if let Ok(slot) = TRIM.get_or_init(|| RwLock::new(None)).read()
        && let Some(trim) = *slot
    {
        // Cache maintenance must never prevent opening an already available original.
        let _ = trim(drive, path);
    }
}

/// Keep the cache ledger in step with an owner operation. Stage the destination entries first:
/// if the process stops during a folder copy/move, missing entries stop the next cloud push
/// rather than allowing it to collect the only originals. The caller holds this lock through
/// its text/photo bookkeeping too.
pub(crate) fn change(
    drive: &Drive,
    from: &VPath,
    to: Option<&VPath>,
    copy: bool,
    action: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let before = load(drive)?;
    let mut after = load(drive)?;
    let remap = |path: &VPath, destination: &VPath| -> Result<VPath> {
        path.parts()[from.parts().len()..].iter().try_fold(destination.clone(), |p, name| p.join(name))
    };
    if !copy {
        after.evicted.retain(|path, _| !path.starts_with(from));
        after.pins.retain(|path| !path.starts_with(from));
        after.opened.retain(|path, _| !path.starts_with(from));
    }
    if let Some(to) = to {
        for (path, saved) in &before.evicted {
            if path.starts_with(from) && record(drive, path)?.is_some() {
                let new = remap(path, to)?;
                let mut saved = saved.clone();
                saved.path = new.to_string().trim_start_matches('/').into();
                after.evicted.insert(new, saved);
            }
        }
        for pin in before.pins.iter().filter(|p| p.starts_with(from)) {
            after.pins.insert(remap(pin, to)?);
        }
        if pinned(&before, from) {
            after.pins.insert(to.clone());
        }
        for (path, opened) in before.opened.iter().filter(|(p, _)| p.starts_with(from)) {
            after.opened.insert(remap(path, to)?, *opened);
        }
        let mut staged = load(drive)?;
        staged.evicted.extend(after.evicted.clone());
        save(drive, &staged)?;
    }
    if let Err(error) = action() {
        // A partial folder copy can contain placeholders. Keep its staged entries so a later
        // push fails closed instead of publishing those files as empty originals.
        if !copy || to.is_none_or(|p| !drive.os_path(p).exists()) {
            save(drive, &before)?;
        }
        return Err(error);
    }
    save(drive, &after)
}

/// Called under the originals lock by import writers. Missing destinations are normal.
pub(crate) fn same_content(
    drive: &Drive,
    path: &VPath,
    size: u64,
    hash: impl FnOnce() -> Result<String>,
) -> Result<bool> {
    location::no_links(drive.root(), &drive.os_path(path))?;
    if !drive.os_path(path).exists() {
        return Ok(false);
    }
    let Some(saved) = record(drive, path)? else {
        return Ok(false);
    };
    Ok(saved.size == size && saved.hash == hash()?)
}

/// Write first, then drop an old stand-in entry before indexing the replacement (including an
/// empty replacement). On failure the previous ledger remains available for cloud recovery.
pub(crate) fn replaced(drive: &Drive, path: &VPath) -> Result<()> {
    let mut index = load(drive)?;
    if index.evicted.remove(path).is_some() {
        save(drive, &index)?;
    }
    Ok(())
}
