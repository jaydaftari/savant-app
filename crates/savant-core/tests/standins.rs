use std::fs;

use savant_core::location::{self, Object, ObjectStore, StandIn};
use savant_core::standins::{self, Settings};
use savant_core::tools::{self, FindOptions, GrepOptions, Sort};
use savant_core::{Access, Drive, Error, Result, VPath};

const KEY: [u8; 32] = [13; 32];
fn p(path: &str) -> VPath {
    VPath::parse(path).expect("path")
}
fn fixture() -> (tempfile::TempDir, Drive, StandIn, VPath, Vec<u8>) {
    let temp = tempfile::tempdir().expect("temp");
    let drive = Drive::init(&temp.path().join("drive")).expect("drive");
    let store = StandIn::new(&temp.path().join("bucket")).expect("bucket");
    let path = p("/personal/photo.png");
    let image = image::RgbImage::from_fn(1024, 768, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x * y) % 256) as u8])
    });
    image.save(drive.os_path(&path)).expect("image");
    let bytes = fs::read(drive.os_path(&path)).expect("bytes");
    filetime::set_file_mtime(drive.os_path(&path), filetime::FileTime::from_unix_time(1_700_000_000, 123))
        .expect("stamp");
    let text = drive.text_path(&path);
    fs::create_dir_all(text.parent().expect("parent")).expect("folder");
    fs::write(text, "A lighthouse near the sea").expect("text");
    savant_core::photos::make_preview(&drive, &path).expect("preview");
    location::move_to_cloud(&drive, &store, &KEY, &|_| {}).expect("cloud");
    standins::configure(&drive, Settings { optimize: true, limit_bytes: 0 }).expect("settings");
    (temp, drive, store, path, bytes)
}
fn fetch(drive: &Drive, path: &VPath, progress: &dyn Fn(location::Progress)) -> Result<()> {
    let bucket = drive.root().parent().expect("parent").join("bucket");
    standins::fetch(drive, path, &StandIn::new(&bucket)?, &KEY, progress)
}

#[test]
fn an_evicted_photo_keeps_its_size_dates_text_and_preview_and_opens_byte_for_byte() {
    let (_tmp, drive, store, path, bytes) = fixture();
    let before = tools::stat(&drive, &Access::Owner, &path).expect("stat");
    let preview = savant_core::photos::preview(&drive, &Access::Owner, &path).expect("preview").expect("jpeg");
    assert!(preview.len() <= 40 * 1024);
    let image = image::load_from_memory(&preview).expect("jpeg");
    assert_eq!(image.width().max(image.height()), 512);
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    assert_eq!(fs::metadata(drive.os_path(&path)).expect("placeholder").len(), 0);
    let after = tools::stat(&drive, &Access::Owner, &path).expect("stat");
    assert_eq!((after.size, after.modified), (before.size, before.modified));
    let entries = tools::ls(&drive, &Access::Owner, &p("/personal")).expect("ls");
    assert_eq!(entries[0].size, Some(bytes.len() as u64));
    assert!(tools::cat(&drive, &Access::Owner, &path, 1, 10).expect("cat").lines[0].contains("lighthouse"));
    assert_eq!(tools::grep(&drive, &Access::Owner, &GrepOptions::new("lighthouse")).expect("grep").matches.len(), 1);
    let found = tools::find(
        &drive,
        &Access::Owner,
        &FindOptions {
            include_archive: false,
            path: p("/personal"),
            name: None,
            after: Some(chrono::NaiveDate::from_ymd_opt(2023, 1, 1).expect("day")),
            before: Some(chrono::NaiveDate::from_ymd_opt(2023, 12, 31).expect("day")),
            kind: None,
            headers: vec![],
            sort: Sort::Newest,
            limit: 10,
        },
    )
    .expect("find");
    assert_eq!(found.entries[0].size, Some(bytes.len() as u64));
    assert_eq!(savant_core::photos::preview(&drive, &Access::Owner, &path).expect("preview"), Some(preview));
    standins::set_fetcher(fetch);
    let original = tools::get_original(&drive, &Access::Owner, &path).expect("fetch original");
    assert_eq!(original.size, bytes.len() as u64);
    assert_eq!(fs::read(original.local_path).expect("original"), bytes);
    assert!(!standins::is_evicted(&drive, &path).expect("local"));
}

#[test]
fn syncing_stand_ins_preserves_cloud_originals_and_their_search_text() {
    let (tmp, drive, store, path, bytes) = fixture();
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    location::rebuild_text(&drive).expect("refresh keeps text");
    location::push(&drive, &store, &KEY, &|_| {}).expect("sync");
    let restored = location::pull(&store, &KEY, &tmp.path().join("restored"), &|_| {}).expect("restore");
    assert_eq!(fs::read(restored.os_path(&path)).expect("original"), bytes);
    assert_eq!(fs::read(restored.text_path(&path)).expect("text"), b"A lighthouse near the sea");
    assert!(savant_core::photos::preview(&restored, &Access::Owner, &path).expect("preview").is_some());
    assert!(location::move_to_mac(&drive, &store, true).is_err());
    assert!(location::export_drive(&drive, &tmp.path().join("export"), "passphrase", &|_| {}).is_err());
}

#[test]
fn pinned_folders_download_now_and_are_never_evicted() {
    let (_tmp, drive, store, path, bytes) = fixture();
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    standins::set_fetcher(fetch);
    standins::pin(&drive, &p("/personal"), true, &|_| {}).expect("keep offline");
    assert_eq!(fs::read(drive.os_path(&path)).expect("downloaded"), bytes);
    assert_eq!(standins::enforce(&drive, &store, &KEY, None).expect("trim"), 0);
    assert!(!standins::is_evicted(&drive, &path).expect("local"));
    standins::pin(&drive, &p("/personal"), false, &|_| {}).expect("unpin");
    assert!(standins::enforce(&drive, &store, &KEY, None).expect("trim") > 0);
}

#[test]
fn the_cache_evicts_the_least_recently_opened_original_first_and_keeps_text() {
    let (_tmp, drive, store, path, bytes) = fixture();
    let newer = p("/personal/newer.pdf");
    fs::write(drive.os_path(&newer), &bytes).expect("second file");
    fs::write(drive.os_path(&p("/personal/notes.txt")), b"never evict text").expect("text");
    location::push(&drive, &store, &KEY, &|_| {}).expect("sync");
    tools::get_original(&drive, &Access::Owner, &path).expect("opened first");
    tools::get_original(&drive, &Access::Owner, &newer).expect("opened last");
    standins::configure(&drive, Settings { optimize: true, limit_bytes: bytes.len() as u64 }).expect("limit");
    standins::enforce(&drive, &store, &KEY, None).expect("trim");
    assert!(standins::is_evicted(&drive, &path).expect("oldest"));
    assert!(!standins::is_evicted(&drive, &newer).expect("newest"));
    assert_eq!(fs::read(drive.os_path(&p("/personal/notes.txt"))).expect("text"), b"never evict text");
}

struct NoNetwork;
impl ObjectStore for NoNetwork {
    fn get(&self, _: &str) -> Result<Vec<u8>> {
        panic!("no network")
    }
    fn put(&self, _: &str, _: &[u8]) -> Result<()> {
        panic!("no network")
    }
    fn list(&self, _: &str) -> Result<Vec<Object>> {
        panic!("no network")
    }
    fn delete(&self, _: &str) -> Result<()> {
        panic!("no network")
    }
}
#[test]
fn this_mac_and_disabled_optimization_never_evict_or_contact_storage() {
    let (_tmp, drive, _store, path, bytes) = fixture();
    standins::configure(&drive, Settings::default()).expect("off");
    assert_eq!(standins::enforce(&drive, &NoNetwork, &KEY, None).expect("off"), 0);
    location::move_to_mac(&drive, &NoNetwork, false).expect("mac");
    standins::configure(&drive, Settings { optimize: true, limit_bytes: 0 }).expect("settings");
    assert_eq!(standins::enforce(&drive, &NoNetwork, &KEY, None).expect("mac"), 0);
    assert_eq!(fs::read(drive.os_path(&path)).expect("original"), bytes);
}

struct Damaged<'a>(&'a StandIn);
impl ObjectStore for Damaged<'_> {
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        let mut bytes = self.0.get(key)?;
        if key != "a4cf2f70f6594e100d4f47d230cd067b66a7c2680dc083b99e7f96df0c548508" {
            bytes[0] ^= 1;
        }
        Ok(bytes)
    }
    fn put(&self, key: &str, bytes: &[u8]) -> Result<()> {
        self.0.put(key, bytes)
    }
    fn list(&self, prefix: &str) -> Result<Vec<Object>> {
        self.0.list(prefix)
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.0.delete(key)
    }
}
#[test]
fn a_damaged_download_or_wrong_key_keeps_the_placeholder_and_index_for_retry() {
    let (_tmp, drive, store, path, bytes) = fixture();
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    assert!(standins::fetch(&drive, &path, &Damaged(&store), &KEY, &|_| {}).is_err());
    assert!(standins::fetch(&drive, &path, &store, &[99; 32], &|_| {}).is_err());
    assert!(standins::is_evicted(&drive, &path).expect("kept"));
    assert_eq!(fs::metadata(drive.os_path(&path)).expect("placeholder").len(), 0);
    standins::fetch(&drive, &path, &store, &KEY, &|_| {}).expect("retry");
    assert_eq!(fs::read(drive.os_path(&path)).expect("bytes"), bytes);
}
#[test]
fn hidden_originals_are_not_downloaded_and_hidden_previews_are_not_exposed() {
    let (_tmp, drive, store, path, _) = fixture();
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    let access = Access::Client { id: "ai".into(), name: "AI".into(), allow: vec![p("/work")], deny: vec![] };
    assert!(matches!(tools::get_original(&drive, &access, &path), Err(Error::NotFound(_))));
    assert!(matches!(savant_core::photos::preview(&drive, &access, &path), Err(Error::NotFound(_))));
    assert!(standins::is_evicted(&drive, &path).expect("still evicted"));
    savant_core::modes::set_mode(&drive, &path, savant_core::modes::Mode::Excluded).expect("exclude");
    let access = Access::Client { id: "ai".into(), name: "AI".into(), allow: vec![p("/personal")], deny: vec![] };
    assert!(matches!(tools::get_original(&drive, &access, &path), Err(Error::NotFound(_))));
}
#[test]
fn changed_or_unverified_originals_are_never_evicted() {
    let (_tmp, drive, store, path, _) = fixture();
    fs::write(drive.os_path(&path), b"changed after upload").expect("change");
    let other = p("/personal/not-synced.pdf");
    fs::write(drive.os_path(&other), b"not backed up").expect("new");
    assert_eq!(standins::enforce(&drive, &store, &KEY, None).expect("trim"), 0);
    assert_eq!(fs::read(drive.os_path(&path)).expect("changed"), b"changed after upload");
    assert_eq!(fs::read(drive.os_path(&other)).expect("new"), b"not backed up");
}
#[cfg(unix)]
#[test]
fn downloads_never_follow_a_replaced_placeholder_link() {
    let (tmp, drive, store, path, _) = fixture();
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    let outside = tmp.path().join("outside");
    fs::write(&outside, b"keep").expect("outside");
    fs::remove_file(drive.os_path(&path)).expect("remove");
    std::os::unix::fs::symlink(&outside, drive.os_path(&path)).expect("link");
    assert!(tools::get_original(&drive, &Access::Owner, &path).is_err());
    assert!(standins::fetch(&drive, &path, &store, &KEY, &|_| {}).is_err());
    assert_eq!(fs::read(outside).expect("outside"), b"keep");
}

#[test]
fn a_moved_placeholder_cannot_publish_a_snapshot_that_deletes_its_cloud_original() {
    let (tmp, drive, store, path, bytes) = fixture();
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    let renamed = p("/personal/renamed.png");
    fs::rename(drive.os_path(&path), drive.os_path(&renamed)).expect("external rename");
    assert!(location::push(&drive, &store, &KEY, &|_| {}).is_err());
    assert!(tools::get_original(&drive, &Access::Owner, &renamed).is_err());
    let restored = location::pull(&store, &KEY, &tmp.path().join("restored"), &|_| {}).expect("recover");
    assert_eq!(fs::read(restored.os_path(&path)).expect("original"), bytes);
}
#[test]
fn a_changed_date_survives_eviction_even_if_the_cloud_content_is_unchanged() {
    let (_tmp, drive, store, path, bytes) = fixture();
    filetime::set_file_mtime(drive.os_path(&path), filetime::FileTime::from_unix_time(1_700_100_000, 456))
        .expect("date");
    let before = tools::stat(&drive, &Access::Owner, &path).expect("before").modified;
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    assert!(standins::is_evicted(&drive, &path).expect("indexed"));
    assert_eq!(tools::stat(&drive, &Access::Owner, &path).expect("after").modified, before);
    standins::fetch(&drive, &path, &store, &KEY, &|_| {}).expect("download");
    assert_eq!(fs::read(drive.os_path(&path)).expect("bytes"), bytes);
    assert_eq!(tools::stat(&drive, &Access::Owner, &path).expect("downloaded").modified, before);
}

#[test]
fn a_failed_offline_download_does_not_claim_the_folder_is_kept_on_this_mac() {
    let (_tmp, drive, store, path, _) = fixture();
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    standins::set_fetcher(fetch);
    for object in store.list("").expect("objects") {
        store.delete(&object.key).expect("remove");
    }
    assert!(standins::pin(&drive, &p("/personal"), true, &|_| {}).is_err());
    assert!(standins::status(&drive).expect("status").pins.is_empty());
    assert!(standins::is_evicted(&drive, &path).expect("placeholder"));
}

#[test]
fn tally_counts_evicted_photos_using_their_original_dates_and_extracted_text() {
    let (_tmp, drive, store, _, _) = fixture();
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    let options = savant_core::tally::TallyOptions {
        path: p("/personal"),
        pattern: Some("lighthouse".into()),
        by: Some(savant_core::tally::GroupBy::Year),
        ..Default::default()
    };
    let result = savant_core::tally::tally(&drive, &Access::Owner, &options).expect("tally");
    assert_eq!(result.groups.len(), 1);
    assert_eq!(result.groups[0].key, "2023");
    assert_eq!(result.groups[0].count, 1);
}

#[test]
fn copying_a_stand_in_reuses_its_content_without_downloading_and_can_open_before_sync() {
    let (_tmp, drive, store, path, bytes) = fixture();
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    let objects = store.list("").expect("objects");
    let copy = savant_core::manage::copy_into(&drive, &path, &p("/personal")).expect("copy");
    assert_ne!(copy, path);
    assert!(standins::is_evicted(&drive, &copy).expect("copied stand-in"));
    assert!(standins::is_evicted(&drive, &path).expect("original stand-in"));
    assert_eq!(fs::metadata(drive.os_path(&copy)).expect("placeholder").len(), 0);
    assert_eq!(tools::stat(&drive, &Access::Owner, &copy).expect("size").size, Some(bytes.len() as u64));
    assert_eq!(tools::cat(&drive, &Access::Owner, &copy, 1, 10).expect("text").lines[0], "A lighthouse near the sea");
    assert_eq!(
        savant_core::photos::preview(&drive, &Access::Owner, &copy).expect("preview"),
        savant_core::photos::preview(&drive, &Access::Owner, &path).expect("original preview")
    );
    assert_eq!(store.list("").expect("no upload"), objects);
    standins::fetch(&drive, &copy, &store, &KEY, &|_| {}).expect("fetch before sync");
    assert_eq!(fs::read(drive.os_path(&copy)).expect("downloaded"), bytes);
    assert!(standins::is_evicted(&drive, &path).expect("source stays evicted"));
}

#[test]
fn moving_and_copying_a_folder_of_stand_ins_keeps_every_cloud_reference() {
    let (tmp, drive, store, path, bytes) = fixture();
    let folder = savant_core::manage::new_folder(&drive, &p("/personal"), "Trip").expect("folder");
    let path = savant_core::manage::move_into(&drive, &path, &folder).expect("move local");
    location::push(&drive, &store, &KEY, &|_| {}).expect("sync");
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    let renamed = savant_core::manage::rename(&drive, &folder, "Holiday").expect("rename folder");
    let moved = renamed.join("photo.png").expect("path");
    assert!(standins::is_evicted(&drive, &moved).expect("moved ledger"));
    assert!(!drive.os_path(&path).exists());
    let copy = savant_core::manage::copy_into(&drive, &renamed, &p("/personal")).expect("copy folder");
    let copied = copy.join("photo.png").expect("path");
    assert!(standins::is_evicted(&drive, &copied).expect("copied ledger"));
    location::push(&drive, &store, &KEY, &|_| {}).expect("sync new paths");
    let restored = location::pull(&store, &KEY, &tmp.path().join("restored"), &|_| {}).expect("restore");
    assert_eq!(fs::read(restored.os_path(&moved)).expect("moved original"), bytes);
    assert_eq!(fs::read(restored.os_path(&copied)).expect("copied original"), bytes);
    assert!(!restored.os_path(&path).exists());
}

#[test]
fn every_import_writer_keeps_identical_stand_ins_and_replaces_changed_or_empty_content() {
    use savant_core::ingest::{self, Report, doc};
    type Writer = fn(&Drive, &VPath, &[u8], Option<i64>, &mut Report) -> Result<()>;
    let text: Writer = |drive, path, bytes, modified, report| {
        doc::put_text(drive, path, std::str::from_utf8(bytes).expect("text"), modified, report)
    };
    for write in [doc::put_file as Writer, ingest::store_file as Writer, text] {
        let tmp = tempfile::tempdir().expect("temp");
        let drive = Drive::init(&tmp.path().join("drive")).expect("drive");
        let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
        let path = p("/personal/document.pdf");
        fs::write(drive.os_path(&path), b"version one").expect("original");
        location::move_to_cloud(&drive, &store, &KEY, &|_| {}).expect("cloud");
        standins::configure(&drive, Settings { optimize: true, limit_bytes: 0 }).expect("settings");
        standins::enforce(&drive, &store, &KEY, None).expect("evict");
        let mut report = Report::default();
        write(&drive, &path, b"version one", None, &mut report).expect("same content");
        assert_eq!(report.unchanged, 1);
        assert_eq!(report.bytes_written, 0);
        assert!(standins::is_evicted(&drive, &path).expect("still evicted"));
        write(&drive, &path, b"version two", None, &mut report).expect("new content, same size");
        assert_eq!(report.updated, 1);
        assert!(!standins::is_evicted(&drive, &path).expect("ledger cleared"));
        assert_eq!(fs::read(drive.os_path(&path)).expect("replacement"), b"version two");
        location::push(&drive, &store, &KEY, &|_| {}).expect("sync replacement");
        standins::enforce(&drive, &store, &KEY, None).expect("evict again");
        write(&drive, &path, b"", None, &mut report).expect("empty replacement");
        assert!(!standins::is_evicted(&drive, &path).expect("empty original, not a stand-in"));
        assert_eq!(report.updated, 2);
        location::push(&drive, &store, &KEY, &|_| {}).expect("sync empty original");
        let restored = location::pull(&store, &KEY, &tmp.path().join("restored"), &|_| {}).expect("restore");
        assert!(fs::read(restored.os_path(&path)).expect("empty").is_empty());
    }
}

#[test]
fn a_folder_reimport_compares_stand_in_content_even_when_the_source_date_changed() {
    let (tmp, drive, store, path, bytes) = fixture();
    standins::enforce(&drive, &store, &KEY, None).expect("evict");
    let source = tmp.path().join("source");
    fs::create_dir(&source).expect("source");
    fs::write(source.join("photo.png"), &bytes).expect("same photo, new date");
    let report = savant_core::ingest::folder::import_folder(&drive, &source, &p("/personal")).expect("import");
    assert_eq!(report.unchanged, 1);
    assert!(standins::is_evicted(&drive, &path).expect("still evicted"));
    fs::write(source.join("photo.png"), []).expect("empty replacement");
    let report = savant_core::ingest::folder::import_folder(&drive, &source, &p("/personal")).expect("replace");
    assert_eq!(report.updated, 1);
    assert!(!standins::is_evicted(&drive, &path).expect("entry dropped"));
    assert!(fs::read(drive.os_path(&path)).expect("empty original").is_empty());
}
