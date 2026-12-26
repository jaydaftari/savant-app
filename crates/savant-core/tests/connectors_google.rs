#![allow(clippy::unwrap_used)]

//! Google Takeout and its products (Keep, Tasks, Maps, Chrome), calendars (.ics) and contacts
//! (.vcf), end to end: the export a person downloads, through `connectors::import`, to files an AI
//! app can search. Fixtures follow the real exports' layout and fields.

mod common;

use chrono::TimeZone;
use common::{files_under, new_drive, read, write, zip};
use savant_core::connectors;
use savant_core::ingest::Report;
use savant_core::ingest::ledger::Ledger;
use savant_core::tools::{self, GrepOptions};
use savant_core::{Access, Drive};

/// The day a moment falls on in this computer's zone, as documents write it ("10 May 2026").
fn local_day(rfc3339: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(rfc3339).unwrap().with_timezone(&chrono::Local).format("%-d %B %Y").to_string()
}

fn grep_files(drive: &Drive, pattern: &str) -> Vec<String> {
    let hits = tools::grep(drive, &Access::Owner, &GrepOptions::new(pattern)).unwrap();
    hits.files().iter().map(ToString::to_string).collect()
}

const KEEP_LIST: &str = r#"{
  "color": "DEFAULT", "isTrashed": false, "isPinned": true, "isArchived": false,
  "listContent": [
    { "textHtml": "Oat milk", "text": "Oat milk", "isChecked": true },
    { "textHtml": "Coffee beans", "text": "Coffee beans", "isChecked": false }
  ],
  "title": "Groceries", "userEditedTimestampUsec": 1778603400000000, "createdTimestampUsec": 1778600000000000,
  "labels": [{ "name": "Home" }]
}"#;

const KEEP_TEXT: &str = r#"{
  "attachments": [{ "filePath": "1b2c3d4e-5f60.jpeg", "mimetype": "image/jpeg" }],
  "color": "YELLOW", "isTrashed": false, "isPinned": false, "isArchived": true,
  "textContent": "Lead with the waitlist numbers.\nThen the seed round ask.",
  "title": "Pitch ideas", "userEditedTimestampUsec": 1778689800000000, "createdTimestampUsec": 1778680000000000,
  "annotations": [{ "description": "", "source": "WEBLINK", "title": "How to pitch", "url": "https://www.ycombinator.com/library/pitch" }],
  "sharees": [{ "isOwner": false, "type": "WRITER", "email": "sam@gmail.com" }]
}"#;

const KEEP_UNTITLED: &str = r#"{ "color": "DEFAULT", "isTrashed": false, "isPinned": false, "isArchived": false,
  "textContent": "Call the lawyer about the SAFE side letter", "title": "",
  "userEditedTimestampUsec": 1778776200000000, "createdTimestampUsec": 1778776000000000 }"#;

const KEEP_TRASHED: &str = r#"{ "color": "DEFAULT", "isTrashed": true, "isPinned": false, "isArchived": false,
  "textContent": "Old idea", "title": "Binned", "userEditedTimestampUsec": 1778776200000000, "createdTimestampUsec": 1778770000000000 }"#;

#[test]
fn a_keep_takeout_becomes_one_document_per_note_with_its_images() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "takeout-20260601T000000Z-001.zip",
        &[
            ("Takeout/archive_browser.html", b"<html><body>Takeout</body></html>"),
            ("Takeout/Keep/Groceries.json", KEEP_LIST.as_bytes()),
            ("Takeout/Keep/Groceries.html", b"<html><body><div class=\"title\">Groceries</div></body></html>"),
            ("Takeout/Keep/Pitch ideas.json", KEEP_TEXT.as_bytes()),
            // Takeout names the file .jpg although the note says .jpeg.
            ("Takeout/Keep/1b2c3d4e-5f60.jpg", b"\xff\xd8\xff\xe0 not really a photo"),
            ("Takeout/Keep/2026-05-14T16_30_00.000Z.json", KEEP_UNTITLED.as_bytes()),
            ("Takeout/Keep/Binned.json", KEEP_TRASHED.as_bytes()),
            ("Takeout/Keep/Labels.txt", b"Home\n"),
        ],
    );
    let report = connectors::import(&drive, "keep", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/keep/me";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/Call the lawyer about the SAFE side letter.md"),
            format!("{base}/Groceries.md"),
            format!("{base}/Pitch ideas.md"),
            format!("{base}/attachments/1b2c3d4e-5f60.jpg"),
        ]
    );
    let groceries = read(&drive, &format!("{base}/Groceries.md"));
    assert!(groceries.contains("- [x] Oat milk\n- [ ] Coffee beans\n"), "{groceries}");
    assert!(groceries.contains("labels: [\"Home\"]") && groceries.contains("pinned: true"), "{groceries}");
    let pitch = read(&drive, &format!("{base}/Pitch ideas.md"));
    assert!(pitch.contains("archived: true") && pitch.contains("*Archived in Keep.*"), "{pitch}");
    assert!(pitch.contains("![1b2c3d4e-5f60.jpg](attachments/1b2c3d4e-5f60.jpg)"), "{pitch}");
    assert!(pitch.contains("- [How to pitch](https://www.ycombinator.com/library/pitch)"), "{pitch}");
    assert!(pitch.contains("shared_with: [\"sam@gmail.com\"]"), "{pitch}");

    assert_eq!(grep_files(&drive, "oat milk"), [format!("{base}/Groceries.md")]);
    let again = connectors::import(&drive, "keep", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");

    // Renamed and edited in Keep: the same file is updated, not copied.
    let renamed = KEEP_LIST.replace("\"Groceries\"", "\"Shopping\"").replace(
        "{ \"textHtml\": \"Coffee beans\", \"text\": \"Coffee beans\", \"isChecked\": false }",
        "{ \"text\": \"Coffee beans\", \"isChecked\": false }, { \"text\": \"Bread\", \"isChecked\": false }",
    );
    let newer = zip(dir.path(), "takeout-newer.zip", &[("Takeout/Keep/Shopping.json", renamed.as_bytes())]);
    let report = connectors::import(&drive, "keep", &newer, "personal", None).unwrap();
    assert_eq!((report.added, report.updated), (0, 1), "{report:?}");
    assert_eq!(files_under(&drive, base).len(), 4);
    let updated = read(&drive, &format!("{base}/Groceries.md"));
    assert!(updated.contains("# Shopping") && updated.contains("- [ ] Bread"), "{updated}");
}

const TASKS: &str = r#"{
  "kind": "tasks#taskLists",
  "items": [
    { "kind": "tasks#tasks", "id": "MTIzNDU2Nzg5", "title": "Fundraising", "updated": "2026-05-12T16:14:00.000Z",
      "items": [
        { "kind": "tasks#task", "id": "t1", "title": "Send the deck to Sarah", "status": "needsAction", "due": "2026-05-15T00:00:00.000Z",
          "notes": "v3, with the new waitlist numbers", "task_type": "PERSONAL_TASK", "created": "2026-05-10T09:00:00.000Z", "updated": "2026-05-12T16:14:00.000Z", "selfLink": "" },
        { "kind": "tasks#task", "id": "t2", "title": "Fix the cap table slide", "parent": "t1", "status": "needsAction", "updated": "2026-05-12T16:14:00.000Z" },
        { "kind": "tasks#task", "id": "t3", "title": "Book flights to SF", "status": "completed", "completed": "2026-05-10T12:00:00.000Z",
          "links": [{ "type": "email", "description": "Flight options", "link": "https://mail.google.com/mail/#all/abc" }] }
      ] },
    { "kind": "tasks#tasks", "id": "OTg3NjU0MzIx", "title": "My Tasks", "updated": "2026-05-01T08:00:00.000Z", "items": [] }
  ]
}"#;

#[test]
fn a_tasks_takeout_becomes_one_list_per_document_with_done_tasks_marked() {
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "takeout-tasks.zip", &[("Takeout/Tasks/Tasks.json", TASKS.as_bytes())]);
    let report = connectors::import(&drive, "google-tasks", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    assert_eq!(
        files_under(&drive, "/personal/tasks/me"),
        ["/personal/tasks/me/Fundraising.md", "/personal/tasks/me/My Tasks.md"]
    );
    let list = read(&drive, "/personal/tasks/me/Fundraising.md");
    assert!(
        list.contains("## To do\n\n- [ ] Send the deck to Sarah · due 15 May 2026\n  v3, with the new waitlist numbers\n  - [ ] Fix the cap table slide\n"),
        "{list}"
    );
    let done = local_day("2026-05-10T12:00:00.000Z");
    assert!(
        list.contains(&format!(
            "## Done\n\n- [x] Book flights to SF · done {done} · [Flight options](https://mail.google.com/mail/#all/abc)"
        )),
        "{list}"
    );
    assert_eq!(grep_files(&drive, "cap table"), ["/personal/tasks/me/Fundraising.md"]);
    let again = connectors::import(&drive, "google-tasks", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");

    // A renamed list keeps its file.
    let renamed = TASKS.replace("\"Fundraising\"", "\"Seed round\"");
    let newer = zip(dir.path(), "takeout-tasks-2.zip", &[("Takeout/Tasks/Tasks.json", renamed.as_bytes())]);
    connectors::import(&drive, "google-tasks", &newer, "personal", None).unwrap();
    assert_eq!(files_under(&drive, "/personal/tasks/me").len(), 2);
    assert!(read(&drive, "/personal/tasks/me/Fundraising.md").contains("# Seed round"));
}

const SAVED_PLACES: &str = r#"{ "type": "FeatureCollection", "features": [
  { "geometry": { "coordinates": [-122.4241, 37.7764], "type": "Point" },
    "properties": { "date": "2026-05-12T16:14:00Z", "google_maps_url": "http://maps.google.com/?cid=1234567890",
      "location": { "address": "315 Linden St, San Francisco, CA 94102, United States", "name": "Blue Bottle Coffee", "country_code": "US" },
      "Comment": "Where we met Sarah" }, "type": "Feature" },
  { "geometry": { "coordinates": [0, 0], "type": "Point" },
    "properties": { "date": "2026-05-13T10:00:00Z", "google_maps_url": "http://maps.google.com/?q=Dolores+Park",
      "location": { "name": "Dolores Park" } }, "type": "Feature" }
] }"#;

const REVIEWS: &str = r#"{ "type": "FeatureCollection", "features": [
  { "geometry": { "coordinates": [-122.4194, 37.7612], "type": "Point" },
    "properties": { "date": "2026-05-20T18:00:00Z", "five_star_rating_published": 4, "google_maps_url": "https://www.google.com/maps/place//data=!4m2!3m1!1s0x1",
      "location": { "address": "600 Guerrero St, San Francisco, CA", "name": "Tartine Bakery", "country_code": "US" },
      "review_text_published": "Morning buns are worth the queue.\nCome early." }, "type": "Feature" }
] }"#;

#[test]
fn a_maps_takeout_files_saved_places_lists_labels_and_reviews() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "takeout-maps.zip",
        &[
            ("Takeout/Maps (your places)/Saved Places.json", SAVED_PLACES.as_bytes()),
            ("Takeout/Maps (your places)/Reviews.json", REVIEWS.as_bytes()),
            (
                "Takeout/Saved/Want to go.csv",
                b"Title,Note,URL,Tags,Comment\n,,,,\nTartine Bakery,Get the morning bun,https://www.google.com/maps/place/Tartine+Bakery/data=!4m2,,\n",
            ),
            (
                "Takeout/Maps/My labeled places/Labeled places.json",
                br#"{ "type": "FeatureCollection", "features": [{ "geometry": { "coordinates": [-122.39, 37.79], "type": "Point" },
                    "properties": { "name": "Office", "address": "1 Market St, San Francisco, CA" }, "type": "Feature" }] }"#,
            ),
            ("Takeout/Google Play Store/Reviews.json", br#"[{ "review": { "title": "Not a place" } }]"#),
        ],
    );
    let report = connectors::import(&drive, "google-maps", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/maps/me";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/labeled places.md"),
            format!("{base}/lists/Want to go.md"),
            format!("{base}/reviews.md"),
            format!("{base}/saved places.md"),
        ]
    );
    let saved = read(&drive, &format!("{base}/saved places.md"));
    let day = local_day("2026-05-12T16:14:00Z");
    assert!(
        saved.contains(&format!("- [Blue Bottle Coffee](http://maps.google.com/?cid=1234567890) — 315 Linden St, San Francisco, CA 94102, United States · saved {day} · Where we met Sarah")),
        "{saved}"
    );
    assert!(saved.contains("- [Dolores Park](http://maps.google.com/?q=Dolores+Park)"), "{saved}");
    let reviews = read(&drive, &format!("{base}/reviews.md"));
    assert!(
        reviews.contains("★★★★☆ (4/5)") && reviews.contains("\n  Morning buns are worth the queue.\n  Come early."),
        "{reviews}"
    );
    assert!(read(&drive, &format!("{base}/lists/Want to go.md")).contains("[Tartine Bakery]("));
    assert!(read(&drive, &format!("{base}/labeled places.md")).contains("Office"));

    assert_eq!(grep_files(&drive, "morning bun").len(), 2, "the list and the review");
    let again = connectors::import(&drive, "google-maps", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

const HISTORY: &str = r#"{ "Browser History": [
  { "favicon_url": "https://www.ycombinator.com/favicon.ico", "page_transition": "LINK", "title": "Startup School",
    "ptoken": {}, "url": "https://www.ycombinator.com/library", "client_id": "Zm9v", "time_usec": 1778602440123456 },
  { "page_transition": "RELOAD", "title": "Startup School", "url": "https://www.ycombinator.com/library", "client_id": "Zm9v", "time_usec": 1778602450000000 },
  { "page_transition": "TYPED", "title": "New Tab", "url": "chrome://newtab/", "client_id": "Zm9v", "time_usec": 1778602460000000 },
  { "page_transition": "TYPED", "title": "Carta | Cap table management", "url": "https://carta.com/", "client_id": "Zm9v", "time_usec": 1781107200000000 }
] }"#;

#[test]
fn a_chrome_takeout_becomes_monthly_browsing_history() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "takeout-chrome.zip",
        &[
            ("Takeout/Chrome/History.json", HISTORY.as_bytes()),
            (
                "Takeout/Chrome/Bookmarks.html",
                b"<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<TITLE>Bookmarks</TITLE>\n<H1>Bookmarks</H1>\n<DL><p>\n<DT><A HREF=\"https://www.ycombinator.com/safe\" ADD_DATE=\"1778602440\">SAFE documents</A>\n</DL><p>\n",
            ),
            ("Takeout/Chrome/Extensions.json", br#"{ "Extensions": [] }"#),
        ],
    );
    let report = connectors::import(&drive, "chrome", &export, "personal", None).unwrap();
    // Bookmarks go to the bookmarks importer; anything it says is marked as its own.
    assert!(report.warnings.iter().all(|w| w.starts_with("Bookmarks: ")), "{report:?}");
    let base = "/personal/chrome/me/history";
    assert_eq!(files_under(&drive, base), [format!("{base}/2026-05.md"), format!("{base}/2026-06.md")]);
    let may = read(&drive, &format!("{base}/2026-05.md"));
    assert!(
        may.contains("entries: 1")
            && may.contains("[Startup School](https://www.ycombinator.com/library) · ycombinator.com"),
        "{may}"
    );
    assert!(!may.contains("newtab"), "{may}");
    assert_eq!(grep_files(&drive, "cap table"), [format!("{base}/2026-06.md")]);
    let again = connectors::import(&drive, "chrome", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

const WORK_CALENDAR: &str = "BEGIN:VCALENDAR\r\nPRODID:-//Google Inc//Google Calendar 70.9054//EN\r\nVERSION:2.0\r\n\
CALSCALE:GREGORIAN\r\nMETHOD:PUBLISH\r\nX-WR-CALNAME:Work\r\nX-WR-TIMEZONE:America/Los_Angeles\r\n\
BEGIN:VTIMEZONE\r\nTZID:America/Los_Angeles\r\nX-LIC-LOCATION:America/Los_Angeles\r\nBEGIN:DAYLIGHT\r\n\
TZOFFSETFROM:-0800\r\nTZOFFSETTO:-0700\r\nTZNAME:PDT\r\nDTSTART:19700308T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU\r\n\
END:DAYLIGHT\r\nBEGIN:STANDARD\r\nTZOFFSETFROM:-0700\r\nTZOFFSETTO:-0800\r\nTZNAME:PST\r\nDTSTART:19701101T020000\r\n\
RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nDTSTART:20260512T163000Z\r\nDTEND:20260512T173000Z\r\nDTSTAMP:20261003T000000Z\r\n\
ORGANIZER;CN=Alex Morgan:mailto:alex@gmail.com\r\nUID:seed-coffee@google.com\r\n\
ATTENDEE;CUTYPE=INDIVIDUAL;ROLE=REQ-PARTICIPANT;PARTSTAT=ACCEPTED;CN=Sarah Chen;X-NUM-GUESTS=0:mailto:sarah@\r\n northstar.vc\r\n\
ATTENDEE;CUTYPE=INDIVIDUAL;ROLE=REQ-PARTICIPANT;PARTSTAT=ACCEPTED;CN=Alex Morgan;X-NUM-GUESTS=0:mailto:alex@gmail.com\r\n\
CREATED:20260501T120000Z\r\nDESCRIPTION:Talk about the seed round\\, pro rata and the board seat.\\nBring the de\r\n ck.\r\n\
LAST-MODIFIED:20260501T120000Z\r\nLOCATION:Blue Bottle Coffee\\, 315 Linden St\\, San Francisco\r\nSEQUENCE:0\r\n\
STATUS:CONFIRMED\r\nSUMMARY:Seed round coffee with Sarah\r\nTRANSP:OPAQUE\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\n\
DESCRIPTION:This is an event reminder\r\nTRIGGER:-P0DT0H10M0S\r\nEND:VALARM\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nDTSTART;TZID=America/Los_Angeles:20260504T100000\r\nDTEND;TZID=America/Los_Angeles:20260504T103000\r\n\
RRULE:FREQ=WEEKLY;BYDAY=MO\r\nUID:standup@google.com\r\nSUMMARY:Team standup\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nDTSTART;TZID=America/Los_Angeles:20260519T110000\r\nDTEND;TZID=America/Los_Angeles:20260519T113000\r\n\
RECURRENCE-ID;TZID=America/Los_Angeles:20260518T100000\r\nUID:standup@google.com\r\nSUMMARY:Team standup (moved for the offsite prep)\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20260528\r\nDTEND;VALUE=DATE:20260530\r\nUID:offsite@google.com\r\n\
SUMMARY:Company offsite\r\nLOCATION:Half Moon Bay\r\nSTATUS:CONFIRMED\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

const FAMILY_CALENDAR: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Apple Inc.//macOS 16.0//EN\r\n\
BEGIN:VEVENT\r\nUID:B1C2D3E4-0000-4000-8000-000000000001\r\nDTSTART;VALUE=DATE:20260614\r\nSUMMARY:Mum's birthday\r\n\
RRULE:FREQ=YEARLY\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

#[test]
fn ics_files_become_monthly_calendars_and_updates_replace_events() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "alex@gmail.com.ical.zip",
        &[
            ("Work_abc123@group.calendar.google.com.ics", WORK_CALENDAR.as_bytes()),
            ("Family.ics", FAMILY_CALENDAR.as_bytes()),
        ],
    );
    let report = connectors::import(&drive, "calendar", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/calendar/me";
    assert_eq!(files_under(&drive, base), [format!("{base}/Family/2026-06.md"), format!("{base}/Work/2026-05.md")]);
    let may = read(&drive, &format!("{base}/Work/2026-05.md"));
    assert!(may.contains("# Work — May 2026") && may.contains("entries: 4"), "{may}");
    assert!(
        may.contains("**Seed round coffee with Sarah** (until ") && may.contains(" · at Blue Bottle Coffee, 315 Linden St, San Francisco · with Sarah Chen, Alex Morgan · organised by Alex Morgan"),
        "{may}"
    );
    assert!(may.contains("— Talk about the seed round, pro rata and the board seat. Bring the deck."), "{may}");
    assert!(may.contains("**Team standup** (until ") && may.contains("· repeats weekly on Monday"), "{may}");
    assert!(
        may.contains("**Team standup (moved for the offsite prep)** (until ") && may.contains("· changed occurrence"),
        "{may}"
    );
    assert!(may.contains("**Company offsite** · all day, until Friday 29 May · at Half Moon Bay"), "{may}");
    assert!(!may.contains("event reminder"), "reminders aren't events: {may}");
    assert!(
        read(&drive, &format!("{base}/Family/2026-06.md")).contains("**Mum's birthday** · all day · repeats yearly")
    );

    assert_eq!(grep_files(&drive, "pro rata"), [format!("{base}/Work/2026-05.md")]);
    let again = connectors::import(&drive, "calendar", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");

    // A newer export: the coffee was renamed and the offsite cancelled. Both replace what was there.
    let newer_ics =
        WORK_CALENDAR.replace("SUMMARY:Seed round coffee with Sarah", "SUMMARY:Seed round coffee at Tartine").replace(
            "SUMMARY:Company offsite\r\nLOCATION:Half Moon Bay\r\nSTATUS:CONFIRMED",
            "SUMMARY:Company offsite\r\nLOCATION:Half Moon Bay\r\nSTATUS:CANCELLED",
        );
    let newer = zip(dir.path(), "work.zip", &[("Work.ics", newer_ics.as_bytes())]);
    let report = connectors::import(&drive, "calendar", &newer, "personal", None).unwrap();
    assert_eq!((report.added, report.updated), (0, 1), "{report:?}");
    let may = read(&drive, &format!("{base}/Work/2026-05.md"));
    assert!(may.contains("entries: 4") && may.contains("Seed round coffee at Tartine"), "{may}");
    assert!(
        !may.contains("Seed round coffee with Sarah")
            && may.contains("**Company offsite** · all day, until Friday 29 May · cancelled"),
        "{may}"
    );
}

/// A calendar as Google's export writes it: `name` is its X-WR-CALNAME, and `events` its VEVENTs.
fn google_ics(name: &str, events: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nPRODID:-//Google Inc//Google Calendar 70.9054//EN\r\nVERSION:2.0\r\nX-WR-CALNAME:{name}\r\n{events}END:VCALENDAR\r\n"
    )
}

const LUNCH: &str = "BEGIN:VEVENT\r\nUID:lunch@google.com\r\nDTSTART:20260512T120000Z\r\nDTEND:20260512T130000Z\r\n\
SUMMARY:Lunch\r\nEND:VEVENT\r\n";

/// Two invitations alex@gmail.com answered, and one alex sent.
const INVITES: &str = "BEGIN:VEVENT\r\nUID:pitch@x\r\nDTSTART:20260512T160000Z\r\nSUMMARY:Pitch practice\r\n\
ORGANIZER;CN=Sarah Chen:mailto:sarah@northstar.vc\r\nATTENDEE;PARTSTAT=ACCEPTED;CN=Sarah Chen:mailto:sarah@northstar.vc\r\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:alex@gmail.com\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:board@x\r\nDTSTART:20260513T160000Z\r\nSUMMARY:Board prep\r\nORGANIZER:mailto:bob@example.com\r\n\
ATTENDEE;PARTSTAT=DECLINED:mailto:alex@gmail.com\r\nATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:sarah@northstar.vc\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:dinner@x\r\nDTSTART:20260514T190000Z\r\nSUMMARY:Dinner\r\nORGANIZER:mailto:alex@gmail.com\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:priya@example.com\r\nEND:VEVENT\r\n";

fn connect_google_calendar(drive: &Drive, account: &str) {
    let mut config = drive.config().unwrap();
    config.connections.push(savant_core::Connection {
        provider: "google".into(),
        account: account.into(),
        vault: "personal".into(),
        services: vec!["gmail".into(), "calendar".into()],
        since: None,
        last_sync: None,
        live: Vec::new(),
        recent_days: None,
    });
    drive.save_config(&config).unwrap();
}

#[test]
fn a_google_calendar_export_is_filed_under_the_account_it_names() {
    let (dir, drive) = new_drive();
    // Google's export: the main calendar is named after the address (and so is its file).
    let main = google_ics("alex@gmail.com", LUNCH);
    let work = google_ics(
        "Work",
        WORK_CALENDAR
            .split_once("BEGIN:VEVENT")
            .map(|(_, e)| format!("BEGIN:VEVENT{e}"))
            .unwrap()
            .trim_end_matches("END:VCALENDAR\r\n"),
    );
    let export = zip(
        dir.path(),
        "export.zip",
        &[("alex@gmail.com.ics", main.as_bytes()), ("Work_abc123@group.calendar.google.com.ics", work.as_bytes())],
    );
    connectors::import(&drive, "calendar", &export, "personal", None).unwrap();
    let base = "/personal/calendar/alex@gmail.com";
    assert_eq!(
        files_under(&drive, base),
        [format!("{base}/Work/2026-05.md"), format!("{base}/alex@gmail.com/2026-05.md")]
    );

    // An account given always wins.
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "export.zip", &[("alex@gmail.com.ics", main.as_bytes())]);
    connectors::import(&drive, "calendar", &export, "personal", Some("alex.work@gmail.com")).unwrap();
    assert_eq!(
        files_under(&drive, "/personal/calendar"),
        ["/personal/calendar/alex.work@gmail.com/alex@gmail.com/2026-05.md"]
    );

    // Two calendars named after different addresses don't say whose the export is.
    let (dir, drive) = new_drive();
    let bob = google_ics("bob@example.com", LUNCH);
    let export = zip(dir.path(), "export.zip", &[("a.ics", main.as_bytes()), ("b.ics", bob.as_bytes())]);
    connectors::import(&drive, "calendar", &export, "personal", None).unwrap();
    assert!(files_under(&drive, "/personal/calendar").iter().all(|f| f.starts_with("/personal/calendar/me/")));
}

#[test]
fn a_google_calendar_export_joins_the_one_google_account_with_calendar() {
    let (dir, drive) = new_drive();
    connect_google_calendar(&drive, "alex@gmail.com");
    let file = dir.path().join("Work.ics");
    std::fs::write(&file, google_ics("Work", LUNCH)).unwrap();
    connectors::import(&drive, "calendar", &file, "personal", None).unwrap();
    assert_eq!(files_under(&drive, "/personal/calendar"), ["/personal/calendar/alex@gmail.com/Work/2026-05.md"]);

    // With two such accounts it can't tell, so it stays apart.
    let (dir, drive) = new_drive();
    connect_google_calendar(&drive, "alex@gmail.com");
    connect_google_calendar(&drive, "alex@savant.ai");
    let file = dir.path().join("Work.ics");
    std::fs::write(&file, google_ics("Work", LUNCH)).unwrap();
    connectors::import(&drive, "calendar", &file, "personal", None).unwrap();
    assert_eq!(files_under(&drive, "/personal/calendar"), ["/personal/calendar/me/Work/2026-05.md"]);

    // Nor does an Apple Calendar export join a Google account.
    let (dir, drive) = new_drive();
    connect_google_calendar(&drive, "alex@gmail.com");
    let file = dir.path().join("Family.ics");
    std::fs::write(&file, FAMILY_CALENDAR).unwrap();
    connectors::import(&drive, "calendar", &file, "personal", None).unwrap();
    assert_eq!(files_under(&drive, "/personal/calendar"), ["/personal/calendar/me/Family/2026-06.md"]);
}

/// Invitations kai@company.com answered, on a shared work calendar ("Team", not named after anyone).
const TEAM_INVITES: &str = "BEGIN:VEVENT\r\nUID:a@google.com\r\nDTSTART:20260512T120000Z\r\nDTEND:20260512T123000Z\r\n\
SUMMARY:Pricing review\r\nORGANIZER;CN=Sam:mailto:sam@company.com\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:kai@company.com\r\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:sam@company.com\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:b@google.com\r\n\
DTSTART:20260513T120000Z\r\nDTEND:20260513T123000Z\r\nSUMMARY:Board prep\r\nORGANIZER;CN=Kim:mailto:kim@company.com\r\n\
ATTENDEE;PARTSTAT=TENTATIVE:mailto:kai@company.com\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:kim@company.com\r\nEND:VEVENT\r\n";

#[test]
fn a_google_calendar_export_only_joins_the_connected_account_in_its_vault_when_its_events_agree() {
    // The one Google account with Calendar is in the personal vault.
    let (dir, drive) = new_drive();
    connect_google_calendar(&drive, "alex@gmail.com");
    let file = dir.path().join("Team_c_abc123@group.calendar.google.com.ics");
    std::fs::write(&file, google_ics("Team", TEAM_INVITES)).unwrap();

    // Imported into another vault: not the connection's, and the events say whose it is.
    connectors::import(&drive, "calendar", &file, "work", None).unwrap();
    assert_eq!(files_under(&drive, "/work/calendar"), ["/work/calendar/kai@company.com/Team/2026-05.md"]);

    // Into the connection's vault, the events still say it's someone else's.
    connectors::import(&drive, "calendar", &file, "personal", None).unwrap();
    assert_eq!(files_under(&drive, "/personal/calendar"), ["/personal/calendar/kai@company.com/Team/2026-05.md"]);

    // And without anything in the events to go by, another vault's connection isn't used.
    let lunch = dir.path().join("Lunch.ics");
    std::fs::write(&lunch, google_ics("Lunch", LUNCH)).unwrap();
    connectors::import(&drive, "calendar", &lunch, "work", None).unwrap();
    assert!(drive.root().join("work/calendar/me/Lunch/2026-05.md").is_file());
    assert!(!drive.root().join("work/calendar/alex@gmail.com").exists());
}

#[test]
fn a_calendar_history_saved_before_its_key_changed_keeps_its_events() {
    let (dir, drive) = new_drive();
    let folder = savant_core::VPath::parse("/personal/calendar/me/Work").unwrap();
    let at = |d: u32| chrono::Utc.with_ymd_and_hms(2026, 5, d, 12, 0, 0).single().unwrap();
    // What the previous version saved: the history keyed with the names joined by spaces.
    let mut old = Ledger::new("calendar personal me Work").with_moves();
    old.add(at(4), "standup@x", "**Standup**");
    old.add(at(20), "offsite@x", "**Offsite**");
    old.write(&drive, &folder, "Work", "Calendar", &mut Report::default()).unwrap();

    // An .ics of the same calendar with one more May event: the earlier ones stay.
    let ics = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Work\r\nBEGIN:VEVENT\r\nUID:review@x\r\nDTSTART:20260512T120000Z\r\n\
DTEND:20260512T123000Z\r\nSUMMARY:Design review\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let file = dir.path().join("Work.ics");
    std::fs::write(&file, ics).unwrap();
    connectors::import(&drive, "calendar", &file, "personal", Some("me")).unwrap();
    let may = read(&drive, "/personal/calendar/me/Work/2026-05.md");
    assert!(
        may.contains("**Standup**") && may.contains("**Offsite**") && may.contains("Design review"),
        "the month lost the events saved before: {may}"
    );
    assert!(may.contains("entries: 3"), "{may}");
}

#[test]
fn a_calendar_owner_is_the_one_on_every_invitation_who_answered_them() {
    let (dir, drive) = new_drive();
    let ics = format!(
        "BEGIN:VCALENDAR\r\nPRODID:-//Apple Inc.//macOS 16.0//EN\r\nX-WR-CALNAME:Home\r\n{INVITES}{LUNCH}END:VCALENDAR\r\n"
    );
    let file = dir.path().join("Home.ics");
    std::fs::write(&file, &ics).unwrap();
    connectors::import(&drive, "calendar", &file, "personal", None).unwrap();
    assert_eq!(files_under(&drive, "/personal/calendar"), ["/personal/calendar/alex@gmail.com/Home/2026-05.md"]);

    // Someone who's on every event but never answered an invitation (they sent them all) isn't
    // taken for the owner: this could be their calendar, shared.
    let (dir, drive) = new_drive();
    let shared = "BEGIN:VEVENT\r\nUID:a@x\r\nDTSTART:20260512T160000Z\r\nSUMMARY:Office hours\r\nORGANIZER:mailto:bob@example.com\r\n\
ATTENDEE;PARTSTAT=ACCEPTED:mailto:bob@example.com\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:b@x\r\nDTSTART:20260513T160000Z\r\n\
SUMMARY:Office hours\r\nORGANIZER:mailto:bob@example.com\r\nATTENDEE;PARTSTAT=ACCEPTED:mailto:sarah@northstar.vc\r\nEND:VEVENT\r\n";
    let file = dir.path().join("Bob.ics");
    std::fs::write(&file, format!("BEGIN:VCALENDAR\r\nX-WR-CALNAME:Bob\r\n{shared}END:VCALENDAR\r\n")).unwrap();
    connectors::import(&drive, "calendar", &file, "personal", None).unwrap();
    assert_eq!(files_under(&drive, "/personal/calendar"), ["/personal/calendar/me/Bob/2026-05.md"]);
}

#[test]
fn a_repeating_event_is_keyed_by_its_first_occurrence_and_a_change_to_that_date_replaces_it() {
    let (dir, drive) = new_drive();
    // The first standup moved to another month (that's the export's order too: the change first).
    let events = "BEGIN:VEVENT\r\nUID:standup@google.com\r\nRECURRENCE-ID:20260427T170000Z\r\nDTSTART:20260501T170000Z\r\n\
SUMMARY:Standup (moved)\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:standup@google.com\r\nDTSTART:20260427T170000Z\r\n\
RRULE:FREQ=WEEKLY;BYDAY=MO\r\nSUMMARY:Standup\r\nEND:VEVENT\r\n";
    let file = dir.path().join("Work.ics");
    std::fs::write(&file, google_ics("Work", events)).unwrap();
    connectors::import(&drive, "calendar", &file, "personal", Some("alex@gmail.com")).unwrap();
    let base = "/personal/calendar/alex@gmail.com/Work";
    assert_eq!(files_under(&drive, base), [format!("{base}/2026-05.md")], "the moved first date is the only line");
    let may = read(&drive, &format!("{base}/2026-05.md"));
    assert!(may.contains("**Standup (moved)**") && may.contains("entries: 1"), "{may}");
}

#[test]
fn a_hostile_event_or_time_zone_does_not_stop_the_import() {
    let (dir, drive) = new_drive();
    let ics = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Work\r\nBEGIN:VTIMEZONE\r\nTZID:Nowhere\r\nBEGIN:DAYLIGHT\r\nTZOFFSETFROM:-0800\r\n\
TZOFFSETTO:-0700\r\nDTSTART:19700308T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-2147483648SU\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nUID:a@x\r\nDTSTART:20260512T160000Z\r\nDURATION:P9999999999999W\r\nSUMMARY:Forever\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:b@x\r\nDTSTART:20260513T160000Z\r\nDURATION:PT9223372036854775S\r\nSUMMARY:Longer\r\nEND:VEVENT\r\n\
BEGIN:VEVENT\r\nUID:c@x\r\nDTSTART;TZID=Nowhere:20260514T090000\r\nDURATION:PT1H\r\nSUMMARY:Standup\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let file = dir.path().join("Work.ics");
    std::fs::write(&file, ics).unwrap();
    connectors::import(&drive, "calendar", &file, "personal", None).unwrap();
    let may = read(&drive, "/personal/calendar/me/Work/2026-05.md");
    assert!(may.contains("entries: 3") && may.contains("**Forever**") && may.contains("**Standup** (until "), "{may}");
}

const ALL_CONTACTS: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Sarah Chen\r\nN:Chen;Sarah;;;\r\n\
EMAIL;TYPE=INTERNET;TYPE=WORK:sarah@northstar.vc\r\nTEL;TYPE=CELL:+1 415-555-0100\r\n\
ADR;TYPE=WORK:;;1 Market St;San Francisco;CA;94105;US\r\nORG:Northstar Ventures\r\nTITLE:Partner\r\nBDAY:1988-04-12\r\n\
item1.URL:https\\://northstar.vc\r\nitem1.X-ABLabel:\r\nNOTE:Met at demo day. Leads seed rounds in developer\r\n  tools.\r\n\
CATEGORIES:myContacts,Investors\r\nPHOTO:https://lh3.googleusercontent.com/contacts/abc\r\nEND:VCARD\r\n\
BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Priya Patel\r\nN:Patel;Priya;;;\r\nTEL;TYPE=HOME:+44 20 7946 0958\r\nCATEGORIES:myContacts,starred\r\nEND:VCARD\r\n";

const MY_CONTACTS: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Sarah Chen\r\nN:Chen;Sarah;;;\r\n\
EMAIL;TYPE=INTERNET;TYPE=WORK:sarah@northstar.vc\r\nTEL;TYPE=CELL:+1 415-555-0100\r\n\
ADR;TYPE=WORK:;;1 Market St;San Francisco;CA;94105;US\r\nORG:Northstar Ventures\r\nTITLE:Partner\r\nBDAY:1988-04-12\r\n\
item1.URL:https\\://northstar.vc\r\nitem1.X-ABLabel:\r\nNOTE:Met at demo day. Leads seed rounds in developer\r\n  tools.\r\n\
CATEGORIES:myContacts,Investors\r\nPHOTO:https://lh3.googleusercontent.com/contacts/abc\r\nEND:VCARD\r\n";

const PHONE_BACKUP: &[u8] = b"BEGIN:VCARD\r\nVERSION:2.1\r\nN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:M=C3=BCller;J=C3=BCrgen;;;\r\n\
FN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:J=C3=BCrgen M=C3=BCller\r\nTEL;CELL;PREF:+49 151 2345678\r\n\
EMAIL;HOME:juergen@example.de\r\nNOTE;ENCODING=QUOTED-PRINTABLE;CHARSET=ISO-8859-1:Angel investor, M=FCnchen=0D=0A=\r\nKennt Sarah.\r\n\
END:VCARD\r\n";

#[test]
fn vcards_become_one_document_per_person_filed_once() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "takeout-contacts.zip",
        &[
            ("Takeout/Contacts/All Contacts/All Contacts.vcf", ALL_CONTACTS.as_bytes()),
            ("Takeout/Contacts/My Contacts/My Contacts.vcf", MY_CONTACTS.as_bytes()),
            ("Phone backup/contacts.vcf", PHONE_BACKUP),
        ],
    );
    let report = connectors::import(&drive, "contacts", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/contacts/me";
    assert_eq!(
        files_under(&drive, base),
        [format!("{base}/Jürgen Müller.md"), format!("{base}/Priya Patel.md"), format!("{base}/Sarah Chen.md")]
    );
    let sarah = read(&drive, &format!("{base}/Sarah Chen.md"));
    assert!(sarah.contains("emails: [\"sarah@northstar.vc\"]") && sarah.contains("groups: [\"Investors\"]"), "{sarah}");
    assert!(sarah.contains("# Sarah Chen\n\nPartner at Northstar Ventures\n\n- Email (work): sarah@northstar.vc\n- Phone (mobile): +1 415-555-0100\n"), "{sarah}");
    assert!(sarah.contains("- Address (work): 1 Market St, San Francisco, CA 94105, US\n- Website: https://northstar.vc\n- Birthday: 12 April 1988\n"), "{sarah}");
    assert!(sarah.contains("## Notes\n\nMet at demo day. Leads seed rounds in developer tools.\n"), "{sarah}");
    assert!(!sarah.contains("googleusercontent"), "photos are left out");
    assert!(read(&drive, &format!("{base}/Priya Patel.md")).contains("- Groups: Starred"));
    let juergen = read(&drive, &format!("{base}/Jürgen Müller.md"));
    assert!(
        juergen.contains("- Phone (mobile): +49 151 2345678")
            && juergen.contains("Angel investor, München\nKennt Sarah."),
        "{juergen}"
    );

    assert_eq!(grep_files(&drive, "sarah@northstar.vc"), [format!("{base}/Sarah Chen.md")]);
    let again = connectors::import(&drive, "contacts", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");

    // Sarah was promoted: her file is updated in place.
    let promoted = ALL_CONTACTS.replace("TITLE:Partner", "TITLE:General Partner");
    let newer = zip(dir.path(), "contacts-2.zip", &[("contacts.vcf", promoted.as_bytes())]);
    let report = connectors::import(&drive, "contacts", &newer, "personal", None).unwrap();
    assert_eq!((report.added, report.updated), (0, 1), "{report:?}");
    assert!(read(&drive, &format!("{base}/Sarah Chen.md")).contains("General Partner at Northstar Ventures"));
}

fn takeout_mbox() -> String {
    "From 1799111@xxx Tue May 12 16:14:00 +0000 2026\r\nX-GM-THRID: 1799111\r\nX-Gmail-Labels: Inbox,Important\r\n\
Delivered-To: alex@gmail.com\r\nReceived: by 2002:a05:6400::1 with SMTP id x; Tue, 12 May 2026 09:14:00 -0700 (PDT)\r\n\
Message-ID: <seed-1@northstar.vc>\r\nFrom: Sarah Chen <sarah@northstar.vc>\r\nTo: Alex Morgan <alex@gmail.com>\r\n\
Date: Tue, 12 May 2026 09:14:00 -0700\r\nSubject: Seed timing\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n\
Hi Alex, we'd like to lead the seed round.\r\n\r\n\
From 1799112@xxx Tue May 12 18:00:00 +0000 2026\r\nX-GM-THRID: 1799111\r\nX-Gmail-Labels: Sent\r\n\
Message-ID: <seed-2@gmail.com>\r\nFrom: Alex Morgan <alex@gmail.com>\r\nTo: Sarah Chen <sarah@northstar.vc>\r\n\
Date: Tue, 12 May 2026 11:00:00 -0700\r\nSubject: Re: Seed timing\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n\
Great, let's talk Thursday.\r\n"
        .to_owned()
}

const WATCHED: &str = r#"[{ "header": "YouTube", "title": "Watched How to raise a seed round", "titleUrl": "https://www.youtube.com/watch?v=abc123DEF45",
  "subtitles": [{ "name": "Y Combinator", "url": "https://www.youtube.com/channel/UC1" }], "time": "2026-05-12T16:14:00.000Z", "products": ["YouTube"] }]"#;

#[test]
fn a_whole_takeout_files_every_product_under_the_mail_account() {
    let (dir, drive) = new_drive();
    // Takeout comes in parts; the folder they were downloaded to is picked.
    let parts = dir.path().join("Downloads");
    std::fs::create_dir_all(&parts).unwrap();
    let mbox = takeout_mbox();
    zip(
        &parts,
        "takeout-20260601T000000Z-001.zip",
        &[
            ("Takeout/archive_browser.html", b"<html><body>Your account, your data.</body></html>"),
            ("Takeout/Mail/All mail Including Spam and Trash.mbox", mbox.as_bytes()),
            ("Takeout/YouTube and YouTube Music/history/watch-history.json", WATCHED.as_bytes()),
            ("Takeout/Keep/Pitch ideas.json", KEEP_TEXT.as_bytes()),
            ("Takeout/Keep/1b2c3d4e-5f60.jpg", b"\xff\xd8\xff\xe0 photo"),
            ("Takeout/Tasks/Tasks.json", TASKS.as_bytes()),
            (
                "Takeout/My Activity/Gemini Apps/MyActivity.json",
                br#"[{ "header": "Gemini Apps", "title": "Prompted How big should a seed round be?", "time": "2026-05-12T17:00:00.000Z", "products": ["Gemini Apps"] }]"#,
            ),
        ],
    );
    zip(
        &parts,
        "takeout-20260601T000000Z-002.zip",
        &[
            ("Takeout/Calendar/Work.ics", WORK_CALENDAR.as_bytes()),
            ("Takeout/Contacts/All Contacts/All Contacts.vcf", ALL_CONTACTS.as_bytes()),
            ("Takeout/Chrome/History.json", HISTORY.as_bytes()),
            ("Takeout/Maps (your places)/Saved Places.json", SAVED_PLACES.as_bytes()),
            ("Takeout/Google Photos/Photos from 2026/IMG_0001.jpg", b"\xff\xd8\xff\xe0 photo"),
            ("Takeout/Drive/Pitch deck.pdf", b"%PDF-1.4"),
        ],
    );
    let report = connectors::import(&drive, "takeout", &parts, "personal", None).unwrap();
    // What was imported and what wasn't is told as information, not as warnings.
    let info = report.info.join("\n");
    assert!(report.info[0].starts_with("Imported from this Takeout: Gmail, YouTube, "), "{info}");
    assert!(report.info[0].ends_with("Keep, Tasks, Maps, Chrome, Calendar, Contacts, Drive."), "{info}");
    assert!(info.contains("Not imported, Savant can't read these yet: Google Photos."), "{info}");
    // Drive is filed where a live Drive sync files it.
    assert_eq!(files_under(&drive, "/personal/drive"), ["/personal/drive/alex@gmail.com/Pitch deck.pdf"]);
    assert!(report.summary("item", "items").contains("Imported from this Takeout"));

    // Every product under the account the mail was delivered to.
    let account = "alex@gmail.com";
    let messages: Vec<String> = files_under(&drive, &format!("/personal/gmail/{account}"))
        .into_iter()
        .filter(|f| f.ends_with("/message.md"))
        .collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    for expected in [
        format!("/personal/youtube/{account}/watch history/2026-05.md"),
        format!("/personal/keep/{account}/Pitch ideas.md"),
        format!("/personal/keep/{account}/attachments/1b2c3d4e-5f60.jpg"),
        format!("/personal/tasks/{account}/Fundraising.md"),
        format!("/personal/calendar/{account}/Work/2026-05.md"),
        format!("/personal/contacts/{account}/Sarah Chen.md"),
        format!("/personal/chrome/{account}/history/2026-05.md"),
        format!("/personal/maps/{account}/saved places.md"),
    ] {
        let folder = expected.rsplit_once('/').unwrap().0;
        assert!(files_under(&drive, folder).contains(&expected), "{expected} in {:?}", files_under(&drive, folder));
    }

    let found = grep_files(&drive, "seed round");
    for wanted in ["/gmail/", "/youtube/", "/keep/", "/calendar/", "/contacts/"] {
        assert!(found.iter().any(|f| f.contains(wanted)), "{wanted} in {found:?}");
    }
    let again = connectors::import(&drive, "takeout", &parts, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_takeout_with_nothing_savant_reads_says_what_it_has() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "takeout-photos.zip",
        &[
            ("Takeout/archive_browser.html", b"<html></html>"),
            ("Takeout/Google Photos/IMG_0001.jpg", b"jpg"),
            ("Takeout/Fit/Daily activity.csv", b"Date\n"),
        ],
    );
    let err = connectors::import(&drive, "takeout", &export, "personal", None).unwrap_err().to_string();
    assert!(err.contains("can't import yet (Fit, Google Photos)"), "{err}");
}

#[test]
fn the_wrong_export_says_so() {
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "something.zip", &[("notes.txt", b"hello")]);
    for (id, name) in [
        ("takeout", "Google Takeout"),
        ("keep", "Google Keep"),
        ("google-tasks", "Google Tasks"),
        ("google-maps", "Google Maps"),
        ("chrome", "Chrome"),
        ("calendar", "calendar"),
        ("contacts", "contacts"),
    ] {
        let err = connectors::import(&drive, id, &export, "personal", None).unwrap_err().to_string();
        assert!(err.contains(&format!("doesn't look like a {name} export")), "{id}: {err}");
    }
    // A single file works too, and nothing is filed from a file that isn't one.
    write(dir.path(), "empty.ics", b"BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n");
    let report = connectors::import(&drive, "calendar", &dir.path().join("empty.ics"), "personal", None).unwrap();
    assert_eq!(report.added, 0);
    assert!(connectors::import(&drive, "contacts", &dir.path().join("empty.ics"), "nowhere", None).is_err());
}
