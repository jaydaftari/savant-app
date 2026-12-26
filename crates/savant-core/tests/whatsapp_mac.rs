#![allow(clippy::unwrap_used)]

//! WhatsApp read from WhatsApp for Mac on this computer: chats come in as the documents an export
//! makes, a second read adds only what's new, and an export of the same chat and this computer's
//! copy of it never double up. The database here is built the way WhatsApp for Mac 26 keeps its
//! own (only the tables and columns Savant reads).

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::{Local, TimeZone};
use common::{files_under, new_drive, read, zip};
use rusqlite::{Connection, params};
use savant_core::ingest::whatsapp_mac::{self, Found};
use savant_core::{Drive, connectors};

/// Seconds from 1970 to 2001, where WhatsApp's clock starts on a Mac.
const APPLE_EPOCH: i64 = 978_307_200;

/// A WhatsApp for Mac folder with an empty database.
struct Mac {
    _dir: tempfile::TempDir,
    folder: PathBuf,
    db: Connection,
    /// Each write gets a later time on the file, as real ones have.
    writes: u64,
}

impl Mac {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("group.net.whatsapp.WhatsApp.shared");
        fs::create_dir_all(folder.join("Library/Preferences")).unwrap();
        let db = Connection::open(folder.join("ChatStorage.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE ZWACHATSESSION (Z_PK INTEGER PRIMARY KEY, ZCONTACTJID TEXT, ZPARTNERNAME TEXT, ZHIDDEN INTEGER, ZREMOVED INTEGER);
             CREATE TABLE ZWAMESSAGE (Z_PK INTEGER PRIMARY KEY, ZCHATSESSION INTEGER, ZMESSAGETYPE INTEGER, ZISFROMME INTEGER, ZMESSAGEDATE REAL, ZSTANZAID TEXT, ZTEXT TEXT, ZGROUPMEMBER INTEGER, ZMEDIAITEM INTEGER);
             CREATE TABLE ZWAGROUPMEMBER (Z_PK INTEGER PRIMARY KEY, ZMEMBERJID TEXT);
             CREATE TABLE ZWAMEDIAITEM (Z_PK INTEGER PRIMARY KEY, ZTITLE TEXT, ZVCARDNAME TEXT, ZLATITUDE REAL, ZLONGITUDE REAL);
             CREATE TABLE ZWAPROFILEPUSHNAME (Z_PK INTEGER PRIMARY KEY, ZJID TEXT, ZPUSHNAME TEXT);",
        )
        .unwrap();
        fs::write(
            folder.join("Library/Preferences/group.net.whatsapp.WhatsApp.shared.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>FullUserName</key><string>Alex Rivera</string></dict></plist>"#,
        )
        .unwrap();
        let mut mac = Self { _dir: dir, folder, db, writes: 0 };
        mac.wrote();
        mac
    }

    /// Moves the database's time on, as a real write does.
    fn wrote(&mut self) {
        self.writes += 1;
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + self.writes);
        fs::File::options().write(true).open(self.folder.join("ChatStorage.sqlite")).unwrap().set_modified(at).unwrap();
    }

    fn chat(&mut self, number: i64, address: &str, name: &str) {
        self.db
            .execute("INSERT INTO ZWACHATSESSION VALUES (?1, ?2, ?3, 0, 0)", params![number, address, name])
            .unwrap();
        self.wrote();
    }

    /// A message of kind `kind` (0 is text) in chat `chat`, sent at `at` (local time).
    fn message(
        &mut self,
        chat: i64,
        id: &str,
        at: (i32, u32, u32, u32, u32),
        mine: bool,
        kind: i64,
        text: Option<&str>,
    ) {
        self.message_from(chat, id, at, mine, kind, text, None, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn message_from(
        &mut self,
        chat: i64,
        id: &str,
        at: (i32, u32, u32, u32, u32),
        mine: bool,
        kind: i64,
        text: Option<&str>,
        member: Option<i64>,
        media: Option<i64>,
    ) {
        let (year, month, day, hour, minute) = at;
        let sent = Local.with_ymd_and_hms(year, month, day, hour, minute, 30).unwrap().timestamp() - APPLE_EPOCH;
        self.db
            .execute(
                "INSERT INTO ZWAMESSAGE (ZCHATSESSION, ZMESSAGETYPE, ZISFROMME, ZMESSAGEDATE, ZSTANZAID, ZTEXT, ZGROUPMEMBER, ZMEDIAITEM) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![chat, kind, i64::from(mine), sent as f64, id, text, member, media],
            )
            .unwrap();
        self.wrote();
    }

    fn sync(&self, drive: &Drive, services: &[&str]) -> whatsapp_mac::Synced {
        let services: Vec<String> = services.iter().map(|s| (*s).to_owned()).collect();
        whatsapp_mac::sync(drive, "personal", "me", &services, &self.folder, &mut |_, _| {}).unwrap()
    }
}

const BOTH: &[&str] = &["chats", "groups"];
const SARAH: &str = "15551230001@s.whatsapp.net";

#[test]
fn chats_on_this_computer_come_in_as_the_documents_an_export_makes() {
    let (_dir, drive) = new_drive();
    let mut mac = Mac::new();
    mac.chat(1, SARAH, "Sarah Chen");
    mac.message(1, "A1", (2026, 5, 12, 9, 14), false, 0, Some("Are we still on for Thursday?"));
    mac.message(1, "A2", (2026, 5, 12, 9, 15), true, 0, Some("Yes, 3pm"));
    mac.db.execute("INSERT INTO ZWAMEDIAITEM VALUES (7, 'The term sheet, page 1', NULL, NULL, NULL)", []).unwrap();
    mac.message_from(1, "A3", (2026, 5, 12, 9, 16), false, 1, None, None, Some(7));
    mac.message(1, "A4", (2026, 5, 12, 9, 17), false, 6, Some("15551230001@s.whatsapp.net"));
    mac.message(1, "A5", (2026, 5, 12, 9, 18), false, 14, Some("15551230001@s.whatsapp.net"));
    mac.message(1, "A6", (2025, 12, 31, 23, 50), false, 0, Some("Happy new year"));

    let synced = mac.sync(&drive, BOTH);
    assert!(synced.report.warnings.is_empty(), "{:?}", synced.report);
    assert_eq!((synced.chats, synced.report.added), (1, 2));
    let base = "/personal/whatsapp/me/Sarah Chen";
    assert_eq!(files_under(&drive, "/personal/whatsapp/me"), [format!("{base}/2025.md"), format!("{base}/2026.md")]);
    let year = read(&drive, &format!("{base}/2026.md"));
    for expected in [
        "service: \"WhatsApp\"",
        "chat: \"Sarah Chen\"",
        "kind: \"chat\"",
        "# Sarah Chen — 2026",
        "## Tuesday 12 May",
        "- 09:14 · **Sarah Chen**: Are we still on for Thursday?",
        "- 09:15 · **Alex Rivera**: Yes, 3pm",
        "- 09:16 · **Sarah Chen**: _photo_\n  The term sheet, page 1",
        "- 09:18 · **Sarah Chen**: _This message was deleted_",
    ] {
        assert!(year.contains(expected), "{expected} in {year}");
    }
    assert!(!year.contains("15551230001"), "notices and who deleted a message stay out: {year}");
    assert!(read(&drive, &format!("{base}/2025.md")).contains("Happy new year"));
}

#[test]
fn a_second_read_adds_only_what_is_new_and_nothing_when_whatsapp_wrote_nothing() {
    let (_dir, drive) = new_drive();
    let mut mac = Mac::new();
    mac.chat(1, SARAH, "Sarah Chen");
    mac.message(1, "A1", (2026, 5, 12, 9, 14), false, 0, Some("First"));
    assert_eq!(mac.sync(&drive, BOTH).report.added, 1);

    let again = mac.sync(&drive, BOTH);
    assert_eq!((again.messages, again.report.added, again.report.updated), (0, 0, 0));

    mac.message(1, "A2", (2026, 5, 12, 9, 20), false, 0, Some("Second"));
    let more = mac.sync(&drive, BOTH);
    assert_eq!((more.messages, more.report.added, more.report.updated), (1, 0, 1));
    let year = read(&drive, "/personal/whatsapp/me/Sarah Chen/2026.md");
    assert!(year.contains("First") && year.contains("Second"), "{year}");
    assert_eq!(year.matches("First").count(), 1, "{year}");
}

#[test]
fn groups_name_who_wrote_and_come_in_only_when_asked_for() {
    let (_dir, drive) = new_drive();
    let mut mac = Mac::new();
    mac.chat(1, SARAH, "Sarah Chen");
    mac.chat(2, "120363000000000001@g.us", "Founders");
    mac.db.execute("INSERT INTO ZWAGROUPMEMBER VALUES (1, ?1)", params![SARAH]).unwrap();
    mac.db.execute("INSERT INTO ZWAGROUPMEMBER VALUES (2, '99887766@lid')", []).unwrap();
    mac.db.execute("INSERT INTO ZWAGROUPMEMBER VALUES (3, '15559990000@s.whatsapp.net')", []).unwrap();
    mac.db.execute("INSERT INTO ZWAPROFILEPUSHNAME VALUES (1, '99887766@lid', 'Priya')", []).unwrap();
    mac.message(1, "A1", (2026, 5, 12, 9, 14), false, 0, Some("Just us"));
    mac.message_from(2, "G1", (2026, 5, 12, 10, 0), false, 0, Some("Deck is ready"), Some(1), None);
    mac.message_from(2, "G2", (2026, 5, 12, 10, 1), false, 0, Some("Looks good"), Some(2), None);
    mac.message_from(2, "G3", (2026, 5, 12, 10, 2), false, 0, Some("Who is this?"), Some(3), None);

    mac.sync(&drive, &["chats"]);
    assert_eq!(files_under(&drive, "/personal/whatsapp/me"), ["/personal/whatsapp/me/Sarah Chen/2026.md"]);

    // Asked for later: the group comes in from its start, though its messages are older than the last read.
    mac.sync(&drive, BOTH);
    let group = read(&drive, "/personal/whatsapp/me/Founders/2026.md");
    for expected in
        ["kind: \"group\"", "**Sarah Chen**: Deck is ready", "**Priya**: Looks good", "**+15559990000**: Who is this?"]
    {
        assert!(group.contains(expected), "{expected} in {group}");
    }
}

#[test]
fn status_updates_channels_and_hidden_or_deleted_chats_stay_out() {
    let (_dir, drive) = new_drive();
    let mut mac = Mac::new();
    mac.chat(1, "15551230001@status", "Sarah Chen");
    mac.chat(2, "120363000000000009@newsletter", "Some Channel");
    mac.chat(3, "1234567890@broadcast", "");
    mac.chat(4, "15551230004@s.whatsapp.net", "Locked Away");
    mac.chat(5, "15551230005@s.whatsapp.net", "Deleted Chat");
    mac.db.execute("UPDATE ZWACHATSESSION SET ZHIDDEN = 1 WHERE Z_PK = 4", []).unwrap();
    mac.db.execute("UPDATE ZWACHATSESSION SET ZREMOVED = 1 WHERE Z_PK = 5", []).unwrap();
    for chat in 1..=5 {
        mac.message(chat, &format!("M{chat}"), (2026, 5, 12, 9, 14), false, 0, Some("Not for the drive"));
    }
    let synced = mac.sync(&drive, BOTH);
    assert_eq!((synced.chats, synced.messages), (0, 0));
    assert!(!drive.os_path(&common::p("/personal/whatsapp")).exists(), "nothing was filed");
    assert_eq!(whatsapp_mac::look(&mac.folder).unwrap(), Some(Found::default()));
}

#[test]
fn an_export_is_kept_over_the_stretch_it_covers_and_this_computer_fills_in_after() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "WhatsApp Chat - Sarah Chen.zip",
        &[(
            "_chat.txt",
            "[12/05/2026, 09:14:30] Sarah Chen: Are we still on for Thursday?\n[12/05/2026, 09:15:30] Alex Rivera: Yes, 3pm\n"
                .as_bytes(),
        )],
    );
    connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();

    let mut mac = Mac::new();
    mac.chat(1, SARAH, "Sarah Chen");
    mac.message(1, "A1", (2026, 5, 12, 9, 14), false, 0, Some("Are we still on for Thursday?"));
    mac.message(1, "A2", (2026, 5, 12, 9, 15), true, 0, Some("Yes, 3pm"));
    mac.message(1, "A3", (2026, 5, 13, 8, 0), false, 0, Some("See you there"));
    mac.sync(&drive, BOTH);

    assert_eq!(files_under(&drive, "/personal/whatsapp/me"), ["/personal/whatsapp/me/Sarah Chen/2026.md"]);
    let year = read(&drive, "/personal/whatsapp/me/Sarah Chen/2026.md");
    assert_eq!(year.matches("Are we still on for Thursday?").count(), 1, "{year}");
    assert_eq!(year.matches("Yes, 3pm").count(), 1, "{year}");
    assert!(year.contains("- 08:00 · **Sarah Chen**: See you there"), "{year}");
    assert!(year.contains("messages: 3"), "{year}");
}

#[test]
fn an_export_brought_in_later_takes_the_place_of_what_this_computer_had_for_that_stretch() {
    let (dir, drive) = new_drive();
    let mut mac = Mac::new();
    mac.chat(1, SARAH, "Sarah Chen");
    mac.message(1, "A1", (2026, 5, 12, 9, 14), false, 0, Some("Are we still on for Thursday?"));
    mac.message(1, "A2", (2026, 5, 13, 8, 0), false, 0, Some("See you there"));
    mac.sync(&drive, BOTH);

    // The export reaches further back, and ends before the newest message this computer has.
    let export = zip(
        dir.path(),
        "WhatsApp Chat - Sarah Chen.zip",
        &[(
            "_chat.txt",
            "[01/03/2026, 18:00:00] Sarah Chen: Long before the Mac was linked\n[12/05/2026, 09:14:30] Sarah Chen: Are we still on for Thursday?\n"
                .as_bytes(),
        )],
    );
    connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    let year = read(&drive, "/personal/whatsapp/me/Sarah Chen/2026.md");
    assert_eq!(year.matches("Are we still on for Thursday?").count(), 1, "{year}");
    assert!(year.contains("Long before the Mac was linked") && year.contains("See you there"), "{year}");

    // Reading this computer again doesn't bring the covered message back.
    mac.message(1, "A3", (2026, 5, 14, 8, 0), false, 0, Some("That went well"));
    mac.sync(&drive, BOTH);
    let year = read(&drive, "/personal/whatsapp/me/Sarah Chen/2026.md");
    assert_eq!(year.matches("Are we still on for Thursday?").count(), 1, "{year}");
    assert!(year.contains("That went well") && year.contains("messages: 4"), "{year}");
}

#[test]
fn two_chats_with_one_name_get_a_folder_each_and_a_renamed_contact_keeps_theirs() {
    let (_dir, drive) = new_drive();
    let mut mac = Mac::new();
    mac.chat(1, "15551230001@s.whatsapp.net", "Sam");
    mac.chat(2, "15551230002@s.whatsapp.net", "Sam");
    mac.message(1, "A1", (2026, 5, 12, 9, 0), false, 0, Some("From the first Sam"));
    mac.message(2, "B1", (2026, 5, 12, 9, 1), false, 0, Some("From the other Sam"));
    mac.sync(&drive, BOTH);
    let first = read(&drive, "/personal/whatsapp/me/Sam/2026.md");
    let second = read(&drive, "/personal/whatsapp/me/Sam (+15551230002)/2026.md");
    assert!(first.contains("From the first Sam") && !first.contains("other"), "{first}");
    assert!(second.contains("From the other Sam"), "{second}");

    mac.db.execute("UPDATE ZWACHATSESSION SET ZPARTNERNAME = 'Sam Okafor' WHERE Z_PK = 1", []).unwrap();
    mac.message(1, "A2", (2026, 5, 12, 9, 5), false, 0, Some("New name, same chat"));
    mac.sync(&drive, BOTH);
    let first = read(&drive, "/personal/whatsapp/me/Sam/2026.md");
    assert!(first.contains("From the first Sam") && first.contains("**Sam Okafor**: New name, same chat"), "{first}");
    assert_eq!(files_under(&drive, "/personal/whatsapp/me").len(), 2);
}

#[test]
fn a_computer_without_whatsapp_says_so() {
    let (dir, drive) = new_drive();
    let empty: &Path = dir.path();
    assert_eq!(whatsapp_mac::look(empty).unwrap(), None);
    let services = vec!["chats".to_owned()];
    let error = whatsapp_mac::sync(&drive, "personal", "me", &services, empty, &mut |_, _| {}).unwrap_err();
    assert!(error.to_string().contains("WhatsApp for Mac isn't set up"), "{error}");
}

#[test]
fn what_is_there_is_counted_before_connecting() {
    let mut mac = Mac::new();
    mac.chat(1, SARAH, "Sarah Chen");
    mac.chat(2, "120363000000000001@g.us", "Founders");
    mac.message(1, "A1", (2026, 5, 12, 9, 14), false, 0, Some("One"));
    mac.message(2, "G1", (2026, 5, 13, 10, 0), false, 0, Some("Two"));
    let found = whatsapp_mac::look(&mac.folder).unwrap().unwrap();
    assert_eq!((found.chats, found.messages), (2, 2));
    assert!(found.newest.unwrap().starts_with("2026-05-13T10:00:30"));
}
