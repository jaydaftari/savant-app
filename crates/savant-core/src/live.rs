//! Live sources: parts of the drive that stay with the service they come from.
//!
//! Some data is best left where it is: a mailbox of a hundred thousand emails, a Google Drive full
//! of videos, a Notion workspace edited every hour. A live source shows such an account as an
//! ordinary folder (`/personal/gmail/alex@gmail.com`), and the tools (`ls`, `cat`, `stat`, `grep`,
//! and the app's search) read it through the service's own API and search instead of a copy on
//! disk. Whatever *is* on disk under the same folder (a recent copy, say) is shown as well, and
//! wins where both have the same item.
//!
//! Sources are given to the drive by a [`MountProvider`], installed by the program at start (the
//! app, `savant`, the MCP server); `savant-core` itself never talks to a service. Answers are kept
//! in memory for a few minutes (linked folders use a separate local text index), and every call is timed, so it's plain
//! which sources are slow enough to be worth keeping a copy of (see [`timings`]).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tools::Kind;
use crate::{Drive, Error, Result, VPath};

/// An item in a live folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveEntry {
    pub name: String,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
}

impl LiveEntry {
    pub fn folder(name: impl Into<String>) -> Self {
        Self { name: name.into(), kind: Kind::Folder, size: None, modified: None }
    }

    pub fn file(name: impl Into<String>, size: Option<u64>, modified: Option<String>) -> Self {
        Self { name: name.into(), kind: Kind::File, size, modified }
    }
}

/// A live file's text, as the service gives it (an email as Markdown with its headers, a Google
/// Doc as plain text…).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LiveDoc {
    pub text: String,
    /// Headers of emails and chats (from, to, date, subject…), as `stat` shows them.
    #[serde(default)]
    pub headers: BTreeMap<String, Value>,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub modified: Option<String>,
    #[serde(default)]
    pub file_type: Option<String>,
    /// Where to open it in the service (the email in Gmail, the file in Drive).
    #[serde(default)]
    pub link: Option<String>,
}

/// What to ask a service's search for, from a `grep` pattern.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Terms {
    /// Every one of these (each a word or a phrase).
    All(Vec<String>),
    /// Any one of these.
    Any(Vec<String>),
}

impl Terms {
    pub fn words(&self) -> &[String] {
        match self {
            Self::All(w) | Self::Any(w) => w,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LiveQuery {
    pub terms: Terms,
    /// Only below this folder of the source (relative to where it's mounted); empty for all of it.
    pub within: Vec<String>,
    /// At most this many items.
    pub limit: usize,
}

/// A `grep` pattern as it was given, for a source that can match lines itself (see
/// [`LiveSource::search_pattern`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PatternQuery {
    pub pattern: String,
    /// A regular expression, else plain text.
    pub regex: bool,
    /// `None` = smart case, as `grep` takes it.
    pub case_sensitive: Option<bool>,
    /// Only below this folder of the source (relative to where it's mounted); empty for all of it.
    pub within: Vec<String>,
    /// At most this many items.
    pub limit: usize,
}

/// An item a service's search found: where it is (relative to the mount), and its text when the
/// search already brought it (saves reading it again).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveHit {
    pub rel: Vec<String>,
    #[serde(default)]
    pub text: Option<String>,
}

/// What a search found, and whether it may have stopped short of everything.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LiveFound {
    pub hits: Vec<LiveHit>,
    /// It stopped with more to look at (at its limit, or after so many files or seconds), so
    /// there may be more.
    #[serde(default)]
    pub stopped_early: bool,
}

/// An account read live. Paths are relative to where it's mounted (`[]` is the account's folder).
/// Decides each item of a [`LiveSource::walk_all`]: its names below the top, its path, and
/// whether it's a folder.
pub type Keep<'a> = dyn Fn(&[String], &std::path::Path, bool) -> bool + Sync + 'a;
/// One item of a [`LiveSource::walk_all`].
pub type Walked = (Vec<String>, PathBuf, std::fs::Metadata);
/// One file of a [`LiveSource::newest`]: its names below the mount, and what's known of it.
pub type Newest = (Vec<String>, LiveEntry);

pub trait LiveSource: Send + Sync {
    /// The service and account, as timings show it: "gmail alex@gmail.com".
    fn name(&self) -> String;
    /// What's in a folder. [`Error::NotFound`] when there's no such folder, [`Error::NotAFolder`]
    /// for a file.
    fn list(&self, rel: &[String]) -> Result<Vec<LiveEntry>>;
    /// A file's text.
    fn read(&self, rel: &[String]) -> Result<LiveDoc>;
    /// The service's own search.
    fn search(&self, query: &LiveQuery) -> Result<Vec<LiveHit>>;
    /// [`search`](Self::search), saying too whether it may have stopped short. By default it may
    /// have when it gave as many items as it was asked for.
    fn search_found(&self, query: &LiveQuery) -> Result<LiveFound> {
        let hits = self.search(query)?;
        Ok(LiveFound { stopped_early: hits.len() >= query.limit, hits })
    }
    /// The files with a line `grep` would match, for a source that can match lines itself (a
    /// folder on this computer). `None` when it can't, as a service's search takes words: then
    /// it's asked for the pattern's words (see [`terms_for`]), when it has some.
    fn search_pattern(&self, _query: &PatternQuery) -> Option<Result<LiveFound>> {
        None
    }
    /// The item at `rel` by its real names, for a path typed in other case or another Unicode
    /// spelling: access is checked on these, as on the names really on disk. `None` when there's
    /// no such item. By default the names as typed (the service looks them up itself).
    fn real_names(&self, rel: &[String]) -> Option<Vec<String>> {
        Some(rel.to_vec())
    }
    /// Whether answers may be kept in memory for a few minutes. A source reading this computer
    /// (a linked folder) says no: it's quick, and its files change under it.
    fn cacheable(&self) -> bool {
        true
    }
    /// Whether folder listings may be kept in memory too. A source whose listing is only what its
    /// searches found (Notion, Slack) says no, so a find shows up at once.
    fn cache_lists(&self) -> bool {
        self.cacheable()
    }
    /// The file itself, when it's on this computer (a linked folder), so it opens like any file.
    fn local_file(&self, _rel: &[String]) -> Option<PathBuf> {
        None
    }
    /// Every file and folder from the top down, read in one pass where the source can (a folder
    /// on this computer), as `(names, path, metadata)`. `keep` decides each one, and a folder it
    /// turns down isn't entered. Folders it couldn't read go in `errors`. `None` for a source read
    /// folder by folder.
    fn walk_all(&self, _keep: &Keep<'_>, _errors: &mut Vec<String>) -> Option<Vec<Walked>> {
        None
    }
    /// A checked local folder, for the background index only. Never used for writes.
    fn local_folder(&self, _rel: &[String]) -> Option<PathBuf> {
        None
    }
    /// The newest files below a folder, newest first, for a source that can say so without
    /// reading everything (a mailbox lists its mail that way): each as its names below the mount,
    /// with what's known of it. `None` for a source that can't: `find` then shows only what's on
    /// disk of it.
    fn newest(&self, _rel: &[String], _limit: usize) -> Option<Result<Vec<Newest>>> {
        None
    }
    /// One item: by default from its folder's listing.
    fn stat(&self, rel: &[String]) -> Result<LiveEntry> {
        let Some((name, parent)) = rel.split_last() else {
            return Ok(LiveEntry::folder(""));
        };
        list_cached(self, parent)?
            .into_iter()
            .find(|e| e.name == *name || crate::vpath::fold(&e.name) == crate::vpath::fold(name))
            .ok_or_else(|| Error::NotFound(rel.join("/")))
    }
}

/// A live source and the folder it shows up as.
#[derive(Clone)]
pub struct Mount {
    pub at: VPath,
    pub source: Arc<dyn LiveSource>,
}

impl std::fmt::Debug for Mount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mount").field("at", &self.at).field("source", &self.source.name()).finish()
    }
}

/// Gives a drive its live sources, from its settings (which accounts are read live) and wherever
/// their sign-ins are kept.
pub trait MountProvider: Send + Sync {
    fn mounts(&self, drive: &Drive) -> Vec<Mount>;
}

static PROVIDERS: LazyLock<RwLock<HashMap<PathBuf, Arc<dyn MountProvider>>>> = LazyLock::new(Default::default);
static GLOBAL: RwLock<Option<Arc<dyn MountProvider>>> = RwLock::new(None);
/// A drive's mounts, and when its settings last changed (they're made again when that changes).
type DriveMounts = (Option<SystemTime>, Vec<Mount>);
static MOUNTS: LazyLock<Mutex<HashMap<PathBuf, DriveMounts>>> = LazyLock::new(Default::default);

/// Gives every drive this process opens its live sources (the app and `savant` call this once).
pub fn install_global(provider: Arc<dyn MountProvider>) {
    if let Ok(mut global) = GLOBAL.write() {
        *global = Some(provider);
    }
    forget_mounts();
}

/// Gives one drive its live sources (tests, or a program serving several drives). Other drives
/// keep theirs as they are (a source may hold what its searches found).
pub fn install(root: &Path, provider: Arc<dyn MountProvider>) {
    if let Ok(mut providers) = PROVIDERS.write() {
        providers.insert(root.to_path_buf(), provider);
    }
    if let Ok(mut mounts) = MOUNTS.lock() {
        mounts.remove(root);
    }
}

fn forget_mounts() {
    if let Ok(mut mounts) = MOUNTS.lock() {
        mounts.clear();
    }
}

/// The drive's live sources, deepest first (so the most specific one wins).
pub fn mounts(drive: &Drive) -> Vec<Mount> {
    let provider = PROVIDERS
        .read()
        .ok()
        .and_then(|p| p.get(drive.root()).cloned())
        .or_else(|| GLOBAL.read().ok().and_then(|g| g.clone()));
    let Some(provider) = provider else {
        return drive.config().map(|c| crate::links::mounts(drive, &c)).unwrap_or_default();
    };
    let changed = std::fs::metadata(drive.internal_dir().join("config.toml")).and_then(|m| m.modified()).ok();
    if let Ok(cache) = MOUNTS.lock()
        && let Some((when, mounts)) = cache.get(drive.root())
        && *when == changed
    {
        return mounts.clone();
    }
    let mut mounts = provider.mounts(drive);
    mounts.sort_by_key(|m| std::cmp::Reverse(m.at.parts().len()));
    if let Ok(mut cache) = MOUNTS.lock() {
        cache.insert(drive.root().to_path_buf(), (changed, mounts.clone()));
    }
    mounts
}

/// The live source `path` is in, and where in it.
pub fn mount_of(drive: &Drive, path: &VPath) -> Option<(Mount, Vec<String>)> {
    mounts(drive).into_iter().find(|m| path.starts_with_folded(&m.at)).map(|m| {
        let rel = path.parts()[m.at.parts().len()..].to_vec();
        (m, rel)
    })
}

/// A path in a live source, spelled as it really is.
#[derive(Debug, Clone)]
pub struct LivePath {
    pub mount: Mount,
    /// Where in the source, by its real names.
    pub rel: Vec<String>,
    /// The mount's own spelling, then those names: access is checked on this, as on the names
    /// really on disk, so a path typed in other case grants nothing more.
    pub path: VPath,
}

/// The live source `path` is in, and `path` as really spelled there. `None` when it's in none, or
/// the source has no such item.
pub fn live_path(drive: &Drive, path: &VPath) -> Option<LivePath> {
    let (mount, rel) = mount_of(drive, path)?;
    let rel = mount.source.real_names(&rel)?;
    let path = rel.iter().try_fold(mount.at.clone(), |p, part| p.join(part).ok())?;
    Some(LivePath { mount, rel, path })
}

/// Live sources mounted strictly below `path` (so `path` leads to them).
pub fn mounts_below(drive: &Drive, path: &VPath) -> Vec<Mount> {
    mounts(drive)
        .into_iter()
        .filter(|m| m.at.parts().len() > path.parts().len() && m.at.starts_with_folded(path))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Calls: cached for a few minutes in memory, and timed.

const LIST_FOR: Duration = Duration::from_secs(5 * 60);
const READ_FOR: Duration = Duration::from_secs(30 * 60);
const SEARCH_FOR: Duration = Duration::from_secs(2 * 60);
/// Text kept in memory at most, across all sources.
const CACHE_BYTES: usize = 64 << 20;

#[derive(Clone)]
enum Cached {
    List(Vec<LiveEntry>),
    Doc(LiveDoc),
    Found(LiveFound),
}

impl Cached {
    fn bytes(&self) -> usize {
        match self {
            Self::List(entries) => entries.iter().map(|e| e.name.len() + 48).sum(),
            Self::Doc(doc) => doc.text.len() + 256,
            Self::Found(found) => found.hits.iter().map(|h| h.text.as_ref().map_or(0, String::len) + 64).sum(),
        }
    }
}

#[derive(Default)]
struct Cache {
    items: HashMap<String, (Instant, Duration, Cached)>,
    bytes: usize,
}

impl Cache {
    fn get(&mut self, key: &str) -> Option<Cached> {
        let (at, ttl, value) = self.items.get(key)?;
        if at.elapsed() < *ttl {
            return Some(value.clone());
        }
        if let Some((_, _, gone)) = self.items.remove(key) {
            self.bytes = self.bytes.saturating_sub(gone.bytes());
        }
        None
    }

    fn put(&mut self, key: String, ttl: Duration, value: Cached) {
        let size = value.bytes();
        if size > CACHE_BYTES / 4 {
            return;
        }
        while self.bytes + size > CACHE_BYTES {
            let Some(oldest) = self.items.iter().min_by_key(|(_, (at, _, _))| *at).map(|(k, _)| k.clone()) else {
                break;
            };
            if let Some((_, _, gone)) = self.items.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(gone.bytes());
            }
        }
        self.bytes += size;
        if let Some((_, _, old)) = self.items.insert(key, (Instant::now(), ttl, value)) {
            self.bytes = self.bytes.saturating_sub(old.bytes());
        }
    }
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

/// Forgets everything kept in memory (after a sign-in changes, say).
pub fn clear_cache() {
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Cache::default();
    }
}

/// Where answers from this source are kept: its name, and which source it is (two drives reading
/// one account have a source each, and each may show only part of it, say what its drive doesn't
/// copy). Sources are made again when settings change, so a new one starts afresh.
fn cache_key<S: LiveSource + ?Sized>(source: &S, op: Op, key: &str) -> String {
    let instance = std::ptr::from_ref(source).cast::<()>() as usize;
    format!("{}\u{1f}{instance:x}\u{1f}{}\u{1f}{key}", source.name(), op.as_str())
}

fn cache_get(key: &str) -> Option<Cached> {
    CACHE.lock().ok().and_then(|mut c| c.get(key))
}

fn cache_put(key: String, ttl: Duration, value: Cached) {
    if let Ok(mut cache) = CACHE.lock() {
        cache.put(key, ttl, value);
    }
}

#[allow(clippy::too_many_arguments)]
fn cached<S: LiveSource + ?Sized, T>(
    use_cache: bool,
    source: &S,
    op: Op,
    key: String,
    ttl: Duration,
    unwrap: impl Fn(Cached) -> Option<T>,
    wrap: impl Fn(&T) -> Cached,
    call: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let key = cache_key(source, op, &key);
    if use_cache && let Some(hit) = cache_get(&key).and_then(&unwrap) {
        return Ok(hit);
    }
    let started = Instant::now();
    let result = call();
    record(&source.name(), op, started.elapsed(), result.is_ok());
    let value = result?;
    if use_cache {
        cache_put(key, ttl, wrap(&value));
    }
    Ok(value)
}

pub(crate) fn list_cached<S: LiveSource + ?Sized>(source: &S, rel: &[String]) -> Result<Vec<LiveEntry>> {
    cached(
        source.cache_lists(),
        source,
        Op::List,
        rel.join("\u{1e}"),
        LIST_FOR,
        |c| if let Cached::List(l) = c { Some(l) } else { None },
        |l| Cached::List(l.clone()),
        || source.list(rel),
    )
}

pub(crate) fn read_cached(source: &dyn LiveSource, rel: &[String]) -> Result<LiveDoc> {
    cached(
        source.cacheable(),
        source,
        Op::Read,
        rel.join("\u{1e}"),
        READ_FOR,
        |c| if let Cached::Doc(d) = c { Some(d) } else { None },
        |d| Cached::Doc(d.clone()),
        || source.read(rel),
    )
}

pub(crate) fn search_cached(source: &dyn LiveSource, query: &LiveQuery) -> Result<LiveFound> {
    let key = format!("{:?}\u{1e}{}\u{1e}{}", query.terms, query.within.join("\u{1e}"), query.limit);
    cached(
        source.cacheable(),
        source,
        Op::Search,
        key,
        SEARCH_FOR,
        |c| if let Cached::Found(f) = c { Some(f) } else { None },
        |f| Cached::Found(f.clone()),
        || source.search_found(query),
    )
}

/// [`LiveSource::search_pattern`], kept and timed like a search; `None` when the source can't.
pub(crate) fn search_pattern_cached(source: &dyn LiveSource, query: &PatternQuery) -> Option<Result<LiveFound>> {
    let key = cache_key(source, Op::Search, &format!("{query:?}\u{1e}pattern"));
    if source.cacheable()
        && let Some(Cached::Found(found)) = cache_get(&key)
    {
        return Some(Ok(found));
    }
    let started = Instant::now();
    let result = source.search_pattern(query)?;
    record(&source.name(), Op::Search, started.elapsed(), result.is_ok());
    if source.cacheable()
        && let Ok(found) = &result
    {
        cache_put(key, SEARCH_FOR, Cached::Found(found.clone()));
    }
    Some(result)
}

pub(crate) fn stat_live(source: &dyn LiveSource, rel: &[String]) -> Result<LiveEntry> {
    let started = Instant::now();
    let result = source.stat(rel);
    record(&source.name(), Op::Stat, started.elapsed(), result.is_ok());
    result
}

// ---------------------------------------------------------------------------------------------
// Timings

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Op {
    List,
    Read,
    Search,
    Stat,
}

impl Op {
    fn as_str(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Read => "read",
            Self::Search => "search",
            Self::Stat => "stat",
        }
    }
}

/// How long one kind of call to one source takes, over its recent calls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Timing {
    /// "gmail alex@gmail.com"
    pub source: String,
    /// "search", "read", "list" or "stat".
    pub op: String,
    pub calls: u64,
    pub failures: u64,
    pub median_ms: u64,
    pub p95_ms: u64,
}

/// Recent calls kept per source and kind, for the medians.
const RECENT: usize = 50;

#[derive(Default)]
struct Calls {
    calls: u64,
    failures: u64,
    recent: VecDeque<u64>,
}

static TIMINGS: LazyLock<Mutex<BTreeMap<(String, Op), Calls>>> = LazyLock::new(Default::default);

fn record(source: &str, op: Op, took: Duration, ok: bool) {
    let Ok(mut timings) = TIMINGS.lock() else { return };
    let calls = timings.entry((source.to_owned(), op)).or_default();
    calls.calls += 1;
    if !ok {
        calls.failures += 1;
    }
    calls.recent.push_back(u64::try_from(took.as_millis()).unwrap_or(u64::MAX));
    if calls.recent.len() > RECENT {
        calls.recent.pop_front();
    }
}

/// How the live sources this process used have been doing, slowest first.
pub fn timings() -> Vec<Timing> {
    let Ok(timings) = TIMINGS.lock() else { return Vec::new() };
    let mut out: Vec<Timing> = timings
        .iter()
        .map(|((source, op), calls)| {
            let mut sorted: Vec<u64> = calls.recent.iter().copied().collect();
            sorted.sort_unstable();
            let at = |q: f64| sorted.get(((sorted.len() as f64 - 1.0) * q).round() as usize).copied().unwrap_or(0);
            Timing {
                source: source.clone(),
                op: op.as_str().to_owned(),
                calls: calls.calls,
                failures: calls.failures,
                median_ms: at(0.5),
                p95_ms: at(0.95),
            }
        })
        .collect();
    out.sort_by(|a, b| b.median_ms.cmp(&a.median_ms).then_with(|| a.source.cmp(&b.source)));
    out
}

/// One round of an answer is a search and a read or two. An answer takes about three rounds, so
/// past this a source adds more than ~2 seconds to every answer, and a copy is worth keeping.
pub const SLOW_ROUND_MS: u64 = 700;

/// Per source: how long a round (a search, then reading what it found) takes, and whether that's
/// slow enough that keeping a copy would be worth it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Advice {
    pub source: String,
    pub round_ms: u64,
    pub calls: u64,
    pub keep_a_copy: bool,
}

pub fn advice(timings: &[Timing]) -> Vec<Advice> {
    let mut by_source: BTreeMap<&str, (u64, u64, u64)> = BTreeMap::new();
    for t in timings {
        let entry = by_source.entry(&t.source).or_default();
        entry.2 += t.calls;
        match t.op.as_str() {
            "search" => entry.0 = t.median_ms,
            "read" => entry.1 = t.median_ms,
            _ => {}
        }
    }
    by_source
        .into_iter()
        .map(|(source, (search, read, calls))| {
            let round_ms = search + read;
            Advice { source: source.to_owned(), round_ms, calls, keep_a_copy: round_ms > SLOW_ROUND_MS }
        })
        .collect()
}

/// Saves this process's timings into the drive's state, merged with other processes' (the app,
/// `savant`, the MCP server), so the app can show them.
pub fn save_timings(drive: &Drive) -> Result<()> {
    // One save at a time here; another process saving at once may win, never tear the file.
    static SAVING: Mutex<()> = Mutex::new(());
    let mine = timings();
    if mine.is_empty() {
        return Ok(());
    }
    let _saving = SAVING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut all: BTreeMap<(String, String), Timing> =
        saved_timings(drive).into_iter().map(|t| ((t.source.clone(), t.op.clone()), t)).collect();
    for t in mine {
        all.insert((t.source.clone(), t.op.clone()), t);
    }
    let all: Vec<Timing> = all.into_values().collect();
    let json = serde_json::to_vec_pretty(&all).map_err(|e| Error::Import(e.to_string()))?;
    drive.ensure_open()?;
    crate::drive::write_atomic(&timings_file(drive), &json)
}

/// Timings saved by every process using this drive.
pub fn saved_timings(drive: &Drive) -> Vec<Timing> {
    std::fs::read(timings_file(drive)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn timings_file(drive: &Drive) -> PathBuf {
    drive.state_dir().join("live timings.json")
}

// ---------------------------------------------------------------------------------------------
// Turning a grep pattern into a service search

/// What to ask a service for, so it finds the items a `grep` for `pattern` would match: the
/// words, or the alternatives of `a|b`. `None` when the pattern isn't words (a service can't run a
/// regular expression); then only what's on disk is searched. Alternatives too short to search
/// for ("$5") are left out, and the service is asked for the rest.
pub fn terms_for(pattern: &str, regex: bool) -> Option<Terms> {
    let usable = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).count() >= 2;
    if !regex {
        let t = pattern.trim();
        return usable(t).then(|| Terms::All(vec![t.to_owned()]));
    }
    let mut p = pattern.trim();
    for flag in ["(?i)", "(?-i)"] {
        p = p.strip_prefix(flag).unwrap_or(p);
    }
    if let Some(inner) = p.strip_prefix("(?:").and_then(|r| r.strip_suffix(')')) {
        p = inner;
    }
    let mut alternatives = Vec::new();
    let mut current = String::new();
    let mut chars = p.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                // Word boundaries: nothing to search for.
                'b' | '<' | '>' => {}
                // Only escaped punctuation stands for itself.
                e if e.is_ascii_punctuation() || e == ' ' => current.push(e),
                _ => return None,
            },
            '|' => alternatives.push(std::mem::take(&mut current)),
            '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' => return None,
            c => current.push(c),
        }
    }
    alternatives.push(current);
    let alternatives: Vec<String> =
        alternatives.into_iter().map(|a| a.trim().to_owned()).filter(|a| usable(a)).collect();
    match alternatives.len() {
        0 => None,
        1 => Some(Terms::All(alternatives)),
        _ => Some(Terms::Any(alternatives)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grep_patterns_become_service_searches_only_when_they_are_words() {
        assert_eq!(terms_for("seed round", false), Some(Terms::All(vec!["seed round".into()])));
        assert_eq!(
            terms_for(r"(?:\binvestor|\bsarah)", true),
            Some(Terms::Any(vec!["investor".into(), "sarah".into()]))
        );
        assert_eq!(terms_for(r"\$2\.5M", true), Some(Terms::All(vec!["$2.5M".into()])));
        assert_eq!(terms_for(r"invoice-\d+", true), None);
        assert_eq!(terms_for("a.*b", true), None);
        assert_eq!(terms_for("x", false), None);
    }

    #[test]
    fn angle_bracket_word_boundaries_are_not_searched_for() {
        assert_eq!(terms_for(r"\<seed\>", true), Some(Terms::All(vec!["seed".into()])));
        assert_eq!(terms_for(r"\Bseed", true), None);
    }

    #[test]
    fn alternatives_too_short_to_search_for_are_left_out() {
        assert_eq!(terms_for(r"(?:\bterm|\bsheet|\$5)", true), Some(Terms::Any(vec!["term".into(), "sheet".into()])));
        assert_eq!(terms_for(r"(?:\bseed|\$5)", true), Some(Terms::All(vec!["seed".into()])));
        assert_eq!(terms_for(r"(?:\$5|x)", true), None);
    }

    #[test]
    fn advice_says_keep_a_copy_when_a_round_is_slow() {
        let t = |source: &str, op: &str, ms| Timing {
            source: source.into(),
            op: op.into(),
            calls: 3,
            failures: 0,
            median_ms: ms,
            p95_ms: ms,
        };
        let advice = advice(&[t("gmail a", "search", 600), t("gmail a", "read", 400), t("notion a", "search", 200)]);
        assert!(advice.iter().any(|a| a.source == "gmail a" && a.keep_a_copy && a.round_ms == 1000));
        assert!(advice.iter().any(|a| a.source == "notion a" && !a.keep_a_copy));
    }
}
