//! Photo search: "the beach photo", "a whiteboard with a diagram". Each photo in the drive becomes
//! a vector (see [`savant_embed`]), kept in `.savant/index/photos.sqlite`, so a few words find
//! photos by what's in them, with no captions or tags. Behind the `photo_search` feature: turning
//! it on in the app (or the next import, from the command line) downloads the model once and
//! indexes the photos already in the drive, and every photo imported after that is indexed as it
//! comes in.

use std::fs;
use std::io::Cursor;
use std::path::Path;
use std::sync::{Mutex, Once};
use std::time::{Duration, Instant};

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use rusqlite::{Connection, OptionalExtension, params};
use savant_embed::Embedder;

use crate::ingest::Report;
use crate::photo_info::{Near, PhotoInfo};
use crate::tools::{self, FileFilter, FindOptions, FindResult, Kind};
use crate::{Access, Drive, Error, Result, VPath, features, modes, whole_mac};

/// The feature toggle (see [`crate::features`]).
pub const FEATURE: &str = "photo_search";
/// What counts as a photo.
const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "dng", "cr2", "cr3", "nef",
    "arw", "raf", "orf", "rw2",
];
/// Photos bigger than this aren't indexed.
const MAX_PHOTO_BYTES: u64 = 100 * 1024 * 1024;
/// Pictures narrower than this on their short side are icons, thumbnails and web graphics: not
/// photos anyone looks for, and a downloaded website can hold thousands of them.
#[cfg(not(test))]
const MIN_PHOTO_SIDE: u32 = 256;
#[cfg(test)]
const MIN_PHOTO_SIDE: u32 = 4;
/// Photos found when asked for none in particular.
const DEFAULT_RESULTS: usize = 10;

/// The model, loaded when first needed and let go after [`IDLE`] unused (it takes a few hundred MB,
/// and each AI app runs its own Savant), with when it was last used.
static MODEL: Mutex<Option<(Embedder, Instant)>> = Mutex::new(None);
const IDLE: Duration = Duration::from_secs(120);

/// What turns photos and words into vectors: the model, or a stand-in in tests.
trait Vectors {
    fn image(&mut self, picture: &DynamicImage) -> std::result::Result<Vec<f32>, String>;
    fn query(&mut self, words: &str) -> std::result::Result<Vec<f32>, String>;
}

/// The shared model, taken for one photo at a time, so a long catch-up doesn't keep the folder
/// scan (or a search) waiting for the model until it's done.
struct Shared;

impl Vectors for Shared {
    fn image(&mut self, picture: &DynamicImage) -> std::result::Result<Vec<f32>, String> {
        with_model(|model| model.image(picture).map_err(Error::Config)).map_err(|e| e.to_string())
    }

    fn query(&mut self, words: &str) -> std::result::Result<Vec<f32>, String> {
        with_model(|model| model.query(words).map_err(Error::Config)).map_err(|e| e.to_string())
    }
}

impl Vectors for Embedder {
    fn image(&mut self, picture: &DynamicImage) -> std::result::Result<Vec<f32>, String> {
        Embedder::image(self, picture)
    }

    fn query(&mut self, words: &str) -> std::result::Result<Vec<f32>, String> {
        Embedder::query(self, words)
    }
}

/// Runs `f` with the model, loading it if it isn't loaded.
fn with_model<T>(f: impl FnOnce(&mut dyn Vectors) -> Result<T>) -> Result<T> {
    static SWEEPER: Once = Once::new();
    SWEEPER.call_once(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(IDLE / 4);
                if let Ok(mut model) = MODEL.lock()
                    && model.as_ref().is_some_and(|(_, used)| used.elapsed() > IDLE)
                {
                    *model = None;
                }
            }
        });
    });
    let mut model = MODEL.lock().map_err(|_| Error::Config("photo search stopped working; restart Savant".into()))?;
    if model.is_none() {
        let dir =
            savant_embed::model_dir().ok_or_else(|| Error::Config("no folder for the photo search model".into()))?;
        *model = Some((Embedder::load(&dir).map_err(Error::Config)?, Instant::now()));
    }
    match model.as_mut() {
        Some((model, used)) => {
            *used = Instant::now();
            f(model)
        }
        None => Err(Error::Config("the photo search model isn't loaded".into())),
    }
}

/// Whether photo search is turned on for this drive.
pub fn enabled(drive: &Drive) -> bool {
    drive.config().is_ok_and(|config| features::value(&config, FEATURE).is_ok_and(|v| v == "on"))
}

/// Whether the model is on this computer.
pub fn model_ready() -> bool {
    savant_embed::model_dir().is_some_and(|dir| savant_embed::is_downloaded(&dir))
}

pub(crate) fn is_photo(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    EXTENSIONS.contains(&ext.as_str())
}

fn open_index(drive: &Drive) -> Result<Connection> {
    let db = open_file(drive, "photos.sqlite")?;
    let linked = open_file(drive, "linked-photos.sqlite")?;
    drop(linked);
    db.execute(
        "ATTACH DATABASE ?1 AS linked",
        [drive.internal_dir().join("index/linked-photos.sqlite").to_string_lossy()],
    )
    .map_err(sql)?;
    Ok(db)
}

// The Cloud manifest includes photos.sqlite, but never this device's linked-photo database.
fn open_file(drive: &Drive, name: &str) -> Result<Connection> {
    drive.ensure_open()?;
    let dir = drive.internal_dir().join("index");
    fs::create_dir_all(&dir)?;
    let db = Connection::open(dir.join(name)).map_err(sql)?;
    db.busy_timeout(Duration::from_secs(10)).map_err(sql)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS photos (
            path TEXT PRIMARY KEY,
            size INTEGER NOT NULL,
            modified INTEGER NOT NULL,
            vector BLOB NOT NULL,
            info TEXT
        );
        CREATE TABLE IF NOT EXISTS unreadable (
            path TEXT PRIMARY KEY,
            size INTEGER NOT NULL,
            modified INTEGER NOT NULL
        )",
    )
    .map_err(sql)?;
    // What each photo says about itself (see [`PhotoInfo`]), as JSON; empty until it's read. An
    // index made before this has no such column. Another process may add it at the same moment.
    if db.prepare("SELECT info FROM photos LIMIT 0").is_err() {
        let _ = db.execute("ALTER TABLE photos ADD COLUMN info TEXT", []);
    }
    Ok(db)
}

/// What the photo at `os` says about itself, as kept in the index.
fn info_json(os: &Path) -> String {
    serde_json::to_string(&PhotoInfo::read(os)).unwrap_or_else(|_| "{}".to_owned())
}

/// Reads what a photo says about itself into its row, when it was indexed before that was kept.
fn fill_info(db: &Connection, path: &VPath, os: &Path) -> Result<()> {
    let missing: Option<bool> = db
        .query_row("SELECT info IS NULL FROM photos WHERE path=?1", [path.to_string()], |r| r.get(0))
        .optional()
        .map_err(sql)?;
    if missing == Some(true) {
        db.execute("UPDATE photos SET info=?2 WHERE path=?1", params![path.to_string(), info_json(os)]).map_err(sql)?;
    }
    Ok(())
}

fn sql(e: rusqlite::Error) -> Error {
    Error::Config(format!("the photo index couldn't be read: {e}"))
}

/// A file's size and when it last changed (nanoseconds), to tell whether its vector is current.
fn stamp(meta: &fs::Metadata) -> (i64, i64) {
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(0));
    (i64::try_from(meta.len()).unwrap_or(i64::MAX), modified)
}

/// A photo as pixels, the right way up. HEIC (iPhone) photos are drawn by macOS.
fn load_picture(os: &Path) -> std::result::Result<DynamicImage, String> {
    let ext = os.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    if matches!(ext.as_str(), "heic" | "heif" | "avif" | "dng" | "cr2" | "cr3" | "nef" | "arw" | "raf" | "orf" | "rw2")
    {
        let jpeg = savant_apple::jpeg(os, 1024)?;
        return image::load_from_memory(&jpeg).map_err(|e| e.to_string());
    }
    let bytes = fs::read(os).map_err(|e| e.to_string())?;
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().map_err(|e| e.to_string())?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    picture.apply_orientation(orientation);
    Ok(picture)
}

/// Adds a photo in the drive to the index, or brings its vector up to date; nothing when photo
/// search is off, the model isn't here yet, or it isn't a photo. Returns whether it was indexed.
pub(crate) fn index_photo(drive: &Drive, path: &VPath) -> Result<bool> {
    let _ = make_preview(drive, path);
    let os = drive.os_path(path);
    if crate::standins::is_evicted(drive, path)? {
        return Ok(false);
    }
    if !is_photo(&os) || !enabled(drive) || !model_ready() {
        return Ok(false);
    }
    let db = open_index(drive)?;
    with_model(|model| index_one(&db, model, path, &os))
}

pub(crate) fn index_linked(drive: &Drive, path: &VPath, checked_os: &Path) -> Result<bool> {
    // The name first: `enabled` reads config.toml, and the scan asks this of every file.
    if !is_photo(Path::new(path.name().unwrap_or_default())) || !enabled(drive) {
        return Ok(false);
    }
    if modes::mode_of(drive, path)? == modes::Mode::Excluded {
        forget_linked(drive, path)?;
        return Ok(false);
    }
    let db = open_file(drive, "linked-photos.sqlite")?;
    if too_small(checked_os) {
        // Also takes out icons indexed before they were left out.
        db.execute("DELETE FROM photos WHERE path=?1", [path.to_string()]).map_err(sql)?;
        return Ok(false);
    }
    // The scan already validated this path through the source's listing. An unchanged file
    // needs neither another folder listing nor a loaded model.
    if !model_ready() {
        return Ok(false);
    }
    if current(&db, path, &fs::symlink_metadata(checked_os)?)? {
        fill_info(&db, path, checked_os)?;
        return Ok(false);
    }
    with_model(|model| index_linked_with(drive, path, model))
}

fn index_linked_with(drive: &Drive, path: &VPath, model: &mut dyn Vectors) -> Result<bool> {
    if !enabled(drive) || !is_photo(Path::new(path.name().unwrap_or_default())) {
        return Ok(false);
    }
    if modes::mode_of(drive, path)? == modes::Mode::Excluded {
        forget_linked(drive, path)?;
        return Ok(false);
    }
    let os = whole_mac::local_file(drive, path).ok_or_else(|| Error::NotFound(path.to_string()))?;
    index_one(&open_file(drive, "linked-photos.sqlite")?, model, path, &os)
}

pub(crate) fn forget_linked(drive: &Drive, path: &VPath) -> Result<()> {
    if drive.internal_dir().join("index/linked-photos.sqlite").exists() {
        let db = open_file(drive, "linked-photos.sqlite")?;
        for table in ["photos", "unreadable"] {
            db.execute(
                &format!("DELETE FROM {table} WHERE path=?1 OR substr(path,1,length(?1)+1)=?1 || '/'"),
                [path.to_string()],
            )
            .map_err(sql)?;
        }
    }
    Ok(())
}

/// How much each photo in `paths` looks like `words`, from photo search's vectors (a photo it
/// hasn't indexed is left out). None when photo search is off or its model isn't here.
pub fn likeness(drive: &Drive, paths: &[VPath], words: &str) -> Result<Option<std::collections::HashMap<VPath, f32>>> {
    if !enabled(drive) || !model_ready() {
        return Ok(None);
    }
    let db = open_index(drive)?;
    let query = Shared.query(words).map_err(Error::Config)?;
    let mut rows = db
        .prepare("SELECT vector FROM photos WHERE path=?1 UNION ALL SELECT vector FROM linked.photos WHERE path=?1")
        .map_err(sql)?;
    let mut scores = std::collections::HashMap::new();
    for path in paths {
        let vector: Option<Vec<u8>> = rows.query_row([path.to_string()], |r| r.get(0)).optional().map_err(sql)?;
        if let Some(vector) = vector {
            scores.insert(path.clone(), savant_embed::similarity(&query, &savant_embed::from_bytes(&vector)));
        }
    }
    Ok(Some(scores))
}

/// Reads only the picture's header. A kind it can't measure (HEIC, raw) is never too small.
pub(crate) fn too_small(os: &Path) -> bool {
    ImageReader::open(os)
        .ok()
        .and_then(|r| r.with_guessed_format().ok())
        .and_then(|r| r.into_dimensions().ok())
        .is_some_and(|(w, h)| w.min(h) < MIN_PHOTO_SIDE)
}

/// The stamps of the linked photos photo search has read, in one query, so a scan can tell
/// which photos are new or changed without asking the index about each one.
pub(crate) fn linked_stamps(drive: &Drive) -> Result<std::collections::HashMap<String, (i64, i64)>> {
    let db = open_file(drive, "linked-photos.sqlite")?;
    let mut rows = db
        .prepare("SELECT path, size, modified FROM photos UNION ALL SELECT path, size, modified FROM unreadable")
        .map_err(sql)?;
    rows.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))
        .map_err(sql)?
        .collect::<std::result::Result<_, _>>()
        .map_err(sql)
}

/// Whether photo search still has to read this linked photo: it's new or changed, and not one
/// it always leaves out (too small or too big).
pub(crate) fn linked_needs_reading(
    stamps: &std::collections::HashMap<String, (i64, i64)>,
    path: &VPath,
    os: &Path,
) -> bool {
    let Ok(meta) = fs::symlink_metadata(os) else { return false };
    stamps.get(&path.to_string()) != Some(&stamp(&meta)) && meta.len() <= MAX_PHOTO_BYTES && !too_small(os)
}

/// Whether this version of the photo was read already: made findable, or found unreadable (an empty
/// file, or a kind this computer can't draw), so each scan doesn't try it again.
fn current(db: &Connection, path: &VPath, meta: &fs::Metadata) -> Result<bool> {
    let mut rows = db
        .prepare("SELECT size, modified FROM photos WHERE path = ?1 UNION ALL SELECT size, modified FROM unreadable WHERE path = ?1")
        .map_err(sql)?;
    let seen: Vec<(i64, i64)> = rows
        .query_map(params![path.to_string()], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(sql)?
        .collect::<std::result::Result<_, _>>()
        .map_err(sql)?;
    Ok(seen.contains(&stamp(meta)))
}

fn forget_row(db: &Connection, path: &VPath) -> Result<()> {
    db.execute("DELETE FROM photos WHERE path=?1", [path.to_string()]).map_err(sql)?;
    db.execute("DELETE FROM unreadable WHERE path=?1", [path.to_string()]).map_err(sql)?;
    Ok(())
}

fn index_one(db: &Connection, model: &mut dyn Vectors, path: &VPath, os: &Path) -> Result<bool> {
    if too_small(os) {
        db.execute("DELETE FROM photos WHERE path=?1", [path.to_string()]).map_err(sql)?;
        return Ok(false);
    }
    let meta = fs::metadata(os)?;
    let (size, modified) = stamp(&meta);
    if current(db, path, &meta)? {
        fill_info(db, path, os)?;
        return Ok(false);
    }
    // Never keep a previous vector for an image that has changed but no longer decodes.
    forget_row(db, path)?;
    if meta.len() > MAX_PHOTO_BYTES {
        return Ok(false);
    }
    // A photo that can't be read (damaged, or a kind this computer can't draw) is left out until it changes.
    let Ok(picture) = load_picture(os) else {
        db.execute(
            "INSERT OR REPLACE INTO unreadable (path, size, modified) VALUES (?1, ?2, ?3)",
            params![path.to_string(), size, modified],
        )
        .map_err(sql)?;
        return Ok(false);
    };
    let vector = model.image(&picture).map_err(Error::Config)?;
    db.execute(
        "INSERT OR REPLACE INTO photos (path, size, modified, vector, info) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![path.to_string(), size, modified, savant_embed::to_bytes(&vector), info_json(os)],
    )
    .map_err(sql)?;
    Ok(true)
}

/// Brings photo search up to date with the drive, when it's on: downloads the model if it isn't
/// here yet, indexes photos not indexed (or changed since), and forgets photos that are gone. Runs
/// at the start of each import; the desktop app can also run it as soon as the feature is turned on.
/// One model download at a time: the folder scan and turning photo search on can both start one,
/// and two would write the same partial files.
static DOWNLOADING: Mutex<()> = Mutex::new(());

/// Downloads the model if it isn't here yet; `progress` hears how many bytes of
/// [`savant_embed::download_size`] are done.
pub fn get_model(progress: &mut (dyn FnMut(u64) + Send)) -> Result<()> {
    let _one = DOWNLOADING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = savant_embed::model_dir().ok_or_else(|| Error::Config("no folder for the photo search model".into()))?;
    if savant_embed::is_downloaded(&dir) {
        return Ok(());
    }
    savant_embed::download(&dir, progress).map_err(Error::Config)
}

/// How many photos in linked folders can be found by what's in them.
pub(crate) fn linked_count(drive: &Drive) -> usize {
    if !drive.internal_dir().join("index/linked-photos.sqlite").exists() {
        return 0;
    }
    open_file(drive, "linked-photos.sqlite")
        .and_then(|db| db.query_row("SELECT count(*) FROM photos", [], |r| r.get::<_, i64>(0)).map_err(sql))
        .map_or(0, |n| n as usize)
}

pub fn catch_up(drive: &Drive, report: &mut Report) -> Result<()> {
    if !enabled(drive) {
        return Ok(());
    }
    if !model_ready() {
        match get_model(&mut |_| {}) {
            Ok(()) => report.info.push(format!(
                "Downloaded the photo search model ({}).",
                crate::format::bytes(savant_embed::download_size())
            )),
            Err(why) => {
                report.warnings.push(format!("Photo search: couldn't download its model: {why}"));
                return Ok(());
            }
        }
    }
    let db = open_index(drive)?;
    catch_up_with(drive, &db, &mut Shared, report)
}

fn catch_up_with(drive: &Drive, db: &Connection, model: &mut dyn Vectors, report: &mut Report) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    let mut indexed = 0;
    for (path, os, meta) in tools::walk(drive, &Access::Owner, &VPath::root()) {
        if !meta.is_file() || !is_photo(&os) {
            continue;
        }
        seen.insert(path.to_string());
        let _ = make_preview(drive, &path);
        if !crate::standins::is_evicted(drive, &path)? && index_one(db, model, &path, &os)? {
            indexed += 1;
        }
    }
    let kept: Vec<String> = {
        let mut rows = db.prepare("SELECT path FROM photos").map_err(sql)?;
        rows.query_map([], |row| row.get(0)).map_err(sql)?.filter_map(std::result::Result::ok).collect()
    };
    for gone in kept.iter().filter(|p| !seen.contains(*p)) {
        db.execute("DELETE FROM photos WHERE path = ?1", params![gone]).map_err(sql)?;
        db.execute("DELETE FROM unreadable WHERE path = ?1", params![gone]).map_err(sql)?;
    }
    for (path, _, meta) in whole_mac::indexed_files(drive, &Access::Owner, &VPath::root()) {
        if meta.is_file() && index_linked_with(drive, &path, model)? {
            indexed += 1;
        }
    }
    report.photos_indexed += indexed;
    Ok(())
}

/// Follows a file or folder the owner renamed or moved, so the photos in it keep their place in
/// photo search without being looked at again.
pub fn moved(drive: &Drive, from: &VPath, to: &VPath) -> Result<()> {
    if !index_exists(drive) {
        return Ok(());
    }
    let db = open_index(drive)?;
    let (from, to) = (from.to_string(), to.to_string());
    db.execute("UPDATE OR REPLACE photos SET path = ?2 WHERE path = ?1", params![from, to]).map_err(sql)?;
    // Everything inside a moved folder.
    db.execute(
        "UPDATE OR REPLACE photos SET path = ?2 || substr(path, length(?1) + 1)
         WHERE substr(path, 1, length(?1) + 1) = ?1 || '/'",
        params![from, to],
    )
    .map_err(sql)?;
    Ok(())
}

/// Copies existing photo entries with their originals, including cloud stand-ins, without
/// decoding or downloading the photos again.
pub(crate) fn copied(drive: &Drive, from: &VPath, to: &VPath) -> Result<()> {
    if !index_exists(drive) {
        return Ok(());
    }
    let db = open_index(drive)?;
    db.execute(
        "INSERT OR REPLACE INTO photos (path, size, modified, vector, info)
         SELECT ?2 || substr(path, length(?1) + 1), size, modified, vector, info FROM photos
         WHERE path = ?1 OR substr(path, 1, length(?1) + 1) = ?1 || '/'",
        params![from.to_string(), to.to_string()],
    )
    .map_err(sql)?;
    Ok(())
}

/// Takes a file or folder the owner deleted out of photo search.
pub fn forget(drive: &Drive, path: &VPath) -> Result<()> {
    if !index_exists(drive) {
        return Ok(());
    }
    let db = open_index(drive)?;
    let path = path.to_string();
    db.execute("DELETE FROM unreadable WHERE path = ?1 OR substr(path, 1, length(?1) + 1) = ?1 || '/'", params![path])
        .map_err(sql)?;
    db.execute("DELETE FROM photos WHERE path = ?1 OR substr(path, 1, length(?1) + 1) = ?1 || '/'", params![path])
        .map_err(sql)?;
    Ok(())
}

fn index_exists(drive: &Drive) -> bool {
    drive.internal_dir().join("index").join("photos.sqlite").is_file()
}

/// Photos that look like `words` describe, best first, kept to what `opts` allows (its folder,
/// name, dates and limit), like [`tools::find`], and to those taken `near` a place. Dates go by
/// when a photo was taken when it says so, else by the file's date; each photo found carries what
/// it says about itself.
pub fn find_like(
    drive: &Drive,
    access: &Access,
    opts: &FindOptions,
    words: &str,
    near: Option<Near>,
) -> Result<FindResult> {
    tools::start_folder(drive, access, &opts.path)?;
    if !enabled(drive) {
        return Err(Error::Config(
            "photo search is off: turn on photo_search in Settings → Features (it indexes the photos right away), \
             or with `savant features set photo_search on` and then any import"
                .into(),
        ));
    }
    if !model_ready() {
        return Err(Error::Config("photo search isn't ready yet: its model is still downloading (or, from the command line, downloads at the next import)".into()));
    }
    let db = open_index(drive)?;
    with_model(|model| find_with(drive, access, &db, model, opts, words, near))
}

fn find_with(
    drive: &Drive,
    access: &Access,
    db: &Connection,
    model: &mut dyn Vectors,
    opts: &FindOptions,
    words: &str,
    near: Option<Near>,
) -> Result<FindResult> {
    let start = tools::start_folder(drive, access, &opts.path)?;
    let name = opts.name.as_deref().map(tools::compile_glob).transpose()?;
    let filter = FileFilter { headers: Vec::new(), after: opts.after, before: opts.before };
    let limit = if opts.limit == 0 { DEFAULT_RESULTS } else { opts.limit };
    let query = model.query(words).map_err(Error::Config)?;

    let mut scored: Vec<(f32, String, bool, Option<String>)> = {
        let mut rows = db
            .prepare(
                "SELECT path, vector, 0, info FROM photos UNION ALL SELECT path, vector, 1, info FROM linked.photos",
            )
            .map_err(sql)?;
        rows.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?, row.get::<_, bool>(2)?, row.get(3)?))
        })
        .map_err(sql)?
        .filter_map(std::result::Result::ok)
        .map(|(path, vector, linked, info)| {
            (savant_embed::similarity(&query, &savant_embed::from_bytes(&vector)), path, linked, info)
        })
        .collect()
    };
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));

    let linked_files: std::collections::HashMap<_, _> =
        whole_mac::indexed_files(drive, access, &start).into_iter().map(|(p, os, _)| (p, os)).collect();
    let mut entries = Vec::new();
    let mut truncated = false;
    for (_, path, linked, info) in scored {
        let Ok(path) = VPath::parse(&path) else {
            continue;
        };
        if !path.starts_with(&start)
            || !access.can_search_in(drive, &path, opts.include_archive)
            || name.as_ref().is_some_and(|g| !g.is_match(path.name().unwrap_or_default()))
        {
            continue;
        }
        // Still there, and in the dates asked for. A photo deleted since it was indexed leaves the
        // index now, unless the whole drive is away (locked, or on a disk that isn't plugged in).
        let os = if linked {
            if modes::mode_of(drive, &path)? == modes::Mode::Excluded {
                continue;
            }
            linked_files.get(&path).cloned()
        } else {
            tools::resolve(drive, &path).filter(|p| p == &path).map(|p| drive.os_path(&p))
        };
        let Some(os) = os else {
            if drive.ensure_open().is_ok() {
                let table = if linked { "linked.photos" } else { "photos" };
                db.execute(&format!("DELETE FROM {table} WHERE path=?1"), [path.to_string()]).map_err(sql)?;
            }
            continue;
        };
        let meta = match fs::symlink_metadata(&os) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && drive.ensure_open().is_ok() => {
                let table = if linked { "linked.photos" } else { "photos" };
                db.execute(&format!("DELETE FROM {table} WHERE path = ?1"), params![path.to_string()]).map_err(sql)?;
                continue;
            }
            Err(_) => continue,
        };
        if !meta.is_file() || opts.kind == Some(Kind::Folder) {
            continue;
        }
        // Read now when it was indexed before what photos say about themselves was kept.
        let info: PhotoInfo = match info {
            Some(json) => serde_json::from_str(&json).unwrap_or_default(),
            None => {
                let json = info_json(&os);
                let table = if linked { "linked.photos" } else { "photos" };
                let _ =
                    db.execute(&format!("UPDATE {table} SET info=?2 WHERE path=?1"), params![path.to_string(), json]);
                serde_json::from_str(&json).unwrap_or_default()
            }
        };
        let dated = match info.taken_day() {
            Some(day) => filter.dates_ok(Some(day)),
            None => filter.span_ok(&path, &meta),
        };
        if !dated || near.is_some_and(|near| !info.is_near(&near)) {
            continue;
        }
        if entries.len() == limit {
            truncated = true;
            break;
        }
        let mut entry = tools::entry(drive, path, &meta);
        entry.photo = Some(info).filter(|i| !i.is_empty());
        entries.push(entry);
    }
    Ok(FindResult { entries, truncated })
}

/// Make the device's small photo preview independently of the optional photo-search model.
/// Damaged and unsupported photos are left unchanged; their originals remain available.
pub fn make_preview(drive: &Drive, path: &VPath) -> Result<bool> {
    let path = tools::resolve(drive, path).ok_or_else(|| Error::NotFound(path.to_string()))?;
    let os = drive.os_path(&path);
    if !is_photo(&os) || crate::standins::is_evicted(drive, &path)? || fs::metadata(&os)?.len() > MAX_PHOTO_BYTES {
        return Ok(false);
    }
    let id = crate::location::content_id(&os)?;
    let folder = drive.internal_dir().join("previews");
    let target = VPath::root().join(&format!("{id}.jpg"))?.to_os(&folder);
    crate::location::no_links(drive.root(), &target)?;
    if target.is_file() {
        return Ok(false);
    }
    let Ok(picture) = load_picture(&os) else {
        return Ok(false);
    };
    let mut picture = DynamicImage::ImageRgb8(picture.thumbnail(512, 512).to_rgb8());
    loop {
        for quality in [80, 65, 50, 35] {
            let mut jpeg = Vec::new();
            picture
                .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality))
                .map_err(|e| Error::Import(e.to_string()))?;
            if jpeg.len() <= 40 * 1024 {
                fs::create_dir_all(&folder)?;
                crate::drive::write_atomic(&target, &jpeg)?;
                return Ok(true);
            }
        }
        picture = picture.thumbnail(picture.width().max(2) / 2, picture.height().max(2) / 2);
    }
}

/// A permission-checked preview. Browsing it never downloads or opens an original.
pub fn preview(drive: &Drive, access: &Access, requested: &VPath) -> Result<Option<Vec<u8>>> {
    let path = tools::resolve(drive, requested)
        .filter(|p| access.can_read_in(drive, p))
        .ok_or_else(|| Error::NotFound(requested.to_string()))?;
    let os = drive.os_path(&path);
    if !is_photo(&os) {
        return Ok(None);
    }
    let id = match crate::standins::record(drive, &path)? {
        Some(saved) => saved.hash,
        None => crate::location::content_id(&os)?,
    };
    let target = VPath::root().join(&format!("{id}.jpg"))?.to_os(&drive.internal_dir().join("previews"));
    crate::location::no_links(drive.root(), &target)?;
    match fs::read(target) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::Sort;

    /// Stands in for the model: a photo's vector is its average colour; words name a colour.
    struct Colours;

    impl Vectors for Colours {
        fn image(&mut self, picture: &DynamicImage) -> std::result::Result<Vec<f32>, String> {
            let rgb = picture.to_rgb8();
            let n = (rgb.width() * rgb.height()) as f32;
            let mut sum = [0.0f32; 3];
            for pixel in rgb.pixels() {
                for c in 0..3 {
                    sum[c] += f32::from(pixel[c]) / n;
                }
            }
            Ok(unit(&sum))
        }

        fn query(&mut self, words: &str) -> std::result::Result<Vec<f32>, String> {
            Ok(unit(&match words {
                "red" => [1.0, 0.0, 0.0],
                "green" => [0.0, 1.0, 0.0],
                _ => [0.0, 0.0, 1.0],
            }))
        }
    }

    fn unit(v: &[f32; 3]) -> Vec<f32> {
        let length = v.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
        v.iter().map(|x| x / length).collect()
    }

    fn photo(drive: &Drive, path: &str, colour: [u8; 3]) {
        let os = drive.os_path(&VPath::parse(path).expect("path"));
        fs::create_dir_all(os.parent().expect("parent")).expect("dir");
        image::RgbImage::from_pixel(8, 8, image::Rgb(colour)).save(&os).expect("save");
    }

    #[test]
    fn an_unreadable_photo_is_tried_once_until_it_changes() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        let db = open_file(&drive, "linked-photos.sqlite").expect("db");
        let os = dir.path().join("avatar.png");
        fs::write(&os, b"").expect("empty");
        let path = VPath::parse("/mac/local/avatar.png").expect("path");
        assert!(!index_one(&db, &mut Colours, &path, &os).expect("index"));
        let stamps = linked_stamps(&drive).expect("stamps");
        assert!(!linked_needs_reading(&stamps, &path, &os), "remembered as unreadable");
        image::RgbImage::from_pixel(8, 8, image::Rgb([0, 255, 0])).save(&os).expect("save");
        assert!(linked_needs_reading(&linked_stamps(&drive).expect("stamps"), &path, &os), "changed: read again");
        assert!(index_one(&db, &mut Colours, &path, &os).expect("index"));
    }

    #[test]
    fn a_photo_already_read_or_too_small_is_not_work_for_the_scan() {
        let dir = tempfile::tempdir().expect("dir");
        let new = dir.path().join("new.png");
        let tiny = dir.path().join("tiny.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3])).save(&new).expect("save");
        image::RgbImage::from_pixel(2, 2, image::Rgb([1, 2, 3])).save(&tiny).expect("save");
        let path = VPath::parse("/mac/local/new.png").expect("path");
        let mut stamps = std::collections::HashMap::new();
        assert!(linked_needs_reading(&stamps, &path, &new));
        assert!(!linked_needs_reading(&stamps, &VPath::parse("/mac/local/tiny.png").expect("path"), &tiny));
        stamps.insert(path.to_string(), stamp(&fs::symlink_metadata(&new).expect("meta")));
        assert!(!linked_needs_reading(&stamps, &path, &new));
    }

    fn options(path: &str) -> FindOptions {
        FindOptions {
            include_archive: false,
            path: VPath::parse(path).expect("path"),
            name: None,
            after: None,
            before: None,
            kind: None,
            headers: Vec::new(),
            sort: Sort::Path,
            limit: 0,
        }
    }

    fn linked_fixture() -> (tempfile::TempDir, Drive, std::path::PathBuf) {
        let dir = tempfile::Builder::new().prefix("savant-linked-media-").tempdir().expect("dir");
        let home = dir.path().join("Home");
        let folder = home.join("Documents");
        fs::create_dir_all(&folder).expect("folder");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        whole_mac::configure(&drive, true, &whole_mac::default_folders(&home), &[]).expect("links");
        (dir, drive, folder)
    }
    #[test]
    fn icons_and_thumbnails_are_left_out_by_their_header() {
        let dir = tempfile::tempdir().expect("dir");
        let (icon, photo) = (dir.path().join("icon.png"), dir.path().join("photo.png"));
        image::RgbImage::from_pixel(2, 8, image::Rgb([1, 2, 3])).save(&icon).expect("icon");
        image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3])).save(&photo).expect("photo");
        assert!(too_small(&icon));
        assert!(!too_small(&photo));
        assert!(!too_small(&dir.path().join("missing.heic")), "what can't be measured isn't skipped");
    }

    fn photo_feature(drive: &Drive, on: bool) {
        let mut config = drive.config().expect("config");
        features::set(&mut config, FEATURE, if on { "on" } else { "off" }).expect("feature");
        drive.save_config(&config).expect("config");
    }
    fn scan_photos(drive: &Drive) {
        whole_mac::scan_with(drive, |drive, path, _| index_linked_with(drive, path, &mut Colours)).expect("scan");
    }
    fn linked_photo(folder: &Path, name: &str, colour: [u8; 3]) {
        let os = VPath::root().join(name).expect("name").to_os(folder);
        image::RgbImage::from_pixel(8, 8, image::Rgb(colour)).save(os).expect("photo");
    }

    /// A JPEG of one colour that says it was taken in Goa on 1 May 2020 with an iPhone.
    fn goa_photo(os: &Path, colour: [u8; 3]) {
        use exif::{Field, In, Rational, Tag, Value};
        let ascii =
            |tag, s: &str| Field { tag, ifd_num: In::PRIMARY, value: Value::Ascii(vec![s.as_bytes().to_vec()]) };
        let degrees =
            |tag, d| Field { tag, ifd_num: In::PRIMARY, value: Value::Rational(vec![Rational { num: d, denom: 100 }]) };
        let fields = [
            ascii(Tag::Model, "iPhone 15"),
            ascii(Tag::DateTimeOriginal, "2020:05:01 18:30:00"),
            degrees(Tag::GPSLatitude, 1549),
            ascii(Tag::GPSLatitudeRef, "N"),
            degrees(Tag::GPSLongitude, 7382),
            ascii(Tag::GPSLongitudeRef, "E"),
        ];
        let mut writer = exif::experimental::Writer::new();
        fields.iter().for_each(|f| writer.push_field(f));
        let mut tiff = std::io::Cursor::new(Vec::new());
        writer.write(&mut tiff, false).expect("exif");
        let tiff = tiff.into_inner();
        let mut jpeg = Vec::new();
        image::RgbImage::from_pixel(8, 8, image::Rgb(colour))
            .write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
            .expect("jpeg");
        // The Exif block goes right after the JPEG's first marker, as a camera writes it.
        let mut segment = vec![0xFF, 0xE1];
        segment.extend(u16::try_from(2 + 6 + tiff.len()).expect("small").to_be_bytes());
        segment.extend(b"Exif\0\0");
        segment.extend(tiff);
        jpeg.splice(2..2, segment);
        fs::write(os, jpeg).expect("photo");
    }

    #[test]
    fn photos_are_found_by_when_and_where_they_say_they_were_taken() {
        let (_dir, drive, folder) = linked_fixture();
        photo_feature(&drive, true);
        goa_photo(&folder.join("goa.jpg"), [0, 255, 0]);
        linked_photo(&folder, "plain.png", [0, 250, 0]);
        scan_photos(&drive);
        let db = open_index(&drive).expect("index");
        let names = |opts: &FindOptions, near: Option<Near>| -> Vec<String> {
            let found = find_with(&drive, &Access::Owner, &db, &mut Colours, opts, "green", near).expect("find");
            found.entries.iter().map(|e| e.name.clone()).collect()
        };

        let all = find_with(&drive, &Access::Owner, &db, &mut Colours, &options("/"), "green", None).expect("find");
        assert_eq!(all.entries.len(), 2);
        let goa = all.entries.iter().find(|e| e.name == "goa.jpg").and_then(|e| e.photo.clone()).expect("info");
        assert_eq!(goa.taken.as_deref(), Some("2020-05-01 18:30:00"));
        assert_eq!(goa.camera.as_deref(), Some("iPhone 15"));
        assert!(all.entries.iter().find(|e| e.name == "plain.png").is_some_and(|e| e.photo.is_none()));
        assert!(crate::format::find(&all).contains("taken 2020-05-01 18:30 · at 15.4900, 73.8200 · iPhone 15"));

        // The day it was taken, not the day the file was copied here (today); a photo that doesn't
        // say goes by its file's date.
        let day = |s| Some(tools::parse_day(s).expect("day"));
        let may_2020 = FindOptions { after: day("2020-05-01"), before: day("2020-05-31"), ..options("/") };
        assert_eq!(names(&may_2020, None), ["goa.jpg"]);
        let today = chrono::Local::now().date_naive();
        let since_today = FindOptions { after: Some(today), ..options("/") };
        assert_eq!(names(&since_today, None), ["plain.png"]);

        assert_eq!(names(&options("/"), Some(Near::parse("15.5,73.8", None).expect("Goa"))), ["goa.jpg"]);
        assert!(names(&options("/"), Some(Near::parse("19.08,72.88", Some(50.0)).expect("Mumbai"))).is_empty());

        // An index made before photos' own details were kept fills them in when it's searched.
        db.execute("UPDATE linked.photos SET info=NULL", []).expect("old index");
        assert_eq!(names(&may_2020, None), ["goa.jpg"]);
        let kept: Option<String> =
            db.query_row("SELECT info FROM linked.photos WHERE path LIKE '%goa.jpg'", [], |r| r.get(0)).expect("row");
        assert!(kept.is_some_and(|k| k.contains("2020-05-01")));
    }

    #[test]
    fn a_photo_that_turns_out_to_be_an_icon_leaves_photo_search() {
        let (_dir, drive, folder) = linked_fixture();
        photo_feature(&drive, true);
        linked_photo(&folder, "a.png", [255, 0, 0]);
        scan_photos(&drive);
        let db = open_index(&drive).expect("index");
        let count = || db.query_row("SELECT count(*) FROM linked.photos", [], |r| r.get::<_, i64>(0)).expect("count");
        assert_eq!(count(), 1);
        image::RgbImage::from_pixel(2, 8, image::Rgb([255, 0, 0])).save(folder.join("a.png")).expect("icon");
        scan_photos(&drive);
        assert_eq!(count(), 0);
    }

    #[test]
    fn linked_photo_scans_catch_up_after_opt_in_and_follow_changes_moves_and_deletes() {
        let (_dir, drive, folder) = linked_fixture();
        let path = VPath::parse("/mac/local/Documents/a.png").expect("path");
        linked_photo(&folder, "a.png", [255, 0, 0]);
        photo_feature(&drive, false);
        scan_photos(&drive);
        assert!(!drive.internal_dir().join("index/linked-photos.sqlite").exists());
        photo_feature(&drive, true);
        scan_photos(&drive);
        let db = open_index(&drive).expect("index");
        let vector =
            || db.query_row("SELECT vector FROM linked.photos", [], |r| r.get::<_, Vec<u8>>(0)).expect("vector");
        let first = vector();
        assert!(!index_linked_with(&drive, &path, &mut Colours).expect("unchanged"));
        linked_photo(&folder, "a.png", [0, 255, 0]);
        filetime::set_file_mtime(folder.join("a.png"), filetime::FileTime::from_unix_time(1234567890, 123))
            .expect("time");
        scan_photos(&drive);
        assert_ne!(first, vector());
        fs::rename(folder.join("a.png"), folder.join("moved.png")).expect("rename");
        scan_photos(&drive);
        let found = find_with(&drive, &Access::Owner, &db, &mut Colours, &options("/"), "green", None).expect("find");
        assert_eq!(found.entries.len(), 1);
        assert_eq!(found.entries[0].path.name(), Some("moved.png"));
        fs::write(folder.join("moved.png"), b"damaged photo").expect("damage");
        scan_photos(&drive);
        assert_eq!(db.query_row("SELECT count(*) FROM linked.photos", [], |r| r.get::<_, i64>(0)).expect("count"), 0);
        linked_photo(&folder, "moved.png", [255, 0, 0]);
        scan_photos(&drive);
        fs::remove_file(folder.join("moved.png")).expect("delete");
        scan_photos(&drive);
        assert_eq!(db.query_row("SELECT count(*) FROM linked.photos", [], |r| r.get::<_, i64>(0)).expect("count"), 0);
    }

    #[test]
    fn linked_photo_search_rechecks_permissions_modes_exclusions_and_original_identity() {
        let (_dir, drive, folder) = linked_fixture();
        linked_photo(&folder, "a.png", [255, 0, 0]);
        fs::create_dir(folder.join("node_modules")).expect("folder");
        linked_photo(&folder.join("node_modules"), "hidden.png", [255, 0, 0]);
        fs::copy(folder.join("a.png"), folder.join(".hidden.png")).expect("hidden");
        photo_feature(&drive, true);
        scan_photos(&drive);
        let path = VPath::parse("/mac/local/Documents/a.png").expect("path");
        let db = open_index(&drive).expect("index");
        let count = |access: &Access, archive| {
            let mut opts = options("/");
            opts.include_archive = archive;
            find_with(&drive, access, &db, &mut Colours, &opts, "red", None).expect("find").entries.len()
        };
        let mut app = Access::Client {
            id: "test".into(),
            name: "test".into(),
            allow: vec![VPath::parse("/personal").expect("path")],
            deny: vec![],
        };
        assert_eq!(count(&app, false), 0);
        if let Access::Client { allow, .. } = &mut app {
            allow.push(VPath::parse("/mac").expect("path"));
        }
        assert_eq!(count(&app, false), 1);
        modes::set_mode(&drive, &path, modes::Mode::Archive).expect("mode");
        assert_eq!(count(&app, false), 0);
        assert_eq!(count(&app, true), 1);
        modes::set_mode(&drive, &path, modes::Mode::Excluded).expect("mode");
        assert_eq!(count(&app, true), 0);
        assert_eq!(count(&Access::Owner, true), 0);
        scan_photos(&drive);
        assert_eq!(db.query_row("SELECT count(*) FROM linked.photos", [], |r| r.get::<_, i64>(0)).expect("count"), 0);
        modes::set_mode(&drive, &path, modes::Mode::Active).expect("mode");
        scan_photos(&drive);
        let mut exclusions = drive.config().expect("config").reading.exclusions;
        exclusions.push("*.png".into());
        whole_mac::set_exclusions(&drive, exclusions).expect("exclusions");
        assert_eq!(count(&app, true), 0);
        whole_mac::set_exclusions(&drive, whole_mac::Settings::default().exclusions).expect("exclusions");
        scan_photos(&drive);
        // A saved original at the same virtual path must never inherit the linked vector.
        photo(&drive, &path.to_string(), [0, 0, 255]);
        assert_eq!(count(&app, true), 0);
        scan_photos(&drive);
        assert_eq!(db.query_row("SELECT count(*) FROM linked.photos", [], |r| r.get::<_, i64>(0)).expect("count"), 0);
    }

    #[test]
    fn linked_photo_vectors_stay_on_this_device_when_the_drive_is_uploaded() {
        let (dir, drive, folder) = linked_fixture();
        linked_photo(&folder, "a.png", [255, 0, 0]);
        photo_feature(&drive, false);
        scan_photos(&drive);
        photo_feature(&drive, true);
        let db = open_index(&drive).expect("index");
        let mut report = Report::default();
        catch_up_with(&drive, &db, &mut Colours, &mut report).expect("catch up");
        assert_eq!(report.photos_indexed, 1);
        assert_eq!(db.query_row("SELECT count(*) FROM linked.photos", [], |r| r.get::<_, i64>(0)).expect("count"), 1);
        assert_eq!(db.query_row("SELECT count(*) FROM photos", [], |r| r.get::<_, i64>(0)).expect("count"), 0);
        drop(db);
        let store = crate::location::StandIn::new(&dir.path().join("bucket")).expect("store");
        crate::location::push(&drive, &store, &[7; 32], &|_| {}).expect("push");
        let restored = crate::location::pull(&store, &[7; 32], &dir.path().join("restored"), &|_| {}).expect("pull");
        assert!(!restored.internal_dir().join("index/linked-photos.sqlite").exists());
        let db = open_index(&restored).expect("index");
        assert_eq!(
            db.query_row("SELECT count(*) FROM photos UNION ALL SELECT count(*) FROM linked.photos", [], |r| r
                .get::<_, i64>(0))
                .expect("count"),
            0
        );
    }

    #[test]
    fn photos_are_found_by_what_they_show_and_gone_ones_are_forgotten() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        photo(&drive, "/personal/local/Photos/sunset.png", [230, 40, 30]);
        photo(&drive, "/personal/local/Photos/lawn.png", [30, 200, 40]);
        photo(&drive, "/personal/local/Photos/sea.png", [20, 60, 220]);
        fs::write(drive.os_path(&VPath::parse("/personal/local/Photos/notes.txt").expect("p")), "red").expect("txt");
        let db = open_index(&drive).expect("index");
        let mut report = Report::default();
        catch_up_with(&drive, &db, &mut Colours, &mut report).expect("index");
        assert_eq!(report.photos_indexed, 3);

        let found =
            find_with(&drive, &Access::Owner, &db, &mut Colours, &options("/personal"), "green", None).expect("find");
        assert_eq!(found.entries[0].path.to_string(), "/personal/local/Photos/lawn.png");
        assert_eq!(found.entries.len(), 3);

        // A deleted photo isn't found, and the search that notices takes it out of the index.
        fs::remove_file(drive.os_path(&VPath::parse("/personal/local/Photos/sea.png").expect("p"))).expect("rm");
        let found = find_with(&drive, &Access::Owner, &db, &mut Colours, &options("/"), "blue", None).expect("find");
        assert_eq!(found.entries.len(), 2);
        let left: i64 = db.query_row("SELECT COUNT(*) FROM photos", [], |row| row.get(0)).expect("count");
        assert_eq!(left, 2);

        // Indexing again does nothing; a photo deleted with no search since leaves at the next import.
        fs::remove_file(drive.os_path(&VPath::parse("/personal/local/Photos/lawn.png").expect("p"))).expect("rm");
        let mut again = Report::default();
        catch_up_with(&drive, &db, &mut Colours, &mut again).expect("again");
        assert_eq!(again.photos_indexed, 0);
        let left: i64 = db.query_row("SELECT COUNT(*) FROM photos", [], |row| row.get(0)).expect("count");
        assert_eq!(left, 1);
    }

    #[test]
    fn photo_search_only_shows_what_an_app_may_see() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        drive.add_vault("Work").expect("vault");
        photo(&drive, "/personal/local/Photos/red.png", [230, 40, 30]);
        photo(&drive, "/work/local/Slides/red.png", [230, 40, 30]);
        let db = open_index(&drive).expect("index");
        catch_up_with(&drive, &db, &mut Colours, &mut Report::default()).expect("index");
        let mut config = drive.config().expect("config");
        config.clients.push(crate::config::ClientDef {
            id: "app".into(),
            name: "App".into(),
            allow: vec!["/work".into()],
            ..Default::default()
        });
        drive.save_config(&config).expect("save");
        let app = Access::for_client(&drive.config().expect("config"), "app").expect("access");
        let found = find_with(&drive, &app, &db, &mut Colours, &options("/"), "red", None).expect("find");
        let paths: Vec<String> = found.entries.iter().map(|e| e.path.to_string()).collect();
        assert_eq!(paths, ["/work/local/Slides/red.png"]);
    }

    #[test]
    fn photo_search_respects_modes_before_limiting_results() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        for name in ["active", "archive", "excluded"] {
            photo(&drive, &format!("/personal/local/{name}.png"), [230, 40, 30]);
        }
        let p = |s: &str| VPath::parse(s).expect("path");
        crate::modes::set_mode(&drive, &p("/personal/local/archive.png"), crate::modes::Mode::Archive)
            .expect("archive");
        crate::modes::set_mode(&drive, &p("/personal/local/excluded.png"), crate::modes::Mode::Excluded)
            .expect("exclude");
        let db = open_index(&drive).expect("index");
        catch_up_with(&drive, &db, &mut Colours, &mut Report::default()).expect("index");
        let ai = Access::Client { id: "ai".into(), name: "AI".into(), allow: vec![p("/personal")], deny: Vec::new() };
        let mut opts = options("/");
        let found = find_with(&drive, &ai, &db, &mut Colours, &opts, "red", None).expect("find");
        assert_eq!(found.entries.len(), 1);
        assert_eq!(found.entries[0].name, "active.png");
        opts.include_archive = true;
        let found = find_with(&drive, &ai, &db, &mut Colours, &opts, "red", None).expect("find");
        assert_eq!(found.entries.len(), 2);
        assert!(found.entries.iter().all(|e| e.name != "excluded.png"));
        assert_eq!(
            find_with(&drive, &Access::Owner, &db, &mut Colours, &opts, "red", None).expect("owner").entries.len(),
            3
        );
    }

    #[test]
    fn moved_and_deleted_photos_are_followed_in_the_index() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        photo(&drive, "/personal/local/Trip/sea.png", [20, 60, 220]);
        photo(&drive, "/personal/local/Trip/sand.png", [230, 200, 120]);
        photo(&drive, "/personal/local/Trips/other.png", [30, 200, 40]);
        let db = open_index(&drive).expect("index");
        catch_up_with(&drive, &db, &mut Colours, &mut Report::default()).expect("index");
        let paths = || -> Vec<String> {
            let mut rows = db.prepare("SELECT path FROM photos ORDER BY path").expect("prepare");
            rows.query_map([], |row| row.get(0)).expect("query").filter_map(std::result::Result::ok).collect()
        };
        let p = |s: &str| VPath::parse(s).expect("path");
        moved(&drive, &p("/personal/local/Trip"), &p("/personal/local/Lisbon 2026")).expect("move folder");
        moved(&drive, &p("/personal/local/Lisbon 2026/sea.png"), &p("/personal/local/Lisbon 2026/beach.png"))
            .expect("rename");
        assert_eq!(
            paths(),
            [
                "/personal/local/Lisbon 2026/beach.png",
                "/personal/local/Lisbon 2026/sand.png",
                "/personal/local/Trips/other.png"
            ]
        );
        forget(&drive, &p("/personal/local/Lisbon 2026")).expect("delete folder");
        assert_eq!(paths(), ["/personal/local/Trips/other.png"]);
    }

    #[test]
    fn an_evicted_photo_stays_in_photo_search_after_index_refresh() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = Drive::init(&dir.path().join("drive")).expect("drive");
        photo(&drive, "/personal/sea.png", [20, 60, 220]);
        let path = VPath::parse("/personal/sea.png").expect("path");
        let size = fs::metadata(drive.os_path(&path)).expect("file").len();
        let db = open_index(&drive).expect("index");
        catch_up_with(&drive, &db, &mut Colours, &mut Report::default()).expect("index");
        let store = crate::location::StandIn::new(&dir.path().join("bucket")).expect("store");
        crate::location::move_to_cloud(&drive, &store, &[1; 32], &|_| {}).expect("cloud");
        crate::standins::configure(&drive, crate::standins::Settings { optimize: true, limit_bytes: 0 })
            .expect("settings");
        crate::standins::enforce(&drive, &store, &[1; 32], None).expect("evict");
        catch_up_with(&drive, &db, &mut Colours, &mut Report::default()).expect("refresh");
        let found = find_with(&drive, &Access::Owner, &db, &mut Colours, &options("/"), "blue", None).expect("find");
        assert_eq!(found.entries.len(), 1);
        assert_eq!(found.entries[0].size, Some(size));
        assert_eq!(found.entries[0].path, path);
        let copy = crate::manage::copy_into(&drive, &path, &VPath::parse("/personal").expect("folder"))
            .expect("copy stand-in");
        let found =
            find_with(&drive, &Access::Owner, &db, &mut Colours, &options("/"), "blue", None).expect("find copy");
        assert_eq!(found.entries.len(), 2);
        assert!(found.entries.iter().any(|entry| entry.path == copy && entry.size == Some(size)));
        assert!(crate::standins::is_evicted(&drive, &copy).expect("no download"));
    }

    #[test]
    fn indexing_a_photo_makes_a_preview_even_when_photo_search_is_off() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = Drive::init(&dir.path().join("drive")).expect("drive");
        photo(&drive, "/personal/sea.png", [20, 60, 220]);
        let path = VPath::parse("/personal/sea.png").expect("path");
        assert!(!index_photo(&drive, &path).expect("index"));
        let jpeg = preview(&drive, &Access::Owner, &path).expect("preview").expect("bytes");
        assert!(jpeg.len() <= 40 * 1024);
    }

    #[test]
    fn photo_search_says_how_to_turn_it_on() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        let err = find_like(&drive, &Access::Owner, &options("/"), "a dog", None).expect_err("off");
        assert!(err.to_string().contains("photo_search"), "{err}");
    }
}
