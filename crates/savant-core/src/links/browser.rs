//! A browser's history and bookmarks, read where the browser keeps them:
//!
//! ```text
//! /personal/chrome/me/history/2026-05.md    every page visited that month, by day
//! /personal/chrome/me/bookmarks.md          bookmarks, with their folders as headings
//! ```
//!
//! Chrome, Arc, Brave and Edge keep history in a `History` SQLite database (in microseconds since
//! 1601) and bookmarks in a `Bookmarks` JSON file; Safari keeps `History.db` (seconds since 2001)
//! and `Bookmarks.plist`. The browser keeps its database locked while it runs, so each read works
//! on a copy in the temporary folder, deleted right after. Videos watched in the browser (YouTube)
//! are in the history like any other page. A search matches each month's page as `cat` shows it.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone};
use rusqlite::Connection;
use serde_json::Value;

use crate::ingest::doc::{Doc, link, one_line};
use crate::live::{LiveDoc, LiveEntry, LiveFound, LiveHit, LiveQuery, LiveSource, PatternQuery, Terms};
use crate::{Error, Result, tools};

/// Seconds from 1601-01-01 (Chrome's start of time) to 1970-01-01.
const CHROME_EPOCH: i64 = 11_644_473_600;
/// Seconds from 1970-01-01 to 2001-01-01 (Safari's start of time).
const SAFARI_EPOCH: i64 = 978_307_200;
/// The most folder levels kept; deeper folders' bookmarks go into the deepest one.
const MAX_DEPTH: usize = 32;
/// A search stops after this long, with what it found so far.
const SEARCH_TIME: Duration = Duration::from_secs(10);

pub const FULL_DISK_ACCESS: &str =
    "Savant needs Full Disk Access to read Safari's history: System Settings → Privacy & Security → Full Disk Access";

pub(crate) struct BrowserSource {
    /// "chrome", "arc", "brave", "edge" or "safari".
    id: String,
    profile: PathBuf,
}

impl BrowserSource {
    pub(crate) fn new(id: &str, profile: PathBuf) -> Self {
        Self { id: id.to_owned(), profile }
    }

    fn safari(&self) -> bool {
        self.id == "safari"
    }

    fn label(&self) -> &'static str {
        super::browser_name(&self.id)
    }

    fn history_file(&self) -> PathBuf {
        self.profile.join(if self.safari() { "History.db" } else { "History" })
    }

    fn bookmarks_file(&self) -> PathBuf {
        self.profile.join(if self.safari() { "Bookmarks.plist" } else { "Bookmarks" })
    }

    /// Whether the profile can be read at all: a plain reason when not (Safari's needs Full Disk
    /// Access).
    fn check(&self) -> Result<()> {
        let denied = |e: &std::io::Error| e.kind() == std::io::ErrorKind::PermissionDenied;
        match fs::read_dir(&self.profile) {
            Ok(_) => {}
            Err(e) if denied(&e) => return Err(self.no_access()),
            Err(_) => {
                return Err(Error::Live(format!(
                    "{}'s profile folder isn't at {} (is {} installed?)",
                    self.label(),
                    self.profile.display(),
                    self.label()
                )));
            }
        }
        for file in [self.history_file(), self.bookmarks_file()] {
            if let Err(e) = fs::File::open(&file)
                && denied(&e)
            {
                return Err(self.no_access());
            }
        }
        Ok(())
    }

    fn no_access(&self) -> Error {
        if self.safari() {
            Error::Live(FULL_DISK_ACCESS.into())
        } else {
            Error::Live(format!(
                "Savant isn't allowed to read {}'s profile at {}",
                self.label(),
                self.profile.display()
            ))
        }
    }

    /// The history database (a fresh copy), or `None` when the browser has none yet.
    fn history(&self) -> Result<Option<History>> {
        let file = self.history_file();
        if !file.is_file() {
            return Ok(None);
        }
        let copy = TempCopy::of(&file, &self.id).map_err(|e| self.unreadable(&e.to_string()))?;
        let conn = Connection::open(&copy.path).map_err(|e| self.unreadable(&e.to_string()))?;
        Ok(Some(History { conn, safari: self.safari(), _copy: copy }))
    }

    fn unreadable(&self, why: &str) -> Error {
        if why.contains("ermission") || why.contains("not permitted") {
            return self.no_access();
        }
        Error::Live(format!("couldn't read {}'s history: {why}", self.label()))
    }

    fn bookmarks(&self) -> Result<Option<Folder>> {
        let file = self.bookmarks_file();
        if !file.is_file() {
            return Ok(None);
        }
        let root = if self.safari() {
            let plist = plist::Value::from_file(&file).map_err(|e| self.bad_bookmarks(&e.to_string()))?;
            safari_folder(&plist, 0).unwrap_or_default()
        } else {
            let json: Value =
                serde_json::from_slice(&fs::read(&file)?).map_err(|e| self.bad_bookmarks(&e.to_string()))?;
            chrome_bookmarks(&json)
        };
        Ok(Some(root))
    }

    fn bad_bookmarks(&self, why: &str) -> Error {
        Error::Live(format!("couldn't read {}'s bookmarks: {why}", self.label()))
    }

    fn month_doc(&self, history: &History, month: &str) -> Result<Option<String>> {
        let Some((from, to)) = month_range(month) else { return Ok(None) };
        let visits = history.visits(Some((from, to))).map_err(|e| self.unreadable(&e.to_string()))?;
        Ok((!visits.is_empty()).then(|| render_month(self.label(), month, &visits)))
    }

    fn bookmarks_doc(&self, root: &Folder) -> String {
        let mut body = String::new();
        render_folder(root, 0, &[], &mut body);
        Doc {
            fields: vec![("service", self.label().into()), ("bookmarks", root.count().into())],
            title: format!("{} bookmarks", self.label()),
            body,
        }
        .render()
    }
}

impl LiveSource for BrowserSource {
    fn name(&self) -> String {
        format!("{} {}", self.id, self.profile.display())
    }

    fn list(&self, rel: &[String]) -> Result<Vec<LiveEntry>> {
        self.check()?;
        match rel {
            [] => {
                let mut out = Vec::new();
                if self.history_file().is_file() {
                    out.push(LiveEntry::folder("history"));
                }
                if let Ok(meta) = fs::metadata(self.bookmarks_file()) {
                    out.push(LiveEntry::file("bookmarks.md", None, modified(meta.modified().ok())));
                }
                Ok(out)
            }
            [history] if history == "history" => {
                let Some(history) = self.history()? else { return Ok(Vec::new()) };
                let times = history.visit_times().map_err(|e| self.unreadable(&e.to_string()))?;
                let mut months: std::collections::BTreeMap<String, i64> = Default::default();
                // A visit without a time (0) would be in 1601.
                for at in times.into_iter().filter(|at| *at > 0) {
                    let Some(local) = Local.timestamp_opt(at, 0).single() else { continue };
                    let last = months.entry(month_of(&local)).or_insert(at);
                    *last = (*last).max(at);
                }
                Ok(months
                    .into_iter()
                    .map(|(month, last)| {
                        LiveEntry::file(
                            format!("{month}.md"),
                            None,
                            modified(DateTime::from_timestamp(last, 0).map(Into::into)),
                        )
                    })
                    .collect())
            }
            [file] if file == "bookmarks.md" => Err(Error::NotAFolder(file.clone())),
            [history, _] if history == "history" => Err(Error::NotAFolder(rel.join("/"))),
            _ => Err(Error::NotFound(rel.join("/"))),
        }
    }

    fn read(&self, rel: &[String]) -> Result<LiveDoc> {
        self.check()?;
        let missing = || Error::NotFound(rel.join("/"));
        let text = match rel {
            [file] if file == "bookmarks.md" => self.bookmarks_doc(&self.bookmarks()?.ok_or_else(missing)?),
            [history] if history == "history" => return Err(Error::IsAFolder(rel.join("/"))),
            [history, file] if history == "history" => {
                let month = file.strip_suffix(".md").ok_or_else(missing)?;
                let history = self.history()?.ok_or_else(missing)?;
                self.month_doc(&history, month)?.ok_or_else(missing)?
            }
            _ => return Err(missing()),
        };
        Ok(LiveDoc {
            size: Some(text.len() as u64),
            text,
            file_type: Some("text/markdown".into()),
            ..LiveDoc::default()
        })
    }

    fn search(&self, query: &LiveQuery) -> Result<Vec<LiveHit>> {
        self.search_found(query).map(|found| found.hits)
    }

    fn search_found(&self, query: &LiveQuery) -> Result<LiveFound> {
        let words: Vec<String> = query.terms.words().iter().map(|w| w.to_lowercase()).collect();
        let all = matches!(query.terms, Terms::All(_));
        self.find(&query.within, query.limit, &|text| {
            // Every letter's case, not only a to z.
            let text = text.to_lowercase();
            if all {
                words.iter().all(|w| text.contains(w.as_str()))
            } else {
                words.iter().any(|w| text.contains(w.as_str()))
            }
        })
    }

    fn search_pattern(&self, query: &PatternQuery) -> Option<Result<LiveFound>> {
        let matcher = match tools::line_matcher(&query.pattern, query.regex, query.case_sensitive) {
            Ok(matcher) => matcher,
            Err(e) => return Some(Err(e)),
        };
        Some(self.find(&query.within, query.limit, &|text| tools::has_matching_line(&matcher, text)))
    }
}

impl BrowserSource {
    /// The files at or below `within` (the bookmarks, history months, most recent first) whose
    /// text as `cat` shows it `wanted` takes: day headings, times and hosts count too.
    fn find(&self, within: &[String], limit: usize, wanted: &dyn Fn(&str) -> bool) -> Result<LiveFound> {
        self.check()?;
        let (bookmarks, history, only_month) = match within {
            [] => (true, true, None),
            [file] if file == "bookmarks.md" => (true, false, None),
            [history] if history == "history" => (false, true, None),
            [history, file] if history == "history" => (false, true, file.strip_suffix(".md").map(str::to_owned)),
            _ => (false, false, None),
        };
        let mut found = LiveFound::default();
        if bookmarks && let Some(root) = self.bookmarks()? {
            let text = self.bookmarks_doc(&root);
            if wanted(&text) {
                found.hits.push(LiveHit { rel: vec!["bookmarks.md".into()], text: Some(text) });
            }
        }
        if history && let Some(db) = self.history()? {
            let months: BTreeSet<String> = match only_month {
                Some(month) if month_range(&month).is_some() => BTreeSet::from([month]),
                Some(_) => return Err(Error::NotFound(within.join("/"))),
                None => {
                    let times = db.visit_times().map_err(|e| self.unreadable(&e.to_string()))?;
                    // A visit without a time (0) would be in 1601.
                    times
                        .into_iter()
                        .filter(|at| *at > 0)
                        .filter_map(|at| Local.timestamp_opt(at, 0).single())
                        .map(|at| month_of(&at))
                        .collect()
                }
            };
            // A month at a time, so a long history is never all in memory.
            let started = Instant::now();
            for month in months.into_iter().rev() {
                if found.hits.len() >= limit || started.elapsed() > SEARCH_TIME {
                    found.stopped_early = true;
                    break;
                }
                if let Some(text) = self.month_doc(&db, &month)?.filter(|text| wanted(text)) {
                    found.hits.push(LiveHit { rel: vec!["history".into(), format!("{month}.md")], text: Some(text) });
                }
            }
        }
        if found.hits.len() > limit {
            found.hits.truncate(limit);
            found.stopped_early = true;
        }
        Ok(found)
    }
}

// ---------------------------------------------------------------------------------------------
// History

struct Visit {
    /// Unix seconds.
    at: i64,
    url: String,
    title: String,
}

/// A copy of the history database, open. The copy goes when this does.
struct History {
    conn: Connection,
    safari: bool,
    _copy: TempCopy,
}

impl History {
    /// When every visit was, in Unix seconds.
    fn visit_times(&self) -> rusqlite::Result<Vec<i64>> {
        let sql = if self.safari {
            format!("SELECT CAST(visit_time AS INTEGER) + {SAFARI_EPOCH} FROM history_visits")
        } else {
            format!("SELECT visit_time / 1000000 - {CHROME_EPOCH} FROM visits")
        };
        let mut statement = self.conn.prepare(&sql)?;
        statement.query_map([], |row| row.get::<_, i64>(0))?.collect()
    }

    /// Visits between two times (Unix seconds, the end excluded), oldest first.
    fn visits(&self, range: Option<(i64, i64)>) -> rusqlite::Result<Vec<Visit>> {
        let select = if self.safari {
            format!(
                "SELECT CAST(v.visit_time AS INTEGER) + {SAFARI_EPOCH}, i.url, COALESCE(v.title, '') \
                 FROM history_visits v JOIN history_items i ON i.id = v.history_item"
            )
        } else {
            format!(
                "SELECT v.visit_time / 1000000 - {CHROME_EPOCH}, u.url, COALESCE(u.title, '') \
                 FROM visits v JOIN urls u ON u.id = v.url"
            )
        };
        let mut conditions: Vec<String> = Vec::new();
        let mut params: Vec<rusqlite::types::Value> = Vec::new();
        if let Some((from, to)) = range {
            conditions.push("v.visit_time >= ? AND v.visit_time < ?".to_owned());
            for at in [from, to] {
                params.push(if self.safari {
                    rusqlite::types::Value::Real((at - SAFARI_EPOCH) as f64)
                } else {
                    rusqlite::types::Value::Integer((at + CHROME_EPOCH).saturating_mul(1_000_000))
                });
            }
        }
        let mut sql = select;
        if !conditions.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conditions.join(" AND "));
        }
        sql.push_str(" ORDER BY v.visit_time");
        let mut statement = self.conn.prepare(&sql)?;
        statement
            .query_map(rusqlite::params_from_iter(params), |row| {
                Ok(Visit { at: row.get(0)?, url: row.get(1)?, title: row.get(2)? })
            })?
            .collect()
    }
}

/// A copy of a database (with its journal, so what the browser just wrote is in it) in a folder
/// of its own in the temporary folder, made just for it (so nothing put there beforehand, a link
/// say, is written through); deleted when dropped.
pub(crate) struct TempCopy {
    pub(crate) path: PathBuf,
    _dir: tempfile::TempDir,
}

impl TempCopy {
    pub(crate) fn of(file: &Path, id: &str) -> std::io::Result<Self> {
        let dir = tempfile::Builder::new().prefix(&format!("savant-{id}-history-")).tempdir()?;
        let path = dir.path().join("History.sqlite");
        let sides = ["-wal", "-journal"];
        let stamps = || {
            let mut files = vec![file.to_path_buf()];
            files.extend(sides.iter().map(|suffix| with_suffix(file, suffix)));
            files.iter().map(|f| fs::metadata(f).ok().map(|m| (m.len(), m.modified().ok()))).collect::<Vec<_>>()
        };
        // The browser may write while this copies: copied again when it did, so the database and
        // its journal are from the same moment.
        for _ in 0..3 {
            let before = stamps();
            for (from, to) in std::iter::once((file.to_path_buf(), path.clone()))
                .chain(sides.iter().map(|suffix| (with_suffix(file, suffix), with_suffix(&path, suffix))))
            {
                let _ = fs::remove_file(&to);
                if from == file || from.is_file() {
                    let mut source = fs::File::open(&from)?;
                    let mut copy = fs::OpenOptions::new().write(true).create_new(true).open(&to)?;
                    std::io::copy(&mut source, &mut copy)?;
                }
            }
            if stamps() == before {
                break;
            }
        }
        Ok(Self { path, _dir: dir })
    }
}

/// `History` → `History-wal`.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut side = path.as_os_str().to_owned();
    side.push(suffix);
    PathBuf::from(side)
}

fn month_of(at: &DateTime<Local>) -> String {
    format!("{:04}-{:02}", at.year(), at.month())
}

/// "2026-05" → its first second and the next month's, in Unix seconds (local time).
fn month_range(month: &str) -> Option<(i64, i64)> {
    let (year, number) = month.split_once('-')?;
    let (year, number): (i32, u32) = (year.parse().ok()?, number.parse().ok()?);
    let start = NaiveDate::from_ymd_opt(year, number, 1)?;
    let end = if number == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(year, number + 1, 1)?
    };
    let at = |day: NaiveDate| Local.from_local_datetime(&day.and_hms_opt(0, 0, 0)?).earliest().map(|t| t.timestamp());
    Some((at(start)?, at(end)?))
}

/// A month of visits as a document, like a Takeout history's: by day, each with its time.
fn render_month(service: &str, month: &str, visits: &[Visit]) -> String {
    let mut body = String::new();
    let mut day = String::new();
    let mut seen = BTreeSet::new();
    let mut entries = 0;
    for visit in visits {
        if is_browser_page(&visit.url) {
            continue;
        }
        // The same page again in the same minute (a reload, a redirect) is one visit.
        if !seen.insert((visit.at / 60, visit.url.as_str())) {
            continue;
        }
        let Some(at) = Local.timestamp_opt(visit.at, 0).single() else { continue };
        let this_day = at.format("%A %-d %B").to_string();
        if this_day != day {
            body.push_str(&format!("{}## {this_day}\n\n", if day.is_empty() { "" } else { "\n" }));
            day = this_day;
        }
        body.push_str(&format!("- {} · {}\n", at.format("%H:%M"), visit_line(visit)));
        entries += 1;
    }
    let month_name = month_range(month)
        .and_then(|(from, _)| Local.timestamp_opt(from, 0).single())
        .map_or_else(|| month.to_owned(), |d| d.format("%B %Y").to_string());
    Doc {
        fields: vec![("service", service.into()), ("month", month.into()), ("entries", entries.into())],
        title: format!("Browsing history — {month_name}"),
        body,
    }
    .render()
}

fn visit_line(visit: &Visit) -> String {
    let url = visit.url.trim();
    let title = one_line(&visit.title);
    let mut line = link(if title.is_empty() { url } else { &title }, url);
    if let Some(host) = host(url).filter(|_| !title.is_empty()) {
        line.push_str(&format!(" · {host}"));
    }
    line
}

/// The browser's own pages (new tab, settings, extensions) aren't somewhere you went.
fn is_browser_page(url: &str) -> bool {
    let url = url.trim();
    [
        "chrome://",
        "chrome-extension://",
        "chrome-native://",
        "chrome-search://",
        "about:",
        "edge://",
        "brave://",
        "arc://",
        "favorites://",
    ]
    .iter()
    .any(|p| url.get(..p.len()).is_some_and(|start| start.eq_ignore_ascii_case(p)))
}

/// `https://www.example.com/a?b` → `example.com`.
fn host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then_some(host)
}

fn modified(at: Option<std::time::SystemTime>) -> Option<String> {
    let time: DateTime<Local> = at?.into();
    Some(time.to_rfc3339_opts(chrono::SecondsFormat::Secs, false))
}

// ---------------------------------------------------------------------------------------------
// Bookmarks

#[derive(Debug, Default)]
struct Folder {
    name: String,
    links: Vec<Bookmark>,
    folders: Vec<Folder>,
}

#[derive(Debug)]
struct Bookmark {
    title: String,
    url: String,
    /// Unix seconds.
    added: Option<i64>,
}

impl Folder {
    fn count(&self) -> usize {
        self.links.len() + self.folders.iter().map(Folder::count).sum::<usize>()
    }
}

/// Chrome's `Bookmarks`: `{"roots": {"bookmark_bar": {"children": […]}, "other": …, "synced": …}}`.
fn chrome_bookmarks(json: &Value) -> Folder {
    let mut root = Folder::default();
    let Some(roots) = json.get("roots").and_then(Value::as_object) else { return root };
    let order = ["bookmark_bar", "other", "synced"];
    let known = order.iter().filter_map(|k| roots.get(*k));
    let rest = roots.iter().filter(|(k, _)| !order.contains(&k.as_str())).map(|(_, v)| v);
    for node in known.chain(rest) {
        if node.get("children").is_some() {
            root.folders.push(chrome_folder(node, 1));
        }
    }
    root
}

fn chrome_folder(node: &Value, depth: usize) -> Folder {
    let mut folder = Folder { name: text(node, "name"), ..Folder::default() };
    chrome_children(node, depth, &mut folder);
    folder
}

/// Adds a folder node's children to `into` (folders deeper than [`MAX_DEPTH`] are flattened into it).
fn chrome_children(node: &Value, depth: usize, into: &mut Folder) {
    for child in node.get("children").and_then(Value::as_array).into_iter().flatten() {
        match child.get("type").and_then(Value::as_str) {
            Some("url") => {
                let added = child
                    .get("date_added")
                    .and_then(|d| d.as_str().and_then(|s| s.parse::<i64>().ok()).or_else(|| d.as_i64()))
                    .map(|usec| usec / 1_000_000 - CHROME_EPOCH)
                    .filter(|t| *t > 0);
                into.links.push(Bookmark { title: text(child, "name"), url: text(child, "url"), added });
            }
            Some("folder") if depth < MAX_DEPTH => into.folders.push(chrome_folder(child, depth + 1)),
            Some("folder") => chrome_children(child, depth, into),
            _ => {}
        }
    }
}

fn text(node: &Value, key: &str) -> String {
    node.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// Safari's `Bookmarks.plist`: nested `WebBookmarkTypeList`s of `WebBookmarkTypeLeaf`s.
fn safari_folder(node: &plist::Value, depth: usize) -> Option<Folder> {
    let dict = node.as_dictionary()?;
    let title = dict.get("Title").and_then(plist::Value::as_string).unwrap_or_default();
    let name = match title {
        "BookmarksBar" => "Favourites",
        "BookmarksMenu" => "Bookmarks Menu",
        "com.apple.ReadingList" => "Reading List",
        other => other,
    };
    let mut folder = Folder { name: name.to_owned(), ..Folder::default() };
    safari_children(dict, depth, &mut folder);
    Some(folder)
}

fn safari_children(dict: &plist::Dictionary, depth: usize, into: &mut Folder) {
    let children = dict.get("Children").and_then(plist::Value::as_array);
    for child in children.into_iter().flatten() {
        let Some(item) = child.as_dictionary() else { continue };
        match item.get("WebBookmarkType").and_then(plist::Value::as_string) {
            Some("WebBookmarkTypeLeaf") => {
                let url = item.get("URLString").and_then(plist::Value::as_string).unwrap_or_default();
                let title = item
                    .get("URIDictionary")
                    .and_then(plist::Value::as_dictionary)
                    .and_then(|d| d.get("title"))
                    .and_then(plist::Value::as_string)
                    .unwrap_or_default();
                let added = item
                    .get("ReadingList")
                    .and_then(plist::Value::as_dictionary)
                    .and_then(|d| d.get("DateAdded"))
                    .and_then(plist::Value::as_date)
                    .map(std::time::SystemTime::from)
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .and_then(|d| i64::try_from(d.as_secs()).ok());
                into.links.push(Bookmark { title: title.to_owned(), url: url.to_owned(), added });
            }
            Some("WebBookmarkTypeList") if depth < MAX_DEPTH => {
                if let Some(folder) = safari_folder(child, depth + 1) {
                    into.folders.push(folder);
                }
            }
            Some("WebBookmarkTypeList") => safari_children(item, depth, into),
            _ => {}
        }
    }
}

/// A folder's bookmarks, then each folder inside it under a heading one level down (like the
/// bookmarks importer's documents). `path` is the folders above, for headings deeper than
/// Markdown has levels.
fn render_folder(folder: &Folder, depth: usize, path: &[&str], out: &mut String) {
    if folder.count() == 0 {
        return;
    }
    if depth > 0 {
        let level = (depth + 1).min(6);
        let name = if depth + 1 > 6 { path.join(" › ") } else { folder.name.clone() };
        out.push_str(&format!("{} {}\n\n", "#".repeat(level), if name.is_empty() { "Untitled folder" } else { &name }));
    }
    let lines: Vec<String> = folder.links.iter().map(bookmark_line).collect();
    if !lines.is_empty() {
        out.push_str(&lines.join("\n"));
        out.push_str("\n\n");
    }
    for inner in &folder.folders {
        let mut below = path.to_vec();
        below.push(&inner.name);
        render_folder(inner, depth + 1, &below, out);
    }
}

fn bookmark_line(bookmark: &Bookmark) -> String {
    let url = bookmark.url.trim();
    let title = if bookmark.title.trim().is_empty() { url } else { bookmark.title.as_str() };
    // Bookmarklets are code, not somewhere to go: kept by name only.
    let mut line = if url.to_lowercase().starts_with("javascript:") {
        format!("- {} (bookmarklet)", one_line(title))
    } else {
        format!("- {}", link(title, url))
    };
    if let Some(day) = bookmark.added.and_then(|t| Local.timestamp_opt(t, 0).single()) {
        line.push_str(&format!(" · added {}", day.format("%Y-%m-%d")));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chrome_bookmarks_keep_their_folders() {
        let json = json!({ "roots": {
            "bookmark_bar": { "name": "Bookmarks bar", "type": "folder", "children": [
                { "type": "url", "name": "Hacker News", "url": "https://news.ycombinator.com/", "date_added": "13400000000000000" },
                { "type": "folder", "name": "Fundraising", "children": [
                    { "type": "url", "name": "SAFE [docs]", "url": "https://www.ycombinator.com/documents" }
                ] }
            ] },
            "other": { "name": "Other bookmarks", "type": "folder", "children": [] }
        } });
        let root = chrome_bookmarks(&json);
        assert_eq!(root.count(), 2);
        let mut body = String::new();
        render_folder(&root, 0, &[], &mut body);
        assert!(
            body.starts_with("## Bookmarks bar\n\n- [Hacker News](https://news.ycombinator.com/) · added 2025-"),
            "{body}"
        );
        assert!(
            body.contains("### Fundraising\n\n- [SAFE \\[docs\\]](https://www.ycombinator.com/documents)\n"),
            "{body}"
        );
        assert!(!body.contains("Other bookmarks"), "empty folders are left out");
    }

    #[test]
    fn a_database_is_copied_with_its_journal_into_a_folder_of_its_own() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("History");
        fs::write(&file, "database").expect("write");
        fs::write(with_suffix(&file, "-wal"), "journal").expect("write");
        let copy = TempCopy::of(&file, "chrome").expect("copy");
        let folder = copy.path.parent().expect("folder").to_path_buf();
        assert_ne!(folder, std::env::temp_dir(), "a folder made just for it");
        assert_eq!(fs::read_to_string(&copy.path).expect("copy"), "database");
        assert_eq!(fs::read_to_string(with_suffix(&copy.path, "-wal")).expect("copy"), "journal");
        assert!(!with_suffix(&copy.path, "-journal").exists());
        drop(copy);
        assert!(!folder.exists(), "deleted right after");
    }

    #[test]
    fn months_cover_their_days_in_local_time() {
        let (from, to) = month_range("2026-12").expect("range");
        let first = Local.timestamp_opt(from, 0).single().expect("time");
        let next = Local.timestamp_opt(to, 0).single().expect("time");
        assert_eq!((month_of(&first), month_of(&next)), ("2026-12".into(), "2027-01".into()));
        assert!(month_range("2026-13").is_none() && month_range("May").is_none());
        assert!(is_browser_page("chrome://newtab/") && !is_browser_page("https://chrome.google.com/"));
    }
}
