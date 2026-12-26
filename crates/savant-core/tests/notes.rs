#![allow(clippy::unwrap_used)]

//! Notes AI apps add: only where the owner said, only new files, never through a link.

mod common;

use common::{app, new_drive};
use savant_core::notes::add_note;
use savant_core::tools::{self, GrepOptions};
use savant_core::{Access, Drive, Error};

/// As `savant client notes` does: the folder, and reading it.
fn allow_notes(drive: &Drive, id: &str, folder: &str) {
    let mut config = drive.config().unwrap();
    let client = config.client_mut(id).unwrap();
    client.notes = Some(folder.into());
    client.allow.push(folder.into());
    drive.save_config(&config).unwrap();
}

#[test]
fn an_app_cannot_add_notes_until_its_owner_says_where() {
    let (_dir, drive) = new_drive();
    app(&drive, "chatgpt", &["/personal"], &[]);
    let err = add_note(&drive, "chatgpt", "Trip ideas", "Lisbon in May", None).unwrap_err();
    assert!(matches!(&err, Error::NotAllowed(m) if m.contains("savant client notes chatgpt")), "{err}");
    assert!(matches!(add_note(&drive, "stranger", "x", "y", None), Err(Error::UnknownClient(_))));
}

#[test]
fn a_note_lands_in_its_folder_saying_which_app_wrote_it() {
    let (_dir, drive) = new_drive();
    app(&drive, "chatgpt", &["/personal"], &[]);
    allow_notes(&drive, "chatgpt", "/personal/notes/chatgpt");
    let path = add_note(&drive, "chatgpt", "  Trip\nideas ", "Lisbon in May.\nBook the train.", None).unwrap();
    let text = path.to_string();
    assert!(text.starts_with("/personal/notes/chatgpt/") && text.ends_with(" Trip ideas.md"), "{text}");
    let stat = tools::stat(&drive, &Access::Owner, &path).unwrap();
    assert_eq!(stat.headers["app"], "chatgpt");
    assert_eq!(stat.headers["title"], "Trip ideas");
    // Searchable at once, by any app allowed to see it.
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("Book the train")).unwrap();
    assert_eq!(found.files(), [&path]);
}

#[test]
fn the_app_picks_the_folder_inside_the_vault_its_owner_gave_it() {
    let (_dir, drive) = new_drive();
    app(&drive, "claude", &["/personal"], &[]);
    allow_notes(&drive, "claude", "/personal");
    let path = add_note(&drive, "claude", "Favourite toy", "Bear", Some("preferences/toys")).unwrap();
    assert_eq!(path.to_string(), "/personal/preferences/toys/Favourite toy.md");
    // Only plain folder names, inside its place: nothing hidden, nothing that climbs out.
    for bad in [".ssh", "a/../../..", "../work", "x/.git", "/work/notes"] {
        assert!(matches!(add_note(&drive, "claude", "Escape", "hi", Some(bad)), Err(Error::NotAllowed(_))), "{bad}");
    }
}

#[test]
fn read_and_write_lets_an_app_add_anywhere_in_that_vault_and_nowhere_else() {
    let (_dir, drive) = new_drive();
    app(&drive, "claude", &["/personal", "/work"], &[]);
    let mut config = drive.config().unwrap();
    config.client_mut("claude").unwrap().write = vec!["/work".into()];
    drive.save_config(&config).unwrap();
    // A full path picks the vault; a plain folder goes in the first place it may write to.
    let path = add_note(&drive, "claude", "Plan", "Q4", Some("/work/plans")).unwrap();
    assert_eq!(path.to_string(), "/work/plans/Plan.md");
    let path = add_note(&drive, "claude", "Ideas", "more", Some("ideas")).unwrap();
    assert_eq!(path.to_string(), "/work/ideas/Ideas.md");
    // Read only: nothing is added there.
    assert!(matches!(add_note(&drive, "claude", "Nope", "x", Some("/personal/notes")), Err(Error::NotAllowed(_))));
}

#[test]
fn writes_stop_wherever_reading_does() {
    let (_dir, drive) = new_drive();
    app(&drive, "claude", &["/personal"], &["/personal/health"]);
    let mut config = drive.config().unwrap();
    config.client_mut("claude").unwrap().write = vec!["/personal".into()];
    drive.save_config(&config).unwrap();
    std::fs::create_dir_all(drive.root().join("personal/health")).unwrap();
    std::fs::write(drive.root().join("personal/health/HIV test.md"), "private").unwrap();
    // Hidden from it: refused exactly like a place it may not add to, so nothing about it shows.
    let hidden = add_note(&drive, "claude", "HIV test", "x", Some("/personal/health")).unwrap_err().to_string();
    let missing = add_note(&drive, "claude", "HIV test", "x", Some("/work")).unwrap_err().to_string();
    assert_eq!(hidden.replace("/personal/health", "?"), missing.replace("/work", "?"));
    // Excluded from AI too.
    std::fs::create_dir_all(drive.root().join("personal/tax")).unwrap();
    savant_core::modes::set_mode(&drive, &"/personal/tax".parse().unwrap(), savant_core::modes::Mode::Excluded)
        .unwrap();
    assert!(add_note(&drive, "claude", "Return", "x", Some("/personal/tax")).is_err());
    assert!(add_note(&drive, "claude", "Fine", "x", Some("/personal/ok")).is_ok());
    // Revoked: no writes at all, and restoring brings them back.
    let mut config = drive.config().unwrap();
    savant_core::access::revoke_app(&mut config, "claude").unwrap();
    drive.save_config(&config).unwrap();
    assert!(matches!(add_note(&drive, "claude", "After", "x", Some("ok")), Err(Error::NotAllowed(_))));
    let mut config = drive.config().unwrap();
    savant_core::access::restore_app(&mut config, "claude").unwrap();
    drive.save_config(&config).unwrap();
    assert!(add_note(&drive, "claude", "Back", "x", Some("ok")).is_ok());
}

#[test]
fn where_a_note_lands_never_shows_a_hidden_file() {
    let (_dir, drive) = new_drive();
    app(&drive, "claude", &["/work"], &["/work/ideas/Salary.md", "/work/ideas/Bonus.md"]);
    let mut config = drive.config().unwrap();
    config.client_mut("claude").unwrap().write = vec!["/work".into()];
    drive.save_config(&config).unwrap();
    std::fs::create_dir_all(drive.root().join("work/ideas")).unwrap();
    std::fs::write(drive.root().join("work/ideas/Salary.md"), "private").unwrap();
    // One hidden name is there, the other isn't: both land the same way.
    let there = add_note(&drive, "claude", "Salary", "x", Some("/work/ideas")).unwrap();
    let absent = add_note(&drive, "claude", "Bonus", "x", Some("/work/ideas")).unwrap();
    assert_eq!(there.to_string(), "/work/ideas/Salary (2).md");
    assert_eq!(absent.to_string(), "/work/ideas/Bonus (2).md");
    assert_eq!(std::fs::read_to_string(drive.root().join("work/ideas/Salary.md")).unwrap(), "private");
}

#[test]
fn deleting_a_vault_an_app_writes_to_works() {
    let (_dir, drive) = new_drive();
    drive.add_vault("Scratch").unwrap();
    app(&drive, "claude", &["/scratch"], &[]);
    let mut config = drive.config().unwrap();
    config.client_mut("claude").unwrap().write = vec!["/scratch".into()];
    drive.save_config(&config).unwrap();
    drive.delete_vault("scratch").unwrap();
    let config = drive.config().unwrap();
    assert!(config.vault("scratch").is_none() && config.client("claude").unwrap().write.is_empty());
}

#[test]
fn notes_never_replace_one_another() {
    let (_dir, drive) = new_drive();
    app(&drive, "claude", &[], &[]);
    allow_notes(&drive, "claude", "/work/notes/claude");
    let first = add_note(&drive, "claude", "Standup", "one", None).unwrap();
    let second = add_note(&drive, "claude", "Standup", "two", None).unwrap();
    assert_ne!(first, second);
    assert!(second.to_string().ends_with("Standup (2).md"), "{second}");
    assert!(tools::cat(&drive, &Access::Owner, &first, 1, 0).unwrap().lines.join("\n").contains("one"));
}

#[test]
fn a_long_note_is_kept_whole() {
    let (_dir, drive) = new_drive();
    app(&drive, "claude", &[], &[]);
    allow_notes(&drive, "claude", "/personal/notes/claude");
    // A long conversation written out in full: no limit on how much.
    let long = "Sarah: the deck is ready.\n".repeat(200_000);
    let path = add_note(&drive, "claude", "Whole conversation", &long, None).unwrap();
    let saved = std::fs::read_to_string(drive.os_path(&path)).unwrap();
    assert!(saved.len() > long.len() && saved.ends_with("Sarah: the deck is ready.\n"));
}

#[test]
fn a_notes_folder_must_be_inside_a_vault() {
    let (_dir, drive) = new_drive();
    app(&drive, "claude", &[], &[]);
    let mut config = drive.config().unwrap();
    config.client_mut("claude").unwrap().notes = Some("/nowhere/notes".into());
    assert!(drive.save_config(&config).is_err());
    config.client_mut("claude").unwrap().write = vec!["/".into()];
    assert!(drive.save_config(&config).is_err(), "the whole drive is too wide; one vault is fine");
}

#[cfg(unix)]
#[test]
fn a_note_never_goes_through_a_link() {
    let (dir, drive) = new_drive();
    app(&drive, "claude", &[], &[]);
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(drive.root().join("personal")).unwrap();
    std::os::unix::fs::symlink(&outside, drive.root().join("personal/notes")).unwrap();
    allow_notes(&drive, "claude", "/personal/notes/claude");
    assert!(matches!(add_note(&drive, "claude", "Escape", "hi", None), Err(Error::NotAllowed(_))));
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "nothing written outside the drive");
}

#[test]
fn an_app_adds_a_file_next_to_its_notes() {
    use savant_core::notes::add_file;
    let (_dir, drive) = new_drive();
    app(&drive, "claude", &["/personal"], &[]);
    assert!(matches!(add_file(&drive, "claude", "Resume.pdf", b"%PDF-1.7\n", None), Err(Error::NotAllowed(_))));
    allow_notes(&drive, "claude", "/personal/notes/claude");

    let csv = add_file(&drive, "claude", "/mnt/data/budget.csv", b"item,amount\nrent,1200\n", None).unwrap();
    let text = csv.to_string();
    assert!(text.starts_with("/personal/notes/claude/") && text.ends_with(" budget.csv"), "{text}");
    assert_eq!(std::fs::read(drive.os_path(&csv)).unwrap(), b"item,amount\nrent,1200\n");
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("rent,1200")).unwrap();
    assert_eq!(found.files(), [&csv], "searchable at once");

    let again = add_file(&drive, "claude", "budget.csv", b"item,amount\n", None).unwrap();
    assert!(again.to_string().ends_with(" budget (2).csv"), "never over another file: {again}");
}

#[test]
fn a_file_that_isnt_what_its_name_says_is_refused() {
    use savant_core::notes::add_file;
    let (_dir, drive) = new_drive();
    app(&drive, "chatgpt", &[], &[]);
    allow_notes(&drive, "chatgpt", "/personal/notes/chatgpt");
    let garbled = add_file(&drive, "chatgpt", "Resume.pdf", b"\\documentclass{article}", None).unwrap_err();
    assert!(garbled.to_string().contains("isn't a PDF"), "{garbled}");
    assert!(add_file(&drive, "chatgpt", "photo.png", b"", None).is_err(), "empty");
    assert!(add_file(&drive, "chatgpt", "  ", b"%PDF-1.4", None).is_err(), "no name");
    assert!(add_file(&drive, "chatgpt", "/mnt/data/", b"%PDF-1.4", None).is_err(), "a folder, not a name");
    assert!(add_file(&drive, "chatgpt", "Resume.pdf", b"%PDF-1.4\n%\xe2\xe3\n", None).is_ok());
    let hidden = add_file(&drive, "chatgpt", "../../.zshrc", b"echo hi", None).unwrap();
    assert!(
        hidden.to_string().starts_with("/personal/notes/chatgpt/") && hidden.to_string().ends_with(" zshrc"),
        "{hidden}"
    );
}
