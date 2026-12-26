//! Read home folders in place: searches list and read them as they are now, like a shell would.
//! Plain text is never copied. A document's text is pulled out the first time it's searched, and
//! what takes longer is made in the background and kept in `.savant`: text in pictures and scans,
//! transcripts of recordings, and photo search's entries. Every cached result is checked against
//! today's links and exclusions.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::extract::TextKind;
use crate::live::{Keep, LiveDoc, LiveEntry, LiveFound, LiveHit, LiveQuery, LiveSource, PatternQuery, Terms, Walked};
use crate::{Access, Drive, Error, Link, LinkKind, Result, VPath, tools};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub whole_mac: bool,
    #[serde(default)]
    pub owns_vault: bool,
    #[serde(default = "default_exclusions")]
    pub exclusions: Vec<String>,
}
impl Default for Settings {
    fn default() -> Self {
        Self { whole_mac: false, owns_vault: false, exclusions: default_exclusions() }
    }
}
pub fn default_exclusions() -> Vec<String> {
    [
        "Library",
        "*.photoslibrary",
        "Trash",
        "$RECYCLE.BIN",
        "node_modules",
        "target",
        "build",
        "dist",
        "cache",
        "caches",
        "__pycache__",
        "venv",
        "*.vmwarevm",
        "*.pvm",
        "*.vmdk",
        "*.vdi",
        "*.vhd",
        "*.vhdx",
        "*.img",
        "*.ova",
        "*.ovf",
        "*.qcow2",
        "*.iso",
        "*.dmg",
        "*.sparsebundle",
        "*.sparseimage",
        "*.keychain",
        "*.keychain-db",
        "*.kdbx",
        "*.1pux",
        // Certificates and private keys (not "*.key": that's also Keynote).
        "*.p12",
        "*.pfx",
        "*.pem",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

/// Fixed home-folder names, on both supported platforms. No user-supplied OS path is joined.
pub fn default_folders(home: &Path) -> Vec<PathBuf> {
    ["Desktop", "Documents", "Downloads", "Pictures", if cfg!(windows) { "Videos" } else { "Movies" }, "Music"]
        .into_iter()
        .map(|name| home.join(name))
        .filter(|p| p.is_dir())
        .collect()
}
pub fn set_enabled(drive: &Drive, enabled: bool) -> Result<()> {
    let home = std::env::home_dir().ok_or_else(|| Error::Config("Couldn't find your home folder".into()))?;
    configure(drive, enabled, &default_folders(&home), &crate::links::installed_browsers())
}

/// The supplied locations come from the OS, or a native folder picker. Also used with a fake
/// home and browser profiles in tests, without reaching the person's real files.
pub fn configure(
    drive: &Drive,
    enabled: bool,
    folders: &[PathBuf],
    browsers: &[(String, String, PathBuf)],
) -> Result<()> {
    let writer = writer(drive);
    let _guard = writer.lock().map_err(sql)?;
    let mut config = drive.config()?;
    if enabled == config.reading.whole_mac {
        return Ok(());
    }
    if enabled {
        if config.retired_vaults.iter().any(|id| crate::vpath::fold(id) == "mac")
            || config
                .vaults
                .iter()
                .any(|v| crate::vpath::fold(&v.id) == "mac" && (v.id != "mac" || !config.reading.owns_vault))
        {
            return Err(Error::Config(
                "This drive already uses, or previously used, the folder name mac for another vault.".into(),
            ));
        }
        if config.vault("mac").is_none() {
            // An old grant for all existing vaults must not silently grant this new vault.
            let old: Vec<_> = config.vaults.iter().map(|v| format!("/{}", v.id)).collect();
            for client in &mut config.clients {
                if client.allow.iter().any(|p| VPath::parse(p).is_ok_and(|p| p == VPath::root())) {
                    client.allow.retain(|p| !VPath::parse(p).is_ok_and(|p| p == VPath::root()));
                    client.allow.extend(old.clone());
                }
            }
            config.vaults.push(crate::VaultDef {
                id: "mac".into(),
                name: if cfg!(windows) { "This PC" } else { "This Mac" }.into(),
                isolated: false,
                icon: Some("laptop".into()),
                description: "Folders read where they are; nothing copied or moved".into(),
            });
            fs::create_dir_all(drive.os_path(&VPath::parse("/mac")?))?;
        }
        config.reading.whole_mac = true;
        config.reading.owns_vault = true;
        for folder in folders {
            let name = crate::naming::sanitize(&folder.file_name().unwrap_or_default().to_string_lossy(), 100);
            let link = Link {
                kind: LinkKind::Folder,
                vault: "mac".into(),
                name,
                path: folder.to_string_lossy().into_owned(),
                browser: None,
            };
            // Existing overlapping links remain in their original vault, never duplicated.
            if let Ok(link) = crate::links::checked(drive, &config, link) {
                config.links.push(link);
            }
        }
        for (browser, _, profile) in browsers {
            let link = Link {
                kind: LinkKind::Browser,
                vault: "mac".into(),
                name: "this computer".into(),
                path: profile.to_string_lossy().into_owned(),
                browser: Some(browser.clone()),
            };
            if let Ok(link) = crate::links::checked(drive, &config, link) {
                config.links.push(link);
            }
        }
    } else {
        config.reading.whole_mac = false;
        config.links.retain(|l| l.vault != "mac");
    }
    drive.save_config(&config)?;
    prune(drive)?;
    Ok(())
}

pub fn set_exclusions(drive: &Drive, exclusions: Vec<String>) -> Result<()> {
    for pattern in &exclusions {
        tools::compile_glob(pattern)?;
    }
    let writer = writer(drive);
    let _guard = writer.lock().map_err(sql)?;
    let mut config = drive.config()?;
    config.reading.exclusions = exclusions;
    drive.save_config(&config)?;
    prune(drive)
}

fn sql(e: impl std::fmt::Display) -> Error {
    Error::Config(format!("Couldn't read the folder index: {e}"))
}
/// Derived text for linked originals has its own hidden namespace: an original saved in the
/// drive at the same virtual path must never share its text cache.
pub fn text_path(drive: &Drive, path: &VPath) -> PathBuf {
    let mut file = path.to_os(&drive.internal_dir().join("text").join(".linked"));
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(".txt");
    file.set_file_name(name);
    file
}

fn db_path(drive: &Drive) -> PathBuf {
    drive.internal_dir().join("whole-mac.sqlite")
}
fn open(drive: &Drive) -> Result<Connection> {
    drive.ensure_open()?;
    crate::location::no_links(drive.root(), &db_path(drive))?;
    let db = Connection::open(db_path(drive)).map_err(sql)?;
    db.busy_timeout(std::time::Duration::from_secs(10)).map_err(sql)?;
    // Searches read while the background writes: neither waits for the other.
    db.pragma_update(None, "journal_mode", "WAL").map_err(sql)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS files (path TEXT PRIMARY KEY, mount TEXT NOT NULL, stamp TEXT NOT NULL, size INTEGER NOT NULL, text_state INTEGER NOT NULL); CREATE TABLE IF NOT EXISTS scans (mount TEXT PRIMARY KEY, at TEXT NOT NULL);").map_err(sql)?;
    Ok(db)
}
pub(crate) fn stamp(path: &Path) -> Option<String> {
    let m = fs::symlink_metadata(path).ok()?;
    if !m.is_file() && !m.is_dir() {
        return None;
    }
    Some(format!(
        "{}:{}:{:?}",
        if m.is_file() { "f" } else { "d" },
        m.len(),
        m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?
    ))
}

pub(crate) fn source(
    drive: &Drive,
    link: &Link,
    config: &crate::Config,
    root: PathBuf,
    inner: Arc<dyn LiveSource>,
) -> Arc<dyn LiveSource> {
    Arc::new(Folder {
        drive: drive.clone(),
        at: link.mount_path().expect("validated mount"),
        root_id: crate::links::FileId::of(&root),
        root,
        inner,
        whole: config.reading.whole_mac || link.vault == "mac",
        exclusions: if config.reading.whole_mac || link.vault == "mac" {
            config
                .reading
                .exclusions
                .iter()
                .map(|p| (p.clone(), tools::compile_glob(p).expect("validated exclusion")))
                .collect()
        } else {
            Vec::new()
        },
    })
}
struct Folder {
    drive: Drive,
    at: VPath,
    root: PathBuf,
    root_id: Option<crate::links::FileId>,
    inner: Arc<dyn LiveSource>,
    whole: bool,
    exclusions: Vec<(String, globset::GlobMatcher)>,
}
impl Folder {
    fn allowed(&self, rel: &[String]) -> bool {
        if !fs::symlink_metadata(&self.root).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
            || crate::links::FileId::of(&self.root) != self.root_id
        {
            return false;
        }
        if rel.iter().try_fold(self.at.clone(), |p, s| p.join(s)).is_err() {
            return false;
        }
        // Hidden components, including a hidden linked root, are never opt-in.
        if rel.iter().any(|s| s.starts_with('.'))
            || (self.whole && self.root.components().any(|s| s.as_os_str().to_string_lossy().starts_with('.')))
        {
            return false;
        }
        let Ok(relative) = rel.iter().try_fold(VPath::root(), |p, s| p.join(s)) else {
            return false;
        };
        let full = relative.to_os(&self.root);
        for (pattern, glob) in &self.exclusions {
            if pattern.contains(['/', '\\']) {
                let expanded = crate::links::expand(pattern);
                if full.ancestors().any(|p| p == expanded || glob.is_match(p)) {
                    return false;
                }
            } else if full.components().any(|p| glob.is_match(p.as_os_str())) {
                return false;
            }
        }
        true
    }
    /// [`allowed`](Self::allowed) for one more name below a folder a walk already let in: the
    /// root was checked once, so only this name and the exclusions it could match are left.
    fn allowed_below(&self, rel: &[String], os: &Path) -> bool {
        let Some(name) = rel.last() else {
            return true;
        };
        if name.starts_with('.') || VPath::root().join(name).is_err() {
            return false;
        }
        !self.exclusions.iter().any(|(pattern, glob)| {
            if pattern.contains(['/', '\\']) {
                os == crate::links::expand(pattern) || glob.is_match(os)
            } else {
                glob.is_match(name)
            }
        })
    }
    fn checked(&self, rel: &[String]) -> Result<Vec<String>> {
        if !self.allowed(rel) {
            return Err(Error::NotFound(rel.join("/")));
        }
        let real = self.inner.real_names(rel).ok_or_else(|| Error::NotFound(rel.join("/")))?;
        if !self.allowed(&real) {
            return Err(Error::NotFound(rel.join("/")));
        }
        Ok(real)
    }
    fn path(&self, rel: &[String]) -> Result<VPath> {
        rel.iter().try_fold(self.at.clone(), |p, s| p.join(s))
    }
    fn cached(&self, rel: &[String]) -> Option<LiveDoc> {
        if !db_path(&self.drive).is_file() {
            return None;
        }
        let os = self.inner.local_file(rel)?;
        let path = self.path(rel).ok()?;
        let db = open(&self.drive).ok()?;
        let saved: String =
            db.query_row("SELECT stamp FROM files WHERE path=?1", [path.to_string()], |r| r.get(0)).ok()?;
        if Some(saved) != stamp(&os) {
            return None;
        }
        let text = fs::read_to_string(text_path(&self.drive, &path)).ok()?;
        let entry = self.inner.stat(rel).ok()?;
        Some(LiveDoc {
            headers: crate::frontmatter::parse(&text).map(|(h, _)| h).unwrap_or_default(),
            text,
            size: entry.size,
            modified: entry.modified,
            file_type: Some(tools::mime_type(&os).into()),
            ..Default::default()
        })
    }
    fn find(&self, within: &[String], limit: usize, matches: impl Fn(&str) -> bool) -> Result<LiveFound> {
        self.checked(within)?;
        let mut out = LiveFound::default();
        if !db_path(&self.drive).exists() {
            out.stopped_early = true;
            return Ok(out);
        }
        let db = open(&self.drive)?;
        let mut rows = db.prepare("SELECT path FROM files WHERE mount=?1 ORDER BY path").map_err(sql)?;
        for path in rows.query_map([self.at.to_string()], |r| r.get::<_, String>(0)).map_err(sql)? {
            let path = VPath::parse(&path.map_err(sql)?)?;
            let rel = &path.parts()[self.at.parts().len()..];
            if !rel.starts_with(within) || self.checked(rel).is_err() {
                continue;
            }
            let Some(doc) = self.cached(rel) else {
                continue;
            };
            if matches(&doc.text) {
                if out.hits.len() == limit {
                    out.stopped_early = true;
                    break;
                }
                out.hits.push(LiveHit { rel: rel.to_vec(), text: Some(doc.text) });
            }
        }
        Ok(out)
    }
}
impl LiveSource for Folder {
    fn name(&self) -> String {
        self.inner.name()
    }
    fn cacheable(&self) -> bool {
        false
    }
    fn real_names(&self, rel: &[String]) -> Option<Vec<String>> {
        self.checked(rel).ok()
    }
    fn local_file(&self, rel: &[String]) -> Option<PathBuf> {
        self.inner.local_file(&self.checked(rel).ok()?)
    }
    fn walk_all(&self, keep: &Keep<'_>, errors: &mut Vec<String>) -> Option<Vec<Walked>> {
        if !self.allowed(&[]) {
            return Some(Vec::new());
        }
        self.inner.walk_all(&|rel, os, folder| self.allowed_below(rel, os) && keep(rel, os, folder), errors)
    }
    fn local_folder(&self, rel: &[String]) -> Option<PathBuf> {
        let rel = self.checked(rel).ok()?;
        if self.inner.stat(&rel).ok()?.kind != tools::Kind::Folder {
            return None;
        }
        let relative = rel.iter().try_fold(VPath::root(), |p, s| p.join(s)).ok()?;
        Some(relative.to_os(&self.root))
    }
    fn list(&self, rel: &[String]) -> Result<Vec<LiveEntry>> {
        let rel = self.checked(rel)?;
        Ok(self
            .inner
            .list(&rel)?
            .into_iter()
            .filter(|e| {
                let mut p = rel.clone();
                p.push(e.name.clone());
                self.allowed(&p)
            })
            .collect())
    }
    fn stat(&self, rel: &[String]) -> Result<LiveEntry> {
        self.inner.stat(&self.checked(rel)?)
    }
    fn read(&self, rel: &[String]) -> Result<LiveDoc> {
        let rel = self.checked(rel)?;
        self.cached(&rel).map(Ok).unwrap_or_else(|| self.inner.read(&rel))
    }
    fn search(&self, query: &LiveQuery) -> Result<Vec<LiveHit>> {
        self.search_found(query).map(|r| r.hits)
    }
    fn search_found(&self, q: &LiveQuery) -> Result<LiveFound> {
        // Existing links remain usable until their first background scan.
        if !indexed_mount(&self.drive, &self.at) && self.exclusions.is_empty() {
            return self.inner.search_found(q);
        }
        let words: Vec<_> = q.terms.words().iter().map(|s| s.to_lowercase()).collect();
        self.find(&q.within, q.limit, |text| {
            let text = text.to_lowercase();
            match q.terms {
                Terms::All(_) => words.iter().all(|w| text.contains(w)),
                Terms::Any(_) => words.iter().any(|w| text.contains(w)),
            }
        })
    }
    fn search_pattern(&self, q: &PatternQuery) -> Option<Result<LiveFound>> {
        if !indexed_mount(&self.drive, &self.at) && self.exclusions.is_empty() {
            return self.inner.search_pattern(q);
        }
        Some(
            tools::line_matcher(&q.pattern, q.regex, q.case_sensitive)
                .and_then(|m| self.find(&q.within, q.limit, |t| tools::has_matching_line(&m, t))),
        )
    }
}

static WRITERS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);
fn writer(drive: &Drive) -> Arc<Mutex<()>> {
    WRITERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(drive.root().to_owned())
        .or_default()
        .clone()
}
static PROGRESS: LazyLock<Mutex<HashMap<PathBuf, Progress>>> = LazyLock::new(Default::default);
#[derive(Debug, Clone, Default, Serialize)]
pub struct Progress {
    pub running: bool,
    pub done: usize,
    pub total: usize,
    /// Photos made findable by what's in them during this scan.
    pub photos: usize,
    /// With photo search on: the new or changed photos this scan reads, and how many it has read.
    pub photos_total: usize,
    pub photos_done: usize,
    /// The photo search model's download, while it's under way: bytes done of the total.
    pub model: Option<Download>,
    pub errors: Vec<String>,
}
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Download {
    pub done: u64,
    pub total: u64,
}
#[derive(Serialize)]
pub struct FolderStatus {
    pub link: Link,
    pub bytes: u64,
    pub files: usize,
    pub last_scan: Option<String>,
}
#[derive(Serialize)]
pub struct Status {
    pub settings: Settings,
    pub folders: Vec<FolderStatus>,
    pub progress: Progress,
    /// Photos in linked folders that can be found by what's in them.
    pub photos_searchable: usize,
}
pub fn status(drive: &Drive) -> Result<Status> {
    let config = drive.config()?;
    let db = open(drive)?;
    let linked = last_checked(drive);
    let mut folders = Vec::new();
    for link in config.links.iter().filter(|l| l.vault == "mac") {
        let mount = link.mount_path()?;
        let at = mount.to_string();
        // What's in the folder now, not what a scan last saw.
        let (files, bytes) = linked
            .iter()
            .filter(|(path, _, meta)| meta.is_file() && path.starts_with(&mount))
            .fold((0, 0), |(files, bytes), (_, _, meta)| (files + 1, bytes + meta.len()));
        let last_scan = db
            .query_row("SELECT at FROM scans WHERE mount=?1", [&at], |r| r.get::<_, String>(0))
            .optional()
            .map_err(sql)?
            .filter(|s| !s.is_empty());
        folders.push(FolderStatus { link: link.clone(), bytes, files, last_scan });
    }
    let progress = PROGRESS.lock().map_err(sql)?.get(drive.root()).cloned().unwrap_or_default();
    Ok(Status { settings: config.reading, folders, progress, photos_searchable: crate::photos::linked_count(drive) })
}
fn progress(drive: &Drive, p: &Progress) {
    if let Ok(mut all) = PROGRESS.lock() {
        all.insert(drive.root().to_path_buf(), p.clone());
    }
}

/// Incremental, newest first; each completed file is committed so interruption loses no work.
/// With photo search on, the scan first downloads its model (once), so the photos it reads are
/// made findable as it goes.
pub fn scan(drive: &Drive) -> Result<()> {
    scan_prepared(drive, get_photo_model, |drive, path, os| {
        // Attempt both indexes even if one model or photo fails.
        let photos = crate::photos::index_linked(drive, path, os);
        let faces = crate::faces::index_linked(drive, path, os);
        let embedded = photos?;
        faces?;
        Ok(embedded)
    })
}

/// `media` indexes one file's media and says whether it made a photo findable.
#[cfg(test)]
pub(crate) fn scan_with(drive: &Drive, media: impl FnMut(&Drive, &VPath, &Path) -> Result<bool>) -> Result<()> {
    scan_prepared(drive, |_, _| {}, media)
}

fn get_photo_model(drive: &Drive, p: &mut Progress) {
    if !crate::photos::enabled(drive) || crate::photos::model_ready() {
        return;
    }
    let total = savant_embed::download_size();
    p.model = Some(Download { done: 0, total });
    progress(drive, p);
    let result = crate::photos::get_model(&mut |done| {
        p.model = Some(Download { done, total });
        progress(drive, p);
    });
    p.model = None;
    if let Err(e) = result {
        p.errors.push(format!("Photo search: couldn't download its model: {e}"));
    }
    progress(drive, p);
}

fn scan_prepared(
    drive: &Drive,
    prepare: impl FnOnce(&Drive, &mut Progress),
    mut media: impl FnMut(&Drive, &VPath, &Path) -> Result<bool>,
) -> Result<()> {
    let writer = writer(drive);
    let Ok(_guard) = writer.try_lock() else {
        return Ok(());
    };
    let mut p = Progress { running: true, ..Default::default() };
    progress(drive, &p);
    prepare(drive, &mut p);
    let result = scan_inner(drive, &mut p, &mut media);
    p.running = false;
    if let Err(e) = &result {
        p.errors.push(e.to_string());
    }
    progress(drive, &p);
    result
}
fn scan_inner(
    drive: &Drive,
    p: &mut Progress,
    media: &mut impl FnMut(&Drive, &VPath, &Path) -> Result<bool>,
) -> Result<()> {
    let config = drive.config()?;
    let config_file = drive.internal_dir().join("config.toml");
    let mut config_time = fs::metadata(&config_file)?.modified()?;
    let db = open(drive)?;
    let mut files = Vec::new();
    let mut scanned = Vec::new();
    for mount in crate::links::mounts(drive, &config) {
        if !config.links.iter().any(|l| l.kind == LinkKind::Folder && l.mount_path().is_ok_and(|at| at == mount.at)) {
            continue;
        }
        match tools::walk_linked(&mount, &mut p.errors) {
            Ok(entries) => {
                files.extend(entries.into_iter().map(|(path, os, entry)| (mount.at.clone(), path, os, entry)));
                db.execute("INSERT OR IGNORE INTO scans VALUES (?1, '')", [mount.at.to_string()]).map_err(sql)?;
                scanned.push(mount.at.to_string());
            }
            Err(e) => p.errors.push(format!("{}: {e}", mount.at)),
        }
    }
    files.sort_by_cached_key(|(_, _, os, _)| std::cmp::Reverse(fs::metadata(os).and_then(|m| m.modified()).ok()));
    p.total = files.len();
    let photo_search = crate::photos::enabled(drive);
    let is_photo = |os: &Path| photo_search && crate::photos::is_photo(os);
    // Count only photos with work left (new or changed), so a routine check of photos already
    // read doesn't look like preparing them all again.
    let to_read: HashSet<VPath> = {
        let photos: Vec<_> =
            files.iter().filter(|(_, _, os, entry)| entry.kind == tools::Kind::File && is_photo(os)).collect();
        let vectors = (!photos.is_empty() && crate::photos::model_ready())
            .then(|| crate::photos::linked_stamps(drive).unwrap_or_default());
        let faces = (!photos.is_empty() && crate::faces::enabled(drive))
            .then(|| crate::faces::linked_stamps(drive).unwrap_or_default());
        photos
            .into_iter()
            .filter(|(_, path, os, _)| {
                vectors.as_ref().is_some_and(|v| crate::photos::linked_needs_reading(v, path, os))
                    || faces.as_ref().is_some_and(|f| f.get(&path.to_string()).cloned().flatten() != stamp(os))
            })
            .filter(|(_, path, _, _)| !matches!(crate::modes::mode_of(drive, path), Ok(crate::modes::Mode::Excluded)))
            .map(|(_, path, _, _)| path.clone())
            .collect()
    };
    p.photos_total = to_read.len();
    progress(drive, p);
    for (mount, path, os, entry) in files {
        // config.toml also changes for other reasons (each account sync records when it ran):
        // only a change to what this scan reads stops it.
        let modified = fs::metadata(&config_file)?.modified()?;
        if modified != config_time {
            let now = drive.config()?;
            if now.links != config.links || now.reading != config.reading || now.features != config.features {
                prune(drive)?;
                return Err(Error::Config("Folder settings changed. Scan again to continue.".into()));
            }
            config_time = modified;
        }
        if tools::resolve(drive, &path).is_some() {
            continue;
        }
        let Some(before) = stamp(&os) else {
            continue;
        };
        let saved: Option<(String, i32)> = db
            .query_row("SELECT stamp, text_state FROM files WHERE path=?1", [path.to_string()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .map_err(sql)?;
        // Plain text is searched where it is, so it's never copied (copies earlier scans made go).
        // Documents a search already read (extracted_text) are up to date below.
        // (Photos still go to photo search below: raw formats look like unknown text by name.)
        let plain = entry.kind == tools::Kind::File
            && matches!(crate::extract::classify(&os), TextKind::Plain | TextKind::MaybeText);
        if plain && saved.is_some() {
            db.execute("DELETE FROM files WHERE path=?1", [path.to_string()]).map_err(sql)?;
            let _ = fs::remove_file(text_path(drive, &path));
        }
        if !plain
            && saved.as_ref().is_none_or(|(saved, state)| {
                saved != &before
                || *state < 0
                || (*state == 1 && !text_path(drive, &path).is_file())
                // Recordings scanned before they waited for speech recognition.
                || (*state == 0 && waiting_for_speech(&os))
            })
        {
            let _ = fs::remove_file(text_path(drive, &path));
            let result =
                if entry.kind == tools::Kind::File { crate::ingest::index_linked(drive, &path, &os) } else { Ok(()) };
            let text_state = match result {
                // A recording waits for speech recognition: retried every scan, transcribed once allowed.
                Ok(()) if waiting_for_speech(&os) => WAITING_FOR_SPEECH,
                Ok(()) => i32::from(text_path(drive, &path).is_file()),
                Err(e) => {
                    p.errors.push(format!("{path}: {e}"));
                    -1
                }
            };
            if stamp(&os).as_ref() == Some(&before) {
                db.execute(
                    "INSERT OR REPLACE INTO files VALUES (?1,?2,?3,?4,?5)",
                    params![path.to_string(), mount.to_string(), before, entry.size.unwrap_or(0) as i64, text_state],
                )
                .map_err(sql)?;
            }
        }
        // Media indexes have their own stamps, so enabling a feature (or deleting its index)
        // also catches up files whose text scan already finished.
        if entry.kind == tools::Kind::File {
            match media(drive, &path, &os) {
                Ok(true) => p.photos += 1,
                Ok(false) => {}
                Err(e) => p.errors.push(format!("{path}: {e}")),
            }
            if to_read.contains(&path) {
                p.photos_done += 1;
            }
        }
        p.done += 1;
        progress(drive, p);
    }
    prune(drive)?;
    forget_checked(drive);
    for mount in scanned {
        db.execute("UPDATE scans SET at=?2 WHERE mount=?1", params![mount, chrono::Utc::now().to_rfc3339()])
            .map_err(sql)?;
    }
    Ok(())
}

/// A file's `text_state` while it's a recording macOS hasn't let Savant transcribe yet (below zero
/// so every scan looks at it again, without counting as an error).
const WAITING_FOR_SPEECH: i32 = -2;

fn waiting_for_speech(os: &Path) -> bool {
    savant_apple::AVAILABLE
        && !savant_apple::speech_allowed()
        && crate::extract::classify(os) == crate::extract::TextKind::Extractable(crate::extract::Format::Recording)
}

fn prune(drive: &Drive) -> Result<()> {
    if !db_path(drive).exists() {
        return Ok(());
    }
    let db = open(drive)?;
    // Fresh, never the reused check: this decides what leaves the index.
    let current: HashSet<_> =
        indexed(drive, &Access::Owner, &VPath::root(), None).into_iter().map(|(path, _, _)| path).collect();
    let mut rows = db.prepare("SELECT path FROM files").map_err(sql)?;
    let paths: Vec<String> =
        rows.query_map([], |r| r.get(0)).map_err(sql)?.collect::<std::result::Result<_, _>>().map_err(sql)?;
    for path in paths {
        let path = VPath::parse(&path)?;
        if !current.contains(&path) {
            db.execute("DELETE FROM files WHERE path=?1", [path.to_string()]).map_err(sql)?;
            let _ = fs::remove_file(text_path(drive, &path));
            crate::photos::forget_linked(drive, &path)?;
            crate::faces::forget_linked(drive, &path)?;
        }
    }
    Ok(())
}

/// Only current, permitted originals. Index rows never confer authority to read a path.
pub(crate) fn indexed_files(drive: &Drive, access: &Access, start: &VPath) -> Vec<(VPath, PathBuf, fs::Metadata)> {
    // Reading every linked folder is the slow part: skip it when none could show up here.
    let Ok(config) = drive.config() else {
        return Vec::new();
    };
    let reachable =
        config.links.iter().filter_map(|l| l.mount_path().ok().filter(|at| folder_link(&config, at))).any(|at| {
            (at.starts_with(start) || start.starts_with(&at))
                && access.can_see(if at.starts_with(start) { &at } else { start })
        });
    if !reachable {
        return Vec::new();
    }
    let files = checked_files(drive);
    files
        .iter()
        .filter(|(path, _, meta)| {
            path.starts_with(start)
                && access.can_see_in(drive, path)
                && !(meta.is_file() && !access.can_read_in(drive, path))
                && !(meta.is_dir() && path == start)
        })
        .cloned()
        .collect()
}

/// A drive's linked files as last read from their folders, with the settings and storage modes
/// they were read under, and when.
struct Checked {
    key: (PathBuf, [Option<std::time::SystemTime>; 2]),
    at: std::time::Instant,
    files: Arc<Vec<(VPath, PathBuf, fs::Metadata)>>,
}

static CHECKED: LazyLock<Mutex<Vec<Checked>>> = LazyLock::new(Default::default);
static WALKING: Mutex<()> = Mutex::new(());

/// The linked files as last read under today's settings, however long ago, for counts shown while
/// settings are open; read again when the settings (folders, exclusions, modes) changed since.
fn last_checked(drive: &Drive) -> Arc<Vec<(VPath, PathBuf, fs::Metadata)>> {
    let key = checked_key(drive);
    let last = CHECKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|c| c.key == key)
        .map(|c| Arc::clone(&c.files));
    last.unwrap_or_else(|| checked_files(drive))
}

/// How long a check of every linked file is reused. A question searches several times (quick
/// search, recall, grep), and checking 50,000 files against their folders each time took every
/// core; a file deleted meanwhile is simply skipped when it's read.
const CHECKED_FOR: std::time::Duration = std::time::Duration::from_secs(30);

/// Every linked file the owner may see, read from the folders at most every [`CHECKED_FOR`], and
/// again at once when the settings or storage modes change. Who else may see each one is still
/// decided on every call.
/// What a check of the linked files was read under: the drive, and its settings and modes as saved.
fn checked_key(drive: &Drive) -> (PathBuf, [Option<std::time::SystemTime>; 2]) {
    let changed = |path: PathBuf| fs::metadata(path).and_then(|m| m.modified()).ok();
    (
        drive.root().to_path_buf(),
        [changed(drive.internal_dir().join("config.toml")), changed(drive.internal_dir().join("modes.json"))],
    )
}

fn checked_files(drive: &Drive) -> Arc<Vec<(VPath, PathBuf, fs::Metadata)>> {
    let key = checked_key(drive);
    let fresh = || {
        let cache = CHECKED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.iter().find(|c| c.key == key && c.at.elapsed() < CHECKED_FOR).map(|hit| Arc::clone(&hit.files))
    };
    if let Some(files) = fresh() {
        return files;
    }
    // One walk at a time: whoever waited takes the one that just finished.
    let _walking = WALKING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(files) = fresh() {
        return files;
    }
    let files = Arc::new(indexed(drive, &Access::Owner, &VPath::root(), None));
    let mut cache = CHECKED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.retain(|c| c.key.0 != key.0);
    cache.push(Checked { key, at: std::time::Instant::now(), files: Arc::clone(&files) });
    files
}

/// Reads the folders again at the next search: a scan just saw what's in them.
fn forget_checked(drive: &Drive) {
    CHECKED.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|c| c.key.0 != drive.root());
}

/// [`indexed_files`] for just these paths, checked the same way: quick when they're a few out of
/// many (a search's candidates).
pub(crate) fn indexed_among(drive: &Drive, access: &Access, these: &[VPath]) -> Vec<(VPath, PathBuf, fs::Metadata)> {
    indexed(drive, access, &VPath::root(), Some(these))
}

fn indexed(
    drive: &Drive,
    access: &Access,
    start: &VPath,
    these: Option<&[VPath]>,
) -> Vec<(VPath, PathBuf, fs::Metadata)> {
    let mut out = Vec::new();
    let Ok(config) = drive.config() else {
        return out;
    };
    let mounts: Vec<_> =
        crate::links::mounts(drive, &config).into_iter().filter(|m| folder_link(&config, &m.at)).collect();
    // A copy saved in the drive at the same path stands for it (`resolve`), when there are any.
    let keep = |path: &VPath, meta: &fs::Metadata, copies: bool| -> bool {
        path.starts_with(start)
            && access.can_see_in(drive, path)
            && !(copies && tools::resolve(drive, path).is_some())
            && !meta.file_type().is_symlink()
            && (meta.is_file() || meta.is_dir())
            && !(meta.is_file() && !access.can_read_in(drive, path))
            && !(meta.is_dir() && path == start)
    };
    let Some(these) = these else {
        // The folders as they are now, read in one pass each like ripgrep does.
        for mount in &mounts {
            if !(mount.at.starts_with(start) || start.starts_with(&mount.at)) {
                continue;
            }
            let copies = drive.os_path(&mount.at).exists();
            let walked = match mount.source.walk_all(&|_, _, _| true, &mut Vec::new()) {
                Some(walked) => walked,
                None => tools::walk_linked(mount, &mut Vec::new())
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|(path, os, _)| {
                        let rel = path.parts()[mount.at.parts().len()..].to_vec();
                        fs::symlink_metadata(&os).ok().map(|meta| (rel, os, meta))
                    })
                    .collect(),
            };
            for (rel, os, meta) in walked {
                let Ok(path) = rel.iter().try_fold(mount.at.clone(), |p, n| p.join(n)) else {
                    continue;
                };
                if keep(&path, &meta, copies) {
                    out.push((path, os, meta));
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        return out;
    };
    let mut paths: Vec<&VPath> = these.iter().collect();
    paths.sort();
    paths.dedup();
    // Listings live for this one check (reused briefly by checked_files, never across permission changes).
    let mut parents: HashMap<VPath, Option<(PathBuf, HashSet<String>)>> = HashMap::new();
    for path in paths {
        let Some(mount) = mounts.iter().find(|m| path.starts_with(&m.at)) else {
            continue;
        };
        let rel = &path.parts()[mount.at.parts().len()..];
        let os = if let Some((name, parent)) = rel.split_last() {
            let parent_path = parent.iter().try_fold(mount.at.clone(), |p, n| p.join(n));
            let Ok(parent_path) = parent_path else {
                continue;
            };
            let listing = parents.entry(parent_path).or_insert_with(|| {
                let folder = mount.source.local_folder(parent)?;
                let names = mount.source.list(parent).ok()?.into_iter().map(|e| e.name).collect();
                Some((folder, names))
            });
            let Some((folder, names)) = listing else {
                continue;
            };
            if !names.contains(name) {
                continue;
            }
            let Ok(child) = VPath::root().join(name) else {
                continue;
            };
            child.to_os(folder)
        } else {
            let Some(folder) = mount.source.local_folder(rel) else {
                continue;
            };
            folder
        };
        if let Ok(meta) = fs::symlink_metadata(&os)
            && keep(path, &meta, true)
        {
            out.push((path.clone(), os, meta));
        }
    }
    out
}

/// A linked folder (not a browser or a service): read where it is, file by file.
fn folder_link(config: &crate::Config, at: &VPath) -> bool {
    config.links.iter().any(|l| l.kind == LinkKind::Folder && l.mount_path().is_ok_and(|m| m == *at))
}
/// Whether a linked original is still where its folder's listing found it. Links are saved as
/// their real paths, so a link anywhere on the way means a folder was swapped for one since, and
/// it could lead anywhere. Checked when the file is read, as originals are read in place.
pub(crate) fn still_in_place(os: &Path) -> bool {
    os.ancestors()
        .all(|p| p.as_os_str().is_empty() || !fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()))
}

/// How hard to try for a linked document's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Extract {
    /// Searching many files: read quick documents within this search's share of [`ON_DEMAND`];
    /// the rest are counted as [`deferred`] and left to the background.
    Search,
    /// One file asked for by name: read it now, whatever it takes (but transcripts, which are
    /// made in the background).
    Now,
}

thread_local! {
    /// Documents searches on this thread skipped, so far: a search compares before and after.
    static DEFERRED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The index connection while a search runs ([`Reading`]); none otherwise, so nothing holds the
    /// drive open (Lock drive needs it closed).
    static DB: std::cell::RefCell<Option<(PathBuf, Connection)>> = const { std::cell::RefCell::new(None) };
    static READING: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The linked folders at, inside or around `start` that `access` may search: where a search that
/// skipped documents (see [`deferred`]) may have missed some.
pub(crate) fn folders_around(drive: &Drive, access: &Access, start: &VPath, archive: bool) -> Vec<VPath> {
    let Ok(config) = drive.config() else {
        return Vec::new();
    };
    config
        .links
        .iter()
        .filter_map(|l| l.mount_path().ok().filter(|at| folder_link(&config, at)))
        .filter(|at| (at.starts_with(start) || start.starts_with(at)) && access.can_search_below(drive, at, archive))
        .collect()
}

/// Linked documents searches on this thread have skipped so far (see [`Extract::Search`]).
pub(crate) fn deferred() -> usize {
    DEFERRED.get()
}

/// Held while a search reads many files: they share one index connection, closed when it ends.
pub(crate) struct Reading(());

pub(crate) fn reading() -> Reading {
    READING.set(READING.get() + 1);
    Reading(())
}

impl Drop for Reading {
    fn drop(&mut self) {
        READING.set(READING.get().saturating_sub(1));
        if READING.get() == 0 {
            DB.set(None);
        }
    }
}

/// A linked document's text: pulled out the first time it's needed and kept while the file is
/// unchanged. Text in pictures and scans and transcripts take a while, so a search leaves them
/// (and whatever is past its share of [`ON_DEMAND`]) to the background, and says so.
pub(crate) fn extracted_text(drive: &Drive, path: &VPath, os: &Path, how: Extract) -> Option<PathBuf> {
    if READING.get() == 0 {
        return extracted_text_in(&open(drive).ok()?, drive, path, os, how);
    }
    DB.with_borrow_mut(|cached| {
        if cached.as_ref().is_none_or(|(root, _)| root != drive.root()) {
            *cached = Some((drive.root().to_owned(), open(drive).ok()?));
        }
        let (_, db) = cached.as_ref()?;
        extracted_text_in(db, drive, path, os, how)
    })
}

fn extracted_text_in(db: &Connection, drive: &Drive, path: &VPath, os: &Path, how: Extract) -> Option<PathBuf> {
    let text = text_path(drive, path);
    let now = stamp(os)?;
    let saved: Option<(String, i32)> = db
        .query_row("SELECT stamp, text_state FROM files WHERE path=?1", [path.to_string()], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
        .ok()?;
    // Unchanged, and its text is still here (or it had none): nothing to do. Unchanged and tried
    // before without luck (a failed read, a recording macOS hasn't let Savant transcribe): settled
    // until it changes, not counted as unread on every search.
    if let Some((stamp, state)) = &saved
        && *stamp == now
        && (*state <= 0 || text.is_file())
        && !(how == Extract::Now && *state < 0)
    {
        return text.is_file().then_some(text);
    }
    let TextKind::Extractable(format) = crate::extract::classify(os) else {
        return None;
    };
    let skipped = || {
        DEFERRED.set(DEFERRED.get() + 1);
        None
    };
    let size = fs::metadata(os).ok()?.len();
    let read = if size > crate::extract::MAX_EXTRACT_BYTES {
        Ok(String::new())
    } else if how == Extract::Now {
        if format == crate::extract::Format::Recording {
            return None;
        }
        crate::extract::extract_file(os, format)
    } else {
        if !on_demand_left() {
            return skipped();
        }
        let started = std::time::Instant::now();
        let read = crate::extract::quick_text(os, format);
        spend(started.elapsed());
        match read {
            Some(read) => read,
            None => return skipped(),
        }
    };
    let mount = crate::live::live_path(drive, path)?.mount.at;
    crate::location::no_links(drive.root(), &text).ok()?;
    let _ = fs::remove_file(&text);
    let text_state = match read {
        Ok(words) if !words.is_empty() => i32::from(crate::ingest::write_file(&text, words.as_bytes()).is_ok()),
        Ok(_) => 0,
        Err(_) => -1,
    };
    if stamp(os).as_deref() == Some(now.as_str()) {
        let _ = db.execute(
            "INSERT OR REPLACE INTO files VALUES (?1,?2,?3,?4,?5)",
            params![path.to_string(), mount.to_string(), now, size as i64, text_state],
        );
    }
    text.is_file().then_some(text)
}

/// How long searches may spend reading documents themselves in any [`ON_DEMAND_WINDOW`]. Past
/// that, the rest wait for the background, which reads them anyway.
const ON_DEMAND: std::time::Duration = std::time::Duration::from_secs(3);
const ON_DEMAND_WINDOW: std::time::Duration = std::time::Duration::from_secs(30);
static SPENT: LazyLock<Mutex<(Option<std::time::Instant>, std::time::Duration)>> = LazyLock::new(Default::default);

fn on_demand_left() -> bool {
    let mut spent = SPENT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if spent.0.is_none_or(|since| since.elapsed() > ON_DEMAND_WINDOW) {
        *spent = (Some(std::time::Instant::now()), std::time::Duration::ZERO);
    }
    spent.1 < ON_DEMAND
}

fn spend(time: std::time::Duration) {
    SPENT.lock().unwrap_or_else(std::sync::PoisonError::into_inner).1 += time;
}

pub fn local_file(drive: &Drive, path: &VPath) -> Option<PathBuf> {
    if tools::resolve(drive, path).is_some() {
        return None;
    }
    let live = crate::live::live_path(drive, path)?;
    live.mount.source.local_file(&live.rel)
}

/// Linked folders are searched file by file as they are now (see [`indexed_files`]), not through
/// their source's own search.
pub(crate) fn indexed_mount(drive: &Drive, at: &VPath) -> bool {
    drive.config().is_ok_and(|config| folder_link(&config, at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_check_of_linked_files_is_reused_until_settings_change() {
        // Not tempdir()'s ".tmp…": hidden folders are always left out.
        let dir = tempfile::Builder::new().prefix("savant-checked-").tempdir().expect("dir");
        let home = dir.path().join("Home");
        let documents = home.join("Documents");
        fs::create_dir_all(&documents).expect("folder");
        fs::write(documents.join("a.txt"), "alpha").expect("file");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        configure(&drive, true, &default_folders(&home), &[]).expect("links");
        scan_with(&drive, |_, _, _| Ok(false)).expect("scan");
        let listed = || -> Vec<String> {
            indexed_files(&drive, &Access::Owner, &VPath::root()).into_iter().map(|(p, _, _)| p.to_string()).collect()
        };
        assert!(listed().iter().any(|p| p.ends_with("/Documents/a.txt")));
        // Deleted behind Savant's back: the recent check is reused (reading it just finds it gone)…
        fs::remove_file(documents.join("a.txt")).expect("delete");
        assert!(listed().iter().any(|p| p.ends_with("/Documents/a.txt")));
        // …until the settings change, which checks again at once.
        std::thread::sleep(std::time::Duration::from_millis(20));
        set_exclusions(&drive, vec!["*.secret".into()]).expect("exclusions");
        assert!(!listed().iter().any(|p| p.ends_with("/Documents/a.txt")));
    }

    #[test]
    fn a_scan_runs_on_when_other_settings_change_and_stops_when_its_folders_do() {
        let dir = tempfile::Builder::new().prefix("savant-rewrite-").tempdir().expect("dir");
        let home = dir.path().join("Home");
        let documents = home.join("Documents");
        fs::create_dir_all(&documents).expect("folder");
        fs::write(documents.join("a.7z"), "alpha").expect("file");
        fs::write(documents.join("b.7z"), "beta").expect("file");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        configure(&drive, true, &default_folders(&home), &[]).expect("links");
        // Like an account sync saving when it ran, mid-scan: the scan still finishes.
        scan_with(&drive, |drive, _, _| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            drive.save_config(&drive.config()?)?;
            Ok(false)
        })
        .expect("scan finishes");
        // A change to what it reads still stops it.
        fs::write(documents.join("c.7z"), "gamma").expect("file");
        let stopped = scan_with(&drive, |drive, _, _| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            // As set_exclusions would, without its lock (the scan holds it).
            let mut config = drive.config()?;
            config.reading.exclusions.push("*.secret".into());
            drive.save_config(&config)?;
            Ok(false)
        });
        assert!(matches!(stopped, Err(Error::Config(_))), "{stopped:?}");
    }
}
