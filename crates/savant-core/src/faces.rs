//! Opt-in, local face search. Originals are untouched; face vectors live in `.savant/index`.
//! Named people refer to confirmed indexed or owner-uploaded faces. AI tools only search, never name or forget.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, Once};
use std::time::{Duration, Instant};

use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use rusqlite::{Connection, OptionalExtension, params};
use savant_embed::faces::{BORDERLINE, DIMS, Face, FaceModel, MATCH, Models};
use serde::{Deserialize, Serialize};

use crate::{Access, Drive, Error, Result, VPath, features, modes, tools, whole_mac};

pub const FEATURE: &str = "face_search";
pub const MAX_IMAGE_BYTES: usize = 100 * 1024 * 1024;
// All mutations and their caches are serialized. Catch-up releases this between images so off
// and delete take effect before the next image, including when inference was already running.
static WRITER: Mutex<()> = Mutex::new(());
type ModelSlot = Option<(Box<dyn FaceModel>, Instant)>;
static MODEL: Mutex<ModelSlot> = Mutex::new(None);
const MODEL_IDLE: Duration = Duration::from_secs(120);
static CACHE: Mutex<Option<Cached>> = Mutex::new(None);
// Only the owner's latest uploaded photo is held here, until they choose to name a face.
// Read-only AI calls never populate this or persist uploaded faces.
type Pending = HashMap<PathBuf, Vec<(String, Vec<f32>)>>;
static PENDING: LazyLock<Mutex<Pending>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn error(e: impl std::fmt::Display) -> Error {
    Error::Config(e.to_string())
}
fn locked<T>(m: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>> {
    m.lock().map_err(|_| error("face search stopped; restart Savant"))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DetectedFace {
    pub id: String,
    pub face: usize,
    pub bbox: [f32; 4],
    /// Kept in the local index only; never sent to tools or the desktop.
    #[serde(skip_serializing)]
    pub landmarks: [[f32; 2]; 5],
    pub quality: f32,
}
#[derive(Clone, Debug, Serialize)]
pub struct PersonMatch {
    pub path: VPath,
    pub face_id: String,
    pub score: f32,
    pub classification: &'static str,
}
#[derive(Default, Debug, Serialize)]
pub struct SearchResult {
    pub faces: Vec<DetectedFace>,
    pub matches: Vec<PersonMatch>,
}
#[derive(Serialize)]
pub struct Status {
    pub on: bool,
    pub indexed_count: usize,
    pub model_ready: bool,
}
#[derive(Clone, Serialize)]
pub struct Progress {
    pub phase: &'static str,
    pub completed: usize,
    pub total: usize,
    pub bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Person {
    pub name: String,
    pub face_ids: Vec<String>,
}

pub fn enabled(drive: &Drive) -> bool {
    drive.config().is_ok_and(|c| {
        c.features.get(FEATURE).is_none_or(|v| v != "off") && features::value(&c, FEATURE).is_ok_and(|v| v == "on")
    })
}
fn require_enabled(drive: &Drive) -> Result<()> {
    drive.ensure_open()?;
    if !enabled(drive) {
        return Err(error("face search is off; turn it on in Settings"));
    }
    Ok(())
}
pub fn set_enabled(drive: &Drive, on: bool) -> Result<()> {
    if !on {
        return delete_all(drive);
    }
    let _guard = locked(&WRITER)?;
    let mut config = drive.config()?;
    features::set(&mut config, FEATURE, if on { "on" } else { "off" })?;
    drive.save_config(&config)
}
fn index_file(drive: &Drive) -> PathBuf {
    drive.internal_dir().join("index/faces.sqlite")
}
fn open(drive: &Drive) -> Result<Connection> {
    let db = open_file(drive, "faces.sqlite")?;
    drop(open_file(drive, "linked-faces.sqlite")?);
    db.execute(
        "ATTACH DATABASE ?1 AS linked",
        [drive.internal_dir().join("index/linked-faces.sqlite").to_string_lossy()],
    )
    .map_err(error)?;
    db.execute_batch("CREATE TEMP VIEW all_faces AS SELECT *, 0 AS linked FROM main.faces UNION ALL SELECT *, 1 AS linked FROM linked.faces;
        CREATE TEMP VIEW all_photos AS SELECT path FROM main.photos UNION ALL SELECT path FROM linked.photos;").map_err(error)?;
    Ok(db)
}
// Linked vectors are device-local: this file is outside the Cloud manifest's allowlist.
fn open_file(drive: &Drive, name: &str) -> Result<Connection> {
    drive.ensure_open()?;
    fs::create_dir_all(drive.internal_dir().join("index"))?;
    let db = Connection::open(drive.internal_dir().join("index").join(name)).map_err(error)?;
    db.busy_timeout(std::time::Duration::from_secs(10)).map_err(error)?;
    db.execute_batch("PRAGMA foreign_keys=ON;
        PRAGMA secure_delete=ON;
        CREATE TABLE IF NOT EXISTS photos(path TEXT PRIMARY KEY, content TEXT NOT NULL, stamp TEXT);
        CREATE TABLE IF NOT EXISTS faces(id TEXT PRIMARY KEY, path TEXT NOT NULL REFERENCES photos(path) ON DELETE CASCADE ON UPDATE CASCADE,
            detail TEXT NOT NULL, vector BLOB NOT NULL);
        CREATE INDEX IF NOT EXISTS faces_path ON faces(path);
        CREATE TABLE IF NOT EXISTS reference_faces(id TEXT PRIMARY KEY, vector BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS revision(value INTEGER NOT NULL);
        INSERT INTO revision SELECT 0 WHERE NOT EXISTS(SELECT 1 FROM revision);
        CREATE TRIGGER IF NOT EXISTS faces_insert AFTER INSERT ON faces BEGIN UPDATE revision SET value=value+1; END;
        CREATE TRIGGER IF NOT EXISTS faces_update AFTER UPDATE ON faces BEGIN UPDATE revision SET value=value+1; END;
        CREATE TRIGGER IF NOT EXISTS faces_delete AFTER DELETE ON faces BEGIN UPDATE revision SET value=value+1; END;") .map_err(error)?;
    Ok(db)
}
// Kept separate from the thread so the two-minute deadline can be tested without sleeping.
fn expire_model<T>(slot: &mut Option<(T, Instant)>, now: Instant) {
    if slot.as_ref().is_some_and(|(_, used)| now.saturating_duration_since(*used) >= MODEL_IDLE) {
        *slot = None;
    }
}
fn with_model<T>(f: impl FnOnce(&mut dyn FaceModel) -> Result<T>) -> Result<T> {
    static SWEEPER: Once = Once::new();
    SWEEPER.call_once(|| {
        std::thread::spawn(|| {
            loop {
                std::thread::sleep(MODEL_IDLE / 4);
                if let Ok(mut slot) = MODEL.lock() {
                    expire_model(&mut *slot, Instant::now());
                }
            }
        });
    });
    let mut slot = locked(&MODEL)?;
    if slot.is_none() {
        let dir = savant_embed::faces::model_dir().ok_or_else(|| error("no folder for face models"))?;
        *slot = Some((Box::new(Models::load(&dir).map_err(error)?), Instant::now()));
    }
    let (model, used) = slot.as_mut().ok_or_else(|| error("face models are not ready"))?;
    let result = f(model.as_mut());
    // Inference holds the slot lock; the idle interval starts when the call finishes.
    *used = Instant::now();
    result
}
pub fn status(drive: &Drive) -> Result<Status> {
    let _guard = locked(&WRITER)?;
    let indexed_count = if index_file(drive).exists() {
        open(drive)?.query_row("SELECT count(*) FROM all_photos", [], |r| r.get::<_, i64>(0)).map_err(error)? as usize
    } else {
        0
    };
    Ok(Status {
        on: enabled(drive),
        indexed_count,
        model_ready: savant_embed::faces::model_dir().is_some_and(|p| savant_embed::faces::is_downloaded(&p)),
    })
}
fn photo(path: &VPath) -> bool {
    path.name().and_then(|s| s.rsplit_once('.')).is_some_and(|(_, e)| {
        matches!(
            e.to_ascii_lowercase().as_str(),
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
        )
    })
}
fn digest(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}
fn picture(bytes: &[u8]) -> Result<DynamicImage> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(error("choose a photo smaller than 100 MB"));
    }
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(error)?;
    let orientation = decoder.orientation().map_err(error)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(error)?;
    image.apply_orientation(orientation);
    Ok(image)
}
/// Validates a picked image's actual contents using the same bounded decoder as face search.
/// No models are loaded and no biometric data is created.
pub fn image_mime(bytes: &[u8]) -> Result<&'static str> {
    picture(bytes)?;
    Ok(match image::guess_format(bytes).map_err(error)? {
        image::ImageFormat::Jpeg => "image/jpeg",
        image::ImageFormat::Png => "image/png",
        image::ImageFormat::Gif => "image/gif",
        image::ImageFormat::WebP => "image/webp",
        image::ImageFormat::Bmp => "image/bmp",
        image::ImageFormat::Tiff => "image/tiff",
        _ => return Err(error("choose a supported photo")),
    })
}

fn photo_path(drive: &Drive, path: &VPath, linked: bool) -> Option<PathBuf> {
    let os = if linked {
        whole_mac::local_file(drive, path)?
    } else {
        tools::resolve(drive, path).filter(|p| p == path)?.to_os(drive.root())
    };
    fs::symlink_metadata(&os).ok().filter(|m| m.is_file())?;
    Some(os)
}

fn read_photo(drive: &Drive, access: &Access, path: &VPath) -> Result<Vec<u8>> {
    // resolve rejects links at every component; check access before opening any bytes.
    if !access.can_read_in(drive, path) {
        return Err(Error::NotFound(path.to_string()));
    }
    let path = tools::resolve(drive, path).unwrap_or_else(|| path.clone());
    if !access.can_read_in(drive, &path) {
        return Err(Error::NotFound(path.to_string()));
    }
    let os = photo_path(drive, &path, tools::resolve(drive, &path).is_none())
        .ok_or_else(|| Error::NotFound(path.to_string()))?;
    let meta = fs::symlink_metadata(&os)?;
    if !meta.is_file() {
        return Err(Error::NotFound(path.to_string()));
    }
    if meta.len() > MAX_IMAGE_BYTES as u64 {
        return Err(error("choose a photo smaller than 100 MB"));
    }
    let mut bytes = Vec::new();
    fs::File::open(os)?.take(MAX_IMAGE_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(error("choose a photo smaller than 100 MB"));
    }
    Ok(bytes)
}
fn detect_with(model: &mut dyn FaceModel, bytes: &[u8]) -> Result<Vec<Face>> {
    detect_in(model, &picture(bytes)?)
}
fn detect_in(model: &mut dyn FaceModel, image: &DynamicImage) -> Result<Vec<Face>> {
    let mut faces = model.faces(image).map_err(error)?;
    for face in &mut faces {
        let norm = face.embedding.iter().map(|v| v * v).sum::<f32>().sqrt();
        if face.embedding.len() != DIMS
            || !norm.is_finite()
            || norm <= 0.0
            || !face.quality.is_finite()
            || face.bbox.iter().chain(face.landmarks.iter().flatten()).any(|v| !v.is_finite())
        {
            return Err(error("the face model returned an invalid face"));
        }
        for v in &mut face.embedding {
            *v /= norm;
        }
    }
    // Biggest first, so face 0 is the main person (not a small face in the background, or the
    // ghost portrait an ID card prints beside the photo).
    faces.sort_by(|a, b| area(b).total_cmp(&area(a)));
    Ok(faces)
}
fn area(face: &Face) -> f32 {
    face.bbox[2].max(0.0) * face.bbox[3].max(0.0)
}
/// The face to search for when none was chosen: the only one, or one clearly bigger than the rest.
fn main_face(faces: &[Face]) -> Option<usize> {
    match faces {
        [_] => Some(0),
        [first, second, ..] if area(first) >= 2.0 * area(second) => Some(0),
        _ => None,
    }
}
fn details(faces: &[Face], content: &str) -> Vec<DetectedFace> {
    faces
        .iter()
        .enumerate()
        .map(|(i, f)| DetectedFace {
            id: format!("{content}:{i}"),
            face: i,
            bbox: f.bbox,
            landmarks: f.landmarks,
            quality: f.quality,
        })
        .collect()
}
pub fn detect_faces(drive: &Drive, bytes: &[u8]) -> Result<Vec<DetectedFace>> {
    let _guard = locked(&WRITER)?;
    require_enabled(drive)?;
    with_model(|model| {
        let faces = detect_with(model, bytes)?;
        let detail = details(&faces, &digest(bytes));
        stage(drive, &detail, &faces)?;
        Ok(detail)
    })
}

fn stage(drive: &Drive, detail: &[DetectedFace], faces: &[Face]) -> Result<()> {
    locked(&PENDING)?.insert(
        drive.root().to_path_buf(),
        detail.iter().zip(faces).take(1000).map(|(d, f)| (d.id.clone(), f.embedding.clone())).collect(),
    );
    Ok(())
}

/// Safe for ingest: consent is checked before loading models or reading a photo.
pub fn index_photo(drive: &Drive, path: &VPath) -> Result<bool> {
    index(drive, path, false)
}
pub(crate) fn index_linked(drive: &Drive, path: &VPath, checked_os: &std::path::Path) -> Result<bool> {
    if !photo(path) || !enabled(drive) {
        return Ok(false);
    }
    if modes::mode_of(drive, path)? == modes::Mode::Excluded {
        forget_linked(drive, path)?;
        return Ok(false);
    }
    {
        let _guard = locked(&WRITER)?;
        if linked_current(&open_file(drive, "linked-faces.sqlite")?, path, whole_mac::stamp(checked_os).as_deref())? {
            return Ok(false);
        }
    }
    index(drive, path, true)
}
fn index(drive: &Drive, path: &VPath, linked: bool) -> Result<bool> {
    if !photo(path) || !enabled(drive) {
        return Ok(false);
    }
    if locked(&MODEL)?.is_none() {
        let dir = savant_embed::faces::model_dir().ok_or_else(|| error("no folder for face models"))?;
        savant_embed::faces::download(&dir, &mut |_| {}).map_err(error)?;
    }
    let _guard = locked(&WRITER)?;
    if !enabled(drive) {
        return Ok(false);
    }
    with_model(|model| index_at(drive, path, linked, model))
}
/// The stamps of the linked photos face search has read, in one query (see `linked_current`).
pub(crate) fn linked_stamps(drive: &Drive) -> Result<std::collections::HashMap<String, Option<String>>> {
    let db = open_file(drive, "linked-faces.sqlite")?;
    let mut rows = db.prepare("SELECT path, stamp FROM photos").map_err(error)?;
    rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(error)?
        .collect::<std::result::Result<_, _>>()
        .map_err(error)
}
fn linked_current(db: &Connection, path: &VPath, stamp: Option<&str>) -> Result<bool> {
    let current: Option<String> = db
        .query_row("SELECT stamp FROM photos WHERE path=?1", [path.to_string()], |r| r.get(0))
        .optional()
        .map_err(error)?
        .flatten();
    Ok(stamp.is_some() && current.as_deref() == stamp)
}

#[cfg(test)]
fn index_with(drive: &Drive, path: &VPath, model: &mut dyn FaceModel) -> Result<bool> {
    index_at(drive, path, false, model)
}
fn index_at(drive: &Drive, path: &VPath, linked: bool, model: &mut dyn FaceModel) -> Result<bool> {
    if !enabled(drive) || (!linked && crate::removed::is_removed(drive, path)) {
        return Ok(false);
    }
    let mut db = open(drive)?;
    let table = if linked { "linked.photos" } else { "photos" };
    let face_table = if linked { "linked.faces" } else { "faces" };
    if linked && modes::mode_of(drive, path)? == modes::Mode::Excluded {
        db.execute("DELETE FROM linked.photos WHERE path=?1", [path.to_string()]).map_err(error)?;
        prune_people(drive, &db)?;
        return Ok(false);
    }
    let os = photo_path(drive, path, linked).ok_or_else(|| Error::NotFound(path.to_string()))?;
    // Too big to read as a photo (a huge scan or panorama): left out, not an error.
    if fs::metadata(&os).is_ok_and(|m| m.len() > MAX_IMAGE_BYTES as u64) {
        return Ok(false);
    }
    let stamp = whole_mac::stamp(&os);
    if linked {
        let current: Option<String> = db
            .query_row("SELECT stamp FROM linked.photos WHERE path=?1", [path.to_string()], |r| r.get(0))
            .optional()
            .map_err(error)?
            .flatten();
        if stamp.is_some() && current == stamp {
            return Ok(false);
        }
    }
    let bytes = read_photo(drive, &Access::Owner, path)?;
    let content = digest(&bytes);
    let current: Option<String> = db
        .query_row(&format!("SELECT content FROM {table} WHERE path=?1"), [path.to_string()], |r| r.get(0))
        .optional()
        .map_err(error)?;
    if current.as_deref() == Some(&content) {
        if linked {
            db.execute("UPDATE linked.photos SET stamp=?2 WHERE path=?1", params![path.to_string(), stamp])
                .map_err(error)?;
        }
        return Ok(false);
    }
    // A scan can discover an external rename before it prunes the old path. Preserve the
    // confirmed face ids when the same bytes moved, but never conflate two existing copies.
    if linked && current.is_none() {
        let old: Vec<String> = db
            .prepare("SELECT path FROM linked.photos WHERE content=?1")
            .map_err(error)?
            .query_map([&content], |r| r.get(0))
            .map_err(error)?
            .collect::<std::result::Result<_, _>>()
            .map_err(error)?;
        for old in old {
            let old_path = VPath::parse(&old)?;
            if whole_mac::local_file(drive, &old_path).is_none() {
                db.execute(
                    "UPDATE linked.photos SET path=?2, stamp=?3 WHERE path=?1",
                    params![old, path.to_string(), stamp],
                )
                .map_err(error)?;
                return Ok(true);
            }
        }
    }
    // HEIC, AVIF and camera RAW files are drawn by macOS (savant-apple). Hash the original bytes,
    // not the derived JPEG.
    let by_macos = path.name().and_then(|n| n.rsplit_once('.')).is_some_and(|(_, e)| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "heic" | "heif" | "avif" | "dng" | "cr2" | "cr3" | "nef" | "arw" | "raf" | "orf" | "rw2"
        )
    });
    let image = if by_macos {
        savant_apple::jpeg(&os, 2048).ok().and_then(|jpeg| picture(&jpeg).ok())
    } else {
        picture(&bytes).ok()
    };
    // Thumbnails and icons give poor face measurements and repeat bigger copies: no faces.
    let image = image.filter(|_| !crate::photos::too_small(&os));
    // A picture that can't be read (not really an image, damaged, a kind this computer can't
    // draw) is kept with no faces, so it isn't tried again until it changes.
    let faces = match image.map(|image| detect_in(model, &image)) {
        None => Vec::new(),
        Some(Ok(faces)) => faces,
        Some(Err(e)) => {
            db.execute(&format!("DELETE FROM {table} WHERE path=?1"), [path.to_string()]).map_err(error)?;
            prune_people(drive, &db)?;
            return Err(e);
        }
    };
    let generation: String = db.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0)).map_err(error)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(error)?;
    if !enabled(drive) {
        return Ok(false);
    }
    tx.execute(&format!("DELETE FROM {table} WHERE path=?1"), [path.to_string()]).map_err(error)?;
    tx.execute(&format!("INSERT INTO {table}(path,content) VALUES (?1,?2)"), params![path.to_string(), content])
        .map_err(error)?;
    for (mut detail, face) in details(&faces, &content).into_iter().zip(faces) {
        // An id survives moves but never collides with a later copy at its previous path.
        detail.id = format!("{generation}:{}", detail.id);
        let bytes: Vec<u8> = face.embedding.iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut stored = serde_json::to_value(&detail).map_err(error)?;
        stored["landmarks"] = serde_json::to_value(face.landmarks).map_err(error)?;
        tx.execute(
            &format!("INSERT INTO {face_table}(id,path,detail,vector) VALUES (?1,?2,?3,?4)"),
            params![detail.id, path.to_string(), stored.to_string(), bytes],
        )
        .map_err(error)?;
    }
    if linked && whole_mac::stamp(&os) == stamp {
        tx.execute("UPDATE linked.photos SET stamp=?2 WHERE path=?1", params![path.to_string(), stamp])
            .map_err(error)?;
    }
    tx.commit().map_err(error)?;
    prune_people(drive, &db)?;
    Ok(true)
}

pub fn catch_up(drive: &Drive, progress: &mut (dyn FnMut(Progress) + Send)) -> Result<()> {
    if !enabled(drive) {
        return Ok(());
    }
    let dir = savant_embed::faces::model_dir().ok_or_else(|| error("no folder for face models"))?;
    savant_embed::faces::download(&dir, &mut |bytes| {
        progress(Progress { phase: "download", completed: 0, total: 0, bytes })
    })
    .map_err(error)?;
    catch_up_with(drive, progress, |path| {
        if tools::resolve(drive, path).is_some() {
            index_photo(drive, path)
        } else {
            let os = whole_mac::local_file(drive, path).ok_or_else(|| Error::NotFound(path.to_string()))?;
            index_linked(drive, path, &os)
        }
    })
}
fn catch_up_with(
    drive: &Drive,
    progress: &mut dyn FnMut(Progress),
    mut index: impl FnMut(&VPath) -> Result<bool>,
) -> Result<()> {
    if !enabled(drive) {
        return Ok(());
    }
    let mut photos: Vec<_> = tools::walk(drive, &Access::Owner, &VPath::root())
        .chain(whole_mac::indexed_files(drive, &Access::Owner, &VPath::root()))
        .filter(|(p, _, m)| m.is_file() && photo(p))
        .collect();
    photos.sort_by_key(|(_, _, m)| std::cmp::Reverse(m.modified().ok()));
    let seen: HashSet<_> = photos.iter().map(|(p, _, _)| p.to_string()).collect();
    let mut first_error = None;
    for (i, (path, _, _)) in photos.iter().enumerate() {
        if !enabled(drive) {
            return Ok(());
        }
        if let Err(e) = index(path) {
            first_error.get_or_insert(e);
        }
        progress(Progress { phase: "index", completed: i + 1, total: photos.len(), bytes: 0 });
    }
    let _guard = locked(&WRITER)?;
    if !enabled(drive) {
        return Ok(());
    }
    let db = open(drive)?;
    let paths = db
        .prepare("SELECT path FROM photos")
        .map_err(error)?
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(error)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(error)?;
    for path in paths {
        if !seen.contains(&path) && VPath::parse(&path).is_ok_and(|p| tools::resolve(drive, &p).is_none()) {
            db.execute("DELETE FROM photos WHERE path=?1", [path]).map_err(error)?;
        }
    }
    prune_people(drive, &db)?;
    if let Some(e) = first_error {
        return Err(e);
    }
    progress(Progress { phase: "done", completed: photos.len(), total: photos.len(), bytes: 0 });
    Ok(())
}

struct Row {
    id: String,
    path: VPath,
    linked: bool,
}
struct Cached {
    file: PathBuf,
    revision: (i64, i64),
    modified: (std::time::SystemTime, std::time::SystemTime),
    rows: Vec<Row>,
    vectors: Vec<f32>,
}
fn load(drive: &Drive, db: &Connection) -> Result<std::sync::MutexGuard<'static, Option<Cached>>> {
    let revision = db
        .query_row("SELECT main.revision.value, linked.revision.value FROM main.revision, linked.revision", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .map_err(error)?;
    let file = index_file(drive);
    let modified = (
        fs::metadata(&file)?.modified()?,
        fs::metadata(drive.internal_dir().join("index/linked-faces.sqlite"))?.modified()?,
    );
    let mut cache = locked(&CACHE)?;
    if cache.as_ref().is_none_or(|c| c.file != file || c.revision != revision || c.modified != modified) {
        let mut next = Cached { file, revision, modified, rows: Vec::new(), vectors: Vec::new() };
        let mut stmt = db.prepare("SELECT id,path,vector,linked FROM all_faces ORDER BY path,id").map_err(error)?;
        let records = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Vec<u8>>(2)?, r.get::<_, bool>(3)?))
            })
            .map_err(error)?;
        for row in records {
            let (id, path, bytes, linked) = row.map_err(error)?;
            if bytes.len() != DIMS * 4 {
                return Err(error("the face index needs rebuilding"));
            }
            let vector: Vec<_> =
                bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            if vector.iter().any(|v| !v.is_finite()) {
                return Err(error("the face index needs rebuilding"));
            }
            next.rows.push(Row { id, path: VPath::parse(&path)?, linked });
            next.vectors.extend(vector);
        }
        *cache = Some(next);
    }
    Ok(cache)
}
fn visible(drive: &Drive, access: &Access, path: &VPath, archive: bool) -> bool {
    access.can_read(path)
        && access.can_search_in(drive, path, archive)
        && modes::mode_of(drive, path)
            .is_ok_and(|m| m != modes::Mode::Excluded && (archive || m != modes::Mode::Archive))
}
fn search(
    drive: &Drive,
    access: &Access,
    db: &Connection,
    refs: &[Vec<f32>],
    archive: bool,
) -> Result<Vec<PersonMatch>> {
    if refs.is_empty() {
        return Ok(Vec::new());
    }
    let cache = load(drive, db)?;
    let cached = cache.as_ref().ok_or_else(|| error("face index is not ready"))?;
    let candidates: Vec<(&Row, f32)> = cached
        .rows
        .iter()
        .zip(cached.vectors.as_chunks::<DIMS>().0.iter())
        .map(|(row, vector)| (row, refs.iter().map(|q| savant_embed::similarity(q, vector)).fold(-1.0f32, f32::max)))
        .filter(|(_, score)| *score >= BORDERLINE)
        .collect();
    // Only the candidates' files are checked against the folders read in place, not every file.
    let wanted: Vec<VPath> = candidates.iter().filter(|(row, _)| row.linked).map(|(row, _)| row.path.clone()).collect();
    let linked_paths: HashSet<_> = whole_mac::indexed_among(drive, access, &wanted)
        .into_iter()
        .filter(|(_, _, meta)| meta.is_file())
        .map(|(path, _, _)| path)
        .collect();
    let mut best: HashMap<&VPath, (&str, f32)> = HashMap::new();
    for (row, score) in candidates {
        if !visible(drive, access, &row.path, archive)
            || if row.linked {
                !linked_paths.contains(&row.path)
            } else {
                photo_path(drive, &row.path, false).is_none()
            }
        {
            continue;
        }
        let hit = best.entry(&row.path).or_insert((&row.id, score));
        if score > hit.1 {
            *hit = (&row.id, score);
        }
    }
    let mut matches = Vec::new();
    for (path, (id, score)) in best {
        if !visible(drive, access, path, archive) {
            continue;
        }
        matches.push(PersonMatch {
            path: path.clone(),
            face_id: id.into(),
            score: score.clamp(-1.0, 1.0),
            classification: if score >= MATCH { "match" } else { "borderline" },
        });
    }
    matches.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.path.to_string().cmp(&b.path.to_string())));
    Ok(tidy(drive, matches))
}

/// One result per picture: a website keeps each one at several sizes (`IMG_0001-300x225.jpg`
/// beside `IMG_0001.jpg`); the best-scored size stays. Thumbnails indexed before they were left out
/// are dropped too. (A copy in another folder is a file of its own, so it stays.)
fn tidy(drive: &Drive, matches: Vec<PersonMatch>) -> Vec<PersonMatch> {
    let mut sizes = HashSet::new();
    matches
        .into_iter()
        .filter(|found| {
            let os = photo_path(drive, &found.path, false).or_else(|| whole_mac::local_file(drive, &found.path));
            !os.as_deref().is_some_and(crate::photos::too_small) && sizes.insert(sizes_key(&found.path))
        })
        .collect()
}

/// The same picture at any size: its folder and name without a `-<width>x<height>` ending.
fn sizes_key(path: &VPath) -> String {
    let full = path.to_string().to_lowercase();
    let stem = full.rsplit_once('.').map_or(full.as_str(), |(stem, _)| stem);
    match stem.rsplit_once('-') {
        Some((base, size))
            if size.split_once('x').is_some_and(|(w, h)| {
                !w.is_empty()
                    && !h.is_empty()
                    && w.bytes().all(|b| b.is_ascii_digit())
                    && h.bytes().all(|b| b.is_ascii_digit())
            }) =>
        {
            base.to_owned()
        }
        _ => stem.to_owned(),
    }
}

/// Narrows a person search the way a request asks: the photos most like `like` (a description,
/// "in a convocation gown") first, and at most `limit`. With a limit, possible matches are left
/// out: they need the owner to confirm. Says why when the description couldn't be used.
pub fn narrow(
    drive: &Drive,
    result: &mut SearchResult,
    like: Option<&str>,
    limit: Option<usize>,
) -> Result<Option<String>> {
    let mut note = None;
    if let Some(words) = like.map(str::trim).filter(|w| !w.is_empty()) {
        let paths: Vec<VPath> = result.matches.iter().map(|m| m.path.clone()).collect();
        match crate::photos::likeness(drive, &paths, words)? {
            Some(scores) => {
                let looks = |m: &PersonMatch| scores.get(&m.path).copied().unwrap_or(-1.0);
                result.matches.sort_by(|a, b| {
                    (b.classification == "match")
                        .cmp(&(a.classification == "match"))
                        .then_with(|| looks(b).total_cmp(&looks(a)))
                });
            }
            None => {
                note = Some(
                    "Photo search is off or not ready, so these photos aren't sorted by the description.".to_owned(),
                )
            }
        }
    }
    if let Some(limit) = limit {
        result.matches.retain(|m| m.classification == "match");
        result.matches.truncate(limit);
    }
    Ok(note)
}

pub fn find_person(
    drive: &Drive,
    access: &Access,
    bytes: &[u8],
    face: Option<usize>,
    archive: bool,
) -> Result<SearchResult> {
    let _guard = locked(&WRITER)?;
    require_enabled(drive)?;
    with_model(|model| find_with(drive, access, bytes, face, archive, model))
}
fn find_with(
    drive: &Drive,
    access: &Access,
    bytes: &[u8],
    face: Option<usize>,
    archive: bool,
    model: &mut dyn FaceModel,
) -> Result<SearchResult> {
    require_enabled(drive)?;
    let faces = detect_with(model, bytes)?;
    let mut result = SearchResult { faces: details(&faces, &digest(bytes)), matches: Vec::new() };
    if matches!(access, Access::Owner) {
        stage(drive, &result.faces, &faces)?;
    }
    let chosen = face.or_else(|| main_face(&faces));
    if let Some(chosen) = chosen {
        let selected = faces.get(chosen).ok_or_else(|| error("choose one of the faces shown"))?;
        require_enabled(drive)?;
        result.matches = search(drive, access, &open(drive)?, std::slice::from_ref(&selected.embedding), archive)?;
    }
    Ok(result)
}

fn people_file(drive: &Drive) -> PathBuf {
    drive.internal_dir().join("people.json")
}
fn people(drive: &Drive) -> Result<BTreeMap<String, Vec<String>>> {
    match fs::read(people_file(drive)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(error),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e.into()),
    }
}
fn save_people(drive: &Drive, people: &BTreeMap<String, Vec<String>>) -> Result<()> {
    let dir = drive.internal_dir();
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut file, people).map_err(error)?;
    file.as_file().sync_all()?;
    file.persist(people_file(drive)).map_err(error)?;
    Ok(())
}
fn name(value: &str) -> Result<String> {
    let s = value.trim();
    if s.is_empty() || s.chars().count() > 80 || s.chars().any(char::is_control) {
        return Err(error("use a name of up to 80 characters"));
    }
    Ok(s.to_owned())
}
pub fn list_people(drive: &Drive) -> Result<Vec<Person>> {
    drive.ensure_open()?;
    let _guard = locked(&WRITER)?;
    Ok(people(drive)?.into_iter().map(|(name, face_ids)| Person { name, face_ids }).collect())
}
pub fn name_person(drive: &Drive, person: &str, face_ids: &[String]) -> Result<()> {
    let _guard = locked(&WRITER)?;
    require_enabled(drive)?;
    let person = name(person)?;
    if face_ids.is_empty() || face_ids.len() > 100 {
        return Err(error("choose between one and 100 confirmed faces"));
    }
    let mut db = open(drive)?;
    let cache = load(drive, &db)?;
    let cached = cache.as_ref().ok_or_else(|| error("face index is not ready"))?;
    let pending = locked(&PENDING)?;
    let pending = pending.get(drive.root());
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(error)?;
    require_enabled(drive)?;
    for id in face_ids {
        if let Some(row) = cached.rows.iter().find(|r| &r.id == id) {
            if !visible(drive, &Access::Owner, &row.path, true) || photo_path(drive, &row.path, row.linked).is_none() {
                return Err(Error::NotFound(row.path.to_string()));
            }
        } else if let Some((_, vector)) = pending.and_then(|faces| faces.iter().find(|(key, _)| key == id)) {
            let bytes: Vec<u8> = vector.iter().flat_map(|v| v.to_le_bytes()).collect();
            tx.execute("INSERT OR REPLACE INTO reference_faces(id,vector) VALUES (?1,?2)", params![id, bytes])
                .map_err(error)?;
        } else if tx
            .query_row("SELECT 1 FROM reference_faces WHERE id=?1", [id], |r| r.get::<_, i32>(0))
            .optional()
            .map_err(error)?
            .is_none()
        {
            return Err(error("choose a face from your search results"));
        }
    }
    let mut people = people(drive)?;
    let refs = people.entry(person).or_default();
    for id in face_ids {
        if !refs.contains(id) {
            refs.push(id.clone());
        }
    }
    if refs.len() > 100 {
        return Err(error("use at most 100 confirmed faces for one person"));
    }
    save_people(drive, &people)?;
    tx.commit().map_err(error)
}
pub fn rename_person(drive: &Drive, old: &str, new: &str) -> Result<()> {
    let _guard = locked(&WRITER)?;
    drive.ensure_open()?;
    let new = name(new)?;
    let mut people = people(drive)?;
    if old == new {
        return Ok(());
    }
    if people.contains_key(&new) {
        return Err(error("that name is already used"));
    }
    let refs = people.remove(old).ok_or_else(|| error("that person wasn't found"))?;
    people.insert(new, refs);
    save_people(drive, &people)
}
pub fn forget_person(drive: &Drive, person: &str) -> Result<()> {
    let _guard = locked(&WRITER)?;
    drive.ensure_open()?;
    let mut people = people(drive)?;
    people.remove(person);
    save_people(drive, &people)?;
    if index_file(drive).exists() {
        prune_people(drive, &open(drive)?)?;
    }
    Ok(())
}
pub fn find_person_named(drive: &Drive, access: &Access, person: &str, archive: bool) -> Result<SearchResult> {
    named(drive, access, access, person, archive)
}

/// [`find_person_named`] for the owner asking in Savant: their saved people come from any of their
/// photos (a profile picture in Downloads), while the matches stay within `access`, the vaults chosen.
pub fn find_person_named_by_owner(drive: &Drive, access: &Access, person: &str, archive: bool) -> Result<SearchResult> {
    named(drive, &Access::Owner, access, person, archive)
}

fn named(drive: &Drive, references: &Access, access: &Access, person: &str, archive: bool) -> Result<SearchResult> {
    let _guard = locked(&WRITER)?;
    require_enabled(drive)?;
    let db = open(drive)?;
    let refs = people(drive)?.remove(person).unwrap_or_default();
    let cache = load(drive, &db)?;
    let cached = cache.as_ref().ok_or_else(|| error("face index is not ready"))?;
    let mut vectors: Vec<_> = cached
        .rows
        .iter()
        .zip(cached.vectors.as_chunks::<DIMS>().0.iter())
        .filter(|(r, _)| {
            refs.contains(&r.id)
                && visible(drive, references, &r.path, archive)
                && photo_path(drive, &r.path, r.linked).is_some()
        })
        .map(|(_, v)| v.to_vec())
        .collect();
    drop(cache);
    // References explicitly named from an upload have no drive path to disclose. Indexed
    // references above must still be readable within this caller's current scope.
    for id in refs {
        if let Some(bytes) = db
            .query_row("SELECT vector FROM reference_faces WHERE id=?1", [id], |r| r.get::<_, Vec<u8>>(0))
            .optional()
            .map_err(error)?
        {
            if bytes.len() != DIMS * 4 {
                return Err(error("the face index needs rebuilding"));
            }
            vectors
                .push(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect());
        }
    }
    // Unknown names and names whose references are hidden are indistinguishable.
    Ok(SearchResult { faces: Vec::new(), matches: search(drive, access, &db, &vectors, archive)? })
}
fn prune_people(drive: &Drive, db: &Connection) -> Result<()> {
    let mut list = people(drive)?;
    for ids in list.values_mut() {
        let mut kept = Vec::new();
        for id in ids.iter() {
            if db
                .query_row(
                    "SELECT 1 FROM all_faces WHERE id=?1 UNION ALL SELECT 1 FROM reference_faces WHERE id=?1",
                    [id],
                    |r| r.get::<_, i32>(0),
                )
                .optional()
                .map_err(error)?
                .is_some()
            {
                kept.push(id.clone());
            }
        }
        *ids = kept;
    }
    list.retain(|_, ids| !ids.is_empty());
    let all: Vec<String> = db
        .prepare("SELECT id FROM reference_faces")
        .map_err(error)?
        .query_map([], |r| r.get(0))
        .map_err(error)?
        .collect::<std::result::Result<_, _>>()
        .map_err(error)?;
    for id in all {
        if !list.values().any(|ids| ids.contains(&id)) {
            db.execute("DELETE FROM reference_faces WHERE id=?1", [id]).map_err(error)?;
        }
    }
    if people_file(drive).exists() {
        save_people(drive, &list)?;
    }
    Ok(())
}
pub fn moved(drive: &Drive, from: &VPath, to: &VPath) -> Result<()> {
    let _guard = locked(&WRITER)?;
    if !index_file(drive).exists() {
        return Ok(());
    }
    let mut db = open(drive)?;
    let tx = db.transaction().map_err(error)?;
    tx.execute(
        "UPDATE photos SET path=?2 || substr(path,length(?1)+1) WHERE path=?1 OR substr(path,1,length(?1)+1)=?1 || '/'",
        params![from.to_string(), to.to_string()],
    )
    .map_err(error)?;
    tx.commit().map_err(error)?;
    Ok(())
}
pub fn forget(drive: &Drive, path: &VPath) -> Result<()> {
    let _guard = locked(&WRITER)?;
    if !index_file(drive).exists() {
        return Ok(());
    }
    let db = open(drive)?;
    db.execute("DELETE FROM photos WHERE path=?1 OR substr(path,1,length(?1)+1)=?1 || '/'", [path.to_string()])
        .map_err(error)?;
    prune_people(drive, &db)
}
pub(crate) fn forget_linked(drive: &Drive, path: &VPath) -> Result<()> {
    let _guard = locked(&WRITER)?;
    if !drive.internal_dir().join("index/linked-faces.sqlite").exists() {
        return Ok(());
    }
    let db = open(drive)?;
    db.execute("DELETE FROM linked.photos WHERE path=?1 OR substr(path,1,length(?1)+1)=?1 || '/'", [path.to_string()])
        .map_err(error)?;
    prune_people(drive, &db)
}
/// Disables indexing first, then removes vectors, people's names and the in-memory index.
pub fn delete_all(drive: &Drive) -> Result<()> {
    let _guard = locked(&WRITER)?;
    let mut config = drive.config()?;
    features::set(&mut config, FEATURE, "off")?;
    drive.save_config(&config)?;
    if index_file(drive).exists() {
        // Clear freed SQLite pages when possible, but even a damaged index must be deletable.
        if let Ok(db) = open(drive) {
            let _ = db.execute_batch("DELETE FROM photos; DELETE FROM reference_faces; DELETE FROM linked.photos; DELETE FROM linked.reference_faces; VACUUM; VACUUM linked;");
        }
    }
    for name in [
        "faces.sqlite",
        "faces.sqlite-journal",
        "faces.sqlite-wal",
        "faces.sqlite-shm",
        "linked-faces.sqlite",
        "linked-faces.sqlite-journal",
        "linked-faces.sqlite-wal",
        "linked-faces.sqlite-shm",
    ] {
        match fs::remove_file(drive.internal_dir().join("index").join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    match fs::remove_file(people_file(drive)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    *locked(&CACHE)? = None;
    locked(&PENDING)?.remove(drive.root());
    Ok(())
}

/// Shared tool contract. Image bytes never appear in Activity; callers log only the operation
/// and returned paths. No network fetching, and no new biometric data is stored by this tool.
pub fn tool(
    drive: &Drive,
    access: &Access,
    image: Option<&str>,
    path: Option<&str>,
    face: Option<usize>,
    person: Option<&str>,
    archive: bool,
) -> Result<SearchResult> {
    // Models fill fields they don't use with empty text ("image": ""): those aren't given.
    fn given(v: Option<&str>) -> Option<&str> {
        v.map(str::trim).filter(|v| !v.is_empty())
    }
    let (image, path, person) = (given(image), given(path), given(person));
    if usize::from(image.is_some()) + usize::from(path.is_some()) + usize::from(person.is_some()) != 1 {
        return Err(error("give one photo (image or path), or a person's name"));
    }
    if let Some(person) = person {
        return find_person_named(drive, access, person, archive);
    }
    let bytes = if let Some(path) = path {
        let path = VPath::parse(path)?;
        if !visible(drive, access, &path, true) {
            return Err(Error::NotFound(path.to_string()));
        }
        read_photo(drive, access, &path)?
    } else {
        decode_image(image.unwrap_or_default())?
    };
    find_person(drive, access, &bytes, face, archive)
}
/// Strict standard base64, bounded before allocation; kept here so all three callers agree.
pub fn decode_image(input: &str) -> Result<Vec<u8>> {
    if input.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 || !input.len().is_multiple_of(4) {
        return Err(error("give a base64 photo smaller than 100 MB"));
    }
    let mut output = Vec::with_capacity(input.len() / 4 * 3);
    for (i, chunk) in input.as_bytes().as_chunks::<4>().0.iter().enumerate() {
        let mut v = [0u8; 4];
        let mut pad = 0;
        for j in 0..4 {
            v[j] = match chunk[j] {
                b'A'..=b'Z' => chunk[j] - b'A',
                b'a'..=b'z' => chunk[j] - b'a' + 26,
                b'0'..=b'9' => chunk[j] - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' if j >= 2 && i == input.len() / 4 - 1 => {
                    pad += 1;
                    0
                }
                _ => return Err(error("image must be standard base64")),
            };
            if pad > 0 && chunk[j] != b'=' {
                return Err(error("image must be standard base64"));
            }
        }
        if (pad == 2 && v[1] & 15 != 0) || (pad == 1 && v[2] & 3 != 0) {
            return Err(error("image must be standard base64"));
        }
        output.push(v[0] << 2 | v[1] >> 4);
        if pad < 2 {
            output.push(v[1] << 4 | v[2] >> 2);
        }
        if pad == 0 {
            output.push(v[2] << 6 | v[3]);
        }
    }
    if output.len() > MAX_IMAGE_BYTES {
        return Err(error("choose a photo smaller than 100 MB"));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    struct Fake;
    impl FaceModel for Fake {
        fn faces(&mut self, picture: &DynamicImage) -> std::result::Result<Vec<Face>, String> {
            let p = picture.to_rgb8().get_pixel(0, 0).0;
            if p[2] == 255 {
                return Ok(Vec::new());
            }
            let mut faces = vec![face(f32::from(p[0]) / 255.0)];
            if p[1] == 255 {
                faces.push(face(1.0));
            }
            Ok(faces)
        }
    }
    fn face(cosine: f32) -> Face {
        let mut embedding = vec![0.0; DIMS];
        embedding[0] = cosine;
        embedding[1] = (1.0 - cosine * cosine).sqrt();
        Face { bbox: [1.0, 2.0, 3.0, 4.0], landmarks: [[1.0, 2.0]; 5], quality: 0.95, embedding }
    }
    fn fixture() -> (tempfile::TempDir, Drive) {
        let dir = tempfile::tempdir().unwrap();
        let drive = Drive::init(dir.path()).unwrap();
        set_enabled(&drive, true).unwrap();
        (dir, drive)
    }
    fn p(s: &str) -> VPath {
        VPath::parse(s).unwrap()
    }
    fn bytes(rgb: [u8; 3]) -> Vec<u8> {
        let im = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(8, 8, image::Rgb(rgb)));
        let mut out = Cursor::new(Vec::new());
        im.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }
    fn add(drive: &Drive, path: &str, rgb: [u8; 3]) -> VPath {
        let path = p(path);
        let os = drive.os_path(&path);
        fs::create_dir_all(os.parent().unwrap()).unwrap();
        fs::write(os, bytes(rgb)).unwrap();
        let _guard = locked(&WRITER).unwrap();
        index_with(drive, &path, &mut Fake).unwrap();
        path
    }
    fn find(drive: &Drive, access: &Access, rgb: [u8; 3], chosen: Option<usize>, archive: bool) -> SearchResult {
        let _guard = locked(&WRITER).unwrap();
        find_with(drive, access, &bytes(rgb), chosen, archive, &mut Fake).unwrap()
    }
    fn client(allow: &[&str], deny: &[&str]) -> Access {
        Access::Client {
            id: "test".into(),
            name: "Test".into(),
            allow: allow.iter().map(|s| p(s)).collect(),
            deny: deny.iter().map(|s| p(s)).collect(),
        }
    }
    fn linked_fixture() -> (tempfile::TempDir, Drive, PathBuf) {
        let dir = tempfile::Builder::new().prefix("savant-linked-media-").tempdir().unwrap();
        let home = dir.path().join("Home");
        let folder = home.join("Documents");
        fs::create_dir_all(&folder).unwrap();
        let drive = Drive::init(&dir.path().join("Savant")).unwrap();
        whole_mac::configure(&drive, true, &whole_mac::default_folders(&home), &[]).unwrap();
        (dir, drive, folder)
    }
    fn scan_faces(drive: &Drive) {
        whole_mac::scan_with(drive, |drive, path, _| {
            if !photo(path) {
                return Ok(false);
            }
            let _guard = locked(&WRITER)?;
            index_at(drive, path, true, &mut Fake).map(|_| false)
        })
        .unwrap();
    }

    #[test]
    fn one_result_per_picture_however_many_sizes_it_was_saved_at() {
        let (_dir, drive) = fixture();
        add(&drive, "/personal/site/IMG_1.jpg", [255, 0, 0]);
        // The same picture saved at another size, and a copy in another folder.
        let resized = p("/personal/site/IMG_1-300x225.jpg");
        let picture = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(9, 9, image::Rgb([255, 0, 0])));
        picture.save_with_format(drive.os_path(&resized), image::ImageFormat::Png).unwrap();
        {
            let _guard = locked(&WRITER).unwrap();
            index_with(&drive, &resized, &mut Fake).unwrap();
        }
        add(&drive, "/personal/copies/IMG_1.jpg", [255, 0, 0]);
        let found = find(&drive, &Access::Owner, [255, 0, 0], None, false);
        let paths: Vec<_> = found.matches.iter().map(|m| m.path.to_string()).collect();
        assert_eq!(paths.len(), 2, "one per folder, not one per size: {paths:?}");
        assert!(paths.contains(&"/personal/copies/IMG_1.jpg".to_owned()));
        assert_eq!(sizes_key(&p("/a/IMG_0001-1536x1152.jpg")), sizes_key(&p("/a/IMG_0001.jpg")));
        assert_ne!(sizes_key(&p("/a/trip-2024.jpg")), sizes_key(&p("/a/trip.jpg")));
    }

    #[test]
    fn the_main_face_is_searched_when_one_is_clearly_bigger() {
        let sized = |w: f32| Face { bbox: [0.0, 0.0, w, w], ..face(0.0) };
        // An ID card: the photo and the small ghost portrait beside it.
        assert_eq!(main_face(&[sized(100.0), sized(30.0)]), Some(0));
        assert_eq!(main_face(&[sized(100.0), sized(90.0)]), None, "two people: the owner chooses");
        assert_eq!(main_face(&[sized(10.0)]), Some(0));
    }

    #[test]
    fn a_request_keeps_only_the_number_asked_for_and_never_possible_matches() {
        let mut result = SearchResult {
            faces: Vec::new(),
            matches: ["match", "borderline", "match", "match"]
                .iter()
                .enumerate()
                .map(|(i, c)| PersonMatch {
                    path: p(&format!("/personal/{i}.png")),
                    face_id: i.to_string(),
                    score: 0.5,
                    classification: c,
                })
                .collect(),
        };
        let (_dir, drive) = fixture();
        let note = narrow(&drive, &mut result, Some("in a convocation gown"), Some(2)).unwrap();
        assert_eq!(result.matches.len(), 2);
        assert!(result.matches.iter().all(|m| m.classification == "match"));
        assert!(note.is_some(), "photo search is off in tests, and the answer says so");
    }

    #[test]
    fn empty_fields_from_a_model_count_as_not_given() {
        let (_dir, drive) = fixture();
        set_enabled(&drive, true).unwrap();
        // What ChatGPT sends: every field, the unused ones empty. Only the name is given here.
        let result = tool(&drive, &Access::Owner, Some(""), Some(" "), Some(0), Some("Nobody"), false);
        assert!(result.as_ref().is_ok_and(|r| r.matches.is_empty()), "{:?}", result.err().map(|e| e.to_string()));
    }

    #[test]
    fn a_picture_that_cant_be_read_is_kept_with_no_faces_and_stops_nothing() {
        let (_dir, drive, folder) = linked_fixture();
        set_enabled(&drive, true).unwrap();
        fs::write(folder.join("fake.png"), b"<html>not a picture</html>").unwrap();
        fs::write(folder.join("a.png"), bytes([255, 0, 0])).unwrap();
        let fake = p("/mac/local/Documents/fake.png");
        assert!(index_at(&drive, &fake, true, &mut Fake).expect("an unreadable picture isn't an error"));
        assert!(!index_at(&drive, &fake, true, &mut Fake).expect("unchanged"), "not tried again");
        scan_faces(&drive);
        assert_eq!(find(&drive, &Access::Owner, [255, 0, 0], None, false).matches.len(), 1);
        let db = open(&drive).unwrap();
        let faces: i64 =
            db.query_row("SELECT count(*) FROM linked.faces WHERE path=?1", [fake.to_string()], |r| r.get(0)).unwrap();
        assert_eq!(faces, 0);
    }

    #[test]
    fn linked_face_scans_follow_opt_in_changes_moves_and_deletes_and_keep_named_references() {
        let (_dir, drive, folder) = linked_fixture();
        fs::write(folder.join("a.png"), bytes([255, 0, 0])).unwrap();
        scan_faces(&drive);
        assert!(!drive.internal_dir().join("index/linked-faces.sqlite").exists());
        set_enabled(&drive, true).unwrap();
        scan_faces(&drive);
        let path = p("/mac/local/Documents/a.png");
        let result = find(&drive, &Access::Owner, [255, 0, 0], None, false);
        assert_eq!(result.matches.len(), 1);
        assert_eq!(result.matches[0].path, path);
        name_person(&drive, "Maya", &[result.matches[0].face_id.clone()]).unwrap();
        {
            let _guard = locked(&WRITER).unwrap();
            assert!(!index_at(&drive, &path, true, &mut Fake).unwrap());
        }
        fs::rename(folder.join("a.png"), folder.join("moved.png")).unwrap();
        scan_faces(&drive);
        let result = find_person_named(&drive, &Access::Owner, "Maya", false).unwrap();
        assert_eq!(result.matches.len(), 1);
        assert_eq!(result.matches[0].path, p("/mac/local/Documents/moved.png"));
        assert_eq!(status(&drive).unwrap().indexed_count, 1);
        fs::write(folder.join("moved.png"), bytes([0, 0, 0])).unwrap();
        filetime::set_file_mtime(folder.join("moved.png"), filetime::FileTime::from_unix_time(1234567890, 123))
            .unwrap();
        scan_faces(&drive);
        assert!(find(&drive, &Access::Owner, [255, 0, 0], None, false).matches.is_empty());
        assert_eq!(find(&drive, &Access::Owner, [0, 0, 0], None, false).matches.len(), 1);
        assert!(list_people(&drive).unwrap().is_empty());
        fs::remove_file(folder.join("moved.png")).unwrap();
        scan_faces(&drive);
        assert!(find(&drive, &Access::Owner, [0, 0, 0], None, false).matches.is_empty());
        assert_eq!(status(&drive).unwrap().indexed_count, 0);
    }

    #[test]
    fn linked_faces_and_named_references_obey_scope_modes_and_exclusions() {
        let (_dir, drive, folder) = linked_fixture();
        fs::write(folder.join("a.png"), bytes([255, 0, 0])).unwrap();
        fs::create_dir(folder.join("node_modules")).unwrap();
        fs::write(folder.join("node_modules/hidden.png"), bytes([255, 0, 0])).unwrap();
        fs::write(folder.join(".hidden.png"), bytes([255, 0, 0])).unwrap();
        set_enabled(&drive, true).unwrap();
        scan_faces(&drive);
        assert_eq!(status(&drive).unwrap().indexed_count, 1);
        let path = p("/mac/local/Documents/a.png");
        let id = find(&drive, &Access::Owner, [255, 0, 0], None, false).matches[0].face_id.clone();
        name_person(&drive, "Maya", &[id]).unwrap();
        let app = client(&["/mac"], &[]);
        assert!(find(&drive, &client(&["/personal"], &[]), [255, 0, 0], None, false).matches.is_empty());
        assert!(read_photo(&drive, &client(&["/personal"], &[]), &path).is_err());
        assert_eq!(read_photo(&drive, &app, &path).unwrap(), bytes([255, 0, 0]));
        assert_eq!(find_person_named(&drive, &app, "Maya", false).unwrap().matches.len(), 1);
        assert!(find_person_named(&drive, &client(&["/personal"], &[]), "Maya", true).unwrap().matches.is_empty());
        modes::set_mode(&drive, &path, modes::Mode::Archive).unwrap();
        assert!(find(&drive, &app, [255, 0, 0], None, false).matches.is_empty());
        assert_eq!(find(&drive, &app, [255, 0, 0], None, true).matches.len(), 1);
        modes::set_mode(&drive, &path, modes::Mode::Excluded).unwrap();
        assert!(find(&drive, &Access::Owner, [255, 0, 0], None, true).matches.is_empty());
        assert!(find_person_named(&drive, &app, "Maya", true).unwrap().matches.is_empty());
        scan_faces(&drive);
        assert_eq!(status(&drive).unwrap().indexed_count, 0);
        modes::set_mode(&drive, &path, modes::Mode::Active).unwrap();
        scan_faces(&drive);
        let mut exclusions = drive.config().unwrap().reading.exclusions;
        exclusions.push("*.png".into());
        whole_mac::set_exclusions(&drive, exclusions).unwrap();
        assert!(find(&drive, &app, [255, 0, 0], None, true).matches.is_empty());
        assert!(read_photo(&drive, &app, &path).is_err());
        scan_faces(&drive);
        assert_eq!(status(&drive).unwrap().indexed_count, 0);
    }

    #[test]
    fn linked_face_vectors_stay_local_and_turning_off_removes_them() {
        let (dir, drive, folder) = linked_fixture();
        fs::write(folder.join("a.png"), bytes([255, 0, 0])).unwrap();
        set_enabled(&drive, true).unwrap();
        scan_faces(&drive);
        {
            let _guard = locked(&WRITER).unwrap();
            let db = open(&drive).unwrap();
            assert_eq!(db.query_row("SELECT count(*) FROM faces", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
            assert_eq!(db.query_row("SELECT count(*) FROM linked.faces", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        }
        let store = crate::location::StandIn::new(&dir.path().join("bucket")).unwrap();
        crate::location::push(&drive, &store, &[7; 32], &|_| {}).unwrap();
        let restored = crate::location::pull(&store, &[7; 32], &dir.path().join("restored"), &|_| {}).unwrap();
        assert!(!restored.internal_dir().join("index/linked-faces.sqlite").exists());
        assert_eq!(status(&restored).unwrap().indexed_count, 0);
        set_enabled(&drive, false).unwrap();
        assert!(!drive.internal_dir().join("index/linked-faces.sqlite").exists());
        assert_eq!(fs::read(folder.join("a.png")).unwrap(), bytes([255, 0, 0]));
        set_enabled(&drive, true).unwrap();
        // Catch-up when the feature is turned on also includes previously scanned folders.
        catch_up_with(&drive, &mut |_| {}, |path| {
            let _guard = locked(&WRITER)?;
            index_at(&drive, path, true, &mut Fake)
        })
        .unwrap();
        assert_eq!(status(&drive).unwrap().indexed_count, 1);
    }

    #[cfg(unix)]
    #[test]
    fn replacing_a_linked_photo_with_a_symlink_or_saved_original_never_reuses_its_faces() {
        let (dir, drive, folder) = linked_fixture();
        fs::write(folder.join("a.png"), bytes([255, 0, 0])).unwrap();
        set_enabled(&drive, true).unwrap();
        scan_faces(&drive);
        let path = p("/mac/local/Documents/a.png");
        let id = find(&drive, &Access::Owner, [255, 0, 0], None, false).matches[0].face_id.clone();
        name_person(&drive, "Maya", &[id]).unwrap();
        let outside = dir.path().join("outside.png");
        fs::write(&outside, bytes([0, 0, 0])).unwrap();
        fs::remove_file(folder.join("a.png")).unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("a.png")).unwrap();
        assert!(read_photo(&drive, &Access::Owner, &path).is_err());
        assert!(find_person_named(&drive, &Access::Owner, "Maya", true).unwrap().matches.is_empty());
        scan_faces(&drive);
        assert_eq!(status(&drive).unwrap().indexed_count, 0);
        fs::remove_file(folder.join("a.png")).unwrap();
        fs::write(folder.join("a.png"), bytes([255, 0, 0])).unwrap();
        scan_faces(&drive);
        let os = drive.os_path(&path);
        fs::create_dir_all(os.parent().unwrap()).unwrap();
        fs::write(os, bytes([0, 0, 0])).unwrap();
        assert!(find(&drive, &Access::Owner, [255, 0, 0], None, true).matches.is_empty());
        scan_faces(&drive);
        assert_eq!(status(&drive).unwrap().indexed_count, 0);
    }

    #[test]
    fn indexing_finds_matches_and_borderline_faces_once_per_photo() {
        let (_dir, drive) = fixture();
        add(&drive, "/personal/match.png", [255, 255, 0]);
        add(&drive, "/personal/border.png", [84, 0, 0]);
        add(&drive, "/personal/other.png", [0, 0, 0]);
        add(&drive, "/personal/empty.png", [0, 0, 255]);
        let result = find(&drive, &Access::Owner, [255, 0, 0], None, false);
        assert_eq!(result.matches.len(), 2);
        assert_eq!(result.matches[0].path, p("/personal/match.png"));
        assert_eq!(result.matches[0].classification, "match");
        assert_eq!(result.matches[1].classification, "borderline");
        assert!(result.matches[0].score > 0.99);
        assert_eq!(status(&drive).unwrap().indexed_count, 4);
        let _guard = locked(&WRITER).unwrap();
        assert!(!index_with(&drive, &p("/personal/match.png"), &mut Fake).unwrap());
        let db = open(&drive).unwrap();
        let (content, detail): (String, String) = db
            .query_row("SELECT photos.content,faces.detail FROM faces JOIN photos USING(path) LIMIT 1", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(content.len(), 64);
        assert_eq!(serde_json::from_str::<DetectedFace>(&detail).unwrap().landmarks, [[1.0, 2.0]; 5]);
    }
    #[test]
    fn several_faces_require_a_choice_and_no_faces_return_no_matches() {
        let (_dir, drive) = fixture();
        add(&drive, "/personal/a.png", [255, 0, 0]);
        let result = find(&drive, &Access::Owner, [0, 255, 0], None, false);
        assert_eq!(result.faces.len(), 2);
        assert!(result.matches.is_empty());
        assert_ne!(result.faces[0].id, result.faces[1].id);
        assert!(find(&drive, &Access::Owner, [0, 255, 0], Some(0), false).matches.is_empty());
        assert_eq!(find(&drive, &Access::Owner, [0, 255, 0], Some(1), false).matches.len(), 1);
        assert!(find(&drive, &Access::Owner, [0, 0, 255], None, false).matches.is_empty());
        let _guard = locked(&WRITER).unwrap();
        assert!(find_with(&drive, &Access::Owner, &bytes([0, 255, 0]), Some(5), false, &mut Fake).is_err());
    }
    #[test]
    fn excluded_photos_never_match_and_apps_only_see_allowed_active_photos() {
        let (_dir, drive) = fixture();
        let a = add(&drive, "/personal/allowed/a.png", [255, 0, 0]);
        let excluded = add(&drive, "/personal/allowed/excluded.png", [255, 0, 0]);
        let archived = add(&drive, "/personal/allowed/archive.png", [255, 0, 0]);
        add(&drive, "/personal/hidden/secret.png", [255, 0, 0]);
        modes::set_mode(&drive, &excluded, modes::Mode::Excluded).unwrap();
        modes::set_mode(&drive, &archived, modes::Mode::Archive).unwrap();
        let app = client(&["/personal/allowed"], &[]);
        assert_eq!(
            find(&drive, &app, [255, 0, 0], None, false).matches.iter().map(|m| &m.path).collect::<Vec<_>>(),
            vec![&a]
        );
        assert_eq!(find(&drive, &app, [255, 0, 0], None, true).matches.len(), 2);
        assert_eq!(find(&drive, &Access::Owner, [255, 0, 0], None, true).matches.len(), 3);
        assert!(find(&drive, &client(&[], &[]), [255, 0, 0], None, true).matches.is_empty());
        assert!(find(&drive, &client(&["/personal"], &["/personal"]), [255, 0, 0], None, true).matches.is_empty());
        for path in ["/personal/hidden/secret.png", "/personal/allowed/excluded.png", "/personal/hidden/missing.png"] {
            assert!(matches!(tool(&drive, &app, None, Some(path), None, None, false), Err(Error::NotFound(_))));
        }
    }
    #[test]
    fn named_people_use_all_readable_references_and_can_be_renamed_and_forgotten() {
        let (_dir, drive) = fixture();
        add(&drive, "/personal/a.png", [255, 0, 0]);
        add(&drive, "/personal/b.png", [0, 0, 0]);
        let a = find(&drive, &Access::Owner, [255, 0, 0], None, false).matches[0].face_id.clone();
        let b = find(&drive, &Access::Owner, [0, 0, 0], None, false).matches[0].face_id.clone();
        name_person(&drive, "Maya", &[a.clone(), b]).unwrap();
        name_person(&drive, "Maya", &[a]).unwrap();
        assert_eq!(list_people(&drive).unwrap()[0].face_ids.len(), 2);
        assert_eq!(find_person_named(&drive, &Access::Owner, "Maya", false).unwrap().matches.len(), 2);
        let app = client(&["/personal/a.png"], &[]);
        assert_eq!(find_person_named(&drive, &app, "Maya", false).unwrap().matches.len(), 1);
        assert!(find_person_named(&drive, &client(&[], &[]), "Maya", false).unwrap().matches.is_empty());
        rename_person(&drive, "Maya", "me").unwrap();
        assert!(find_person_named(&drive, &Access::Owner, "Maya", false).unwrap().matches.is_empty());
        assert_eq!(find_person_named(&drive, &Access::Owner, "me", false).unwrap().matches.len(), 2);
        forget_person(&drive, "me").unwrap();
        assert!(list_people(&drive).unwrap().is_empty());
        assert!(name_person(&drive, "invalid", &["invented".into()]).is_err());
    }
    #[test]
    fn a_hidden_named_reference_cannot_identify_people_in_an_allowed_photo() {
        let (_dir, drive) = fixture();
        let hidden = add(&drive, "/personal/private/reference.png", [255, 0, 0]);
        add(&drive, "/personal/shared/a.png", [255, 0, 0]);
        let id = find(&drive, &Access::Owner, [255, 0, 0], None, false)
            .matches
            .into_iter()
            .find(|m| m.path == hidden)
            .unwrap()
            .face_id;
        name_person(&drive, "Maya", &[id]).unwrap();
        assert!(
            find_person_named(&drive, &client(&["/personal/shared"], &[]), "Maya", false).unwrap().matches.is_empty()
        );
        modes::set_mode(&drive, &hidden, modes::Mode::Excluded).unwrap();
        assert!(find_person_named(&drive, &Access::Owner, "Maya", true).unwrap().matches.is_empty());
    }
    #[test]
    fn the_owner_finds_a_named_person_from_a_reference_outside_the_vaults_searched() {
        let (_dir, drive) = fixture();
        let reference = add(&drive, "/personal/private/reference.png", [255, 0, 0]);
        add(&drive, "/personal/shared/a.png", [255, 0, 0]);
        let id = find(&drive, &Access::Owner, [255, 0, 0], None, false)
            .matches
            .into_iter()
            .find(|m| m.path == reference)
            .unwrap()
            .face_id;
        name_person(&drive, "me", &[id]).unwrap();
        let scope = client(&["/personal/shared"], &[]);
        let found = find_person_named_by_owner(&drive, &scope, "me", false).unwrap().matches;
        assert_eq!(found.iter().map(|m| m.path.to_string()).collect::<Vec<_>>(), ["/personal/shared/a.png"]);
        modes::set_mode(&drive, &reference, modes::Mode::Excluded).unwrap();
        assert!(find_person_named_by_owner(&drive, &scope, "me", false).unwrap().matches.is_empty());
    }
    #[test]
    fn the_owner_can_name_an_uploaded_face_without_saving_the_photo() {
        let (_dir, drive) = fixture();
        add(&drive, "/personal/a.png", [255, 0, 0]);
        // Stage and name while holding the test serialization lock across separate public calls.
        // Other tests can stage their own drives, so re-stage just before naming below.
        let upload = bytes([255, 0, 0]);
        let faces = detect_with(&mut Fake, &upload).unwrap();
        let detail = details(&faces, &digest(&upload));
        // Owner uploads are transient until explicitly named; stage is per drive.
        stage(&drive, &detail, &faces).unwrap();
        name_person(&drive, "Upload", &[detail[0].id.clone()]).unwrap();
        assert_eq!(find_person_named(&drive, &Access::Owner, "Upload", false).unwrap().matches.len(), 1);
        forget_person(&drive, "Upload").unwrap();
        let _guard = locked(&WRITER).unwrap();
        assert_eq!(
            open(&drive)
                .unwrap()
                .query_row("SELECT count(*) FROM reference_faces", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    #[test]
    fn turning_off_deletes_the_index_people_and_pending_faces() {
        let (_dir, drive) = fixture();
        add(&drive, "/personal/a.png", [255, 0, 0]);
        let id = find(&drive, &Access::Owner, [255, 0, 0], None, false).matches[0].face_id.clone();
        name_person(&drive, "Maya", &[id]).unwrap();
        set_enabled(&drive, false).unwrap();
        assert!(!index_photo(&drive, &p("/personal/a.png")).unwrap());
        assert!(find_person_named(&drive, &Access::Owner, "Maya", false).is_err());
        assert_eq!(status(&drive).unwrap().indexed_count, 0);
        assert!(!index_file(&drive).exists());
        assert!(!people_file(&drive).exists());
        assert!(list_people(&drive).unwrap().is_empty());
        delete_all(&drive).unwrap();
        assert_eq!(status(&drive).unwrap().indexed_count, 0);
        assert!(list_people(&drive).unwrap().is_empty());
        assert!(!people_file(&drive).exists());
        let _guard = locked(&WRITER).unwrap();
        assert!(!index_file(&drive).exists());
        assert!(!locked(&PENDING).unwrap().contains_key(drive.root()));
        assert!(locked(&CACHE).unwrap().as_ref().is_none_or(|cache| cache.file != index_file(&drive)));
    }
    #[test]
    fn changed_photos_refresh_the_cache_and_moves_and_trash_keep_names_correct() {
        let (_dir, drive) = fixture();
        let old = add(&drive, "/personal/old/a.png", [255, 0, 0]);
        let id = find(&drive, &Access::Owner, [255, 0, 0], None, false).matches[0].face_id.clone();
        name_person(&drive, "Maya", &[id]).unwrap();
        let from = p("/personal/old");
        let to = p("/personal/new");
        fs::rename(drive.os_path(&from), drive.os_path(&to)).unwrap();
        moved(&drive, &from, &to).unwrap();
        assert_eq!(
            find_person_named(&drive, &Access::Owner, "Maya", false).unwrap().matches[0].path,
            p("/personal/new/a.png")
        );
        assert!(!drive.os_path(&old).exists());
        add(&drive, "/personal/new/a.png", [0, 0, 0]);
        assert!(find(&drive, &Access::Owner, [255, 0, 0], None, false).matches.is_empty());
        forget(&drive, &to).unwrap();
        assert!(list_people(&drive).unwrap().is_empty());
        assert_eq!(status(&drive).unwrap().indexed_count, 0);
    }
    #[test]
    fn catch_up_is_newest_first_resumes_and_removes_missing_photos() {
        let (_dir, drive) = fixture();
        let old = add(&drive, "/personal/old.png", [255, 0, 0]);
        let new = add(&drive, "/personal/new.png", [255, 0, 0]);
        filetime::set_file_mtime(drive.os_path(&old), filetime::FileTime::from_unix_time(1, 0)).unwrap();
        filetime::set_file_mtime(drive.os_path(&new), filetime::FileTime::from_unix_time(2, 0)).unwrap();
        let mut seen = Vec::new();
        catch_up_with(&drive, &mut |_| {}, |path| {
            seen.push(path.clone());
            let _guard = locked(&WRITER)?;
            assert!(!index_with(&drive, path, &mut Fake)?);
            Ok(false)
        })
        .unwrap();
        assert_eq!(seen, vec![old.clone(), new.clone()].into_iter().rev().collect::<Vec<_>>());
        fs::remove_file(drive.os_path(&old)).unwrap();
        catch_up_with(&drive, &mut |_| {}, |_| Ok(false)).unwrap();
        assert_eq!(status(&drive).unwrap().indexed_count, 1);
        set_enabled(&drive, false).unwrap();
        catch_up_with(&drive, &mut |_| panic!("off"), |_| panic!("off")).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn a_photo_replaced_by_a_link_never_matches_or_supplies_a_reference() {
        let (_dir, drive) = fixture();
        let path = add(&drive, "/personal/a.png", [255, 0, 0]);
        let id = find(&drive, &Access::Owner, [255, 0, 0], None, false).matches[0].face_id.clone();
        name_person(&drive, "Maya", &[id]).unwrap();
        fs::remove_file(drive.os_path(&path)).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", drive.os_path(&path)).unwrap();
        assert!(find(&drive, &Access::Owner, [255, 0, 0], None, false).matches.is_empty());
        assert!(find_person_named(&drive, &Access::Owner, "Maya", false).unwrap().matches.is_empty());
        assert!(matches!(
            tool(&drive, &Access::Owner, None, Some("/personal/a.png"), None, None, false),
            Err(Error::NotFound(_))
        ));
    }
    #[test]
    fn base64_and_tool_arguments_are_strict() {
        assert_eq!(decode_image("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_image("YQ==").unwrap(), b"a");
        for s in ["a", "!!!!", "YQ=A", "YR==", "YWJ=", "YWJj=", "===="] {
            assert!(decode_image(s).is_err(), "{s}");
        }
        let (_dir, drive) = fixture();
        assert!(tool(&drive, &Access::Owner, None, None, None, None, false).is_err());
        // Empty fields aren't given (models send them), and a face index means nothing with a name.
        assert!(tool(&drive, &Access::Owner, Some(""), Some(" "), None, None, false).is_err());
        assert!(tool(&drive, &Access::Owner, Some("YQ=="), None, None, Some("Maya"), false).is_err());
        assert!(tool(&drive, &Access::Owner, Some(""), None, Some(0), Some("Maya"), false).is_ok());
    }
    #[test]
    #[ignore = "125,000-photo warm search benchmark; run explicitly on the target machine"]
    fn a_warm_search_of_125000_photos_takes_less_than_a_second() {
        let (_dir, drive) = fixture();
        add(&drive, "/personal/match.png", [255, 0, 0]);
        let _guard = locked(&WRITER).unwrap();
        let mut db = open(&drive).unwrap();
        let tx = db.transaction().unwrap();
        tx.execute_batch(
            "WITH RECURSIVE numbers(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM numbers WHERE n<124999)
            INSERT INTO photos(path,content) SELECT '/personal/benchmark/' || n || '.png', 'fixture' FROM numbers;",
        )
        .unwrap();
        let vector: Vec<u8> = face(0.0).embedding.iter().flat_map(|v| v.to_le_bytes()).collect();
        tx.execute(
            "INSERT INTO faces(id,path,detail,vector) SELECT path,path,'{}',?1 FROM photos WHERE content='fixture'",
            [vector],
        )
        .unwrap();
        tx.commit().unwrap();
        let refs = vec![face(1.0).embedding];
        assert_eq!(search(&drive, &Access::Owner, &db, &refs, false).unwrap().len(), 1);
        let start = std::time::Instant::now();
        assert_eq!(search(&drive, &Access::Owner, &db, &refs, false).unwrap().len(), 1);
        let elapsed = start.elapsed();
        eprintln!("125,000-photo warm search: {elapsed:?}");
        assert!(elapsed < std::time::Duration::from_secs(1), "{elapsed:?}");
    }
    #[test]
    fn turning_off_during_inference_does_not_save_new_face_data() {
        struct StopDuringInference(Drive);
        impl FaceModel for StopDuringInference {
            fn faces(&mut self, _: &DynamicImage) -> std::result::Result<Vec<Face>, String> {
                let mut config = self.0.config().unwrap();
                features::set(&mut config, FEATURE, "off").unwrap();
                self.0.save_config(&config).unwrap();
                Ok(vec![face(1.0)])
            }
        }
        let (_dir, drive) = fixture();
        let path = p("/personal/a.png");
        fs::write(drive.os_path(&path), bytes([255, 0, 0])).unwrap();
        {
            let _guard = locked(&WRITER).unwrap();
            assert!(!index_with(&drive, &path, &mut StopDuringInference(drive.clone())).unwrap());
        }
        assert_eq!(status(&drive).unwrap().indexed_count, 0);
    }

    #[test]
    fn one_damaged_photo_does_not_stop_catch_up_from_indexing_the_rest() {
        let (_dir, drive) = fixture();
        fs::write(drive.os_path(&p("/personal/broken.png")), b"not an image").unwrap();
        fs::write(drive.os_path(&p("/personal/good.png")), bytes([255, 0, 0])).unwrap();
        let result = catch_up_with(&drive, &mut |_| {}, |path| {
            let _guard = locked(&WRITER)?;
            index_with(&drive, path, &mut Fake)
        });
        // The damaged one is looked at once and kept with no faces; it isn't an error.
        result.expect("a damaged photo doesn't fail the catch-up");
        assert_eq!(status(&drive).unwrap().indexed_count, 2);
        assert_eq!(find(&drive, &Access::Owner, [255, 0, 0], None, false).matches.len(), 1);
    }
    #[test]
    fn idle_models_are_released_after_two_minutes_and_recent_use_keeps_them() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        struct Loaded(Arc<AtomicBool>);
        impl Drop for Loaded {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let dropped = Arc::new(AtomicBool::new(false));
        let start = Instant::now();
        let mut slot = Some((Loaded(dropped.clone()), start));
        expire_model(&mut slot, start + Duration::from_secs(119));
        assert!(slot.is_some());
        assert!(!dropped.load(Ordering::Relaxed));
        slot.as_mut().unwrap().1 = start + Duration::from_secs(100);
        expire_model(&mut slot, start + Duration::from_secs(120));
        assert!(slot.is_some());
        expire_model(&mut slot, start + Duration::from_secs(220));
        assert!(slot.is_none());
        assert!(dropped.load(Ordering::Relaxed));
    }

    #[test]
    fn search_responses_contain_only_display_fields_and_never_face_vectors() {
        let (_dir, drive) = fixture();
        add(&drive, "/personal/a.png", [255, 0, 0]);
        let result = find(&drive, &Access::Owner, [255, 0, 0], None, false);
        let json = serde_json::to_value(&result).unwrap();
        let mut keys: Vec<_> = json["faces"][0].as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, ["bbox", "face", "id", "quality"]);
        let mut keys: Vec<_> = json["matches"][0].as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, ["classification", "face_id", "path", "score"]);
        assert!(!json.to_string().contains("embedding"));
        assert!(!json.to_string().contains("vector"));
        let id = result.matches[0].face_id.clone();
        name_person(&drive, "Maya", &[id]).unwrap();
        let named = serde_json::to_value(find_person_named(&drive, &Access::Owner, "Maya", false).unwrap()).unwrap();
        assert_eq!(named["matches"], json["matches"]);
    }

    #[test]
    fn owner_rename_move_copy_and_trash_update_face_search_and_names() {
        struct RestoreModel(ModelSlot);
        impl Drop for RestoreModel {
            fn drop(&mut self) {
                *MODEL.lock().unwrap() = self.0.take();
            }
        }
        let (_dir, drive) = fixture();
        let original = add(&drive, "/personal/album/a.png", [255, 0, 0]);
        let id = find(&drive, &Access::Owner, [255, 0, 0], None, false).matches[0].face_id.clone();
        name_person(&drive, "Maya", &[id]).unwrap();
        let renamed = crate::manage::rename(&drive, &original, "b.png").unwrap();
        assert_eq!(find_person_named(&drive, &Access::Owner, "Maya", false).unwrap().matches[0].path, renamed);
        let copies = p("/personal/copies");
        fs::create_dir(drive.os_path(&copies)).unwrap();
        {
            let saved = MODEL.lock().unwrap().replace((Box::new(Fake), Instant::now()));
            let _restore = RestoreModel(saved);
            let copied = crate::manage::copy_into(&drive, &renamed, &copies).unwrap();
            assert!(find(&drive, &Access::Owner, [255, 0, 0], None, false).matches.iter().any(|m| m.path == copied));
        }
        let destination = p("/personal/moved");
        fs::create_dir(drive.os_path(&destination)).unwrap();
        let moved = crate::manage::move_into(&drive, &p("/personal/album"), &destination).unwrap();
        let matches = find_person_named(&drive, &Access::Owner, "Maya", false).unwrap().matches;
        assert_eq!(matches.len(), 2);
        assert!(matches.iter().any(|m| m.path == moved.join("b.png").unwrap()));
        let trash = _dir.path().join("test-trash");
        crate::manage::trash_with(&drive, &moved, |os| Ok(fs::rename(os, trash)?)).unwrap();
        assert!(list_people(&drive).unwrap().is_empty());
        let matches = find(&drive, &Access::Owner, [255, 0, 0], None, false).matches;
        assert_eq!(matches.len(), 1);
        assert!(matches[0].path.starts_with(&copies));
    }

    #[test]
    fn image_validation_reads_pixels_without_loading_models_or_accepting_non_images() {
        assert_eq!(image_mime(&bytes([0, 0, 0])).unwrap(), "image/png");
        assert!(image_mime(b"not a photo").is_err());
        assert!(image_mime(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_err());
    }
    #[test]
    fn turning_off_also_deletes_a_damaged_face_index() {
        let (_dir, drive) = fixture();
        add(&drive, "/personal/a.png", [255, 0, 0]);
        fs::write(index_file(&drive), b"broken database").unwrap();
        fs::write(people_file(&drive), b"broken people list").unwrap();
        set_enabled(&drive, false).unwrap();
        assert!(!index_file(&drive).exists());
        assert!(!people_file(&drive).exists());
        assert!(!enabled(&drive));
    }
    #[test]
    fn turning_off_removes_orphaned_face_journals() {
        let (_dir, drive) = fixture();
        let dir = drive.internal_dir().join("index");
        fs::create_dir_all(&dir).unwrap();
        for name in ["faces.sqlite-journal", "faces.sqlite-wal", "faces.sqlite-shm"] {
            fs::write(dir.join(name), b"old face data").unwrap();
        }
        set_enabled(&drive, false).unwrap();
        assert!(fs::read_dir(dir).unwrap().next().is_none());
    }
}
