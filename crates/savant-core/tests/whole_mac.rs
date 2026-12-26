#![allow(clippy::unwrap_used)]
mod common;
use common::{p, pdf_with_text, write};
use savant_core::{
    Access, ClientDef, Drive, Error, Link, LinkKind,
    tools::{self, FindOptions, GrepOptions},
    whole_mac,
};
use std::{fs, path::PathBuf};

fn setup() -> (tempfile::TempDir, Drive, PathBuf) {
    let dir = tempfile::Builder::new().prefix("savant-whole-mac-").tempdir().unwrap();
    let home = dir.path().join("Home");
    fs::create_dir_all(home.join("Documents")).unwrap();
    let drive = Drive::init(&home.join("Savant")).unwrap();
    (dir, drive, home)
}
fn enable(drive: &Drive, home: &std::path::Path) {
    whole_mac::configure(drive, true, &whole_mac::default_folders(home), &[]).unwrap();
}
fn grep(drive: &Drive, access: &Access, pattern: &str) -> Vec<String> {
    tools::grep(drive, access, &GrepOptions::new(pattern))
        .unwrap()
        .matches
        .into_iter()
        .map(|m| m.path.to_string())
        .collect()
}

#[test]
fn whole_mac_links_home_folders_and_installed_browsers_without_copying_them() {
    let (_dir, drive, home) = setup();
    for name in ["Desktop", "Downloads", "Pictures", if cfg!(windows) { "Videos" } else { "Movies" }, "Music"] {
        fs::create_dir(home.join(name)).unwrap();
    }
    let profile = home.join("Library/Chrome");
    fs::create_dir_all(&profile).unwrap();
    whole_mac::configure(
        &drive,
        true,
        &whole_mac::default_folders(&home),
        &[("chrome".into(), "Chrome".into(), profile)],
    )
    .unwrap();
    let config = drive.config().unwrap();
    assert_eq!(config.links.len(), 7);
    assert_eq!(config.vault("mac").unwrap().name, if cfg!(windows) { "This PC" } else { "This Mac" });
    assert!(!config.vault("mac").unwrap().isolated);
    assert!(!drive.root().join("mac/local").exists());
    assert_eq!(savant_core::Config::parse(&config.to_toml().unwrap()).unwrap(), config);
    enable(&drive, &home);
    assert_eq!(drive.config().unwrap().links.len(), 7, "idempotent");
}

#[test]
fn exclusions_are_never_listed_read_indexed_or_searched() {
    let (_dir, drive, home) = setup();
    for name in [
        ".ssh/key",
        "Library/secret.txt",
        "node_modules/pkg/secret.txt",
        "target/debug/secret.txt",
        "passwords.kdbx",
        "machine.vmdk",
        "Photos Library.photoslibrary/photo.txt",
    ] {
        write(&home.join("Documents"), name, b"hiddenword");
    }
    write(&home.join("Documents"), "visible.txt", b"visibleword");
    enable(&drive, &home);
    whole_mac::scan(&drive).unwrap();
    let listed = tools::ls(&drive, &Access::Owner, &p("/mac/local/Documents")).unwrap();
    assert_eq!(listed.len(), 1);
    for name in ["Library/secret.txt", "node_modules/pkg/secret.txt", "passwords.kdbx"] {
        let path = p(&format!("/mac/local/Documents/{name}"));
        assert!(matches!(tools::cat(&drive, &Access::Owner, &path, 1, 10), Err(Error::NotFound(_))));
        assert!(!whole_mac::text_path(&drive, &path).exists());
    }
    assert!(grep(&drive, &Access::Owner, "hiddenword").is_empty());
    assert_eq!(grep(&drive, &Access::Owner, "visibleword").len(), 1);
    assert_eq!(whole_mac::status(&drive).unwrap().folders[0].files, 1);
}

#[test]
fn the_drive_inside_a_linked_folder_is_never_read() {
    let (_dir, drive, home) = setup();
    enable(&drive, &home);
    drive.remove_link("mac", "Documents", LinkKind::Folder).unwrap();
    write(drive.root(), "personal/secret.txt", b"drivesecret");
    drive
        .add_link(Link {
            kind: LinkKind::Folder,
            vault: "mac".into(),
            name: "Home".into(),
            path: home.to_string_lossy().into_owned(),
            browser: None,
        })
        .unwrap();
    whole_mac::scan(&drive).unwrap();
    assert!(!tools::ls(&drive, &Access::Owner, &p("/mac/local/Home")).unwrap().iter().any(|e| e.name == "Savant"));
    assert!(matches!(tools::stat(&drive, &Access::Owner, &p("/mac/local/Home/Savant")), Err(Error::NotFound(_))));
    assert!(!whole_mac::text_path(&drive, &p("/mac/local/Home/Savant/personal/secret.txt")).exists());
}

#[test]
fn pdf_text_is_cached_and_changed_and_deleted_files_are_refreshed() {
    let (_dir, drive, home) = setup();
    write(&home.join("Documents"), "report.pdf", &pdf_with_text("firstedition"));
    enable(&drive, &home);
    let path = p("/mac/local/Documents/report.pdf");
    // No scan: the first search pulls its text out.
    assert_eq!(grep(&drive, &Access::Owner, "firstedition"), [path.to_string()]);
    assert!(fs::read_to_string(whole_mac::text_path(&drive, &path)).unwrap().contains("firstedition"));
    let before = fs::metadata(whole_mac::text_path(&drive, &path)).unwrap().modified().unwrap();
    assert_eq!(grep(&drive, &Access::Owner, "firstedition").len(), 1);
    assert_eq!(
        before,
        fs::metadata(whole_mac::text_path(&drive, &path)).unwrap().modified().unwrap(),
        "unchanged files aren't re-extracted"
    );
    write(&home.join("Documents"), "report.pdf", &pdf_with_text("secondeditionupdated"));
    whole_mac::scan(&drive).unwrap();
    assert!(grep(&drive, &Access::Owner, "firstedition").is_empty());
    assert_eq!(grep(&drive, &Access::Owner, "secondeditionupdated").len(), 1);
    assert_eq!(
        tools::find(
            &drive,
            &Access::Owner,
            &FindOptions { path: p("/mac"), name: Some("*.pdf".into()), ..Default::default() }
        )
        .unwrap()
        .entries
        .len(),
        1
    );
    fs::remove_file(home.join("Documents/report.pdf")).unwrap();
    whole_mac::scan(&drive).unwrap();
    assert!(grep(&drive, &Access::Owner, "secondeditionupdated").is_empty());
    assert!(!whole_mac::text_path(&drive, &path).exists());
    assert_eq!(whole_mac::status(&drive).unwrap().folders[0].files, 0);
}

#[test]
fn ai_apps_need_permission_for_the_new_vault_and_storage_modes_still_apply() {
    let (_dir, drive, home) = setup();
    write(&home.join("Documents"), "note.txt", b"findme");
    let mut config = drive.config().unwrap();
    config.clients.push(ClientDef {
        id: "app".into(),
        name: "App".into(),
        allow: vec!["/".into()],
        ..Default::default()
    });
    drive.save_config(&config).unwrap();
    enable(&drive, &home);
    whole_mac::scan(&drive).unwrap();
    let access = Access::for_client(&drive.config().unwrap(), "app").unwrap();
    assert!(grep(&drive, &access, "findme").is_empty());
    assert!(matches!(tools::ls(&drive, &access, &p("/mac")), Err(Error::NotFound(_))));
    let access = common::app(&drive, "app", &["/mac"], &[]);
    assert_eq!(grep(&drive, &access, "findme").len(), 1);
    savant_core::modes::set_mode(&drive, &p("/mac/local/Documents"), savant_core::modes::Mode::Excluded).unwrap();
    assert!(grep(&drive, &access, "findme").is_empty());
    assert!(matches!(tools::cat(&drive, &access, &p("/mac/local/Documents/note.txt"), 1, 10), Err(Error::NotFound(_))));
    assert_eq!(grep(&drive, &Access::Owner, "findme").len(), 1);
}

#[test]
fn exclusions_take_effect_immediately_and_unlinking_leaves_originals_alone() {
    let (_dir, drive, home) = setup();
    write(&home.join("Documents"), "note.txt", b"findme");
    enable(&drive, &home);
    whole_mac::scan(&drive).unwrap();
    let path = p("/mac/local/Documents/note.txt");
    let mut exclusions = whole_mac::default_exclusions();
    exclusions.push("*.txt".into());
    whole_mac::set_exclusions(&drive, exclusions).unwrap();
    assert!(grep(&drive, &Access::Owner, "findme").is_empty());
    assert!(!whole_mac::text_path(&drive, &path).exists());
    assert!(matches!(tools::stat(&drive, &Access::Owner, &path), Err(Error::NotFound(_))));
    whole_mac::configure(&drive, false, &[], &[]).unwrap();
    assert!(drive.config().unwrap().links.is_empty());
    assert_eq!(fs::read(home.join("Documents/note.txt")).unwrap(), b"findme");
    assert!(tools::ls(&drive, &Access::Owner, &p("/mac")).unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn symbolic_links_and_a_replaced_link_root_never_expose_their_targets() {
    let (_dir, drive, home) = setup();
    write(&home.join("Documents"), "note.txt", b"findme");
    write(&home.join("Outside"), "note.txt", b"secret");
    std::os::unix::fs::symlink(home.join("Outside"), home.join("Documents/shortcut")).unwrap();
    enable(&drive, &home);
    whole_mac::scan(&drive).unwrap();
    assert!(grep(&drive, &Access::Owner, "secret").is_empty());
    fs::rename(home.join("Documents"), home.join("OldDocuments")).unwrap();
    std::os::unix::fs::symlink(home.join("Outside"), home.join("Documents")).unwrap();
    assert!(grep(&drive, &Access::Owner, "secret").is_empty());
    assert!(tools::cat(&drive, &Access::Owner, &p("/mac/local/Documents/note.txt"), 1, 10).is_err());
}

#[test]
fn tally_counts_indexed_linked_documents_and_find_lists_folders() {
    let (_dir, drive, home) = setup();
    write(&home.join("Documents"), "reports/one.pdf", &pdf_with_text("quarterly"));
    write(&home.join("Documents"), "reports/two.txt", b"quarterly");
    enable(&drive, &home);
    whole_mac::scan(&drive).unwrap();
    let result = savant_core::tally::tally(
        &drive,
        &Access::Owner,
        &savant_core::tally::TallyOptions {
            path: p("/mac/local/Documents"),
            pattern: Some("quarterly".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(result.total, 2);
    assert!(result.not_counted.is_empty());
    let root = savant_core::tally::tally(&drive, &Access::Owner, &Default::default()).unwrap();
    assert!(root.not_counted.is_empty());
    let nested = savant_core::tally::tally(
        &drive,
        &Access::Owner,
        &savant_core::tally::TallyOptions { path: p("/mac/local/Documents/reports"), ..Default::default() },
    )
    .unwrap();
    assert!(nested.not_counted.is_empty());
    assert!(
        tools::find(
            &drive,
            &Access::Owner,
            &FindOptions { path: p("/mac"), kind: Some(tools::Kind::Folder), ..Default::default() }
        )
        .unwrap()
        .entries
        .iter()
        .any(|e| e.path == p("/mac/local/Documents/reports"))
    );
}

#[test]
fn an_excluded_folder_cannot_be_exposed_by_linking_it_directly() {
    let (_dir, drive, home) = setup();
    write(&home.join("Library"), "secret.txt", b"secret");
    enable(&drive, &home);
    drive
        .add_link(Link {
            kind: LinkKind::Folder,
            vault: "mac".into(),
            name: "Secret".into(),
            path: home.join("Library").to_string_lossy().into_owned(),
            browser: None,
        })
        .unwrap();
    assert!(!tools::ls(&drive, &Access::Owner, &p("/mac/local")).unwrap().iter().any(|e| e.name == "Secret"));
    assert!(tools::cat(&drive, &Access::Owner, &p("/mac/local/Secret/secret.txt"), 1, 10).is_err());
    whole_mac::scan(&drive).unwrap();
    assert!(!whole_mac::text_path(&drive, &p("/mac/local/Secret/secret.txt")).exists());
}

#[test]
fn a_missing_text_cache_is_rebuilt_and_a_damaged_document_still_appears_by_name() {
    let (_dir, drive, home) = setup();
    write(&home.join("Documents"), "good.pdf", &pdf_with_text("recoverable"));
    write(&home.join("Documents"), "broken.pdf", b"this is not a PDF");
    enable(&drive, &home);
    assert_eq!(grep(&drive, &Access::Owner, "recoverable").len(), 1);
    let cache = whole_mac::text_path(&drive, &p("/mac/local/Documents/good.pdf"));
    fs::remove_file(&cache).unwrap();
    assert_eq!(grep(&drive, &Access::Owner, "recoverable").len(), 1);
    assert!(fs::read_to_string(cache).unwrap().contains("recoverable"));
    let result = tools::find(
        &drive,
        &Access::Owner,
        &FindOptions { path: p("/mac"), name: Some("broken.pdf".into()), ..Default::default() },
    )
    .unwrap();
    assert_eq!(result.entries.len(), 1);
}

#[test]
fn changing_only_the_modified_time_reindexes_a_file_of_the_same_size() {
    let (_dir, drive, home) = setup();
    write(&home.join("Documents"), "note.txt", b"first");
    enable(&drive, &home);
    whole_mac::scan(&drive).unwrap();
    write(&home.join("Documents"), "note.txt", b"later");
    filetime::set_file_mtime(home.join("Documents/note.txt"), filetime::FileTime::from_unix_time(1234567890, 123))
        .unwrap();
    whole_mac::scan(&drive).unwrap();
    assert!(grep(&drive, &Access::Owner, "first").is_empty());
    assert_eq!(grep(&drive, &Access::Owner, "later").len(), 1);
}

#[test]
fn cloud_backups_leave_linked_originals_and_their_index_on_this_computer() {
    let (dir, drive, home) = setup();
    write(&home.join("Documents"), "note.txt", b"only on this computer");
    enable(&drive, &home);
    whole_mac::scan(&drive).unwrap();
    let store = savant_core::location::StandIn::new(&dir.path().join("bucket")).unwrap();
    savant_core::location::push(&drive, &store, &[7; 32], &|_| {}).unwrap();
    let restored = savant_core::location::pull(&store, &[7; 32], &dir.path().join("restored"), &|_| {}).unwrap();
    assert!(!restored.os_path(&p("/mac/local/Documents/note.txt")).exists());
    assert!(!whole_mac::text_path(&restored, &p("/mac/local/Documents/note.txt")).exists());
    assert!(!restored.internal_dir().join("whole-mac.sqlite").exists());
    assert_eq!(fs::read(home.join("Documents/note.txt")).unwrap(), b"only on this computer");
}

#[test]
fn searches_read_linked_folders_as_they_are_without_a_scan() {
    let (_dir, drive, home) = setup();
    write(&home.join("Documents"), "note.txt", b"findme");
    enable(&drive, &home);
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("findme")).unwrap();
    assert_eq!((found.files_matched, found.truncated), (1, false));
    let listed = tools::find(&drive, &Access::Owner, &FindOptions { path: p("/mac"), ..Default::default() }).unwrap();
    assert!(!listed.truncated && listed.entries.iter().any(|e| e.path == p("/mac/local/Documents/note.txt")));
    // Plain text is read where it is: never copied.
    whole_mac::scan(&drive).unwrap();
    assert!(!whole_mac::text_path(&drive, &p("/mac/local/Documents/note.txt")).exists());
}

#[test]
fn an_original_saved_in_the_drive_never_shares_text_with_a_linked_file() {
    let (_dir, drive, home) = setup();
    write(&home.join("Documents"), "note.txt", b"linkedwords");
    enable(&drive, &home);
    whole_mac::scan(&drive).unwrap();
    write(drive.root(), "mac/local/Documents/note.txt", b"savedwords");
    let path = p("/mac/local/Documents/note.txt");
    assert!(tools::cat(&drive, &Access::Owner, &path, 1, 10).unwrap().lines.join("\n").contains("savedwords"));
    assert!(grep(&drive, &Access::Owner, "linkedwords").is_empty());
    assert_eq!(grep(&drive, &Access::Owner, "savedwords").len(), 1);
    whole_mac::scan(&drive).unwrap();
    assert!(!whole_mac::text_path(&drive, &path).exists());
    assert!(tools::cat(&drive, &Access::Owner, &path, 1, 10).unwrap().lines.join("\n").contains("savedwords"));
}

#[test]
fn tally_counts_folders_without_a_scan_and_reports_live_browser_accounts_as_not_counted() {
    let (dir, drive, home) = setup();
    let profile = dir.path().join("Chrome");
    fs::create_dir(&profile).unwrap();
    whole_mac::configure(
        &drive,
        true,
        &whole_mac::default_folders(&home),
        &[("chrome".into(), "Chrome".into(), profile)],
    )
    .unwrap();
    let tally = || savant_core::tally::tally(&drive, &Access::Owner, &Default::default()).unwrap();
    let links = drive.config().unwrap().links;
    let browser = links.iter().find(|l| l.kind == LinkKind::Browser).unwrap().mount_path().unwrap();
    // Folders are counted as they are, scanned or not; a browser's history is read live.
    assert_eq!(tally().not_counted, vec![browser]);
}
