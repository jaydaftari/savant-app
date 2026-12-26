//! A folder on this computer, read where it is: `ls` lists what's really there, `cat` reads its
//! files (PDFs, Word documents and web pages through [`crate::extract`], in memory), and `grep`
//! scans it. Nothing is copied and nothing is written anywhere, so a linked folder takes no space.
//!
//! Hidden files, links (which could lead anywhere) and heavy folders of tools (`node_modules`,
//! a Photos library…) are left out, and the drive itself never shows up inside a folder that
//! holds it. Names are looked up in each folder's listing, so access rules are always checked on
//! the names really there (a Mac also opens "ſecret" for "secret", which they wouldn't know).

use std::fs::{self, Metadata};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};

use super::FileId;
use crate::extract::{self, Format, TextKind};
use crate::live::{Keep, LiveDoc, LiveEntry, LiveFound, LiveHit, LiveQuery, LiveSource, PatternQuery, Terms, Walked};
use crate::tools;
use crate::{Error, Result};

/// Files bigger than this are listed but not read or searched.
pub const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// A search looks at most at this many files, so a huge folder answers in bounded time.
const MAX_SCANNED: usize = 50_000;
/// Documents (PDF, Word…) whose text is extracted per search at most: each takes a while.
const MAX_EXTRACTED: usize = 300;
/// Web pages whose text is extracted per search at most: quicker than documents, but not free.
const MAX_PAGES: usize = 3_000;
/// A search stops after this long, with what it found so far.
const SEARCH_TIME: Duration = Duration::from_secs(10);
/// Text found by a search is handed back with the hit up to this size (bigger files are read
/// again when needed, so a search never holds hundreds of megabytes).
const HIT_TEXT_BYTES: usize = 1024 * 1024;

/// Folders of tools and apps, big and of no use to read: skipped by name.
const HEAVY_FOLDERS: &[&str] = &[
    "node_modules",
    "bower_components",
    "__pycache__",
    "venv",
    "site-packages",
    "Pods",
    "DerivedData",
    "$RECYCLE.BIN",
    "System Volume Information",
];

/// Folders that are really one thing to macOS (a Photos library, an app): skipped by extension.
const BUNDLES: &[&str] =
    &["photoslibrary", "musiclibrary", "tvlibrary", "app", "bundle", "framework", "xcarchive", "lrdata", "fcpbundle"];

pub(crate) struct FolderSource {
    /// The folder, as its real path (links resolved once, when linked).
    root: PathBuf,
    /// The drive's own folder: never shown, whatever path leads to it.
    hide: Option<FileId>,
}

impl FolderSource {
    pub(crate) fn new(root: PathBuf, drive: Option<FileId>) -> Self {
        Self { root, hide: drive }
    }

    /// The file or folder at `rel`, by the names really in each folder, without following any
    /// link and without stepping into what's left out. `NotFound` for anything else.
    fn locate(&self, rel: &[String]) -> Result<(PathBuf, Metadata)> {
        let mut meta = fs::metadata(&self.root).map_err(|_| self.gone())?;
        if !meta.is_dir() {
            return Err(self.gone());
        }
        let mut path = self.root.clone();
        for part in rel {
            let missing = || Error::NotFound(rel.join("/"));
            if !visible_name(part) || !meta.is_dir() {
                return Err(missing());
            }
            let name = tools::listed_name(&path, part).filter(|n| visible_name(n)).ok_or_else(missing)?;
            path.push(&name);
            meta = fs::symlink_metadata(&path).map_err(|_| missing())?;
            if meta.file_type().is_symlink() || !(meta.is_dir() || meta.is_file()) {
                return Err(missing());
            }
            if meta.is_dir() && (skipped_folder(&name) || self.hidden(&meta, &path)) {
                return Err(missing());
            }
        }
        Ok((path, meta))
    }

    fn hidden(&self, meta: &Metadata, path: &Path) -> bool {
        self.hide.as_ref().is_some_and(|h| FileId::from_meta(meta, path).as_ref() == Some(h))
    }

    /// The files at or below `within` whose text `wanted` takes, up to `limit` of them.
    fn find(&self, within: &[String], limit: usize, wanted: &dyn Fn(&str) -> bool) -> Result<LiveFound> {
        let (start, meta) = self.locate(within)?;
        let mut found = LiveFound::default();
        if meta.is_file() {
            if let Some(text) = text_of(&start, &meta).ok().flatten().filter(|t| wanted(t)) {
                let rel = self.rel_of(&start).unwrap_or_else(|| within.to_vec());
                found.hits.push(LiveHit { rel, text: Some(text) });
            }
            return Ok(found);
        }

        let hide = self.hide.clone();
        let mut walker = ignore::WalkBuilder::new(&start);
        walker
            .standard_filters(false)
            .hidden(true)
            .follow_links(false)
            .sort_by_file_name(|a, b| a.cmp(b))
            .filter_entry(move |e| {
                let is_dir = e.file_type().is_some_and(|t| t.is_dir());
                let name = e.file_name().to_string_lossy();
                let is_drive = || {
                    let id = e.metadata().ok().and_then(|m| FileId::from_meta(&m, e.path()));
                    hide.is_some() && id == hide
                };
                !is_dir || (!skipped_folder(&name) && !is_drive())
            });
        let started = Instant::now();
        let (mut scanned, mut extracted, mut pages) = (0, 0, 0);
        for item in walker.build().flatten() {
            // Stopped with more to look at: there may be more to find.
            if found.hits.len() >= limit || scanned >= MAX_SCANNED || started.elapsed() > SEARCH_TIME {
                found.stopped_early = true;
                break;
            }
            if !item.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let path = item.path();
            let Ok(meta) = item.metadata() else { continue };
            if meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
                continue;
            }
            scanned += 1;
            let text = match readable(path) {
                Readable::Text => read_text(path, &meta).ok().flatten(),
                // Reading every photo or recording would take far longer than a search may;
                // `cat` reads one when asked.
                Readable::Document(Format::Picture | Format::Recording) => None,
                Readable::Document(format) => {
                    // Matched on its text, not its markup or bytes: a page's markup can split or
                    // encode words its text has ("R&amp;D").
                    let (done, most) =
                        if format == Format::Html { (&mut pages, MAX_PAGES) } else { (&mut extracted, MAX_EXTRACTED) };
                    if *done >= most {
                        found.stopped_early = true;
                        continue;
                    }
                    *done += 1;
                    read_document(path, format).ok()
                }
                Readable::Never => None,
            };
            let Some(text) = text.filter(|t| wanted(t)) else { continue };
            let Some(rel) = self.rel_of(path) else {
                continue;
            };
            found.hits.push(LiveHit { rel, text: (text.len() <= HIT_TEXT_BYTES).then_some(text) });
        }
        Ok(found)
    }

    fn gone(&self) -> Error {
        Error::Live(format!(
            "{} isn't there any more (moved, renamed, or on a disk that isn't plugged in)",
            self.root.display()
        ))
    }

    fn rel_of(&self, path: &Path) -> Option<Vec<String>> {
        path.strip_prefix(&self.root).ok()?.components().map(|c| c.as_os_str().to_str().map(str::to_owned)).collect()
    }
}

impl LiveSource for FolderSource {
    fn name(&self) -> String {
        format!("folder {}", self.root.display())
    }

    fn cacheable(&self) -> bool {
        false
    }

    fn local_file(&self, rel: &[String]) -> Option<PathBuf> {
        let (path, meta) = self.locate(rel).ok()?;
        meta.is_file().then_some(path)
    }

    fn list(&self, rel: &[String]) -> Result<Vec<LiveEntry>> {
        let (path, meta) = self.locate(rel)?;
        if !meta.is_dir() {
            return Err(Error::NotAFolder(rel.join("/")));
        }
        let mut out = Vec::new();
        for item in fs::read_dir(&path)?.flatten() {
            let Ok(name) = item.file_name().into_string() else { continue };
            let Ok(kind) = item.file_type() else { continue };
            if !visible_name(&name) || kind.is_symlink() {
                continue;
            }
            let Ok(meta) = item.metadata() else { continue };
            if meta.is_dir() {
                if skipped_folder(&name) || self.hidden(&meta, &item.path()) {
                    continue;
                }
                out.push(LiveEntry { modified: modified(&meta), ..LiveEntry::folder(name) });
            } else if meta.is_file() {
                out.push(LiveEntry::file(name, Some(meta.len()), modified(&meta)));
            }
        }
        Ok(out)
    }

    fn read(&self, rel: &[String]) -> Result<LiveDoc> {
        let (path, meta) = self.locate(rel)?;
        if meta.is_dir() {
            return Err(Error::IsAFolder(rel.join("/")));
        }
        let text = text_of(&path, &meta)?.ok_or_else(|| Error::NoText(rel.join("/")))?;
        Ok(LiveDoc {
            text,
            size: Some(meta.len()),
            modified: modified(&meta),
            file_type: Some(tools::mime_type(&path).to_owned()),
            link: Some(file_uri(&path)),
            ..LiveDoc::default()
        })
    }

    fn walk_all(&self, keep: &Keep<'_>, errors: &mut Vec<String>) -> Option<Vec<Walked>> {
        let Ok(top) = fs::metadata(&self.root) else {
            return Some(Vec::new());
        };
        if !top.is_dir() {
            return Some(Vec::new());
        }
        let found = std::sync::Mutex::new(vec![(Vec::new(), self.root.clone(), top)]);
        let failed = std::sync::Mutex::new(Vec::new());
        let mut walker = ignore::WalkBuilder::new(&self.root);
        walker.standard_filters(false).follow_links(false);
        walker.build_parallel().run(|| {
            Box::new(|item| {
                use ignore::WalkState::{Continue, Skip};
                let item = match item {
                    Ok(item) => item,
                    // A folder it couldn't open (no permission, a disk error): said, then skipped.
                    Err(e) => {
                        failed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(e.to_string());
                        return Continue;
                    }
                };
                if item.depth() == 0 {
                    return Continue;
                }
                // What `list` leaves out, folders and all: hidden names, links, tools' folders,
                // bundles and the drive itself.
                let Some(name) = item.file_name().to_str().filter(|n| visible_name(n)) else { return Skip };
                let Ok(meta) = item.metadata() else { return Skip };
                let folder = meta.is_dir();
                if meta.file_type().is_symlink() || !(folder || meta.is_file()) {
                    return Skip;
                }
                if folder && (skipped_folder(name) || self.hidden(&meta, item.path())) {
                    return Skip;
                }
                let Some(rel) = self.rel_of(item.path()) else { return Skip };
                if !keep(&rel, item.path(), folder) {
                    return Skip;
                }
                found.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((
                    rel,
                    item.path().to_owned(),
                    meta,
                ));
                Continue
            })
        });
        errors.extend(failed.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner));
        Some(found.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn search(&self, query: &LiveQuery) -> Result<Vec<LiveHit>> {
        self.search_found(query).map(|found| found.hits)
    }

    fn search_found(&self, query: &LiveQuery) -> Result<LiveFound> {
        let wanted = Wanted::new(&query.terms)?;
        self.find(&query.within, query.limit, &|text| wanted.matches(text.as_bytes()))
    }

    fn search_pattern(&self, query: &PatternQuery) -> Option<Result<LiveFound>> {
        let matcher = match tools::line_matcher(&query.pattern, query.regex, query.case_sensitive) {
            Ok(matcher) => matcher,
            Err(e) => return Some(Err(e)),
        };
        Some(self.find(&query.within, query.limit, &|text| tools::has_matching_line(&matcher, text)))
    }

    fn real_names(&self, rel: &[String]) -> Option<Vec<String>> {
        match self.locate(rel) {
            Ok((path, _)) => self.rel_of(&path),
            Err(Error::NotFound(_)) => None,
            // The folder isn't there: the names as typed, and reading says why.
            Err(_) => Some(rel.to_vec()),
        }
    }

    fn stat(&self, rel: &[String]) -> Result<LiveEntry> {
        let (path, meta) = self.locate(rel)?;
        let name = if rel.is_empty() {
            String::new()
        } else {
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        };
        Ok(if meta.is_dir() {
            LiveEntry { modified: modified(&meta), ..LiveEntry::folder(name) }
        } else {
            LiveEntry::file(name, Some(meta.len()), modified(&meta))
        })
    }
}

/// What a search looks for: every term, or any of them, ignoring case.
struct Wanted {
    every: Vec<RegexMatcher>,
    any: RegexMatcher,
    all: bool,
}

impl Wanted {
    fn new(terms: &Terms) -> Result<Self> {
        let words: Vec<&str> = terms.words().iter().map(String::as_str).filter(|w| !w.is_empty()).collect();
        if words.is_empty() {
            return Err(Error::Pattern("nothing to search for".into()));
        }
        let mut builder = RegexMatcherBuilder::new();
        builder.case_insensitive(true).fixed_strings(true);
        let pattern = |e: grep_regex::Error| Error::Pattern(e.to_string());
        let every = words.iter().map(|w| builder.build(w).map_err(pattern)).collect::<Result<Vec<_>>>()?;
        let any = builder.build_literals(&words).map_err(pattern)?;
        Ok(Self { every, any, all: matches!(terms, Terms::All(_)) })
    }

    fn matches(&self, text: &[u8]) -> bool {
        if self.all {
            self.every.iter().all(|m| m.is_match(text).unwrap_or(false))
        } else {
            self.any.is_match(text).unwrap_or(false)
        }
    }
}

enum Readable {
    Text,
    Document(Format),
    Never,
}

fn readable(path: &Path) -> Readable {
    match extract::classify(path) {
        // Unknown kinds (a README, a Makefile) too: `read_text` gives nothing when it's binary.
        TextKind::Plain | TextKind::MaybeText => Readable::Text,
        TextKind::Extractable(format) => Readable::Document(format),
        TextKind::Opaque => Readable::Never,
    }
}

/// A file's text: `None` when it has none (a photo, a binary), an error when it's too big.
fn text_of(path: &Path, meta: &Metadata) -> Result<Option<String>> {
    if meta.len() > MAX_FILE_BYTES {
        return Err(Error::Live(format!(
            "{} is too big to read here ({} MB; the most is {} MB)",
            path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(),
            meta.len() / (1024 * 1024),
            MAX_FILE_BYTES / (1024 * 1024)
        )));
    }
    match readable(path) {
        Readable::Text => read_text(path, meta),
        Readable::Document(format) => read_document(path, format).map(Some),
        Readable::Never => Ok(None),
    }
}

/// A text file as it reads (UTF-16 and Latin-1 too); `None` when it turns out to be binary.
fn read_text(path: &Path, meta: &Metadata) -> Result<Option<String>> {
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    fs::File::open(path)?.take(MAX_FILE_BYTES).read_to_end(&mut bytes)?;
    if extract::is_binary(&bytes) {
        return Ok(None);
    }
    Ok(Some(extract::decode_text(&bytes).into_owned()))
}

/// A document's text, extracted in memory (nothing is kept).
fn read_document(path: &Path, format: Format) -> Result<String> {
    extract::extract_file(path, format)
        .map_err(|why| Error::Live(format!("couldn't read the text of this file: {why}")))
}

/// Names that are shown: not hidden, and nothing that could step outside the folder.
fn visible_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\']) && !name.contains('\0')
}

fn skipped_folder(name: &str) -> bool {
    if HEAVY_FOLDERS.iter().any(|h| h.eq_ignore_ascii_case(name)) {
        return true;
    }
    name.rsplit_once('.').is_some_and(|(_, ext)| BUNDLES.iter().any(|b| b.eq_ignore_ascii_case(ext)))
}

fn modified(meta: &Metadata) -> Option<String> {
    let time: chrono::DateTime<chrono::Local> = meta.modified().ok()?.into();
    Some(time.to_rfc3339_opts(chrono::SecondsFormat::Secs, false))
}

/// `file:///Users/alex/Documents/Seed%20Round.pdf`, to open the file itself.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_could_leave_the_folder_or_are_hidden_are_never_reached() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.md"), "hi").expect("write");
        fs::create_dir_all(dir.path().join("node_modules/x")).expect("dir");
        let source = FolderSource::new(fs::canonicalize(dir.path()).expect("real"), None);
        let rel = |s: &str| s.split('/').map(str::to_owned).collect::<Vec<_>>();
        assert!(source.locate(&rel("a.md")).is_ok());
        for bad in ["..", "../a.md", ".hidden", "node_modules/x", "Photos Library.photoslibrary"] {
            assert!(source.locate(&rel(bad)).is_err(), "{bad}");
        }
        assert!(skipped_folder("Photos Library.photoslibrary") && !skipped_folder("Library"));
    }

    #[test]
    fn the_drive_never_shows_up_inside_a_folder_that_holds_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let home = fs::canonicalize(dir.path()).expect("real");
        fs::create_dir_all(home.join("Savant/personal")).expect("drive");
        fs::write(home.join("Savant/personal/private.md"), "private").expect("write");
        fs::write(home.join("todo.md"), "private? no").expect("write");
        let source = FolderSource::new(home.clone(), FileId::of(&home.join("Savant")));
        let names: Vec<String> = source.list(&[]).expect("list").into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["todo.md"]);
        assert!(source.list(&["Savant".into()]).is_err());
        let query = LiveQuery { terms: Terms::All(vec!["private".into()]), within: Vec::new(), limit: 10 };
        let hits: Vec<Vec<String>> = source.search(&query).expect("search").into_iter().map(|h| h.rel).collect();
        assert_eq!(hits, [vec!["todo.md".to_owned()]]);
    }

    #[test]
    fn every_term_or_any_of_them() {
        let all = Wanted::new(&Terms::All(vec!["Seed Round".into(), "sarah".into()])).expect("terms");
        assert!(all.matches(b"the seed round, says SARAH"));
        assert!(!all.matches(b"the seed round"));
        let any = Wanted::new(&Terms::Any(vec!["seed".into(), "lunch".into()])).expect("terms");
        assert!(any.matches(b"Lunch?") && !any.matches(b"dinner"));
    }
}
