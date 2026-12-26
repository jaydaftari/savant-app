use std::cell::Cell;
use std::fs;
use std::path::Path;

use savant_core::config::StorageLocation;
use savant_core::location::{self, Object, ObjectStore, StandIn};
use savant_core::{Config, Drive, Error, Result};

fn fixture(root: &Path) -> Drive {
    let drive = Drive::init(root).expect("drive");
    fs::create_dir_all(root.join("personal/notes/empty")).expect("folder");
    fs::write(root.join("personal/notes/private title.md"), b"My private message: blue umbrellas.").expect("note");
    fs::write(root.join("personal/photo.bin"), [0, 255, 1, 128, 4]).expect("binary");
    fs::write(root.join("personal/empty.txt"), []).expect("empty file");
    fs::create_dir_all(drive.internal_dir().join("chats")).expect("chats");
    fs::write(drive.internal_dir().join("chats/chat.json"), b"{\"title\":\"Private chat\"}").expect("chat");
    fs::create_dir_all(drive.state_dir()).expect("state");
    fs::write(drive.state_dir().join("source.json"), b"{\"imported\":[]}").expect("state");
    fs::write(drive.internal_dir().join("removed.json"), b"{\"paths\":[]}").expect("removed");
    for name in ["text/private.txt", "index/photos.sqlite", "models/model.bin"] {
        let path = drive.internal_dir().join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("cache folder");
        fs::write(path, b"regenerable cache").expect("cache");
    }
    fs::write(drive.state_dir().join("text-version"), b"1000").expect("text marker");
    fs::write(drive.internal_dir().join("secret-key"), b"never include unknown private files").expect("unknown");
    drive
}

fn same_files(original: &Drive, restored: &Drive) {
    for name in [
        "personal/notes/private title.md",
        "personal/photo.bin",
        "personal/empty.txt",
        ".savant/config.toml",
        ".savant/chats/chat.json",
        ".savant/state/source.json",
        ".savant/removed.json",
        ".savant/index/photos.sqlite",
    ] {
        assert_eq!(
            fs::read(original.root().join(name)).expect("original"),
            fs::read(restored.root().join(name)).expect("restored"),
            "{name}"
        );
    }
    assert!(restored.root().join("personal/notes/empty").is_dir());
    for name in ["models", "secret-key", "cloud.json", "state/text-version"] {
        assert!(!restored.internal_dir().join(name).exists(), "{name}");
    }
}

#[test]
fn old_configs_keep_the_drive_on_this_mac() {
    let config = Config::parse("version = 1\n").expect("old config");
    assert_eq!(config.storage.location, StorageLocation::Mac);
    assert!(config.storage.drive_id.is_none());
    assert_eq!(Config::parse(&config.to_toml().expect("serialize")).expect("parse"), config);
    assert!(Config::parse("version = 1\n[storage]\nlocation = 'elsewhere'").is_err());
}

#[test]
fn cloud_push_and_pull_reproduce_originals_chats_settings_and_empty_folders() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    location::push(&drive, &store, &[7; 32], &|_| {}).expect("push");
    let restored = location::pull(&store, &[7; 32], &tmp.path().join("restored"), &|_| {}).expect("pull");
    same_files(&drive, &restored);
    assert!(location::last_synced(&drive).expect("sync date").is_some());
}

#[test]
fn cloud_objects_reveal_neither_paths_nor_contents() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    location::push(&drive, &store, &[9; 32], &|_| {}).expect("push");
    for o in store.list("").expect("list") {
        assert_eq!(o.key.len(), 64);
        assert!(o.key.bytes().all(|c| c.is_ascii_hexdigit()));
        let bytes = store.get(&o.key).expect("object");
        for private in ["private title", "My private message", ".savant", "Private chat", "personal/"] {
            assert!(!bytes.windows(private.len()).any(|w| w == private.as_bytes()));
        }
    }
}

#[test]
fn unchanged_files_are_not_uploaded_again_and_changed_or_deleted_files_are_reconciled() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let inner = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    let store = Counting { inner, puts: Cell::new(0) };
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("push");
    let before = store.list("").expect("list");
    store.puts.set(0);
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("again");
    assert_eq!(store.puts.get(), 1, "only the manifest is uploaded");
    fs::write(drive.root().join("personal/notes/private title.md"), b"changed").expect("change");
    fs::remove_file(drive.root().join("personal/photo.bin")).expect("delete");
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("changed push");
    let after = store.list("").expect("list");
    assert!(before.iter().filter(|o| !after.iter().any(|a| a.key == o.key)).count() >= 2);
    let restored = location::pull(&store, &[1; 32], &tmp.path().join("restored"), &|_| {}).expect("restore");
    assert_eq!(fs::read(restored.root().join("personal/notes/private title.md")).expect("note"), b"changed");
    assert!(!restored.root().join("personal/photo.bin").exists());
}

#[test]
fn a_same_size_change_with_the_same_timestamp_is_still_uploaded() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    let file = drive.root().join("personal/photo.bin");
    let stamp = filetime::FileTime::from_last_modification_time(&fs::metadata(&file).expect("metadata"));
    location::push(&drive, &store, &[3; 32], &|_| {}).expect("push");
    fs::write(&file, [5; 5]).expect("change");
    filetime::set_file_mtime(&file, stamp).expect("timestamp");
    location::push(&drive, &store, &[3; 32], &|_| {}).expect("push");
    let restored = location::pull(&store, &[3; 32], &tmp.path().join("restored"), &|_| {}).expect("pull");
    assert_eq!(fs::read(restored.root().join("personal/photo.bin")).expect("file"), [5; 5]);
}

#[test]
fn a_wrong_key_cannot_read_or_replace_the_cloud_copy() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    location::push(&drive, &store, &[4; 32], &|_| {}).expect("push");
    let before = store.list("").expect("list");
    let destination = tmp.path().join("restore");
    let error = location::pull(&store, &[5; 32], &destination, &|_| {}).expect_err("wrong key");
    assert!(error.to_string().contains("key is wrong"));
    assert!(location::push(&drive, &store, &[5; 32], &|_| {}).is_err());
    assert_eq!(before, store.list("").expect("unchanged"));
    assert!(!destination.exists());
}

#[test]
fn a_failed_upload_or_verification_does_not_move_the_drive() {
    for corrupt in [false, true] {
        let tmp = tempfile::tempdir().expect("tempdir");
        let drive = fixture(&tmp.path().join("drive"));
        let store = Broken { inner: StandIn::new(&tmp.path().join("bucket")).expect("bucket"), corrupt };
        assert!(location::move_to_cloud(&drive, &store, &[6; 32], &|_| {}).is_err());
        assert_eq!(drive.config().expect("config").storage.location, StorageLocation::Mac);
        assert!(drive.root().join("personal/photo.bin").exists());
    }
}

#[test]
fn moving_back_keeps_the_cloud_copy_unless_deletion_was_chosen() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    location::move_to_cloud(&drive, &store, &[7; 32], &|_| {}).expect("move");
    assert_eq!(drive.config().expect("config").storage.location, StorageLocation::Cloud);
    location::move_to_mac(&drive, &store, false).expect("keep");
    assert_eq!(drive.config().expect("config").storage.location, StorageLocation::Mac);
    assert!(!store.list("").expect("copy").is_empty());
    location::move_to_mac(&drive, &store, true).expect("delete");
    assert!(store.list("").expect("copy").is_empty());
    assert!(location::last_synced(&drive).expect("last sync").is_none());
    assert!(drive.root().join("personal/photo.bin").exists());
}

#[test]
fn large_files_use_multiple_objects_and_report_complete_progress() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let large = vec![42; 4 * 1024 * 1024 + 101];
    fs::write(drive.root().join("personal/large.bin"), &large).expect("large");
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    let last = std::cell::RefCell::new(location::Progress::default());
    location::push(&drive, &store, &[8; 32], &|p| *last.borrow_mut() = p).expect("push");
    let p = last.borrow();
    assert_eq!(p.files_done, p.files_total);
    assert_eq!(p.bytes_done, p.bytes_total);
    assert!(store.list("").expect("list").iter().all(|o| o.size <= 4 * 1024 * 1024 + 28));
    let restored = location::pull(&store, &[8; 32], &tmp.path().join("restore"), &|_| {}).expect("pull");
    assert_eq!(fs::read(restored.root().join("personal/large.bin")).expect("large"), large);
}

#[test]
fn a_damaged_object_never_publishes_a_partial_restore() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("push");
    let smallest = store.list("").expect("list").into_iter().min_by_key(|o| o.size).expect("object");
    store.put(&smallest.key, b"damaged").expect("corrupt");
    let dest = tmp.path().join("restored");
    fs::create_dir(&dest).expect("empty target");
    assert!(location::pull(&store, &[1; 32], &dest, &|_| {}).is_err());
    assert_eq!(fs::read_dir(dest).expect("target").count(), 0);
}

#[test]
fn a_restore_never_overwrites_an_existing_drive() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("push");
    let error = location::pull(&store, &[1; 32], drive.root(), &|_| {}).expect_err("not empty");
    assert!(error.to_string().contains("empty folder"));
}

#[test]
fn export_and_import_round_trip_with_the_passphrase() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let export = tmp.path().join("drive.savant");
    location::export_drive(&drive, &export, "a private phrase", &|_| {}).expect("export");
    let bytes = fs::read(&export).expect("export");
    assert!(!bytes.windows(8).any(|s| s == b"personal"));
    let restored =
        location::import_drive(&export, &tmp.path().join("restored"), "a private phrase", &|_| {}).expect("import");
    same_files(&drive, &restored);
}

#[test]
fn a_wrong_passphrase_or_truncated_export_leaves_the_destination_empty() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let export = tmp.path().join("drive.savant");
    location::export_drive(&drive, &export, "correct", &|_| {}).expect("export");
    let dest = tmp.path().join("restored");
    let error = location::import_drive(&export, &dest, "incorrect", &|_| {}).expect_err("wrong phrase");
    assert!(error.to_string().contains("passphrase is wrong"));
    assert!(!dest.exists());
    let mut bytes = fs::read(&export).expect("export");
    bytes.truncate(bytes.len() - 32); // Remove the authenticated end marker.
    fs::write(&export, bytes).expect("truncate");
    assert!(location::import_drive(&export, &dest, "correct", &|_| {}).is_err());
    assert!(!dest.exists());
}

#[test]
fn exports_require_a_passphrase_and_never_replace_an_existing_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let export = tmp.path().join("drive.savant");
    assert!(location::export_drive(&drive, &export, "", &|_| {}).is_err());
    fs::write(&export, b"keep me").expect("existing");
    assert!(location::export_drive(&drive, &export, "phrase", &|_| {}).is_err());
    assert_eq!(fs::read(&export).expect("kept"), b"keep me");
}

#[test]
fn recovery_keys_round_trip_and_bad_keys_are_rejected() {
    let key = location::new_key().expect("key");
    assert_eq!(location::parse_recovery_key(&location::recovery_key(&key)).expect("parse"), key);
    assert!(location::parse_recovery_key("wrong").is_err());
    assert_ne!(key, location::new_key().expect("fresh"));
}

#[test]
fn bucket_object_names_cannot_escape_the_bucket() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = StandIn::new(tmp.path()).expect("bucket");
    for name in ["../outside", "/absolute", ".savant", "a/b", "a\\b", "a:b"] {
        assert!(store.put(name, b"never").is_err());
        assert!(store.get(name).is_err());
        assert!(store.delete(name).is_err());
    }
}

#[cfg(unix)]
#[test]
fn backups_skip_original_links_and_reject_private_or_bucket_links() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let outside = tmp.path().join("outside");
    fs::write(&outside, b"outside private data").expect("outside");
    symlink(&outside, drive.root().join("personal/link.txt")).expect("link");
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("push");
    let restored = location::pull(&store, &[1; 32], &tmp.path().join("restore"), &|_| {}).expect("pull");
    assert!(!restored.root().join("personal/link.txt").exists());
    symlink(&outside, drive.internal_dir().join("chats/link.json")).expect("private link");
    assert!(location::push(&drive, &store, &[1; 32], &|_| {}).is_err());
    let key = "f".repeat(64);
    symlink(&outside, tmp.path().join("bucket").join(&key)).expect("bucket link");
    assert!(store.get(&key).is_err());
    assert!(store.put(&key, b"changed").is_err());
    assert_eq!(fs::read(outside).expect("outside"), b"outside private data");
}

struct Counting {
    inner: StandIn,
    puts: Cell<usize>,
}
impl ObjectStore for Counting {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<()> {
        self.puts.set(self.puts.get() + 1);
        self.inner.put(key, bytes)
    }
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        self.inner.get(key)
    }
    fn list(&self, prefix: &str) -> Result<Vec<Object>> {
        self.inner.list(prefix)
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.inner.delete(key)
    }
}
struct Broken {
    inner: StandIn,
    corrupt: bool,
}
impl ObjectStore for Broken {
    fn put(&self, key: &str, bytes: &[u8]) -> Result<()> {
        if self.corrupt {
            self.inner.put(key, &bytes[..bytes.len() / 2])
        } else {
            Err(Error::Import("The cloud copy could not be uploaded.".into()))
        }
    }
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        self.inner.get(key)
    }
    fn list(&self, prefix: &str) -> Result<Vec<Object>> {
        self.inner.list(prefix)
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.inner.delete(key)
    }
}

#[test]
fn a_failed_update_keeps_the_previous_cloud_snapshot_restorable() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let inner = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    location::push(&drive, &inner, &[1; 32], &|_| {}).expect("initial push");
    fs::write(drive.root().join("personal/photo.bin"), b"changed").expect("edit");
    let store = Broken { inner, corrupt: false };
    assert!(location::push(&drive, &store, &[1; 32], &|_| {}).is_err());
    let restored = location::pull(&store, &[1; 32], &tmp.path().join("restored"), &|_| {}).expect("old snapshot");
    assert_eq!(fs::read(restored.root().join("personal/photo.bin")).expect("photo"), [0, 255, 1, 128, 4]);
}

#[test]
fn syncing_repairs_a_damaged_object_even_when_the_local_file_has_not_changed() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("push");
    let smallest = store.list("").expect("list").into_iter().min_by_key(|o| o.size).expect("object");
    store.put(&smallest.key, b"corrupt").expect("corrupt");
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("repair");
    let restored = location::pull(&store, &[1; 32], &tmp.path().join("restored"), &|_| {}).expect("restore");
    same_files(&drive, &restored);
}

#[test]
fn cloud_and_export_restores_keep_file_dates_for_search() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let name = "personal/photo.bin";
    let stamp = filetime::FileTime::from_unix_time(1_600_000_000, 0);
    filetime::set_file_mtime(drive.root().join(name), stamp).expect("stamp");
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("push");
    let pulled = location::pull(&store, &[1; 32], &tmp.path().join("pulled"), &|_| {}).expect("pull");
    let export = tmp.path().join("drive.savant");
    location::export_drive(&drive, &export, "phrase", &|_| {}).expect("export");
    let imported = location::import_drive(&export, &tmp.path().join("imported"), "phrase", &|_| {}).expect("import");
    for restored in [pulled, imported] {
        let meta = fs::metadata(restored.root().join(name)).expect("meta");
        assert_eq!(filetime::FileTime::from_last_modification_time(&meta).unix_seconds(), stamp.unix_seconds());
    }
}

#[test]
fn restoring_rebuilds_search_text_without_modifying_originals() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    fs::write(drive.root().join("personal/page.html"), b"<html><body>Searchable lighthouse</body></html>")
        .expect("html");
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("push");
    let restored = location::pull(&store, &[1; 32], &tmp.path().join("restored"), &|_| {}).expect("pull");
    location::rebuild_text(&restored).expect("rebuild");
    let path = savant_core::VPath::parse("/personal/page.html").expect("path");
    assert!(fs::read_to_string(restored.text_path(&path)).expect("text").contains("lighthouse"));
    assert_eq!(fs::read(drive.os_path(&path)).expect("original"), fs::read(restored.os_path(&path)).expect("restored"));
}

#[test]
fn authenticated_manifests_still_cannot_escape_or_write_unknown_private_files() {
    use ring::aead;
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    let name = "a4cf2f70f6594e100d4f47d230cd067b66a7c2680dc083b99e7f96df0c548508";
    for (index, path) in [
        "../escape",
        "/absolute",
        "personal/../../escape",
        ".savant/secret",
        ".savant/chats/../../escape",
        ".savant//config.toml",
        "personal\\escape",
        "C:/escape",
    ]
    .into_iter()
    .enumerate()
    {
        let json = serde_json::json!({"version":1, "synced":"today", "files":[{"path":path,"size":0,"modified":0,"hash":"", "directory":true,"objects":[]}]});
        let mut encrypted = serde_json::to_vec(&json).expect("json");
        let nonce = [index as u8; 12];
        let cipher = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &[1; 32]).expect("cipher"));
        cipher
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(name.as_bytes()),
                &mut encrypted,
            )
            .expect("seal");
        store.put(name, &[nonce.as_slice(), &encrypted].concat()).expect("manifest");
        let destination = tmp.path().join("restored");
        assert!(location::pull(&store, &[1; 32], &destination, &|_| {}).is_err(), "{path}");
        assert!(!destination.exists());
        assert!(!tmp.path().join("escape").exists());
    }
}

#[test]
fn copies_and_renames_reuse_content_until_the_last_path_is_deleted() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let drive = fixture(&tmp.path().join("drive"));
    let store = Counting { inner: StandIn::new(&tmp.path().join("bucket")).expect("test fixture"), puts: Cell::new(0) };
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("test fixture");
    let before = store.list("").expect("test fixture").len();
    fs::copy(drive.root().join("personal/photo.bin"), drive.root().join("personal/copy.bin")).expect("test fixture");
    fs::rename(drive.root().join("personal/photo.bin"), drive.root().join("personal/renamed.bin"))
        .expect("test fixture");
    store.puts.set(0);
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("test fixture");
    assert_eq!(store.puts.get(), 1);
    assert_eq!(store.list("").expect("test fixture").len(), before);
    fs::remove_file(drive.root().join("personal/copy.bin")).expect("test fixture");
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("test fixture");
    assert_eq!(store.list("").expect("test fixture").len(), before);
    fs::remove_file(drive.root().join("personal/renamed.bin")).expect("test fixture");
    location::push(&drive, &store, &[1; 32], &|_| {}).expect("test fixture");
    assert_eq!(store.list("").expect("test fixture").len(), before - 1);
}

#[test]
fn identical_files_in_one_snapshot_are_uploaded_once_and_names_differ_between_owners() {
    let tmp = tempfile::tempdir().expect("test fixture");
    let drive = fixture(&tmp.path().join("drive"));
    fs::copy(drive.root().join("personal/photo.bin"), drive.root().join("personal/copy.bin")).expect("test fixture");
    let a = Counting { inner: StandIn::new(&tmp.path().join("a")).expect("test fixture"), puts: Cell::new(0) };
    let b = StandIn::new(&tmp.path().join("b")).expect("test fixture");
    location::push(&drive, &a, &[1; 32], &|_| {}).expect("test fixture");
    location::push(&drive, &b, &[2; 32], &|_| {}).expect("test fixture");
    let names = a.list("").expect("test fixture");
    assert_eq!(a.puts.get(), names.len());
    assert_eq!(
        names.iter().filter(|o| b.list("").expect("test fixture").iter().any(|p| p.key == o.key)).count(),
        1,
        "only the manifest name is shared"
    );
}

#[test]
fn provider_copy_is_verified_and_leaves_the_source_restorable() {
    let tmp = tempfile::tempdir().expect("test fixture");
    let drive = fixture(&tmp.path().join("drive"));
    let a = StandIn::new(&tmp.path().join("a")).expect("test fixture");
    let b = StandIn::new(&tmp.path().join("b")).expect("test fixture");
    location::push(&drive, &a, &[1; 32], &|_| {}).expect("test fixture");
    location::copy_provider(&a, &b, &[1; 32]).expect("test fixture");
    assert_eq!(a.list("").expect("test fixture"), b.list("").expect("test fixture"));
    same_files(&drive, &location::pull(&b, &[1; 32], &tmp.path().join("restored"), &|_| {}).expect("test fixture"));
    let broken = Broken { inner: StandIn::new(&tmp.path().join("broken")).expect("test fixture"), corrupt: true };
    assert!(location::copy_provider(&a, &broken, &[1; 32]).is_err());
    same_files(&drive, &location::pull(&a, &[1; 32], &tmp.path().join("original"), &|_| {}).expect("test fixture"));
}

#[test]
fn moving_to_this_mac_without_deleting_never_contacts_the_provider() {
    struct Offline;
    impl ObjectStore for Offline {
        fn put(&self, _: &str, _: &[u8]) -> Result<()> {
            panic!("network")
        }
        fn get(&self, _: &str) -> Result<Vec<u8>> {
            panic!("network")
        }
        fn list(&self, _: &str) -> Result<Vec<Object>> {
            panic!("network")
        }
        fn delete(&self, _: &str) -> Result<()> {
            panic!("network")
        }
    }
    let tmp = tempfile::tempdir().expect("test fixture");
    let drive = fixture(&tmp.path().join("drive"));
    location::move_to_mac(&drive, &Offline, false).expect("test fixture");
    assert_eq!(drive.config().expect("test fixture").storage.location, StorageLocation::Mac);
}

#[test]
fn t1_snapshots_still_restore_and_migrate_on_push() {
    use ring::{aead, digest};
    fn seal(bytes: &[u8], name: &str) -> Vec<u8> {
        let mut encrypted = bytes.to_vec();
        let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &[3; 32]).expect("test fixture"));
        key.seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key([0; 12]),
            aead::Aad::from(name.as_bytes()),
            &mut encrypted,
        )
        .expect("test fixture");
        [[0; 12].as_slice(), &encrypted].concat()
    }
    fn sha(bytes: &[u8]) -> String {
        digest::digest(&digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }
    let tmp = tempfile::tempdir().expect("test fixture");
    let store = StandIn::new(&tmp.path().join("bucket")).expect("test fixture");
    let name = "b".repeat(64);
    let config = b"version = 1\n";
    let encrypted = seal(config, &name);
    store.put(&name, &encrypted).expect("test fixture");
    let manifest = serde_json::json!({"version":1,"synced":"2026-01-01", "files":[{
        "path":".savant/config.toml", "size":config.len(), "modified":0, "hash":sha(config), "directory":false,
        "objects":[{"key":name,"size":encrypted.len(),"hash":sha(&encrypted)}]
    }]});
    let manifest_name = "a4cf2f70f6594e100d4f47d230cd067b66a7c2680dc083b99e7f96df0c548508";
    store
        .put(manifest_name, &seal(&serde_json::to_vec(&manifest).expect("test fixture"), manifest_name))
        .expect("test fixture");
    let drive = location::pull(&store, &[3; 32], &tmp.path().join("restored"), &|_| {}).expect("test fixture");
    assert_eq!(fs::read(drive.internal_dir().join("config.toml")).expect("test fixture"), config);
    location::push(&drive, &store, &[3; 32], &|_| {}).expect("test fixture");
    assert!(!store.list("").expect("test fixture").iter().any(|o| o.key == name));
    location::pull(&store, &[3; 32], &tmp.path().join("v2"), &|_| {}).expect("test fixture");
}

#[test]
fn provider_copy_can_retry_after_a_partial_upload_but_cannot_replace_another_owners_copy() {
    let tmp = tempfile::tempdir().expect("temporary folder");
    let drive = fixture(&tmp.path().join("drive"));
    let source = StandIn::new(&tmp.path().join("source")).expect("source");
    let destination = StandIn::new(&tmp.path().join("destination")).expect("destination");
    location::push(&drive, &source, &[1; 32], &|_| {}).expect("snapshot");
    let object = source.list("").expect("objects").into_iter().min_by_key(|o| o.size).expect("content object");
    destination.put(&object.key, b"partial upload").expect("interrupted copy");
    location::copy_provider(&source, &destination, &[1; 32]).expect("retry");
    assert_eq!(source.list("").expect("source"), destination.list("").expect("copied"));
    let another = StandIn::new(&tmp.path().join("another")).expect("another bucket");
    location::push(&drive, &another, &[2; 32], &|_| {}).expect("another owner");
    let before = another.list("").expect("before");
    assert!(location::copy_provider(&source, &another, &[1; 32]).is_err());
    assert_eq!(before, another.list("").expect("unchanged"));
}

#[test]
fn bucket_settings_round_trip_without_credentials_and_default_to_this_mac() {
    let config = Config::parse("version = 1\n[storage]\nprovider = 's3'\nendpoint = 'https://s3.example.com'\nregion = 'us-east-1'\nbucket = 'my-bucket'\naddressing = 'virtual-host'\n").expect("settings");
    assert_eq!(config.storage.location, StorageLocation::Mac);
    assert_eq!(config.storage.provider, savant_core::config::StorageProvider::S3);
    let encoded = config.to_toml().expect("encode");
    assert!(!encoded.contains("secret ="));
    assert!(!encoded.contains("access_key ="));
    assert_eq!(config, Config::parse(&encoded).expect("round trip"));
}
