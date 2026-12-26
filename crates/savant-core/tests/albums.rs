#![allow(clippy::unwrap_used)]
mod common;

use std::fs;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use common::{app, new_drive, p, write};
use savant_core::albums::{self, Album};
use savant_core::location::{self, Progress, StandIn};
use savant_core::tools::{self, FindOptions, GrepOptions, Kind, Sort};
use savant_core::{Access, Drive, Error, Result, VPath, manage, modes, standins};

fn read(drive: &Drive, path: &VPath) -> Album {
    serde_json::from_slice(&fs::read(drive.os_path(path)).unwrap()).unwrap()
}
fn find_files(drive: &Drive, access: &Access, kind: Kind) -> Vec<tools::Entry> {
    tools::find(
        drive,
        access,
        &FindOptions {
            path: p("/personal"),
            name: None,
            kind: Some(kind),
            headers: vec![],
            after: None,
            before: None,
            include_archive: false,
            sort: Sort::Path,
            limit: 1000,
        },
    )
    .unwrap()
    .entries
}

#[test]
fn saving_640_items_writes_one_small_list_and_no_file_copies() {
    let (_tmp, drive) = new_drive();
    let paths: Vec<_> = (0..640)
        .map(|n| {
            let path = p(&format!("/personal/photos/{n}.jpg"));
            write(drive.root(), path.to_string().trim_start_matches('/'), format!("photo {n}").as_bytes());
            path
        })
        .collect();
    let before: Vec<_> = tools::walk(&drive, &Access::Owner, &VPath::root())
        .filter(|(_, _, m)| m.is_file())
        .map(|(p, _, _)| p)
        .collect();
    let started = Instant::now();
    let album = albums::create(&drive, &p("/personal/people"), "Maya", &paths).unwrap();
    assert!(started.elapsed() < Duration::from_secs(5), "saving a list should not require lengthy processing");
    let saved = read(&drive, &album);
    assert_eq!(saved.title, "Maya");
    assert_eq!(saved.items.len(), 640);
    assert!(saved.items.iter().all(|item| item.content_id.len() == 64));
    let after: Vec<_> = tools::walk(&drive, &Access::Owner, &VPath::root())
        .filter(|(_, _, m)| m.is_file())
        .map(|(p, _, _)| p)
        .collect();
    assert_eq!(after.len(), before.len() + 1);
    assert!(before.iter().all(|path| after.contains(path)));
    assert!(fs::metadata(drive.os_path(&album)).unwrap().len() < 128 * 1024);
    assert!(!drive.text_path(&album).exists());
}

#[test]
fn albums_list_real_names_sizes_dates_and_describe_themselves_as_folders() {
    let (_tmp, drive) = new_drive();
    write(drive.root(), "personal/photos/Maya.jpg", b"image");
    let photo = p("/personal/photos/Maya.jpg");
    let expected = tools::ls(&drive, &Access::Owner, &p("/personal/photos")).unwrap();
    let album = albums::create(&drive, &p("/personal"), "Maya", &[photo]).unwrap();
    let entries = tools::ls(&drive, &Access::Owner, &album).unwrap();
    assert_eq!(serde_json::to_value(entries).unwrap(), serde_json::to_value(expected).unwrap());
    let stat = tools::stat(&drive, &Access::Owner, &album).unwrap();
    assert_eq!(stat.kind, Kind::Folder);
    assert_eq!(stat.items, Some(1));
    assert_eq!(stat.headers["title"], "Maya");
    assert_eq!(stat.file_type.as_deref(), Some("application/x-savant-album"));
    assert!(
        tools::ls(&drive, &Access::Owner, &p("/personal"))
            .unwrap()
            .iter()
            .any(|e| e.path == album && e.kind == Kind::Folder)
    );
}

#[test]
fn adding_and_removing_references_preserves_originals_and_avoids_duplicate_membership() {
    let (_tmp, drive) = new_drive();
    write(drive.root(), "personal/a.txt", b"a");
    write(drive.root(), "personal/b.txt", b"b");
    let a = p("/personal/a.txt");
    let b = p("/personal/b.txt");
    let album = albums::create(&drive, &p("/personal"), "Letters", &[a.clone(), a.clone()]).unwrap();
    albums::add(&drive, &album, &[a.clone(), b.clone(), b.clone()]).unwrap();
    assert_eq!(read(&drive, &album).items.len(), 2);
    albums::remove(&drive, &album, std::slice::from_ref(&a)).unwrap();
    assert_eq!(read(&drive, &album).items[0].path, b);
    assert_eq!(fs::read(drive.os_path(&a)).unwrap(), b"a");
    assert_eq!(fs::read(drive.os_path(&b)).unwrap(), b"b");
    let renamed = manage::rename(&drive, &album, "Friends").unwrap();
    assert_eq!(renamed, p("/personal/Friends.album"));
    assert_eq!(read(&drive, &renamed).title, "Friends");
    assert!(albums::add(&drive, &renamed, &[p("/personal/missing.txt")]).is_err());
    assert_eq!(read(&drive, &renamed).items.len(), 1);
}

#[test]
fn moving_or_renaming_a_photo_or_its_folder_keeps_albums_right() {
    let (_tmp, drive) = new_drive();
    write(drive.root(), "personal/trip/a.jpg", b"same bytes");
    write(drive.root(), "personal/trip/b.jpg", b"same bytes");
    let a = p("/personal/trip/a.jpg");
    let b = p("/personal/trip/b.jpg");
    let album = albums::create(&drive, &p("/personal/trip"), "Trip", &[a.clone(), b.clone()]).unwrap();
    let id = read(&drive, &album).items[0].content_id.clone();
    let renamed = manage::rename(&drive, &a, "Maya.jpg").unwrap();
    assert_eq!(read(&drive, &album).items[0].path, renamed);
    assert_eq!(read(&drive, &album).items[0].content_id, id);
    let moved = manage::move_into(&drive, &p("/personal/trip"), &p("/work")).unwrap();
    let moved_album = moved.join("Trip.album").unwrap();
    assert_eq!(read(&drive, &moved_album).items[0].path, p("/work/trip/Maya.jpg"));
    assert_eq!(read(&drive, &moved_album).items[1].path, p("/work/trip/b.jpg"));
    let copy = manage::copy_into(&drive, &p("/work/trip/Maya.jpg"), &p("/personal")).unwrap();
    assert_ne!(read(&drive, &moved_album).items[0].path, copy);
}

#[test]
fn albums_never_grant_access_to_their_members_or_reveal_excluded_paths_as_json() {
    let (_tmp, drive) = new_drive();
    for path in ["personal/yes.txt", "personal/excluded.txt", "personal/archive.txt", "work/secret.txt"] {
        write(drive.root(), path, b"needle");
    }
    let paths =
        [p("/personal/yes.txt"), p("/personal/excluded.txt"), p("/personal/archive.txt"), p("/work/secret.txt")];
    let album = albums::create(&drive, &p("/personal"), "Selection", &paths).unwrap();
    let access = app(&drive, "reader", &["/personal"], &[]);
    modes::set_mode(&drive, &paths[1], modes::Mode::Excluded).unwrap();
    modes::set_mode(&drive, &paths[2], modes::Mode::Archive).unwrap();
    let entries = tools::ls(&drive, &access, &album).unwrap();
    assert_eq!(entries.len(), 2, "explicit browsing may include Archive");
    assert!(entries.iter().all(|e| e.path != paths[1] && e.path != paths[3]));
    assert_eq!(tools::stat(&drive, &access, &album).unwrap().items, Some(2));
    assert_eq!(tools::ls(&drive, &Access::Owner, &album).unwrap().len(), 4);
    let only_album = app(&drive, "album-only", &[&album.to_string()], &[]);
    assert!(tools::ls(&drive, &only_album, &album).unwrap().is_empty());
    assert!(matches!(tools::cat(&drive, &access, &album, 1, 100), Err(Error::IsAFolder(_))));
    assert!(matches!(tools::get_original(&drive, &access, &album), Err(Error::IsAFolder(_))));
    // Even an extracted-text sidecar must not expose the manifest.
    let extracted = drive.text_path(&album);
    fs::create_dir_all(extracted.parent().unwrap()).unwrap();
    fs::write(extracted, "secret.txt excluded.txt").unwrap();
    for hidden_name in ["secret.txt", "excluded.txt"] {
        assert!(tools::grep(&drive, &access, &GrepOptions::new(hidden_name)).unwrap().matches.is_empty());
    }
    let hidden = app(&drive, "denied", &["/personal"], &[&album.to_string()]);
    assert!(matches!(tools::ls(&drive, &hidden, &album), Err(Error::NotFound(_))));
    assert!(matches!(tools::stat(&drive, &hidden, &album), Err(Error::NotFound(_))));
    modes::set_mode(&drive, &album, modes::Mode::Excluded).unwrap();
    assert!(matches!(tools::ls(&drive, &access, &album), Err(Error::NotFound(_))));
}

#[test]
fn searches_count_originals_once_and_apply_archive_modes() {
    let (_tmp, drive) = new_drive();
    write(drive.root(), "personal/a.txt", b"needle");
    write(drive.root(), "personal/b.txt", b"needle");
    let paths = [p("/personal/a.txt"), p("/personal/b.txt")];
    albums::create(&drive, &p("/personal"), "One", &paths).unwrap();
    albums::create(&drive, &p("/personal"), "Two", &paths).unwrap();
    assert_eq!(find_files(&drive, &Access::Owner, Kind::File).len(), 2);
    assert_eq!(find_files(&drive, &Access::Owner, Kind::Folder).len(), 2);
    assert_eq!(tools::grep(&drive, &Access::Owner, &GrepOptions::new("needle")).unwrap().matches.len(), 2);
    let access = app(&drive, "reader", &["/personal"], &[]);
    modes::set_mode(&drive, &paths[0], modes::Mode::Archive).unwrap();
    assert_eq!(find_files(&drive, &access, Kind::File).len(), 1);
    assert_eq!(tools::grep(&drive, &access, &GrepOptions::new("needle")).unwrap().matches.len(), 1);
}

#[test]
fn names_cannot_escape_the_drive_and_existing_albums_are_never_overwritten() {
    let (_tmp, drive) = new_drive();
    let first = albums::create(&drive, &p("/personal"), "Maya", &[]).unwrap();
    let second = albums::create(&drive, &p("/personal"), "Maya", &[]).unwrap();
    assert_ne!(first, second);
    assert!(albums::create(&drive, &p("/personal"), "  ", &[]).is_err());
    let sanitized_path = albums::create(&drive, &p("/personal"), "../../outside", &[]).unwrap();
    assert_eq!(sanitized_path.parent(), Some(p("/personal")));
    let sanitized = albums::create(&drive, &p("/personal"), "Maya: friends", &[]).unwrap();
    assert_eq!(sanitized.parent(), Some(p("/personal")));
    assert!(albums::create(&drive, &first, "Nested", &[]).is_err());
}

#[test]
fn album_paths_are_validated_and_missing_references_are_omitted() {
    let (_tmp, drive) = new_drive();
    let album = albums::create(&drive, &p("/personal"), "Invalid", &[]).unwrap();
    for invalid in ["/personal/../secret", "/.savant/settings", "/personal/a\\b", "/personal/C:secret"] {
        let manifest = serde_json::json!({"title": "Untrusted", "created": "today", "items": [{"path": invalid, "content_id": "id"}]});
        fs::write(drive.os_path(&album), serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(tools::ls(&drive, &Access::Owner, &album).is_err());
    }
    fs::write(
        drive.os_path(&album),
        br#"{"title":"Missing","created":"today","items":[{"path":"/personal/missing.jpg","content_id":"id"}]}"#,
    )
    .unwrap();
    assert!(tools::ls(&drive, &Access::Owner, &album).unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn linked_albums_items_and_destination_folders_are_never_followed() {
    use std::os::unix::fs::symlink;
    let (tmp, drive) = new_drive();
    let outside = tmp.path().join("outside.txt");
    fs::write(&outside, b"secret").unwrap();
    symlink(&outside, drive.os_path(&p("/personal/link.txt"))).unwrap();
    symlink(tmp.path(), drive.os_path(&p("/personal/elsewhere"))).unwrap();
    assert!(albums::create(&drive, &p("/personal"), "Links", &[p("/personal/link.txt")]).is_err());
    assert!(albums::create(&drive, &p("/personal/elsewhere"), "Links", &[]).is_err());
    let album = albums::create(&drive, &p("/personal"), "Links", &[]).unwrap();
    symlink(drive.os_path(&album), drive.os_path(&p("/personal/alias.album"))).unwrap();
    assert!(matches!(tools::ls(&drive, &Access::Owner, &p("/personal/alias.album")), Err(Error::NotFound(_))));
    fs::write(
        drive.os_path(&album),
        br#"{"title":"Links","created":"today","items":[{"path":"/personal/link.txt","content_id":"id"}]}"#,
    )
    .unwrap();
    assert!(tools::ls(&drive, &Access::Owner, &album).unwrap().is_empty());
}

#[test]
fn selections_of_folders_and_albums_expand_into_one_list_without_nested_albums() {
    let (_tmp, drive) = new_drive();
    write(drive.root(), "personal/photos/a.jpg", b"a");
    let one = albums::create(&drive, &p("/personal/photos"), "One", &[p("/personal/photos/a.jpg")]).unwrap();
    let two = albums::create(&drive, &p("/personal"), "Two", &[p("/personal/photos"), one]).unwrap();
    assert_eq!(read(&drive, &two).items.len(), 1);
    assert_eq!(read(&drive, &two).items[0].path, p("/personal/photos/a.jpg"));
}

const KEY: [u8; 32] = [23; 32];
fn fetch(drive: &Drive, path: &VPath, progress: &dyn Fn(Progress)) -> Result<()> {
    let parent = drive.root().parent().unwrap();
    if path.name() == Some("z.jpg") && parent.join("fail-download").exists() {
        return Err(Error::NotAllowed("The cloud copy is temporarily unavailable.".into()));
    }
    standins::fetch(drive, path, &StandIn::new(&parent.join("bucket"))?, &KEY, progress)
}

#[test]
fn saving_cloud_photos_never_fetches_them_and_download_pins_originals_with_progress() {
    let (tmp, drive) = new_drive();
    let photo = p("/personal/a.jpg");
    write(drive.root(), "personal/a.jpg", b"the original photo");
    let store = StandIn::new(&tmp.path().join("bucket")).unwrap();
    location::move_to_cloud(&drive, &store, &KEY, &|_| {}).unwrap();
    standins::configure(&drive, standins::Settings { optimize: true, limit_bytes: 0 }).unwrap();
    standins::enforce(&drive, &store, &KEY, None).unwrap();
    let album = albums::create(&drive, &p("/personal"), "Maya", std::slice::from_ref(&photo)).unwrap();
    assert!(standins::is_evicted(&drive, &photo).unwrap());
    assert_eq!(tools::ls(&drive, &Access::Owner, &album).unwrap()[0].size, Some(18));
    let moved = manage::rename(&drive, &photo, "Maya.jpg").unwrap();
    assert!(standins::is_evicted(&drive, &moved).unwrap());
    assert_eq!(read(&drive, &album).items[0].path, moved);
    standins::set_fetcher(fetch);
    let events = Mutex::new(Vec::new());
    albums::download(&drive, &album, &|p| events.lock().unwrap().push(p)).unwrap();
    assert_eq!(fs::read(drive.os_path(&moved)).unwrap(), b"the original photo");
    assert!(standins::status(&drive).unwrap().pins.contains(&moved));
    let events = events.lock().unwrap();
    assert_eq!(events[0].files_done, 0);
    assert_eq!(events.last().unwrap().files_done, 1);
    assert_eq!(events.last().unwrap().bytes_done, 18);
    assert!(events.windows(2).all(|pair| pair[0].bytes_done <= pair[1].bytes_done));
    standins::enforce(&drive, &store, &KEY, None).unwrap();
    assert!(!standins::is_evicted(&drive, &moved).unwrap());
}

#[test]
fn a_failed_download_keeps_completed_pins_and_retry_finishes_the_album() {
    let (tmp, drive) = new_drive();
    for name in ["a.jpg", "z.jpg"] {
        write(drive.root(), &format!("personal/{name}"), name.as_bytes());
    }
    let paths = [p("/personal/a.jpg"), p("/personal/z.jpg")];
    let store = StandIn::new(&tmp.path().join("bucket")).unwrap();
    location::move_to_cloud(&drive, &store, &KEY, &|_| {}).unwrap();
    standins::configure(&drive, standins::Settings { optimize: true, limit_bytes: 0 }).unwrap();
    standins::enforce(&drive, &store, &KEY, None).unwrap();
    let album = albums::create(&drive, &p("/personal"), "Retry", &paths).unwrap();
    standins::set_fetcher(fetch);
    fs::write(tmp.path().join("fail-download"), b"fail").unwrap();
    assert!(albums::download(&drive, &album, &|_| {}).is_err());
    let pins = standins::status(&drive).unwrap().pins;
    assert!(pins.contains(&paths[0]));
    assert!(!pins.contains(&paths[1]));
    assert!(!standins::is_evicted(&drive, &paths[0]).unwrap());
    assert!(standins::is_evicted(&drive, &paths[1]).unwrap());
    fs::remove_file(tmp.path().join("fail-download")).unwrap();
    albums::download(&drive, &album, &|_| {}).unwrap();
    assert!(paths.iter().all(|path| standins::status(&drive).unwrap().pins.contains(path)));
    assert!(paths.iter().all(|path| !standins::is_evicted(&drive, path).unwrap()));
}

#[test]
fn failed_moves_leave_albums_unchanged_and_a_replacement_cannot_claim_the_old_identity() {
    let (_tmp, drive) = new_drive();
    write(drive.root(), "personal/a.jpg", b"a");
    write(drive.root(), "personal/b.jpg", b"b");
    let path = p("/personal/a.jpg");
    let album = albums::create(&drive, &p("/personal"), "Photo", std::slice::from_ref(&path)).unwrap();
    let before = fs::read(drive.os_path(&album)).unwrap();
    assert!(manage::rename(&drive, &path, "b.jpg").is_err());
    assert_eq!(fs::read(drive.os_path(&album)).unwrap(), before);
    fs::write(drive.os_path(&path), b"different photo").unwrap();
    manage::rename(&drive, &path, "replacement.jpg").unwrap();
    assert!(read(&drive, &album).items.is_empty());
}

#[test]
fn a_malformed_album_cannot_stop_the_owner_moving_other_files() {
    let (_tmp, drive) = new_drive();
    write(drive.root(), "personal/broken.album", b"not an album");
    write(drive.root(), "personal/a.jpg", b"photo");
    let path = p("/personal/a.jpg");
    let album = albums::create(&drive, &p("/personal"), "Working", std::slice::from_ref(&path)).unwrap();
    let moved = manage::rename(&drive, &path, "b.jpg").unwrap();
    assert_eq!(read(&drive, &album).items[0].path, moved);
    assert!(manage::rename(&drive, &p("/personal/broken.album"), "Still broken").is_ok());
}
