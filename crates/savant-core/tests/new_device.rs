use std::fs;

use savant_core::config::StorageLocation;
use savant_core::location::{self, ObjectStore, StandIn};
use savant_core::{Drive, VPath, pairing, standins};

const KEY: [u8; 32] = [42; 32];
const ID: &str = "0123456789abcdef0123456789abcdef";
fn path(text: &str) -> VPath {
    VPath::parse(text).expect("path")
}
fn write(drive: &Drive, name: &str, text: &[u8]) {
    let file = drive.os_path(&path(name));
    fs::create_dir_all(file.parent().expect("parent")).expect("folders");
    fs::write(file, text).expect("file");
}
fn sync(drive: &Drive, store: &dyn ObjectStore) {
    location::sync(drive, store, &KEY, &|_| {}).expect("sync");
}
fn pair_fixture() -> (tempfile::TempDir, Drive, Drive, StandIn) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let first = Drive::init(&tmp.path().join("first")).expect("drive");
    let mut config = first.config().expect("config");
    config.storage.location = StorageLocation::Cloud;
    config.storage.drive_id = Some(ID.into());
    first.save_config(&config).expect("config");
    location::set_device_name(&first, "Office Mac").expect("name");
    write(&first, "personal/one.md", b"one");
    write(&first, "personal/two.md", b"two");
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    sync(&first, &store);
    let second = location::pull_standins(&store, &KEY, &tmp.path().join("second"), &|_| {}).expect("restore");
    location::set_device_name(&second, "Home Mac").expect("name");
    (tmp, first, second, store)
}

#[test]
fn pairing_codes_wrap_the_key_and_work_only_once() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = StandIn::new(tmp.path()).expect("bucket");
    let invitation = pairing::create(&store, ID, &KEY, 1000).expect("create");
    assert_eq!(invitation.code.chars().filter(|c| c.is_ascii_hexdigit()).count(), 32);
    assert_eq!(invitation.expires, 1900);
    let objects = store.list("").expect("objects");
    assert_eq!(objects.len(), 1);
    let bytes = store.get(&objects[0].key).expect("wrapped");
    assert!(!bytes.windows(KEY.len()).any(|s| s == KEY));
    assert!(!bytes.windows(invitation.code.len()).any(|s| s == invitation.code.as_bytes()));
    assert!(pairing::redeem(&store, ID, "00000000000000000000000000000000", 1001).is_err());
    assert_eq!(store.list("").expect("kept"), objects);
    assert_eq!(
        pairing::redeem(&store, ID, &invitation.code.to_uppercase().replace('-', " "), 1002).expect("redeem"),
        KEY
    );
    assert!(store.list("").expect("consumed").is_empty());
    assert!(pairing::redeem(&store, ID, &invitation.code, 1003).is_err());
}

#[test]
fn expired_and_replaced_pairing_codes_cannot_unlock_the_drive() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let store = StandIn::new(tmp.path()).expect("bucket");
    let old = pairing::create(&store, ID, &KEY, 1000).expect("code");
    let current = pairing::create(&store, ID, &KEY, 1001).expect("replacement");
    assert!(pairing::redeem(&store, ID, &old.code, 1002).is_err());
    assert!(pairing::redeem(&store, ID, &current.code, current.expires).is_err());
    assert!(store.list("").expect("expired object removed").is_empty());
    let current = pairing::create(&store, ID, &KEY, 2000).expect("code");
    pairing::expire(&store, ID, current.expires).expect("cleanup");
    assert!(store.list("").expect("cleanup").is_empty());
}

#[test]
fn a_new_mac_gets_searchable_data_and_fetches_an_original_only_when_opened() {
    let (tmp, first, _second, store) = pair_fixture();
    write(&first, "personal/photos/a.jpg", &[255, 0, 128, 2, 3]);
    write(&first, "personal/archive.bin", &[0, 123, 1]);
    write(&first, "personal/no-extension", b"searchable unknown text");
    fs::create_dir_all(first.root().join("personal/empty/folder")).expect("empty folders");
    let text = first.text_path(&path("personal/photos/a.jpg"));
    fs::create_dir_all(text.parent().expect("parent")).expect("text folder");
    fs::write(text, "text inside a photo").expect("text");
    for name in ["previews/photo.jpg", "index/photos.sqlite", "index/faces.sqlite", "chats/example.json"] {
        let file = first.internal_dir().join(name);
        fs::create_dir_all(file.parent().expect("parent")).expect("folder");
        fs::write(file, name).expect("searchable metadata");
    }
    sync(&first, &store);
    let counting = Reads { store: &store, content: std::cell::RefCell::new(Vec::new()) };
    let new = location::pull_standins(&counting, &KEY, &tmp.path().join("third"), &|_| {}).expect("setup");
    assert!(new.root().join("personal/empty/folder").is_dir());
    assert_eq!(fs::read_to_string(new.root().join("personal/no-extension")).expect("text"), "searchable unknown text");
    for name in ["previews/photo.jpg", "index/photos.sqlite", "index/faces.sqlite", "chats/example.json"] {
        assert_eq!(fs::read_to_string(new.internal_dir().join(name)).expect("metadata"), name);
    }
    assert_eq!(
        fs::read_to_string(new.text_path(&path("personal/photos/a.jpg"))).expect("derived"),
        "text inside a photo"
    );
    for name in ["personal/photos/a.jpg", "personal/archive.bin"] {
        assert_eq!(fs::metadata(new.root().join(name)).expect("placeholder").len(), 0);
        assert!(standins::is_evicted(&new, &path(name)).expect("stand-in"));
    }
    sync(&new, &counting);
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(first.internal_dir().join("cloud.json")).expect("manifest")).expect("json");
    for name in ["personal/photos/a.jpg", "personal/archive.bin"] {
        let file = manifest["files"].as_array().expect("files").iter().find(|f| f["path"] == name).expect("original");
        for object in file["objects"].as_array().expect("objects") {
            assert!(
                !counting.content.borrow().iter().any(|key| key == object["key"].as_str().expect("id")),
                "setup must not GET originals"
            );
        }
    }
    let before = counting.content.borrow().len();
    standins::fetch(&new, &path("personal/photos/a.jpg"), &counting, &KEY, &|_| {}).expect("open");
    assert!(counting.content.borrow().len() > before);
    assert_eq!(fs::read(new.root().join("personal/photos/a.jpg")).expect("original"), [255, 0, 128, 2, 3]);
    assert!(standins::is_evicted(&new, &path("personal/archive.bin")).expect("other stays in cloud"));
}

struct Reads<'a> {
    store: &'a StandIn,
    content: std::cell::RefCell<Vec<String>>,
}
impl ObjectStore for Reads<'_> {
    fn put(&self, key: &str, bytes: &[u8]) -> savant_core::Result<()> {
        self.store.put(key, bytes)
    }
    fn get(&self, key: &str) -> savant_core::Result<Vec<u8>> {
        self.content.borrow_mut().push(key.into());
        self.store.get(key)
    }
    fn list(&self, prefix: &str) -> savant_core::Result<Vec<location::Object>> {
        assert!(
            !prefix.is_empty(),
            "S3's full listing downloads originals; lightweight setup and sync must not use it"
        );
        self.store.list(prefix)
    }
    fn delete(&self, key: &str) -> savant_core::Result<()> {
        self.store.delete(key)
    }
}

#[test]
fn two_macs_editing_different_files_converge() {
    let (_tmp, first, second, store) = pair_fixture();
    write(&first, "personal/one.md", b"Office edit");
    write(&second, "personal/two.md", b"Home edit");
    sync(&first, &store);
    sync(&second, &store);
    sync(&first, &store);
    for drive in [&first, &second] {
        assert_eq!(fs::read(drive.root().join("personal/one.md")).expect("one"), b"Office edit");
        assert_eq!(fs::read(drive.root().join("personal/two.md")).expect("two"), b"Home edit");
    }
    assert!(
        savant_core::activity::recent(&first, None, 10)
            .expect("activity")
            .iter()
            .any(|e| e.detail.contains("Home Mac"))
    );
}

#[test]
fn the_later_edit_wins_and_the_other_is_kept_with_its_device_name() {
    let (_tmp, first, second, store) = pair_fixture();
    write(&first, "personal/one.md", b"Office edit");
    write(&second, "personal/one.md", b"Home edit");
    filetime::set_file_mtime(first.root().join("personal/one.md"), filetime::FileTime::from_unix_time(100, 0))
        .expect("older");
    filetime::set_file_mtime(second.root().join("personal/one.md"), filetime::FileTime::from_unix_time(200, 0))
        .expect("newer");
    sync(&second, &store); // The older edit syncs last, but must not win.
    sync(&first, &store);
    sync(&second, &store);
    for drive in [&first, &second] {
        assert_eq!(fs::read(drive.root().join("personal/one.md")).expect("winner"), b"Home edit");
        assert_eq!(
            fs::read(drive.root().join("personal/one (conflict from Office Mac).md")).expect("conflict"),
            b"Office edit"
        );
    }
    for _ in 0..2 {
        sync(&first, &store);
        sync(&second, &store);
    }
    let names: Vec<_> =
        fs::read_dir(first.root().join("personal")).expect("folder").map(|p| p.expect("entry").file_name()).collect();
    assert_eq!(names.iter().filter(|s| s.to_string_lossy().contains("conflict")).count(), 1);
}

#[test]
fn deletions_and_moves_propagate_and_imports_cannot_restore_removed_files() {
    let (_tmp, first, second, store) = pair_fixture();
    savant_core::manage::rename(&first, &path("personal/one.md"), "renamed.md").expect("rename");
    fs::remove_file(first.root().join("personal/two.md")).expect("delete");
    savant_core::removed::mark(&first, &path("personal/two.md")).expect("removed");
    sync(&first, &store);
    sync(&second, &store);
    for drive in [&first, &second] {
        assert!(!drive.root().join("personal/one.md").exists());
        assert!(!drive.root().join("personal/two.md").exists());
        assert_eq!(fs::read(drive.root().join("personal/renamed.md")).expect("moved"), b"one");
        assert!(savant_core::removed::is_removed(drive, &path("personal/one.md")));
        assert!(savant_core::removed::is_removed(drive, &path("personal/two.md")));
    }
    sync(&first, &store);
    assert!(!first.root().join("personal/one.md").exists());
}

#[test]
fn a_wrong_restore_key_cannot_publish_a_drive() {
    let (tmp, _first, _second, store) = pair_fixture();
    let dest = tmp.path().join("wrong");
    assert!(location::pull_standins(&store, &[8; 32], &dest, &|_| {}).is_err());
    assert!(!dest.exists());
}

#[test]
fn simultaneous_syncs_never_overwrite_another_macs_changes() {
    use std::sync::{Arc, Barrier};
    struct Together {
        store: StandIn,
        barrier: Arc<Barrier>,
    }
    impl ObjectStore for Together {
        fn put(&self, key: &str, bytes: &[u8]) -> savant_core::Result<()> {
            if key.starts_with("78e9cdd6025a4bad9189248d72e7baae") {
                self.barrier.wait();
            }
            self.store.put(key, bytes)
        }
        fn get(&self, key: &str) -> savant_core::Result<Vec<u8>> {
            self.store.get(key)
        }
        fn list(&self, prefix: &str) -> savant_core::Result<Vec<location::Object>> {
            self.store.list(prefix)
        }
        fn delete(&self, key: &str) -> savant_core::Result<()> {
            self.store.delete(key)
        }
    }
    let (tmp, first, second, store) = pair_fixture();
    write(&first, "personal/one.md", b"Office at the same time");
    write(&second, "personal/two.md", b"Home at the same time");
    // Also publish identical new content concurrently: encrypted content ids must stay valid.
    write(&first, "personal/new-office.md", b"identical content");
    write(&second, "personal/new-home.md", b"identical content");
    let barrier = Arc::new(Barrier::new(2));
    std::thread::scope(|threads| {
        for drive in [&first, &second] {
            let together =
                Together { store: StandIn::new(&tmp.path().join("bucket")).expect("bucket"), barrier: barrier.clone() };
            threads.spawn(move || sync(drive, &together));
        }
    });
    sync(&first, &store);
    sync(&second, &store);
    for drive in [&first, &second] {
        for (file, text) in [
            ("one.md", "Office at the same time"),
            ("two.md", "Home at the same time"),
            ("new-office.md", "identical content"),
            ("new-home.md", "identical content"),
        ] {
            assert_eq!(fs::read_to_string(drive.root().join("personal").join(file)).expect("converged"), text);
        }
    }
}

#[test]
fn remote_original_changes_and_moves_keep_the_other_mac_lightweight() {
    let (_tmp, first, second, store) = pair_fixture();
    write(&first, "personal/photo.jpg", &[0, 1, 2, 3]);
    sync(&first, &store);
    sync(&second, &store);
    assert!(standins::is_evicted(&second, &path("personal/photo.jpg")).expect("stand-in"));
    write(&first, "personal/photo.jpg", &[0, 7, 8, 9]);
    sync(&first, &store);
    sync(&second, &store);
    savant_core::manage::rename(&first, &path("personal/photo.jpg"), "moved.jpg").expect("rename");
    sync(&first, &store);
    sync(&second, &store);
    assert!(!second.root().join("personal/photo.jpg").exists());
    assert!(standins::is_evicted(&second, &path("personal/moved.jpg")).expect("moved stand-in"));
    standins::fetch(&second, &path("personal/moved.jpg"), &store, &KEY, &|_| {}).expect("open");
    assert_eq!(fs::read(second.root().join("personal/moved.jpg")).expect("original"), [0, 7, 8, 9]);
}

#[test]
fn a_pairing_invitation_survives_sync_and_expired_invitations_are_cleaned_up() {
    let (_tmp, first, _second, store) = pair_fixture();
    let now = chrono::Utc::now().timestamp();
    let invitation = pairing::create(&store, ID, &KEY, now).expect("code");
    sync(&first, &store);
    assert_eq!(pairing::redeem(&store, ID, &invitation.code, now + 1).expect("still works"), KEY);
    let invitation = pairing::create(&store, ID, &KEY, now - 1000).expect("expired code");
    sync(&first, &store);
    assert!(pairing::redeem(&store, ID, &invitation.code, now).is_err());
    assert!(store.list("93b02fbe0a0cb948a4354ed071eb0039").expect("pairing objects").is_empty());
}

#[test]
fn damaged_searchable_data_never_publishes_a_partial_new_drive() {
    let (tmp, first, _second, store) = pair_fixture();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(first.internal_dir().join("cloud.json")).expect("manifest")).expect("json");
    let file =
        manifest["files"].as_array().expect("files").iter().find(|f| f["path"] == "personal/one.md").expect("note");
    store.put(file["objects"][0]["key"].as_str().expect("key"), b"damaged").expect("damage");
    let dest = tmp.path().join("damaged");
    assert!(location::pull_standins(&store, &KEY, &dest, &|_| {}).is_err());
    assert!(!dest.exists());
}

#[test]
fn independent_deletions_keep_both_removal_records_on_every_device() {
    let (tmp, first, second, store) = pair_fixture();
    for (drive, name) in [(&first, "one.md"), (&second, "two.md")] {
        let path = path(&format!("personal/{name}"));
        fs::remove_file(drive.os_path(&path)).expect("delete");
        savant_core::removed::mark(drive, &path).expect("removed");
    }
    sync(&first, &store);
    sync(&second, &store);
    sync(&first, &store);
    let third = location::pull_standins(&store, &KEY, &tmp.path().join("third"), &|_| {}).expect("new Mac");
    for drive in [&first, &second, &third] {
        for name in ["personal/one.md", "personal/two.md"] {
            assert!(savant_core::removed::is_removed(drive, &path(name)), "{name}");
            let mut report = savant_core::ingest::Report::default();
            savant_core::ingest::doc::put_text(drive, &path(name), "must stay removed", None, &mut report)
                .expect("skip");
            assert!(!drive.os_path(&path(name)).exists());
        }
    }
}

#[test]
fn a_single_device_cloud_copy_upgrades_without_losing_either_macs_edits() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let first = Drive::init(&tmp.path().join("first")).expect("drive");
    write(&first, "personal/one.md", b"one");
    write(&first, "personal/two.md", b"two");
    let store = StandIn::new(&tmp.path().join("bucket")).expect("bucket");
    location::move_to_cloud(&first, &store, &KEY, &|_| {}).expect("single-device copy");
    let second = location::pull_standins(&store, &KEY, &tmp.path().join("second"), &|_| {}).expect("new Mac");
    write(&first, "personal/one.md", b"first edit");
    write(&second, "personal/two.md", b"second edit");
    sync(&first, &store);
    sync(&second, &store);
    sync(&first, &store);
    for drive in [&first, &second] {
        assert_eq!(fs::read(drive.root().join("personal/one.md")).expect("one"), b"first edit");
        assert_eq!(fs::read(drive.root().join("personal/two.md")).expect("two"), b"second edit");
    }
    // A provider change carries all device heads, including the compatibility marker.
    let other = StandIn::new(&tmp.path().join("other-bucket")).expect("bucket");
    location::copy_provider(&store, &other, &KEY).expect("provider copy");
    let third = location::pull_standins(&other, &KEY, &tmp.path().join("third"), &|_| {}).expect("copied drive");
    assert_eq!(fs::read(third.root().join("personal/one.md")).expect("one"), b"first edit");
    assert_eq!(fs::read(third.root().join("personal/two.md")).expect("two"), b"second edit");
}
