//! Reading an export however it arrived: the downloaded `.zip`, the folder it unzipped to, or a
//! single file from it. Zips inside the export (Google Takeout parts, Notion's nested zips) are
//! read too, one level deep, so the importers only ever see paths like
//! `Takeout/YouTube and YouTube Music/history/watch-history.json`.
//!
//! Entry names come from the export and are untrusted: they are only matched against, never used
//! to build a path in the drive (importers name files with `naming::sanitize`).

use std::cell::{Cell, OnceCell, RefCell};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{Error, Result};

/// The most read from any one entry: a zip that unpacks to more than this is refused.
const MAX_ENTRY_BYTES: u64 = 2 << 30;
/// The most read from one entry that's read as it streams, never held in memory whole (Apple
/// Health's export.xml can be several gigabytes).
const MAX_STREAM_BYTES: u64 = 16 << 30;
/// The most one import may unpack in total, so a small zip that unpacks to terabytes stops early.
const MAX_TOTAL_BYTES: u64 = 64 << 30;
/// Zips kept open at once (a folder of hundreds of chat exports mustn't run out of file handles).
const MAX_OPEN_ZIPS: usize = 16;
/// The most memory a JSON file may be estimated to need once parsed.
const MAX_JSON_MEMORY: u64 = 3 << 30;

enum Location {
    File(PathBuf),
    Zip { zip: usize, index: usize },
}

struct Entry {
    name: String,
    location: Location,
}

/// A zip file on disk: picked by the person, or one that was inside it, unpacked to a temporary file.
struct ZipFile {
    path: PathBuf,
    _temp: Option<TempFile>,
}

/// A temporary file, removed when dropped.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub struct Archive {
    entries: Vec<Entry>,
    zips: Vec<ZipFile>,
    /// The zips open right now, most recently used last.
    open: RefCell<Vec<(usize, zip::ZipArchive<fs::File>)>>,
    /// What's left of `MAX_TOTAL_BYTES`.
    budget: Cell<u64>,
    /// What the person picked, for messages.
    origin: PathBuf,
    /// A Takeout's product folders and what each holds, worked out once (see `takeout::folders`).
    pub(crate) takeout_folders: OnceCell<Vec<(String, crate::ingest::takeout::Holds)>>,
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self> {
        let mut archive = Self {
            entries: Vec::new(),
            zips: Vec::new(),
            open: RefCell::new(Vec::new()),
            budget: Cell::new(MAX_TOTAL_BYTES),
            origin: path.to_owned(),
            takeout_folders: OnceCell::new(),
        };
        let meta = fs::metadata(path).map_err(|e| Error::Import(format!("can't open {}: {e}", path.display())))?;
        if meta.is_dir() {
            archive.add_folder(path)?;
        } else if is_zip(path) {
            archive.add_zip(path.to_owned(), None, "", true)?;
        } else {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            archive.entries.push(Entry { name, location: Location::File(path.to_owned()) });
        }
        Ok(archive)
    }

    /// What the person picked (the file or folder).
    pub fn origin(&self) -> &Path {
        &self.origin
    }

    fn add_folder(&mut self, root: &Path) -> Result<()> {
        // Never follows links, and skips hidden files (.DS_Store…).
        let walker = ignore::WalkBuilder::new(root).standard_filters(false).hidden(true).follow_links(false).build();
        for item in walker.flatten() {
            if !item.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let Ok(rel) = item.path().strip_prefix(root) else { continue };
            let name = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
            if is_zip(item.path()) && self.add_zip(item.path().to_owned(), None, &format!("{name}/"), false).is_ok() {
                continue;
            }
            self.entries.push(Entry { name, location: Location::File(item.path().to_owned()) });
        }
        Ok(())
    }

    fn add_zip(&mut self, path: PathBuf, temp: Option<TempFile>, prefix: &str, nested_allowed: bool) -> Result<()> {
        let file = fs::File::open(&path)?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| Error::Import(format!("not a valid zip: {e}")))?;
        let index = self.zips.len();
        let mut inner = Vec::new();
        for i in 0..zip.len() {
            let Ok(file) = zip.by_index_raw(i) else { continue };
            if file.is_dir() {
                continue;
            }
            let name = format!("{prefix}{}", file.name().trim_start_matches('/'));
            if nested_allowed && name.to_ascii_lowercase().ends_with(".zip") && file.size() <= MAX_ENTRY_BYTES {
                inner.push((i, name));
            } else {
                self.entries.push(Entry { name, location: Location::Zip { zip: index, index: i } });
            }
        }
        self.zips.push(ZipFile { path, _temp: temp });
        // One level of zips inside the zip: unpacked to a temporary file (never into memory), their
        // files appear under the zip's name.
        for (i, name) in inner {
            let unpacked = self.unpack_to_temp(index, i);
            let added = unpacked.and_then(|t| {
                let path = t.0.clone();
                self.add_zip(path, Some(t), &format!("{name}/"), false)
            });
            if let Err(e) = added {
                if matches!(e, Error::Import(ref m) if m.contains("unpacks to more than")) {
                    return Err(e);
                }
                self.entries.push(Entry { name, location: Location::Zip { zip: index, index: i } });
            }
        }
        Ok(())
    }

    /// Every file in the export, as `/`-separated paths.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.name.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Files whose path ends with `suffix` (whole path parts, ignoring case), e.g.
    /// `history/watch-history.json` matches `Takeout/YouTube and YouTube Music/history/watch-history.json`.
    pub fn ending_with(&self, suffix: &str) -> Vec<&str> {
        let want: Vec<String> = suffix.split('/').map(str::to_lowercase).collect();
        self.names()
            .filter(|name| {
                let parts: Vec<String> = name.split('/').map(str::to_lowercase).collect();
                parts.len() >= want.len() && parts[parts.len() - want.len()..] == want[..]
            })
            .collect()
    }

    /// Files whose path matches `test` (given the lowercased path).
    pub fn matching(&self, test: impl Fn(&str) -> bool) -> Vec<&str> {
        self.names().filter(|name| test(&name.to_lowercase())).collect()
    }

    fn entry(&self, name: &str) -> Result<&Entry> {
        self.entries
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| Error::Import(format!("{name} is not in {}", self.origin.display())))
    }

    /// An entry's size once unpacked, without reading it (so big files can be skipped first).
    pub fn size(&self, name: &str) -> Option<u64> {
        match &self.entry(name).ok()?.location {
            Location::File(path) => fs::metadata(path).ok().map(|m| m.len()),
            Location::Zip { zip, index } => {
                self.with_zip(*zip, |z| Ok(z.by_index_raw(*index).map(|f| f.size()).ok())).ok().flatten()
            }
        }
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        match &self.entry(name)?.location {
            Location::File(path) => {
                if fs::metadata(path)?.len() > MAX_ENTRY_BYTES {
                    return Err(Error::Import(format!("{name} is too large to import")));
                }
                Ok(fs::read(path)?)
            }
            Location::Zip { zip, index } => {
                let mut bytes = Vec::new();
                self.copy_zip_entry(*zip, *index, &mut bytes)?;
                Ok(bytes)
            }
        }
    }

    /// Reads an entry as it streams, without holding it in memory: for files too big to read
    /// whole. Still within the per-import limit.
    pub fn stream<T>(&self, name: &str, f: impl FnOnce(&mut dyn Read) -> Result<T>) -> Result<T> {
        let budget = self.budget.get();
        let limit = MAX_STREAM_BYTES.min(budget);
        let (result, read) = match &self.entry(name)?.location {
            Location::File(path) => {
                let mut reader = Counted { inner: std::io::BufReader::new(fs::File::open(path)?).take(limit), read: 0 };
                let result = f(&mut reader);
                (result, reader.read)
            }
            Location::Zip { zip, index } => self.with_zip(*zip, |z| {
                let file = z.by_index(*index).map_err(|e| Error::Import(e.to_string()))?;
                let mut reader = Counted { inner: std::io::BufReader::new(file.take(limit)), read: 0 };
                let result = f(&mut reader);
                Ok((result, reader.read))
            })?,
        };
        self.budget.set(budget.saturating_sub(read));
        result
    }

    /// The entry as text (invalid UTF-8 replaced, a leading byte-order mark dropped).
    pub fn read_text(&self, name: &str) -> Result<String> {
        let bytes = self.read(name)?;
        let text = String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        Ok(text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text))
    }

    pub fn read_json(&self, name: &str) -> Result<serde_json::Value> {
        let text = self.read_text(name)?;
        if too_big_to_parse(&text, MAX_JSON_MEMORY) {
            return Err(Error::Import(format!("{name} is too large to read")));
        }
        serde_json::from_str(&text).map_err(|e| Error::Import(format!("{name} is not valid JSON: {e}")))
    }

    /// Runs `f` with zip `zip` open, reopening it if it was closed to stay under `MAX_OPEN_ZIPS`.
    fn with_zip<T>(&self, zip: usize, f: impl FnOnce(&mut zip::ZipArchive<fs::File>) -> Result<T>) -> Result<T> {
        let mut open = self.open.borrow_mut();
        let mut current = match open.iter().position(|(i, _)| *i == zip) {
            Some(at) => open.remove(at),
            None => {
                let file = fs::File::open(&self.zips[zip].path)?;
                (zip, zip::ZipArchive::new(file).map_err(|e| Error::Import(format!("not a valid zip: {e}")))?)
            }
        };
        let result = f(&mut current.1);
        open.push(current);
        if open.len() > MAX_OPEN_ZIPS {
            open.remove(0);
        }
        result
    }

    /// Copies one entry of a zip into `out`, within the per-entry and per-import limits.
    fn copy_zip_entry(&self, zip: usize, index: usize, out: &mut impl std::io::Write) -> Result<u64> {
        let budget = self.budget.get();
        let copied = self.with_zip(zip, |z| {
            let file = z.by_index(index).map_err(|e| Error::Import(e.to_string()))?;
            if file.size() > MAX_ENTRY_BYTES {
                return Err(Error::Import(format!("{} is too large to import", file.name())));
            }
            // `take` guards against a zip that lies about its size.
            let limit = MAX_ENTRY_BYTES.min(budget) + 1;
            Ok(std::io::copy(&mut file.take(limit), out)?)
        })?;
        if copied > budget {
            return Err(Error::Import(format!(
                "{} unpacks to more than {} GB, which is more than Savant will read",
                self.origin.display(),
                MAX_TOTAL_BYTES >> 30
            )));
        }
        if copied > MAX_ENTRY_BYTES {
            return Err(Error::Import("a file in the zip is too large to import".into()));
        }
        self.budget.set(budget - copied);
        Ok(copied)
    }

    fn unpack_to_temp(&self, zip: usize, index: usize) -> Result<TempFile> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let name =
            format!("savant-import-{}-{nanos}-{}.zip", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        let mut out = fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
        let temp = TempFile(path);
        self.copy_zip_entry(zip, index, &mut out)?;
        Ok(temp)
    }
}

/// A reader that counts what it gave out.
struct Counted<R> {
    inner: R,
    read: u64,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        Ok(n)
    }
}

/// Whether JSON text would likely need more than `limit` bytes once parsed: a small file can become
/// a huge tree in memory (millions of tiny values), so it's estimated before parsing.
fn too_big_to_parse(text: &str, limit: u64) -> bool {
    if (text.len() as u64) < limit / 64 {
        return false;
    }
    let values = text.bytes().filter(|b| matches!(b, b',' | b'[' | b'{')).count() as u64;
    values.saturating_mul(64).saturating_add(text.len() as u64) > limit
}

fn is_zip(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

/// The last part of an entry name: `a/b/c.json` → `c.json`.
pub fn file_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// The folder part of an entry name: `a/b/c.json` → `a/b`.
pub fn parent(name: &str) -> &str {
    name.rsplit_once('/').map_or("", |(p, _)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            for (name, body) in files {
                zip.start_file(*name, zip::write::SimpleFileOptions::default()).expect("start");
                zip.write_all(body).expect("write");
            }
            zip.finish().expect("finish");
        }
        out.into_inner()
    }

    #[test]
    fn a_zip_a_nested_zip_and_a_folder_read_the_same() {
        let dir = tempfile::tempdir().expect("tempdir");
        let inner = zip_bytes(&[("Takeout/Keep/note.json", b"{}")]);
        let outer = zip_bytes(&[("Takeout/YouTube/history/watch-history.json", b"[]"), ("part-2.zip", &inner)]);
        let path = dir.path().join("takeout.zip");
        fs::write(&path, &outer).expect("write");
        let archive = Archive::open(&path).expect("open");
        assert_eq!(archive.size("Takeout/YouTube/history/watch-history.json"), Some(2));
        assert_eq!(archive.ending_with("history/WATCH-HISTORY.json"), ["Takeout/YouTube/history/watch-history.json"]);
        assert_eq!(archive.ending_with("keep/note.json"), ["part-2.zip/Takeout/Keep/note.json"]);
        assert_eq!(archive.read_text("part-2.zip/Takeout/Keep/note.json").expect("read"), "{}");

        let folder = dir.path().join("unzipped");
        fs::create_dir_all(folder.join("Takeout/Keep")).expect("mkdir");
        fs::write(folder.join("Takeout/Keep/note.json"), "\u{feff}{}").expect("write");
        fs::write(folder.join(".DS_Store"), "x").expect("write");
        let archive = Archive::open(&folder).expect("open");
        assert_eq!(archive.names().collect::<Vec<_>>(), ["Takeout/Keep/note.json"]);
        assert_eq!(archive.read_text("Takeout/Keep/note.json").expect("read"), "{}");
    }

    #[test]
    fn a_single_file_is_an_archive_of_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("conversations.json");
        fs::write(&path, "[]").expect("write");
        let archive = Archive::open(&path).expect("open");
        assert_eq!(archive.ending_with("conversations.json"), ["conversations.json"]);
    }

    #[test]
    fn json_made_of_millions_of_tiny_values_is_refused_before_parsing() {
        // "0,0,0,…": each value costs far more in memory than the two bytes it takes on disk.
        let tiny = format!("[{}0]", "0,".repeat(50_000));
        assert!(too_big_to_parse(&tiny, 1 << 20));
        // The same size of ordinary text (long strings) is fine.
        let text = format!("[\"{}\"]", "x".repeat(100_000));
        assert!(!too_big_to_parse(&text, 1 << 20));
        assert!(!too_big_to_parse("[1,2,3]", MAX_JSON_MEMORY));
    }

    #[test]
    fn many_zips_in_a_folder_are_all_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..(MAX_OPEN_ZIPS * 3) {
            let chat = format!("chat {i}");
            fs::write(
                dir.path().join(format!("WhatsApp Chat - {i}.zip")),
                zip_bytes(&[("_chat.txt", chat.as_bytes())]),
            )
            .expect("write");
        }
        let archive = Archive::open(dir.path()).expect("open");
        let names: Vec<String> = archive.names().map(str::to_owned).collect();
        assert_eq!(names.len(), MAX_OPEN_ZIPS * 3);
        for name in names {
            assert!(archive.read_text(&name).expect("read").starts_with("chat "));
        }
        assert!(archive.open.borrow().len() <= MAX_OPEN_ZIPS);
    }
}
