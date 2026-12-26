//! The shell-style tools people and AI apps use to read the drive. Each takes an [`Access`] and
//! only ever touches what it allows; anything else behaves exactly like a missing path.
//!
//! Accounts read live (see [`crate::live`]) show up as folders like any other: `ls`, `cat` and
//! `stat` go to the service, and `grep` asks the service's own search for the files and then
//! checks their lines itself, so a match is a real match. What's on disk under the same folder is
//! shown too, and wins where both have an item.

use std::collections::BTreeMap;
use std::fs::{self, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use globset::{GlobBuilder, GlobMatcher};
use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::sinks::Lossy;
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkContextKind, SinkMatch};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::extract::{self, TextKind};
use crate::live::{self, LiveQuery, PatternQuery};
use crate::{Access, Drive, Error, Result, VPath, frontmatter};

pub const DEFAULT_CAT_LINES: usize = 400;
const MAX_CAT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_CAT_CHARS: usize = 120_000;
const MAX_LINE_CHARS: usize = 2_000;
const MAX_MATCH_CHARS: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Folder,
    File,
}

/// Where readable text for a file comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextSource {
    /// The file is text.
    Original,
    /// Text extracted from the file at import.
    Extracted,
    /// Read from the service just now (the account is read live).
    Live,
}

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub path: VPath,
    pub name: String,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    /// Whether `grep` and `cat` can read this file's text.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub searchable: bool,
    /// Read from the service it comes from, not from a copy on disk.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub live: bool,
    /// What a photo found by photo search says about itself: when and where it was taken, and with what.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub photo: Option<crate::photo_info::PhotoInfo>,
}

// ---------------------------------------------------------------------------------------------
// ls

pub fn ls(drive: &Drive, access: &Access, path: &VPath) -> Result<Vec<Entry>> {
    let requested = path;
    let local = resolve(drive, requested);
    // In a live source: by its real names, checked like those on disk.
    let live = live::live_path(drive, local.as_ref().unwrap_or(requested));
    let path = match (&local, &live) {
        (Some(local), _) => local.clone(),
        (None, Some(live)) => live.path.clone(),
        (None, None) => way_to_live(drive, requested).ok_or_else(|| not_found(requested))?,
    };
    let path = &path;
    if !access.can_see_in(drive, path) {
        return Err(not_found(requested));
    }
    if local.is_some() && crate::albums::is_album(path) && drive.os_path(path).is_file() {
        let album = crate::albums::load(drive, access, path)?;
        let mut seen = std::collections::BTreeSet::new();
        let mut entries = Vec::new();
        for item in album.items {
            let Some(real) = resolve(drive, &item.path) else { continue };
            if !access.can_read_in(drive, &real) || !seen.insert(real.clone()) {
                continue;
            }
            let Some(meta) = real_metadata(&drive.os_path(&real)) else { continue };
            if meta.is_file() && !crate::albums::is_album(&real) {
                entries.push(entry(drive, real, &meta));
            }
        }
        entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.path.cmp(&b.path)));
        return Ok(entries);
    }
    let readable_here = access.can_read_in(drive, path);
    let mut entries = match &local {
        Some(local) => {
            let meta = real_metadata(&drive.os_path(local)).ok_or_else(|| not_found(requested))?;
            if !meta.is_dir() {
                return Err(Error::NotAFolder(local.to_string()));
            }
            ls_disk(drive, access, local, readable_here)?
        }
        None => Vec::new(),
    };
    let mut found_live = false;
    if let Some(live) = &live {
        match live::list_cached(live.mount.source.as_ref(), &live.rel) {
            Ok(items) => {
                found_live = true;
                for item in items {
                    let Ok(child) = path.join(&item.name) else { continue };
                    let is_file = item.kind == Kind::File;
                    if !access.can_see_in(drive, &child)
                        || (!readable_here && is_file)
                        || has_entry(&entries, &item.name)
                    {
                        continue;
                    }
                    entries.push(Entry {
                        path: child,
                        name: item.name,
                        kind: item.kind,
                        size: item.size,
                        modified: item.modified,
                        searchable: is_file,
                        live: true,
                        photo: None,
                    });
                }
            }
            // What's on disk still shows when the service can't be reached.
            Err(e) if local.is_none() => return Err(e),
            Err(_) => {}
        }
    }
    // Folders on the way to a live account (`/personal/gmail` before anything is copied).
    for mount in live::mounts_below(drive, path) {
        let name = &mount.at.parts()[path.parts().len()];
        let Ok(child) = path.join(name) else { continue };
        if access.can_see_in(drive, &child) && !has_entry(&entries, name) {
            found_live = true;
            entries.push(Entry {
                path: child,
                name: name.clone(),
                kind: Kind::Folder,
                size: None,
                modified: None,
                searchable: false,
                live: true,
                photo: None,
            });
        }
    }
    if local.is_none() && !found_live {
        return Err(not_found(requested));
    }
    entries.sort_by(|a, b| {
        (a.kind != Kind::Folder, a.name.to_lowercase()).cmp(&(b.kind != Kind::Folder, b.name.to_lowercase()))
    });
    Ok(entries)
}

/// `path` spelled as the live sources below it spell it, when it leads to some
/// (`/personal/gmail` before anything is copied).
fn way_to_live(drive: &Drive, path: &VPath) -> Option<VPath> {
    let mount = live::mounts_below(drive, path).into_iter().next()?;
    mount.at.parts()[..path.parts().len()].iter().try_fold(VPath::root(), |p, part| p.join(part).ok())
}

fn has_entry(entries: &[Entry], name: &str) -> bool {
    let name = crate::vpath::fold(name);
    entries.iter().any(|e| crate::vpath::fold(&e.name) == name)
}

/// What's on disk in a folder.
fn ls_disk(drive: &Drive, access: &Access, path: &VPath, readable_here: bool) -> Result<Vec<Entry>> {
    let os = drive.os_path(path);
    let mut entries = Vec::new();
    for item in fs::read_dir(&os)? {
        let item = item?;
        let Some(name) = item.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(child) = path.join(&name) else {
            continue;
        };
        let Some(meta) = real_metadata(&item.path()) else {
            continue;
        };
        // In a folder that's only on the way to an allowed one, show just that way through.
        if !access.can_see_in(drive, &child) || (!readable_here && meta.is_file()) {
            continue;
        }
        entries.push(entry(drive, child, &meta));
    }
    Ok(entries)
}

// ---------------------------------------------------------------------------------------------
// what find, grep and tally look at: headers, dates and order

/// Which files a tool looks at, by their headers (emails, chats, notes) and their dates.
#[derive(Debug, Clone, Default)]
pub struct FileFilter {
    /// A header that must contain some text, ignoring case: `("from", "sarah")` keeps emails from
    /// any Sarah. An empty text only asks that the header is there. All of them must hold, and
    /// files without headers (attachments, documents) never match.
    pub headers: Vec<(String, String)>,
    /// Dated on or after this day (emails and chats carry the date they were sent).
    pub after: Option<chrono::NaiveDate>,
    /// Dated on or before this day.
    pub before: Option<chrono::NaiveDate>,
}

impl FileFilter {
    pub fn is_empty(&self) -> bool {
        self.headers.is_empty() && self.after.is_none() && self.before.is_none()
    }

    pub(crate) fn dates_ok(&self, day: Option<chrono::NaiveDate>) -> bool {
        if self.after.is_none() && self.before.is_none() {
            return true;
        }
        let Some(day) = day else { return false };
        !(self.after.is_some_and(|a| day < a) || self.before.is_some_and(|b| day > b))
    }

    pub(crate) fn headers_ok(&self, headers: Option<&BTreeMap<String, Value>>) -> bool {
        if self.headers.is_empty() {
            return true;
        }
        let Some(headers) = headers else { return false };
        self.headers.iter().all(|(field, wanted)| {
            let Some(value) = headers.get(&field.to_lowercase()) else { return false };
            let wanted = wanted.to_lowercase();
            wanted.is_empty() || header_values(value).iter().any(|v| v.to_lowercase().contains(&wanted))
        })
    }

    /// Whether a file on disk passes: its dates, then (only when asked) its headers.
    fn file_ok(&self, path: &VPath, os: &Path, meta: &Metadata) -> bool {
        self.span_ok(path, meta) && (self.headers.is_empty() || self.headers_ok(file_headers(os).as_ref()))
    }

    /// Whether what a file covers meets the dates asked for. A history named for its month or year
    /// (`2026-05.md`, `2026.md`) covers all of it, whatever day it was last written; anything else,
    /// its own day.
    pub(crate) fn span_ok(&self, path: &VPath, meta: &Metadata) -> bool {
        if self.after.is_none() && self.before.is_none() {
            return true;
        }
        let Some((first, last)) = file_span(path).or_else(|| modified_day(meta).map(|d| (d, d))) else {
            return false;
        };
        !(self.after.is_some_and(|a| last < a) || self.before.is_some_and(|b| first > b))
    }

    /// Whether a live file passes, by what the service says about it.
    fn live_ok(&self, doc: &live::LiveDoc) -> bool {
        let day = doc.modified.as_deref().and_then(|m| m.get(..10)).and_then(|d| parse_day(d).ok());
        self.dates_ok(day) && self.headers_ok(Some(&doc.headers))
    }
}

/// The days a history file covers, from its name: `2026-05.md` a month, `2026.md` a year.
fn file_span(path: &VPath) -> Option<(chrono::NaiveDate, chrono::NaiveDate)> {
    let stem = path.name()?.strip_suffix(".md")?;
    let year: i32 = stem.get(..4)?.parse().ok()?;
    match stem.len() {
        4 => Some((chrono::NaiveDate::from_ymd_opt(year, 1, 1)?, chrono::NaiveDate::from_ymd_opt(year, 12, 31)?)),
        7 if stem.as_bytes()[4] == b'-' => {
            let month: u32 = stem.get(5..7)?.parse().ok()?;
            let first = chrono::NaiveDate::from_ymd_opt(year, month, 1)?;
            let next = if month == 12 {
                chrono::NaiveDate::from_ymd_opt(year + 1, 1, 1)?
            } else {
                chrono::NaiveDate::from_ymd_opt(year, month + 1, 1)?
            };
            Some((first, next.pred_opt()?))
        }
        _ => None,
    }
}

/// A header's values as text: each item of a list (`to`, `labels`), or the value itself.
pub(crate) fn header_values(value: &Value) -> Vec<String> {
    let one = |v: &Value| match v {
        Value::String(s) => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    };
    match value {
        Value::Array(items) => items.iter().filter_map(one).filter(|s| !s.is_empty()).collect(),
        other => one(other).filter(|s| !s.is_empty()).into_iter().collect(),
    }
}

/// The headers at the top of a text file Savant wrote (emails, chats, notes); `None` for any
/// other file.
pub(crate) fn file_headers(os: &Path) -> Option<BTreeMap<String, Value>> {
    if !matches!(extract::classify(os), TextKind::Plain) {
        return None;
    }
    let mut file = fs::File::open(os).ok()?;
    let mut head = [0u8; 4];
    let n = file.read(&mut head).ok()?;
    if !head[..n].starts_with(b"---") {
        return None;
    }
    let mut bytes = head[..n].to_vec();
    // Generous, so an email with hundreds of recipients keeps its headers.
    file.take(256 * 1024).read_to_end(&mut bytes).ok()?;
    frontmatter::parse(&String::from_utf8_lossy(&bytes)).map(|(headers, _)| headers)
}

/// A day typed as YYYY-MM-DD.
pub fn parse_day(day: &str) -> Result<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(day.trim(), "%Y-%m-%d")
        .map_err(|_| Error::Pattern(format!("dates look like 2026-05-12, not {day:?}")))
}

/// Header filters typed as `field=text` (or `field:text`).
pub fn parse_header_filters<'a>(items: impl IntoIterator<Item = &'a str>) -> Result<Vec<(String, String)>> {
    items
        .into_iter()
        .map(|item| {
            let (field, text) = item
                .split_once('=')
                .or_else(|| item.split_once(':'))
                .ok_or_else(|| Error::Pattern(format!("a header filter looks like from=sarah, not {item:?}")))?;
            Ok((field.trim().to_lowercase(), text.trim().to_owned()))
        })
        .collect()
}

/// The order files come in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    /// By folder and name: for emails and chats, oldest first within each account.
    #[default]
    Path,
    /// Most recent first, across every folder.
    Newest,
    Oldest,
}

impl Sort {
    pub fn parse(text: &str) -> Result<Sort> {
        match text.trim().to_lowercase().as_str() {
            "" | "path" | "name" => Ok(Sort::Path),
            "newest" | "latest" | "recent" | "desc" => Ok(Sort::Newest),
            "oldest" | "earliest" | "asc" => Ok(Sort::Oldest),
            other => Err(Error::Pattern(format!("sort is \"newest\" or \"oldest\", not {other:?}"))),
        }
    }
}

/// Every visible, readable file under `start` (or `start` itself, if it's a file) that passes
/// the filter and the name glob, in the order asked for.
pub(crate) fn candidate_files(
    drive: &Drive,
    access: &Access,
    start: &VPath,
    glob: Option<&GlobMatcher>,
    filter: &FileFilter,
    sort: Sort,
    include_archive: bool,
) -> Result<Vec<(VPath, PathBuf, Metadata)>> {
    let all: Box<dyn Iterator<Item = (VPath, PathBuf, Metadata)>> = match file_at(drive, access, start)? {
        Target::File(path, os, meta) => Box::new(std::iter::once((path, os, meta))),
        Target::Folder(path) => {
            Box::new(walk(drive, access, &path).chain(crate::whole_mac::indexed_files(drive, access, &path)))
        }
    };
    let mut files: Vec<(VPath, PathBuf, Metadata)> = all
        .filter(|(path, os, meta)| {
            meta.is_file()
                && access.can_search_in(drive, path, include_archive)
                && glob.is_none_or(|g| g.is_match(path.name().unwrap_or_default()))
                && filter.file_ok(path, os, meta)
        })
        .collect();
    sort_by_date(&mut files, sort, |(_, _, meta)| meta.modified().ok());
    Ok(files)
}

fn sort_by_date<T>(items: &mut [T], sort: Sort, date: impl Fn(&T) -> Option<SystemTime>) {
    match sort {
        Sort::Path => {}
        Sort::Newest => items.sort_by_key(|item| std::cmp::Reverse(date(item))),
        Sort::Oldest => items.sort_by_key(|item| date(item).unwrap_or(SystemTime::UNIX_EPOCH)),
    }
}

// ---------------------------------------------------------------------------------------------
// find

#[derive(Debug, Clone, Default)]
pub struct FindOptions {
    /// Include archived items in AI searches (owners always see them).
    pub include_archive: bool,
    pub path: VPath,
    /// Glob on the file or folder name, case-insensitive (`*.pdf`, `*invoice*`).
    pub name: Option<String>,
    /// Modified on or after this day.
    pub after: Option<chrono::NaiveDate>,
    /// Modified on or before this day.
    pub before: Option<chrono::NaiveDate>,
    pub kind: Option<Kind>,
    /// Headers that must contain some text (see [`FileFilter::headers`]); only files have them.
    pub headers: Vec<(String, String)>,
    pub sort: Sort,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct FindResult {
    pub entries: Vec<Entry>,
    pub truncated: bool,
}

pub fn find(drive: &Drive, access: &Access, opts: &FindOptions) -> Result<FindResult> {
    let start = start_folder(drive, access, &opts.path)?;
    let name = opts.name.as_deref().map(compile_glob).transpose()?;
    let limit = if opts.limit == 0 { 200 } else { opts.limit };
    let filter = FileFilter { headers: opts.headers.clone(), after: opts.after, before: opts.before };
    let mut found: Vec<(VPath, PathBuf, Metadata)> = Vec::new();
    let mut truncated = false;
    for (path, os, meta) in walk(drive, access, &start).chain(crate::whole_mac::indexed_files(drive, access, &start)) {
        let kind = if meta.is_dir() || crate::albums::is_album(&path) { Kind::Folder } else { Kind::File };
        if opts.kind.is_some_and(|k| k != kind)
            || !access.can_search_in(drive, &path, opts.include_archive)
            || name.as_ref().is_some_and(|g| !g.is_match(path.name().unwrap_or_default()))
            || !filter.span_ok(&path, &meta)
            || (!filter.headers.is_empty() && (kind == Kind::Folder || !filter.headers_ok(file_headers(&os).as_ref())))
        {
            continue;
        }
        // In date order, everything is gathered first; in path order, the first `limit` will do.
        if opts.sort == Sort::Path && found.len() == limit {
            truncated = true;
            break;
        }
        found.push((path, os, meta));
    }
    if opts.sort == Sort::Newest {
        // What's dated ahead of now (next year's calendar) isn't the latest of anything: it comes
        // after everything that has happened (see `newest_first`).
        let ahead = SystemTime::now() + std::time::Duration::from_secs(24 * 60 * 60);
        found.sort_by_key(|(_, _, meta)| {
            let at = meta.modified().ok();
            (at.is_some_and(|t| t > ahead), std::cmp::Reverse(at))
        });
    } else {
        sort_by_date(&mut found, opts.sort, |(_, _, meta)| meta.modified().ok());
    }
    if found.len() > limit {
        found.truncate(limit);
        truncated = true;
    }
    let mut entries: Vec<Entry> = found.into_iter().map(|(path, os, meta)| entry_at(drive, path, &os, &meta)).collect();
    if opts.sort == Sort::Newest {
        let live = newest_live(drive, access, opts, name.as_ref(), &filter, limit);
        if !live.is_empty() {
            entries.extend(live);
            newest_first(&mut entries);
            if entries.len() > limit {
                entries.truncate(limit);
                truncated = true;
            }
        }
    }
    Ok(FindResult { entries, truncated })
}

/// The newest files of the accounts read live under where a `find` looks, for those that can say
/// (Gmail). Live accounts aren't walked like folders on disk, so without this "the latest email"
/// finds nothing once email is no longer copied. An account that can't be reached is left out: what
/// was found elsewhere still stands.
fn newest_live(
    drive: &Drive,
    access: &Access,
    opts: &FindOptions,
    name: Option<&GlobMatcher>,
    filter: &FileFilter,
    limit: usize,
) -> Vec<Entry> {
    // Folders aren't dated by a service, and headers would mean reading every email.
    if opts.kind == Some(Kind::Folder) || !filter.headers.is_empty() {
        return Vec::new();
    }
    let scope = resolve(drive, &opts.path).unwrap_or_else(|| opts.path.clone());
    let mut asks: Vec<(live::Mount, Vec<String>, VPath)> = Vec::new();
    if let Some(live) = live::live_path(drive, &scope) {
        asks.push((live.mount, live.rel, live.path));
    }
    asks.extend(live::mounts_below(drive, &scope).into_iter().map(|m| (m.clone(), Vec::new(), m.at)));
    let mut entries = Vec::new();
    for (mount, within, top) in asks {
        // Linked folders were walked file by file already.
        if crate::whole_mac::indexed_mount(drive, &mount.at)
            || !access.can_search_below(drive, &top, opts.include_archive)
        {
            continue;
        }
        let Some(Ok(newest)) = mount.source.newest(&within, limit) else { continue };
        for (rel, item) in newest {
            let Some(path) = rel.iter().try_fold(mount.at.clone(), |p, part| p.join(part).ok()) else { continue };
            let day = item.modified.as_deref().and_then(|m| m.get(..10)).and_then(|d| parse_day(d).ok());
            // Copied already: the walk of the disk found it.
            if item.kind != Kind::File
                || !access.can_search_in(drive, &path, opts.include_archive)
                || resolve(drive, &path).is_some()
                || name.is_some_and(|g| !g.is_match(path.name().unwrap_or_default()))
                || !filter.dates_ok(day)
            {
                continue;
            }
            entries.push(Entry {
                name: item.name,
                kind: Kind::File,
                size: item.size,
                modified: item.modified,
                searchable: true,
                live: true,
                photo: None,
                path,
            });
        }
    }
    entries
}

/// Newest first by when each says it's from. What's dated ahead of now (next year's calendar)
/// isn't "the latest" of anything, so it comes after everything that has happened; undated last.
fn newest_first(entries: &mut [Entry]) {
    let now = chrono::Utc::now() + chrono::Duration::days(1);
    let when = |e: &Entry| e.modified.as_deref().and_then(|m| chrono::DateTime::parse_from_rfc3339(m).ok());
    entries.sort_by_key(|e| match when(e) {
        Some(at) if at > now => (1, std::cmp::Reverse(at.timestamp())),
        Some(at) => (0, std::cmp::Reverse(at.timestamp())),
        None => (2, std::cmp::Reverse(0)),
    });
}

// ---------------------------------------------------------------------------------------------
// cat

#[derive(Debug, Clone, Serialize)]
pub struct CatResult {
    pub path: VPath,
    pub source: TextSource,
    /// 1-based number of the first line returned.
    pub start_line: usize,
    pub total_lines: usize,
    pub lines: Vec<String>,
    /// More lines follow (ask again with a later `offset`).
    pub truncated: bool,
}

/// Lines `offset..offset+limit` (1-based) of a file's text. For PDFs and other documents this is
/// the extracted text; [`get_original`] gives the file itself.
/// A text file's text decoded, when it's in an older encoding (Latin-1, Windows-1252) that a search
/// reading its bytes would miss. Judged from its first lines; at most 64 MB is decoded.
fn older_encoding_text(os: &Path) -> Option<String> {
    let mut head = Vec::new();
    fs::File::open(os).ok()?.take(64 * 1024).read_to_end(&mut head).ok()?;
    // Whole lines only, so a character cut at the end isn't taken for another encoding.
    if let Some(end) = head.iter().rposition(|b| *b == b'\n') {
        head.truncate(end + 1);
    }
    if !extract::needs_decoding(&head) {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(os).ok()?.take(extract::MAX_EXTRACT_BYTES).read_to_end(&mut bytes).ok()?;
    Some(extract::decode_text(&bytes).into_owned())
}

/// A linked file's text for `cat`, read now if no search has yet. A recording's transcript is made
/// in the background, once macOS allows it: until then it says so rather than transcribing here.
fn linked_text_now(drive: &Drive, path: &VPath, os: &Path) -> Result<String> {
    let Some((target, source)) = text_target_with(drive, path, os, crate::whole_mac::Extract::Now) else {
        let size = fs::metadata(os).map(|m| m.len()).unwrap_or(0);
        if extract::classify(os) == TextKind::Extractable(extract::Format::Recording)
            && size <= extract::MAX_EXTRACT_BYTES
        {
            return Err(Error::NotReadYet(format!(
                "{path} is a recording: its transcript is made in the background (macOS may ask to allow \
                 Speech Recognition for Savant). Try again later, or use get_original for the file itself."
            )));
        }
        return Err(Error::NoText(path.to_string()));
    };
    if source == TextSource::Original {
        // The file itself: too big is said, not cut short (as reading a linked folder always has).
        let size = fs::metadata(&target)?.len();
        if size > crate::links::MAX_FILE_BYTES {
            return Err(Error::Live(format!(
                "{path} is too big to read here ({} MB; the most is {} MB): use get_original for the file itself",
                size / (1024 * 1024),
                crate::links::MAX_FILE_BYTES / (1024 * 1024)
            )));
        }
        // Decoded just as grep searches it.
        if let Some(text) = older_encoding_text(&target) {
            return Ok(text);
        }
    }
    let mut bytes = Vec::new();
    fs::File::open(&target)?.take(MAX_CAT_BYTES).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn cat(drive: &Drive, access: &Access, path: &VPath, offset: usize, limit: usize) -> Result<CatResult> {
    let (path, text, source) = match readable_file(drive, access, path) {
        Ok((path, os)) => {
            let (target, source) = text_target(drive, &path, &os).ok_or_else(|| Error::NoText(path.to_string()))?;
            let mut bytes = Vec::new();
            fs::File::open(&target)?.take(MAX_CAT_BYTES).read_to_end(&mut bytes)?;
            (path, extract::decode_text(&bytes).into_owned(), source)
        }
        Err(Error::NotFound(_)) => match live::live_path(drive, path) {
            Some(live) if access.can_read_in(drive, &live.path) => {
                let source = live.mount.source.as_ref();
                if live.rel.is_empty() || live::stat_live(source, &live.rel)?.kind == Kind::Folder {
                    return Err(Error::IsAFolder(live.path.to_string()));
                }
                // A file in a folder on this Mac: its text the way searches see it, read now if it
                // hasn't been (a transcript excepted: that's made in the background).
                let local =
                    source.local_file(&live.rel).filter(|_| crate::whole_mac::indexed_mount(drive, &live.mount.at));
                let text = match local {
                    Some(os) => linked_text_now(drive, &live.path, &os)?,
                    None => live::read_cached(source, &live.rel)?.text,
                };
                (live.path, text, TextSource::Live)
            }
            _ => return Err(not_found(path)),
        },
        Err(e) => return Err(e),
    };
    let path = &path;
    let all: Vec<&str> = text.lines().collect();
    let start = offset.max(1);
    let limit = if limit == 0 { DEFAULT_CAT_LINES } else { limit };
    let mut lines = Vec::new();
    let mut chars = 0;
    for line in all.iter().skip(start - 1).take(limit) {
        let line = clip(line, MAX_LINE_CHARS);
        chars += line.len();
        if chars > MAX_CAT_CHARS && !lines.is_empty() {
            break;
        }
        lines.push(line);
    }
    let truncated = start - 1 + lines.len() < all.len();
    Ok(CatResult { path: path.clone(), source, start_line: start, total_lines: all.len(), lines, truncated })
}

// ---------------------------------------------------------------------------------------------
// grep

#[derive(Debug, Clone)]
pub struct GrepOptions {
    /// Include archived items in AI searches (owners always see them).
    pub include_archive: bool,
    pub pattern: String,
    pub path: VPath,
    /// Treat `pattern` as a regular expression instead of plain text.
    pub regex: bool,
    /// `None` = smart case: case-insensitive unless the pattern has a capital letter.
    pub case_sensitive: Option<bool>,
    /// Only search files whose name matches this glob.
    pub glob: Option<String>,
    /// Words that must also be somewhere in the same file (plain text, ignoring case), like
    /// `rg -l sarah | xargs rg "term sheet"`.
    pub all_of: Vec<String>,
    /// Only files with these headers and dates.
    pub filter: FileFilter,
    /// The matching lines, each matching file once, or only how many there are.
    pub output: GrepOutput,
    /// The order files are searched and shown in.
    pub sort: Sort,
    /// Lines shown before and after each match, like `rg -C` (at most 5).
    pub context: usize,
    /// Most matching lines returned; with [`GrepOutput::Files`], most files listed.
    pub max_matches: usize,
    pub max_per_file: usize,
    /// Longest line returned; longer lines are cut to a window around the match.
    pub line_chars: usize,
}

impl GrepOptions {
    pub fn new(pattern: impl Into<String>) -> Self {
        Self {
            include_archive: false,
            pattern: pattern.into(),
            path: VPath::root(),
            regex: false,
            case_sensitive: None,
            glob: None,
            all_of: Vec::new(),
            filter: FileFilter::default(),
            output: GrepOutput::Lines,
            sort: Sort::Path,
            context: 0,
            max_matches: 100,
            max_per_file: 10,
            line_chars: MAX_MATCH_CHARS,
        }
    }
}

/// What grep returns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GrepOutput {
    /// The matching lines, grouped by file (it stops at `max_matches`).
    #[default]
    Lines,
    /// Each matching file once with how many lines match; every file is searched, so the totals
    /// are exact (like `rg -c`).
    Files,
    /// Only the totals.
    Count,
}

impl GrepOutput {
    pub fn parse(text: &str) -> Result<GrepOutput> {
        match text.trim().to_lowercase().as_str() {
            "" | "lines" | "content" => Ok(GrepOutput::Lines),
            "files" | "files_with_matches" | "paths" => Ok(GrepOutput::Files),
            "count" | "counts" => Ok(GrepOutput::Count),
            other => Err(Error::Pattern(format!("output is \"lines\", \"files\" or \"count\", not {other:?}"))),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GrepMatch {
    pub path: VPath,
    pub line: u64,
    pub text: String,
    /// A line shown around a match, not a match itself.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub context: bool,
}

/// A matching file, for [`GrepOutput::Files`].
#[derive(Debug, Clone, Serialize)]
pub struct FileHit {
    pub path: VPath,
    /// How many of its lines match.
    pub lines: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GrepResult {
    pub matches: Vec<GrepMatch>,
    /// With [`GrepOutput::Files`]: the matching files listed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileHit>,
    pub files_searched: usize,
    pub files_matched: usize,
    /// Matching lines in all (exact for files and count; for lines, those returned).
    pub lines_matched: usize,
    /// Stopped early (at `max_matches`, or a live search stopped at its limit); there may be more.
    pub truncated: bool,
    /// Documents in linked folders whose text isn't there yet (the background reads them).
    #[serde(skip_serializing_if = "is_zero")]
    pub unread: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl GrepResult {
    fn empty() -> Self {
        GrepResult {
            matches: Vec::new(),
            files: Vec::new(),
            files_searched: 0,
            files_matched: 0,
            lines_matched: 0,
            truncated: false,
            unread: 0,
        }
    }

    /// Each matching file once, in the order found.
    pub fn files(&self) -> Vec<&VPath> {
        if !self.files.is_empty() {
            return self.files.iter().map(|f| &f.path).collect();
        }
        let mut files: Vec<&VPath> = Vec::new();
        for m in &self.matches {
            if files.last() != Some(&&m.path) {
                files.push(&m.path);
            }
        }
        files
    }
}

pub fn grep(drive: &Drive, access: &Access, opts: &GrepOptions) -> Result<GrepResult> {
    if opts.pattern.is_empty() {
        return Err(Error::Pattern("the pattern is empty".to_owned()));
    }
    let glob = opts.glob.as_deref().map(compile_glob).transpose()?;
    let mut run = GrepRun::new(opts)?;

    // A single file can be searched directly.
    let files = match candidate_files(
        drive,
        access,
        &opts.path,
        glob.as_ref(),
        &opts.filter,
        opts.sort,
        opts.include_archive,
    ) {
        Ok(files) => files,
        Err(Error::NotFound(_)) => {
            match live::live_path(drive, &opts.path) {
                // One live file: read it and match its lines.
                Some(live)
                    if !live.rel.is_empty()
                        && access.can_read_in(drive, &live.path)
                        && live::stat_live(live.mount.source.as_ref(), &live.rel)
                            .is_ok_and(|e| e.kind == Kind::File) =>
                {
                    if !access.can_search_in(drive, &live.path, opts.include_archive) {
                        return Ok(run.result);
                    }
                    if glob.as_ref().is_some_and(|g| !g.is_match(live.path.name().unwrap_or_default())) {
                        return Ok(run.result);
                    }
                    let doc = live::read_cached(live.mount.source.as_ref(), &live.rel)?;
                    if opts.filter.live_ok(&doc) {
                        run.search(&live.path, Haystack::Text(&doc.text), doc.modified.clone());
                    }
                    return Ok(run.result);
                }
                // A live folder: searched below.
                Some(live) if access.can_see_in(drive, &live.path) => Vec::new(),
                Some(_) => return Err(not_found(&opts.path)),
                // Nothing there, in a live source (found nowhere), or on the way to some.
                None if access.can_see_in(drive, &opts.path)
                    && (live::mount_of(drive, &opts.path).is_some() || way_to_live(drive, &opts.path).is_some()) =>
                {
                    Vec::new()
                }
                None => return Err(not_found(&opts.path)),
            }
        }
        Err(e) => return Err(e),
    };

    let _reading = crate::whole_mac::reading();
    let skipped = crate::whole_mac::deferred();
    for (path, os, meta) in files {
        let Some((target, source)) = text_target(drive, &path, &os) else {
            continue;
        };
        // A linked text file in an older encoding (Latin-1, Windows-1252) is searched decoded.
        let decoded = (source == TextSource::Original && !target.starts_with(drive.root()))
            .then(|| older_encoding_text(&target))
            .flatten();
        let haystack = match &decoded {
            Some(text) => {
                // Only so much is decoded: past it, there may be more.
                run.result.truncated |= meta.len() > extract::MAX_EXTRACT_BYTES;
                Haystack::Text(text)
            }
            None => Haystack::File(&target),
        };
        if !run.search(&path, haystack, modified(&meta)) {
            return Ok(run.result);
        }
    }
    // Documents not read yet (the background reads them): there may be more.
    run.result.unread += crate::whole_mac::deferred() - skipped;
    grep_live(drive, access, opts, glob.as_ref(), &mut run)?;
    Ok(run.result)
}

/// Where a file's text is: on disk, or already read (from a service).
#[derive(Clone, Copy)]
enum Haystack<'a> {
    File(&'a Path),
    Text(&'a str),
}

/// One grep under way: the matchers, the searcher and what's been found so far.
struct GrepRun<'a> {
    opts: &'a GrepOptions,
    matcher: RegexMatcher,
    /// One per `all_of` word.
    also: Vec<RegexMatcher>,
    searcher: Searcher,
    /// Without context lines, for the `all_of` checks.
    plain: Searcher,
    context: usize,
    max_matches: usize,
    max_per_file: usize,
    line_chars: usize,
    /// Matching lines kept so far (context lines not counted).
    kept: usize,
    result: GrepResult,
}

impl<'a> GrepRun<'a> {
    fn new(opts: &'a GrepOptions) -> Result<Self> {
        let matcher = line_matcher(&opts.pattern, opts.regex, opts.case_sensitive)?;
        let also = opts
            .all_of
            .iter()
            .map(|w| w.trim())
            .filter(|w| !w.is_empty())
            .map(|w| line_matcher(w, false, Some(false)))
            .collect::<Result<Vec<_>>>()?;
        let context = if opts.output == GrepOutput::Lines { opts.context.min(5) } else { 0 };
        let searcher = SearcherBuilder::new()
            .line_number(true)
            .binary_detection(BinaryDetection::quit(b'\x00'))
            .before_context(context)
            .after_context(context)
            .build();
        let plain = SearcherBuilder::new().binary_detection(BinaryDetection::quit(b'\x00')).build();
        Ok(GrepRun {
            opts,
            matcher,
            also,
            searcher,
            plain,
            context,
            max_matches: opts.max_matches.max(1),
            max_per_file: opts.max_per_file.max(1),
            line_chars: opts.line_chars.max(40),
            kept: 0,
            result: GrepResult::empty(),
        })
    }

    /// Searches one file's text. Returns false once grep has enough and should stop.
    fn search(&mut self, path: &VPath, haystack: Haystack<'_>, modified: Option<String>) -> bool {
        self.result.files_searched += 1;
        if !self.also.iter().all(|also| has_line(&mut self.plain, also, haystack)) {
            return true;
        }
        let keep = self.opts.output == GrepOutput::Lines;
        // With dates asked for, a chat or history's lines count by the day they're under.
        let filter = &self.opts.filter;
        let days = if filter.after.is_some() || filter.before.is_some() {
            let text = match haystack {
                Haystack::File(os) => fs::read(os).map(|b| extract::decode_text(&b).into_owned()).unwrap_or_default(),
                Haystack::Text(text) => text.to_owned(),
            };
            crate::tally::line_days(path, &text)
        } else {
            None
        };
        let mut sink = LineSink {
            matcher: &self.matcher,
            path,
            line_chars: self.line_chars,
            out: &mut self.result.matches,
            keep,
            context: self.context,
            matched: 0,
            room: if keep { self.max_per_file.min(self.max_matches - self.kept) } else { 0 },
            days: days.as_deref().map(|days| (days, filter)),
        };
        let searched = match haystack {
            Haystack::File(os) => self.searcher.search_path(&self.matcher, os, &mut sink),
            Haystack::Text(text) => self.searcher.search_slice(&self.matcher, text.as_bytes(), &mut sink),
        };
        let matched = sink.matched;
        if searched.is_err() || matched == 0 {
            return true;
        }
        self.result.files_matched += 1;
        self.result.lines_matched += matched;
        match self.opts.output {
            GrepOutput::Lines => {
                self.kept += matched;
                if self.kept >= self.max_matches {
                    self.result.truncated = true;
                    return false;
                }
            }
            GrepOutput::Files => {
                if self.result.files.len() < self.max_matches {
                    self.result.files.push(FileHit { path: path.clone(), lines: matched, modified });
                }
            }
            GrepOutput::Count => {}
        }
        true
    }
}

/// Whether any line matches (stops at the first).
fn has_line(searcher: &mut Searcher, matcher: &RegexMatcher, haystack: Haystack<'_>) -> bool {
    let mut found = false;
    let sink = Lossy(|_, _| {
        found = true;
        Ok(false)
    });
    let _ = match haystack {
        Haystack::File(os) => searcher.search_path(matcher, os, sink),
        Haystack::Text(text) => searcher.search_slice(matcher, text.as_bytes(), sink),
    };
    found
}

/// Takes a file's matching lines (and the lines around them) for grep, or only counts them.
struct LineSink<'a> {
    matcher: &'a RegexMatcher,
    path: &'a VPath,
    line_chars: usize,
    out: &'a mut Vec<GrepMatch>,
    /// Keep the lines (else only count them).
    keep: bool,
    context: usize,
    /// Matching lines in this file so far.
    matched: usize,
    /// Matching lines this file may still add.
    room: usize,
    /// Each line's day, and the dates asked for: lines outside them don't match.
    days: Option<(&'a [Option<chrono::NaiveDate>], &'a FileFilter)>,
}

impl LineSink<'_> {
    fn push(&mut self, number: Option<u64>, bytes: &[u8], context: bool) {
        let line = extract::decode_text(bytes);
        let line = line.trim_end();
        let at = if context { 0 } else { self.matcher.find(line.as_bytes()).ok().flatten().map_or(0, |m| m.start()) };
        self.out.push(GrepMatch {
            path: self.path.clone(),
            line: number.unwrap_or(0),
            text: snippet(line, at, self.line_chars),
            context,
        });
    }
}

impl Sink for LineSink<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, _: &Searcher, found: &SinkMatch<'_>) -> std::io::Result<bool> {
        if let Some((days, filter)) = self.days {
            let day =
                found.line_number().and_then(|n| days.get(usize::try_from(n).ok()?.checked_sub(1)?)).copied().flatten();
            if !filter.dates_ok(day) {
                return Ok(true);
            }
        }
        if !self.keep {
            self.matched += 1;
            return Ok(true);
        }
        // A match past what this file may add: done with it.
        if self.room == 0 {
            return Ok(false);
        }
        self.matched += 1;
        self.push(found.line_number(), found.bytes(), false);
        self.room -= 1;
        // With context, carry on for the lines after the last match.
        Ok(self.room > 0 || self.context > 0)
    }

    fn context(&mut self, _: &Searcher, line: &SinkContext<'_>) -> std::io::Result<bool> {
        if !self.keep {
            return Ok(true);
        }
        if self.room == 0 && *line.kind() != SinkContextKind::After {
            return Ok(false);
        }
        self.push(line.line_number(), line.bytes(), true);
        Ok(true)
    }
}

/// Items a live search returns at most, per account and grep: a search is a round trip, and
/// reading what it found is more.
const LIVE_HITS: usize = 25;

/// The part of a grep that's read live: the service's search finds the files, and their lines are
/// matched here like any file's.
fn grep_live(
    drive: &Drive,
    access: &Access,
    opts: &GrepOptions,
    glob: Option<&GlobMatcher>,
    run: &mut GrepRun<'_>,
) -> Result<()> {
    let terms = live::terms_for(&opts.pattern, opts.regex);
    let scope = resolve(drive, &opts.path).unwrap_or_else(|| opts.path.clone());
    let mut searches: Vec<(live::Mount, Vec<String>, VPath)> = Vec::new();
    if let Some(live) = live::live_path(drive, &scope) {
        searches.push((live.mount, live.rel, live.path));
    }
    searches.extend(live::mounts_below(drive, &scope).into_iter().map(|m| (m.clone(), Vec::new(), m.at)));
    for (mount, within, top) in searches {
        // Linked folders were searched file by file above.
        if crate::whole_mac::indexed_mount(drive, &mount.at) {
            continue;
        }
        if !access.can_search_below(drive, &top, opts.include_archive) {
            continue;
        }
        let source = mount.source.as_ref();
        // A source that matches lines itself takes the pattern as it is; a service, its words.
        let pattern = PatternQuery {
            pattern: opts.pattern.clone(),
            regex: opts.regex,
            case_sensitive: opts.case_sensitive,
            within: within.clone(),
            limit: LIVE_HITS,
        };
        let found = match live::search_pattern_cached(source, &pattern) {
            Some(found) => found,
            None => match &terms {
                Some(terms) => {
                    live::search_cached(source, &LiveQuery { terms: terms.clone(), within, limit: LIVE_HITS })
                }
                None => continue,
            },
        };
        // A service that can't be reached leaves the rest of the search standing.
        let Ok(found) = found else { continue };
        if found.stopped_early {
            run.result.truncated = true;
        }
        for hit in found.hits {
            let Some(path) = hit.rel.iter().try_fold(mount.at.clone(), |p, part| p.join(part).ok()) else {
                continue;
            };
            // Copied already: the disk was searched above.
            if !access.can_search_in(drive, &path, opts.include_archive)
                || resolve(drive, &path).is_some()
                || glob.is_some_and(|g| !g.is_match(path.name().unwrap_or_default()))
                || run.result.matches.iter().any(|m| m.path == path)
                || run.result.files.iter().any(|f| f.path == path)
            {
                continue;
            }
            // Headers and dates are the service's; the text may have come with the search.
            let (text, modified) = match hit.text {
                Some(text) if opts.filter.is_empty() => (text, None),
                _ => match live::read_cached(source, &hit.rel) {
                    Ok(doc) if opts.filter.live_ok(&doc) => (doc.text, doc.modified),
                    _ => continue,
                },
            };
            if !run.search(&path, Haystack::Text(&text), modified) {
                return Ok(());
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// stat

#[derive(Debug, Clone, Serialize)]
pub struct Stat {
    pub path: VPath,
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<TextSource>,
    /// Headers of emails and chats (from, to, date, subject, labels…).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, Value>,
    /// Folders: how many visible items are directly inside.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<usize>,
    /// Read live: where to open it in the service.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

pub fn stat(drive: &Drive, access: &Access, path: &VPath) -> Result<Stat> {
    let requested = path;
    let Some(path) = &resolve(drive, requested) else {
        return stat_live(drive, access, requested);
    };
    if !access.can_see_in(drive, path) {
        return Err(not_found(requested));
    }
    let os = drive.os_path(path);
    let meta = real_metadata(&os).ok_or_else(|| not_found(requested))?;
    let parts = path.parts();
    let vault = match parts.first() {
        Some(id) => Some(drive.config()?.vault(id).map_or_else(|| id.clone(), |v| v.name.clone())),
        None => None,
    };
    let mut stat = Stat {
        path: path.clone(),
        kind: Kind::Folder,
        size: None,
        modified: modified(&meta),
        vault,
        service: parts.get(1).cloned(),
        account: parts.get(2).cloned(),
        file_type: None,
        text: None,
        headers: BTreeMap::new(),
        items: None,
        link: None,
    };
    if meta.is_dir() {
        stat.items = Some(ls(drive, access, path)?.len());
        return Ok(stat);
    }
    if !access.can_read_in(drive, path) {
        return Err(not_found(requested));
    }
    if crate::albums::is_album(path) {
        let album = crate::albums::load(drive, access, path)?;
        stat.file_type = Some("application/x-savant-album".into());
        stat.headers.insert("title".into(), Value::String(album.title));
        stat.headers.insert("created".into(), Value::String(album.created));
        stat.items = Some(ls(drive, access, path)?.len());
        return Ok(stat);
    }
    stat.kind = Kind::File;
    stat.size = Some(crate::standins::size(drive, path, meta.len()));
    stat.file_type = Some(mime_type(&os).to_owned());
    stat.text = text_source(drive, path, &os);
    if stat.text == Some(TextSource::Original) {
        let mut head = Vec::new();
        // Generous, so an email with hundreds of recipients keeps its headers.
        fs::File::open(&os)?.take(256 * 1024).read_to_end(&mut head)?;
        // Lossy: the cut can land inside a multi-byte character.
        let head = String::from_utf8_lossy(&head);
        if let Some((headers, _)) = frontmatter::parse(&head) {
            stat.headers = headers;
        }
    }
    Ok(stat)
}

/// `stat` of something only the service has.
fn stat_live(drive: &Drive, access: &Access, requested: &VPath) -> Result<Stat> {
    // By its real names, checked like those on disk.
    let live = live::live_path(drive, requested);
    let path = match &live {
        Some(live) => live.path.clone(),
        None => way_to_live(drive, requested).ok_or_else(|| not_found(requested))?,
    };
    let path = &path;
    if !access.can_see_in(drive, path) {
        return Err(not_found(requested));
    }
    let parts = path.parts();
    let vault = match parts.first() {
        Some(id) => Some(drive.config()?.vault(id).map_or_else(|| id.clone(), |v| v.name.clone())),
        None => None,
    };
    let mut stat = Stat {
        path: path.clone(),
        kind: Kind::Folder,
        size: None,
        modified: None,
        vault,
        service: parts.get(1).cloned(),
        account: parts.get(2).cloned(),
        file_type: None,
        text: None,
        headers: BTreeMap::new(),
        items: None,
        link: None,
    };
    let Some(live::LivePath { mount, rel, .. }) = live else {
        stat.items = Some(ls(drive, access, path)?.len());
        return Ok(stat);
    };
    let item = live::stat_live(mount.source.as_ref(), &rel)?;
    stat.modified = item.modified;
    if item.kind == Kind::Folder {
        stat.items = Some(ls(drive, access, path)?.len());
        return Ok(stat);
    }
    if !access.can_read_in(drive, path) {
        return Err(not_found(requested));
    }
    // Getting metadata (including changing a storage mode) must not decode a linked binary
    // or run OCR. A finished scan supplies its extracted text separately.
    if let Some(os) = mount.source.local_file(&rel)
        && !matches!(extract::classify(&os), TextKind::Plain | TextKind::MaybeText)
    {
        stat.kind = Kind::File;
        stat.size = item.size;
        stat.file_type = Some(mime_type(&os).to_owned());
        stat.text = text_source(drive, path, &os);
        stat.link = Some(file_uri(&os));
        return Ok(stat);
    }
    let doc = live::read_cached(mount.source.as_ref(), &rel)?;
    stat.kind = Kind::File;
    stat.size = item.size.or(doc.size).or(Some(doc.text.len() as u64));
    stat.file_type = doc.file_type.or_else(|| Some("text/markdown".to_owned()));
    stat.text = Some(TextSource::Live);
    stat.headers = doc.headers;
    stat.link = doc.link;
    Ok(stat)
}

// ---------------------------------------------------------------------------------------------
// get_original

#[derive(Debug, Clone, Serialize)]
pub struct Original {
    pub path: VPath,
    pub local_path: PathBuf,
    pub file_uri: String,
    pub size: u64,
    pub file_type: String,
}

/// The original file itself, exactly as it arrived.
pub fn get_original(drive: &Drive, access: &Access, path: &VPath) -> Result<Original> {
    get_original_with_progress(drive, access, path, &|_| {})
}

pub fn get_original_with_progress(
    drive: &Drive,
    access: &Access,
    path: &VPath,
    progress: &dyn Fn(crate::location::Progress),
) -> Result<Original> {
    let (path, os) = match readable_file(drive, access, path) {
        Err(Error::NotFound(_)) => {
            let Some(live::LivePath { mount, rel, path }) =
                live::live_path(drive, path).filter(|live| access.can_read_in(drive, &live.path))
            else {
                return Err(not_found(path));
            };
            // On this computer (a linked folder): the file itself.
            if let Some(os) = mount.source.local_file(&rel).filter(|os| real_metadata(os).is_some_and(|m| m.is_file()))
            {
                let meta = fs::metadata(&os)?;
                return Ok(Original {
                    path,
                    file_uri: file_uri(&os),
                    size: meta.len(),
                    file_type: mime_type(&os).to_owned(),
                    local_path: os,
                });
            }
            let doc = live::read_cached(mount.source.as_ref(), &rel)?;
            return Err(Error::Live(match doc.link {
                Some(link) => format!(
                    "{path} is read live from the service, not kept in the drive: open it at {link}, or read its text with cat"
                ),
                None => format!("{path} is read live from the service, not kept in the drive: read its text with cat"),
            }));
        }
        other => other?,
    };
    crate::standins::ensure_local(drive, &path, progress)?;
    crate::standins::finish_open(drive, &path);
    let meta = fs::metadata(&os)?;
    Ok(Original {
        path,
        file_uri: file_uri(&os),
        size: meta.len(),
        file_type: mime_type(&os).to_owned(),
        local_path: os,
    })
}

// ---------------------------------------------------------------------------------------------
// usage

#[derive(Debug, Clone, Serialize)]
pub struct VaultUsage {
    pub id: String,
    pub name: String,
    pub isolated: bool,
    pub files: u64,
    pub bytes: u64,
    /// Per service folder (gmail, drive, chatgpt…), largest first.
    pub services: Vec<ServiceUsage>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServiceUsage {
    pub service: String,
    pub accounts: usize,
    pub files: u64,
    pub bytes: u64,
}

/// How much is in each vault the caller can see, and in each service inside it.
pub fn usage(drive: &Drive, access: &Access) -> Result<Vec<VaultUsage>> {
    let config = drive.config()?;
    let mut out = Vec::new();
    for vault in &config.vaults {
        let Some(vault_path) = resolve(drive, &VPath::root().join(&vault.id)?) else {
            continue;
        };
        if !access.can_see_in(drive, &vault_path) || !drive.os_path(&vault_path).is_dir() {
            continue;
        }
        let mut services: BTreeMap<String, (std::collections::BTreeSet<String>, u64, u64)> = BTreeMap::new();
        let (mut files, mut bytes) = (0, 0);
        for (path, _, meta) in walk(drive, access, &vault_path) {
            if !meta.is_file() || !access.can_read_in(drive, &path) {
                continue;
            }
            files += 1;
            bytes += meta.len();
            let parts = path.parts();
            if parts.len() >= 3 {
                let entry = services.entry(parts[1].clone()).or_default();
                if parts.len() >= 4 {
                    entry.0.insert(parts[2].clone());
                }
                entry.1 += 1;
                entry.2 += meta.len();
            }
        }
        let mut services: Vec<ServiceUsage> = services
            .into_iter()
            .map(|(service, (accounts, files, bytes))| ServiceUsage { service, accounts: accounts.len(), files, bytes })
            .collect();
        services.sort_by_key(|s| std::cmp::Reverse(s.bytes));
        out.push(VaultUsage {
            id: vault.id.clone(),
            name: vault.name.clone(),
            isolated: vault.isolated,
            files,
            bytes,
            services,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// shared helpers

/// Text to search or show for a file: the file itself if it's text, else its extracted text.
/// Text saved as UTF-16 or Latin-1 is read from the UTF-8 copy made at import. A linked file's
/// text is never copied: it's read where it is, and a document's text is pulled out when first
/// needed (see [`crate::whole_mac::extracted_text`]).
pub fn text_target(drive: &Drive, path: &VPath, os: &Path) -> Option<(PathBuf, TextSource)> {
    text_target_with(drive, path, os, crate::whole_mac::Extract::Search)
}

/// Where a file's text comes from, without reading or extracting anything: for listings and stat.
fn text_source(drive: &Drive, path: &VPath, os: &Path) -> Option<TextSource> {
    let linked = !(os.starts_with(drive.root()) && os.exists());
    // A listing may hand over where it would be in the drive: look at the linked file itself.
    let real = if linked && !os.exists() { crate::whole_mac::local_file(drive, path) } else { None };
    let os = real.as_deref().unwrap_or(os);
    match extract::classify(os) {
        TextKind::Extractable(_) if linked => {
            (!crate::albums::is_album(path) && crate::whole_mac::still_in_place(os)).then_some(TextSource::Extracted)
        }
        _ => text_target(drive, path, os).map(|(_, source)| source),
    }
}

pub(crate) fn text_target_with(
    drive: &Drive,
    path: &VPath,
    os: &Path,
    how: crate::whole_mac::Extract,
) -> Option<(PathBuf, TextSource)> {
    // Album manifests contain paths the reader might not be allowed to see. Treat them as
    // folders everywhere: only ls exposes their individually permission-checked references.
    if crate::albums::is_album(path) {
        return None;
    }
    let kind = extract::classify(os);
    let linked = !(os.starts_with(drive.root()) && os.exists());
    if linked && !crate::whole_mac::still_in_place(os) {
        return None;
    }
    let copy = || {
        let text = drive.text_path(path);
        (!linked && text.is_file()).then_some((text, TextSource::Extracted))
    };
    match kind {
        TextKind::Plain | TextKind::MaybeText => copy().or_else(|| {
            (kind == TextKind::Plain || extract::looks_like_text(os)).then(|| (os.to_path_buf(), TextSource::Original))
        }),
        TextKind::Extractable(_) if linked => {
            crate::whole_mac::extracted_text(drive, path, os, how).map(|text| (text, TextSource::Extracted))
        }
        TextKind::Extractable(_) => copy(),
        TextKind::Opaque => None,
    }
}

/// Every visible folder and file under `start` (not `start` itself), in name order. Never
/// follows links and never enters hidden folders such as `.savant`.
pub fn walk(drive: &Drive, access: &Access, start: &VPath) -> impl Iterator<Item = (VPath, PathBuf, Metadata)> + use<> {
    let root = drive.root().to_path_buf();
    let filter_root = root.clone();
    let filter_access = access.clone();
    // Traverse by permission, then filter each result by its nearest mode setting. A file
    // can have a different mode from a surrounding folder. No excluded contents are read.
    let result_access = access.clone();
    let result_drive = drive.clone();
    let mut builder = ignore::WalkBuilder::new(start.to_os(&root));
    builder
        .standard_filters(false)
        .hidden(true)
        .follow_links(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(move |e| VPath::from_os(&filter_root, e.path()).is_some_and(|p| filter_access.can_see(&p)));
    builder.build().filter_map(move |item| {
        let item = item.ok()?;
        if item.depth() == 0 {
            return None;
        }
        let meta = real_metadata(item.path())?;
        let path = VPath::from_os(&root, item.path())?;
        result_access.can_see_in(&result_drive, &path).then(|| (path, item.into_path(), meta))
    })
}

/// The path as it really exists in the drive. Each name must appear in its folder's listing —
/// exactly, or ignoring case and Unicode spelling the way macOS and Windows compare names — and no
/// step along the way may be a link. So permissions are always checked on the real names, and
/// aliases (links, other spellings, Windows short names) lead nowhere. `None` when there's no
/// such item.
pub fn resolve(drive: &Drive, path: &VPath) -> Option<VPath> {
    let mut real = VPath::root();
    let mut os = drive.root().to_path_buf();
    for part in path.parts() {
        if !fs::symlink_metadata(&os).ok()?.is_dir() {
            return None;
        }
        let name = listed_name(&os, part)?;
        real = real.join(&name).ok()?;
        os.push(&name);
        real_metadata(&os)?;
    }
    Some(real)
}

/// The name in `folder`'s listing that `wanted` is: itself, else one equal ignoring case and
/// Unicode spelling (as macOS and Windows compare names). `None` when there's none.
pub(crate) fn listed_name(folder: &Path, wanted: &str) -> Option<String> {
    let folded = crate::vpath::fold(wanted);
    let mut found: Option<String> = None;
    for item in fs::read_dir(folder).ok()?.flatten() {
        let name = item.file_name();
        let Some(name) = name.to_str() else { continue };
        if name == wanted {
            return Some(name.to_owned());
        }
        if found.is_none() && crate::vpath::fold(name) == folded {
            found = Some(name.to_owned());
        }
    }
    found
}

/// What `grep` matches lines with.
pub(crate) fn line_matcher(pattern: &str, regex: bool, case_sensitive: Option<bool>) -> Result<RegexMatcher> {
    let mut builder = RegexMatcherBuilder::new();
    builder.fixed_strings(!regex);
    match case_sensitive {
        Some(true) => {}
        Some(false) => {
            builder.case_insensitive(true);
        }
        None => {
            builder.case_smart(true);
        }
    }
    builder.build(pattern).map_err(|e| Error::Pattern(e.to_string()))
}

/// Whether `grep` would find a line of `text`, as it searches a file's text.
pub(crate) fn has_matching_line(matcher: &RegexMatcher, text: &str) -> bool {
    let mut searcher = SearcherBuilder::new().binary_detection(BinaryDetection::quit(b'\x00')).build();
    let mut found = false;
    let _ = searcher.search_slice(
        matcher,
        text.as_bytes(),
        Lossy(|_, _| {
            found = true;
            Ok(false)
        }),
    );
    found
}

pub(crate) fn start_folder(drive: &Drive, access: &Access, requested: &VPath) -> Result<VPath> {
    if resolve(drive, requested).is_none() {
        let item = stat(drive, access, requested)?;
        return if item.kind == Kind::Folder { Ok(item.path) } else { Err(Error::NotAFolder(requested.to_string())) };
    }
    let path = resolve(drive, requested).ok_or_else(|| not_found(requested))?;
    if !access.can_see_in(drive, &path) {
        return Err(not_found(requested));
    }
    match real_metadata(&drive.os_path(&path)) {
        Some(meta) if meta.is_dir() => Ok(path),
        Some(_) => Err(Error::NotAFolder(requested.to_string())),
        None => Err(not_found(requested)),
    }
}

enum Target {
    File(VPath, PathBuf, Metadata),
    Folder(VPath),
}

/// A readable file, or a visible folder to search inside.
fn file_at(drive: &Drive, access: &Access, requested: &VPath) -> Result<Target> {
    if resolve(drive, requested).is_none() {
        let item = stat(drive, access, requested)?;
        if item.kind == Kind::Folder {
            return Ok(Target::Folder(item.path));
        }
        if access.can_read_in(drive, &item.path)
            && let Some(os) = crate::whole_mac::local_file(drive, &item.path)
            && let Some(meta) = real_metadata(&os)
        {
            return Ok(Target::File(item.path, os, meta));
        }
        return Err(not_found(requested));
    }
    let path = resolve(drive, requested).ok_or_else(|| not_found(requested))?;
    if !access.can_see_in(drive, &path) {
        return Err(not_found(requested));
    }
    let os = drive.os_path(&path);
    match real_metadata(&os) {
        Some(meta) if meta.is_file() && access.can_read_in(drive, &path) => Ok(Target::File(path, os, meta)),
        Some(meta) if meta.is_dir() => Ok(Target::Folder(path)),
        _ => Err(not_found(requested)),
    }
}

fn readable_file(drive: &Drive, access: &Access, requested: &VPath) -> Result<(VPath, PathBuf)> {
    let path = resolve(drive, requested).ok_or_else(|| not_found(requested))?;
    if !access.can_read_in(drive, &path) {
        return Err(not_found(requested));
    }
    let os = drive.os_path(&path);
    match real_metadata(&os) {
        Some(meta) if meta.is_file() && !crate::albums::is_album(&path) => Ok((path, os)),
        Some(_) => Err(Error::IsAFolder(requested.to_string())),
        None => Err(not_found(requested)),
    }
}

/// Metadata of a real file or folder. Links are treated as missing, so nothing can lead outside.
fn real_metadata(os: &Path) -> Option<Metadata> {
    let meta = fs::symlink_metadata(os).ok()?;
    (meta.is_file() || meta.is_dir()).then_some(meta)
}

pub(crate) fn entry(drive: &Drive, path: VPath, meta: &Metadata) -> Entry {
    let os = drive.os_path(&path);
    entry_at(drive, path, &os, meta)
}

/// [`entry`] for a file whose place on disk is already known (a linked one found by a walk).
fn entry_at(drive: &Drive, path: VPath, os: &Path, meta: &Metadata) -> Entry {
    let is_file = meta.is_file() && !crate::albums::is_album(&path);
    let linked = !os.starts_with(drive.root()) || (!os.exists() && live::mount_of(drive, &path).is_some());
    Entry {
        name: path.name().unwrap_or("/").to_owned(),
        kind: if is_file { Kind::File } else { Kind::Folder },
        size: is_file.then(|| crate::standins::size(drive, &path, meta.len())),
        modified: modified(meta),
        searchable: is_file && text_source(drive, &path, os).is_some(),
        live: linked,
        photo: None,
        path,
    }
}

fn not_found(path: &VPath) -> Error {
    Error::NotFound(path.to_string())
}

pub(crate) fn compile_glob(pattern: &str) -> Result<GlobMatcher> {
    GlobBuilder::new(pattern)
        .case_insensitive(true)
        .literal_separator(true)
        .build()
        .map(|g| g.compile_matcher())
        .map_err(|e| Error::Pattern(e.to_string()))
}

fn modified(meta: &Metadata) -> Option<String> {
    let time: chrono::DateTime<chrono::Local> = meta.modified().ok()?.into();
    Some(time.to_rfc3339_opts(chrono::SecondsFormat::Secs, false))
}

fn modified_day(meta: &Metadata) -> Option<chrono::NaiveDate> {
    let time: SystemTime = meta.modified().ok()?;
    Some(chrono::DateTime::<chrono::Local>::from(time).date_naive())
}

/// `line`, or — when it's longer than `max_chars` — a window of it around the byte offset `at`
/// (where the match is), so the match is always visible.
pub fn snippet(line: &str, at: usize, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        return line.to_owned();
    }
    let at_char = line.char_indices().take_while(|(i, _)| *i < at).count();
    let start = at_char.saturating_sub(max_chars / 3);
    let body: String = line.chars().skip(start).take(max_chars).collect();
    let more_after = start + max_chars < line.chars().count();
    format!("{}{body}{}", if start > 0 { "…" } else { "" }, if more_after { "…" } else { "" })
}

fn clip(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

pub fn mime_type(path: &Path) -> &'static str {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "doc" => "application/msword",
        "md" | "markdown" => "text/markdown",
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "eml" => "message/rfc822",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "svg" => "image/svg+xml",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "zip" => "application/zip",
        _ if extract::is_text(path) => "text/plain",
        _ => "application/octet-stream",
    }
}

fn file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let raw = if raw.starts_with('/') { raw } else { format!("/{raw}") };
    let mut uri = String::from("file://");
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~@:".contains(&b) {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// Traverse a linked folder through its checked listings; the same boundary is used for every
/// original read. Names go through VPath before resolving against a checked local folder.
pub(crate) fn walk_linked(
    mount: &live::Mount,
    errors: &mut Vec<String>,
) -> Result<Vec<(VPath, PathBuf, live::LiveEntry)>> {
    // A folder on this computer, in one pass like ripgrep: far quicker than folder by folder.
    mount.source.stat(&[])?;
    if let Some(walked) = mount.source.walk_all(&|_, _, _| true, errors) {
        return Ok(walked
            .into_iter()
            .filter_map(|(rel, os, meta)| {
                let path = rel.iter().try_fold(mount.at.clone(), |p, n| p.join(n)).ok()?;
                let name = rel.last().cloned().unwrap_or_default();
                let modified = meta.modified().ok().map(|t| {
                    chrono::DateTime::<chrono::Local>::from(t).to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
                });
                let entry = if meta.is_dir() {
                    live::LiveEntry { modified, ..live::LiveEntry::folder(name) }
                } else {
                    live::LiveEntry::file(name, Some(meta.len()), modified)
                };
                Some((path, os, entry))
            })
            .collect());
    }
    let mut pending = vec![(mount.at.clone(), Vec::<String>::new())];
    let mut files = Vec::new();
    while let Some((at, rel)) = pending.pop() {
        let entries = match mount.source.list(&rel) {
            Ok(entries) => entries,
            Err(e) if rel.is_empty() => return Err(e),
            Err(e) => {
                errors.push(format!("{at}: {e}"));
                continue;
            }
        };
        let folder = mount.source.local_folder(&rel);
        if let Some(os) = &folder {
            files.push((at.clone(), os.clone(), mount.source.stat(&rel)?));
        }
        for entry in entries {
            let Ok(path) = at.join(&entry.name) else {
                continue;
            };
            let mut child = rel.clone();
            child.push(entry.name.clone());
            if entry.kind == Kind::Folder {
                pending.push((path, child));
            } else if let Some(folder) = &folder {
                // This exact name just came from the source's filtered listing. Resolve it
                // once, rather than listing a large parent again for every child.
                let os = VPath::root().join(&entry.name)?.to_os(folder);
                if real_metadata(&os).is_some_and(|m| m.is_file()) {
                    files.push((path, os, entry));
                }
            }
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_are_clipped_on_character_boundaries() {
        assert_eq!(clip("héllo", 2), "hé…");
        assert_eq!(clip("hi", 5), "hi");
    }

    #[test]
    fn long_lines_are_cut_around_the_match() {
        let line = format!("{} the acquisition offer came in", "filler ".repeat(100));
        let at = line.find("acquisition").unwrap_or(0);
        let cut = snippet(&line, at, 60);
        assert!(cut.contains("acquisition offer"), "{cut}");
        assert!(cut.starts_with('…'));
        assert_eq!(snippet("short", 0, 60), "short");
    }

    #[test]
    fn file_uris_escape_spaces() {
        assert_eq!(
            file_uri(Path::new("/Users/alex/Savant/startup/Seed Round.pdf")),
            "file:///Users/alex/Savant/startup/Seed%20Round.pdf"
        );
    }
}
