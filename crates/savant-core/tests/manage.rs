#![allow(clippy::unwrap_used)]

//! The owner's own changes in the app: rename, move, copy, new folder, add from this computer.
//! Searchable text follows, nothing is overwritten, and imports don't undo any of it.

mod common;

use std::fs;

use common::new_drive;
use savant_core::ingest::folder::import_folder;
use savant_core::manage::{add_from_computer, copy_into, in_drive, move_into, new_folder, rename};
use savant_core::tools::{self, GrepOptions};
use savant_core::{Access, Error, VPath, removed};

fn vp(s: &str) -> VPath {
    VPath::parse(s).unwrap()
}

#[test]
fn renamed_and_moved_files_keep_their_text_and_imports_leave_them_be() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("plan.md"), "Talk to seed investors in May.\n").unwrap();
    import_folder(&drive, &src, &vp("/personal/local")).unwrap();
    let original = vp("/personal/local/plan.md");
    // Text extracted earlier (as for a PDF) moves with the file.
    let text = drive.text_path(&original);
    fs::create_dir_all(text.parent().unwrap()).unwrap();
    fs::write(&text, "Talk to seed investors in May.\n").unwrap();

    let renamed = rename(&drive, &original, "Plan v2.md").unwrap();
    assert_eq!(renamed.to_string(), "/personal/local/Plan v2.md");
    assert!(!drive.os_path(&original).exists() && drive.os_path(&renamed).exists());
    assert!(drive.text_path(&renamed).exists() && !text.exists());
    assert!(removed::is_removed(&drive, &original));

    // Importing the same folder again doesn't put the old name back.
    import_folder(&drive, &src, &vp("/personal/local")).unwrap();
    assert!(!drive.os_path(&original).exists(), "the import left the renamed file alone");

    let moved = move_into(&drive, &renamed, &vp("/work")).unwrap();
    assert_eq!(moved.to_string(), "/work/Plan v2.md");
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("seed investors")).unwrap();
    assert_eq!(found.files(), [&moved]);

    // A case-only rename is fine; taking another item's name isn't.
    fs::write(drive.os_path(&vp("/work/other.md")), "x").unwrap();
    assert!(rename(&drive, &moved, "plan V2.md").is_ok());
    assert!(matches!(rename(&drive, &vp("/work/plan V2.md"), "other.md"), Err(Error::NotAllowed(_))));
}

#[test]
fn copies_get_a_number_and_their_text() {
    let (_dir, drive) = new_drive();
    let ideas = new_folder(&drive, &vp("/personal"), "Ideas").unwrap();
    assert_eq!(ideas.to_string(), "/personal/Ideas");
    assert_eq!(new_folder(&drive, &vp("/personal"), "Ideas").unwrap().to_string(), "/personal/Ideas (2)");
    let note = ideas.join("trip.md").unwrap();
    fs::write(drive.os_path(&note), "Lisbon in May").unwrap();
    let text = drive.text_path(&note);
    fs::create_dir_all(text.parent().unwrap()).unwrap();
    fs::write(&text, "extracted").unwrap();

    let copy = copy_into(&drive, &note, &ideas).unwrap();
    assert_eq!(copy.to_string(), "/personal/Ideas/trip (2).md");
    assert_eq!(fs::read_to_string(drive.os_path(&note)).unwrap(), "Lisbon in May", "the original is untouched");
    assert!(drive.text_path(&copy).exists(), "its text came along");

    let folder_copy = copy_into(&drive, &ideas, &vp("/work")).unwrap();
    assert!(drive.os_path(&folder_copy.join("trip.md").unwrap()).exists());
    assert!(copy_into(&drive, &ideas, &ideas).is_err(), "not inside itself");
    assert!(move_into(&drive, &ideas, &ideas.join("deeper").unwrap()).is_err());
}

#[test]
fn savants_own_folders_vaults_and_hidden_files_are_left_alone() {
    let (_dir, drive) = new_drive();
    fs::create_dir_all(drive.os_path(&vp("/personal/gmail/alex@example.com"))).unwrap();
    assert!(matches!(rename(&drive, &vp("/personal"), "Mine"), Err(Error::NotAllowed(_))), "a vault");
    assert!(matches!(rename(&drive, &vp("/personal/gmail"), "mail"), Err(Error::NotAllowed(_))), "a service's folder");
    assert!(matches!(move_into(&drive, &vp("/personal/gmail"), &vp("/work")), Err(Error::NotAllowed(_))));
    assert!(rename(&drive, &vp("/personal/gmail/alex@example.com"), "old").is_ok(), "inside it is the owner's");
    assert!(VPath::parse("/.savant/config.toml").is_err(), "Savant's own files can't even be named");
    assert!(new_folder(&drive, &vp("/nowhere"), "x").is_err(), "only inside a vault");
}

#[test]
fn files_from_this_computer_come_in_searchable_and_without_the_clutter() {
    let (dir, drive) = new_drive();
    let outside = dir.path().join("Desktop/Receipts");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("lunch.txt"), "Lunch with Northstar, $42").unwrap();
    fs::write(outside.join(".DS_Store"), "x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc", outside.join("elsewhere")).unwrap();

    let added = add_from_computer(&drive, &outside, &vp("/personal")).unwrap();
    assert_eq!(added.to_string(), "/personal/Receipts");
    let names: Vec<String> = fs::read_dir(drive.os_path(&added))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["lunch.txt"], "no hidden files or links");
    assert!(outside.join("lunch.txt").exists(), "the original stays where it was");
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("Northstar")).unwrap();
    assert_eq!(found.files().len(), 1);

    let inside = drive.os_path(&added.join("lunch.txt").unwrap());
    assert_eq!(in_drive(&drive, &inside).map(|p| p.to_string()).as_deref(), Some("/personal/Receipts/lunch.txt"));
    assert!(add_from_computer(&drive, &inside, &vp("/work")).is_err(), "already in the drive: copy it instead");
    assert_eq!(in_drive(&drive, &outside), None);
}
