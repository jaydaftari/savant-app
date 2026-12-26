#![allow(clippy::unwrap_used)]

//! Google Calendar, Contacts and YouTube against a fake Google (wiremock): first sync, changes,
//! a sync that changes nothing, an expired sign-in, and one service failing while the others go
//! on. Nothing here talks to the real Google.

use std::io::{Read, Write};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use savant_core::{Connection, Drive, GoogleApp};
use savant_sync::secrets::{MemoryStore, SecretStore, google_key};
use savant_sync::{Endpoints, Syncer};
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ACCOUNT: &str = "alex@gmail.com";

fn drive_with_google(dir: &std::path::Path, services: &[&str]) -> Drive {
    let drive = Drive::init(&dir.join("Savant")).unwrap();
    let mut config = drive.config().unwrap();
    config.google = Some(GoogleApp { client_id: "cid".into(), client_secret: "secret".into() });
    if !services.is_empty() {
        config.connections.push(Connection {
            provider: "google".into(),
            account: ACCOUNT.into(),
            vault: "personal".into(),
            services: services.iter().map(|s| (*s).to_owned()).collect(),
            since: None,
            last_sync: None,
            live: Vec::new(),
            recent_days: None,
        });
    }
    drive.save_config(&config).unwrap();
    drive
}

fn signed_in() -> MemoryStore {
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    secrets
}

async fn mock_token_refresh(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "access_token": "at", "expires_in": 3600 })))
        .mount(server)
        .await;
}

fn get(server_path: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET")).and(path(server_path)).and(header("authorization", "Bearer at"))
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

fn read(drive: &Drive, path: &str) -> String {
    std::fs::read_to_string(drive.root().join(path.trim_start_matches('/'))).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn ignore_progress(_: savant_sync::Progress) {}

// ---------------------------------------------------------------------------------------------
// Calendar

const CAL: &str = "personal/calendar/alex@gmail.com";

async fn mock_calendars(server: &MockServer) {
    get("/calendar/v3/users/me/calendarList")
        .respond_with(ok(json!({ "items": [
            { "id": "primary-cal", "summary": "alex@gmail.com", "primary": true },
            { "id": "work-cal", "summary": "Work" }
        ] })))
        .mount(server)
        .await;
}

fn event(id: &str, title: &str, start: &str, end: &str) -> Value {
    json!({ "id": id, "status": "confirmed", "summary": title,
            "start": { "dateTime": start }, "end": { "dateTime": end } })
}

#[tokio::test]
async fn calendar_events_are_filed_by_month_and_follow_changes() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    mock_calendars(&server).await;
    let mut review = event("e1", "Design review", "2026-05-12T12:00:00Z", "2026-05-12T12:30:00Z");
    review["location"] = json!("Room 4");
    review["attendees"] =
        json!([{ "email": ACCOUNT, "self": true }, { "email": "sarah@northstar.vc", "displayName": "Sarah Chen" }]);
    get("/calendar/v3/calendars/primary-cal/events")
        .and(query_param_is_missing("syncToken"))
        .and(query_param("singleEvents", "true"))
        .respond_with(ok(json!({ "items": [
            review,
            { "id": "e2", "status": "confirmed", "summary": "Lisbon trip", "start": { "date": "2026-05-20" }, "end": { "date": "2026-05-23" } },
            event("e3", "Dentist", "2026-06-10T12:00:00Z", "2026-06-10T13:00:00Z"),
            { "id": "e9", "status": "confirmed", "eventType": "workingLocation", "summary": "Home",
              "start": { "date": "2026-05-12" }, "end": { "date": "2026-05-13" } }
        ], "nextSyncToken": "sync-1" })))
        .expect(1)
        .mount(&server)
        .await;
    get("/calendar/v3/calendars/work-cal/events")
        .and(query_param_is_missing("syncToken"))
        .respond_with(ok(
            json!({ "items": [event("w1", "Board meeting", "2026-05-14T12:00:00Z", "2026-05-14T13:00:00Z")],
            "nextSyncToken": "w-1" }),
        ))
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["calendar"]);
    let secrets = signed_in();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));

    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let calendar = report.outcome("calendar").unwrap().report.clone().unwrap();
    assert_eq!((calendar.added, calendar.updated), (4, 0), "{calendar:?}");
    let may = read(&drive, &format!("{CAL}/alex@gmail.com/2026-05.md"));
    assert!(may.contains("# alex@gmail.com — May 2026"), "{may}");
    assert!(may.contains("· **Design review** · until ") && may.contains(" · Room 4 · with Sarah Chen"), "{may}");
    assert!(may.contains("- **Lisbon trip** · all day, until Fri 22 May"), "all-day events have no time: {may}");
    assert!(!may.contains("Home"), "working-location markers aren't events: {may}");
    assert!(read(&drive, &format!("{CAL}/alex@gmail.com/2026-06.md")).contains("**Dentist**"));
    assert!(read(&drive, &format!("{CAL}/Work/2026-05.md")).contains("**Board meeting**"));
    assert!(report.summary().contains("Google Calendar: 4 new events"), "{}", report.summary());

    // Next time only changes are asked for: one moved to June and renamed, one cancelled, one new.
    // The work calendar's sync point is too old, so it's listed again (nothing new in it).
    server.reset().await;
    mock_token_refresh(&server).await;
    mock_calendars(&server).await;
    get("/calendar/v3/calendars/primary-cal/events")
        .and(query_param("syncToken", "sync-1"))
        .respond_with(ok(json!({ "items": [
            event("e1", "Design review (moved)", "2026-06-05T12:00:00Z", "2026-06-05T12:30:00Z"),
            { "id": "e3", "status": "cancelled" },
            event("e4", "Coffee with Sarah", "2026-05-15T12:00:00Z", "2026-05-15T12:30:00Z")
        ], "nextSyncToken": "sync-2" })))
        .expect(1)
        .mount(&server)
        .await;
    get("/calendar/v3/calendars/work-cal/events")
        .and(query_param("syncToken", "w-1"))
        .respond_with(ResponseTemplate::new(410).set_body_json(
            json!({ "error": { "code": 410, "message": "Sync token is no longer valid, a full sync is required." } }),
        ))
        .expect(1)
        .mount(&server)
        .await;
    get("/calendar/v3/calendars/work-cal/events")
        .and(query_param_is_missing("syncToken"))
        .respond_with(ok(
            json!({ "items": [event("w1", "Board meeting", "2026-05-14T12:00:00Z", "2026-05-14T13:00:00Z")],
            "nextSyncToken": "w-2" }),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let calendar = report.outcome("calendar").unwrap().report.clone().unwrap();
    assert_eq!((calendar.added, calendar.updated, calendar.unchanged), (1, 2, 1), "{calendar:?}");
    let may = read(&drive, &format!("{CAL}/alex@gmail.com/2026-05.md"));
    assert!(!may.contains("Design review"), "a moved event leaves its old month: {may}");
    assert!(may.contains("**Coffee with Sarah**") && may.contains("**Lisbon trip**"), "{may}");
    let june = read(&drive, &format!("{CAL}/alex@gmail.com/2026-06.md"));
    assert!(june.contains("**Design review (moved)**"), "{june}");
    assert!(june.contains("~~**Dentist**~~ · cancelled"), "{june}");
    assert_eq!(june.matches("Dentist").count(), 1, "a cancelled event replaces its line: {june}");

    // Nothing changed since: nothing is rewritten.
    server.reset().await;
    mock_token_refresh(&server).await;
    mock_calendars(&server).await;
    for (id, token) in [("primary-cal", "sync-2"), ("work-cal", "w-2")] {
        get(&format!("/calendar/v3/calendars/{id}/events"))
            .and(query_param("syncToken", token))
            .respond_with(ok(json!({ "items": [], "nextSyncToken": token })))
            .expect(1)
            .mount(&server)
            .await;
    }
    let before =
        (read(&drive, &format!("{CAL}/alex@gmail.com/2026-05.md")), read(&drive, &format!("{CAL}/Work/2026-05.md")));
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let calendar = report.outcome("calendar").unwrap().report.clone().unwrap();
    assert_eq!((calendar.added, calendar.updated, calendar.bytes_written), (0, 0, 0), "{calendar:?}");
    let after =
        (read(&drive, &format!("{CAL}/alex@gmail.com/2026-05.md")), read(&drive, &format!("{CAL}/Work/2026-05.md")));
    assert_eq!(before, after);
}

async fn mock_work_calendar(server: &MockServer) {
    get("/calendar/v3/users/me/calendarList")
        .respond_with(ok(json!({ "items": [{ "id": "work-cal", "summary": "Work" }] })))
        .mount(server)
        .await;
}

/// Puts a folder where a month's document goes, so it can't be written.
fn block(drive: &Drive, month: &str) -> std::path::PathBuf {
    let place = drive.root().join(format!("{CAL}/Work/{month}.md"));
    let _ = std::fs::remove_file(&place);
    std::fs::create_dir_all(&place).unwrap();
    place
}

#[tokio::test]
async fn a_month_that_could_not_be_written_is_filed_in_full_next_time() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    mock_work_calendar(&server).await;
    let lisbon = json!({ "id": "e2", "status": "confirmed", "summary": "Lisbon trip",
        "start": { "date": "2026-05-20" }, "end": { "date": "2026-05-23" } });
    get("/calendar/v3/calendars/work-cal/events")
        .and(query_param_is_missing("syncToken"))
        .respond_with(ok(json!({ "items": [
            event("e1", "Design review", "2026-05-12T12:00:00Z", "2026-05-12T12:30:00Z"),
            lisbon,
            event("e3", "Dentist", "2026-06-10T12:00:00Z", "2026-06-10T13:00:00Z")
        ], "nextSyncToken": "w-1" })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["calendar"]);
    let secrets = signed_in();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));

    // May can't be written: the sync says so, and remembers nothing it didn't file.
    let blocked = block(&drive, "2026-05");
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let calendar = report.outcome("calendar").unwrap().report.clone().unwrap();
    assert!(calendar.warnings.iter().any(|w| w.starts_with("Work: ")), "{calendar:?}");
    std::fs::remove_dir(&blocked).unwrap();
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let may = read(&drive, &format!("{CAL}/Work/2026-05.md"));
    assert!(may.contains("**Design review**") && may.contains("**Lisbon trip**"), "every event is there: {may}");
    assert!(read(&drive, &format!("{CAL}/Work/2026-06.md")).contains("**Dentist**"));

    // A cancellation that couldn't be written is struck through next time.
    get("/calendar/v3/calendars/work-cal/events")
        .and(query_param("syncToken", "w-1"))
        .respond_with(ok(json!({ "items": [{ "id": "e1", "status": "cancelled" }], "nextSyncToken": "w-2" })))
        .mount(&server)
        .await;
    let blocked = block(&drive, "2026-05");
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert!(!report.outcome("calendar").unwrap().report.as_ref().unwrap().warnings.is_empty());
    std::fs::remove_dir(&blocked).unwrap();
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let may = read(&drive, &format!("{CAL}/Work/2026-05.md"));
    assert!(may.contains("~~**Design review**~~ · cancelled") && may.contains("**Lisbon trip**"), "{may}");
    assert_eq!(may.matches("Design review").count(), 1, "{may}");
}

#[tokio::test]
async fn a_cancelled_all_day_event_is_struck_through_without_a_time() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    mock_work_calendar(&server).await;
    get("/calendar/v3/calendars/work-cal/events")
        .and(query_param_is_missing("syncToken"))
        .respond_with(ok(json!({ "items": [{ "id": "h1", "status": "confirmed", "summary": "Memorial Day",
            "start": { "date": "2026-05-25" }, "end": { "date": "2026-05-26" } }], "nextSyncToken": "w-1" })))
        .mount(&server)
        .await;
    get("/calendar/v3/calendars/work-cal/events")
        .and(query_param("syncToken", "w-1"))
        .respond_with(ok(json!({ "items": [{ "id": "h1", "status": "cancelled" }], "nextSyncToken": "w-2" })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["calendar"]);
    let secrets = signed_in();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let may = read(&drive, &format!("{CAL}/Work/2026-05.md"));
    assert!(may.contains("\n- ~~**Memorial Day**~~ · cancelled\n"), "{may}");
    assert!(!may.contains("00:00"), "{may}");
}

/// One occurrence of a weekly standup as live sync gets it (`singleEvents=true`).
fn standup(id: &str, original: &str, start: &str, title: &str) -> Value {
    let end = chrono::DateTime::parse_from_rfc3339(start).unwrap() + chrono::Duration::minutes(15);
    json!({ "id": id, "status": "confirmed", "summary": title, "iCalUID": "standup@google.com",
            "recurringEventId": "standup", "originalStartTime": { "dateTime": original },
            "start": { "dateTime": start }, "end": { "dateTime": end.to_rfc3339() } })
}

#[tokio::test]
async fn a_repeating_event_from_an_ics_import_and_live_sync_is_one_line_per_date() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    mock_work_calendar(&server).await;
    get("/calendar/v3/calendars/work-cal/events")
        .respond_with(ok(json!({ "items": [
            standup("s_0504", "2026-05-04T17:00:00Z", "2026-05-04T17:00:00Z", "Standup"),
            standup("s_0511", "2026-05-11T17:00:00Z", "2026-05-11T17:00:00Z", "Standup"),
            standup("s_0518", "2026-05-18T17:00:00Z", "2026-05-19T18:00:00Z", "Standup (moved)"),
            standup("s_0525", "2026-05-25T17:00:00Z", "2026-05-25T17:00:00Z", "Standup")
        ], "nextSyncToken": "w-1" })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["calendar"]);
    let secrets = signed_in();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    // The same calendar exported as .ics: the series once (at its first date) and the change.
    let ics = "BEGIN:VCALENDAR\r\nPRODID:-//Google Inc//Google Calendar 70.9054//EN\r\nX-WR-CALNAME:Work\r\n\
BEGIN:VEVENT\r\nUID:standup@google.com\r\nDTSTART:20260504T170000Z\r\nDTEND:20260504T171500Z\r\nRRULE:FREQ=WEEKLY;BYDAY=MO\r\n\
SUMMARY:Standup\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:standup@google.com\r\nRECURRENCE-ID:20260518T170000Z\r\n\
DTSTART:20260519T180000Z\r\nDTEND:20260519T181500Z\r\nSUMMARY:Standup (moved)\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let file = dir.path().join("Work.ics");
    std::fs::write(&file, ics).unwrap();
    savant_core::connectors::import(&drive, "calendar", &file, "personal", Some(ACCOUNT)).unwrap();
    let may = read(&drive, &format!("{CAL}/Work/2026-05.md"));
    assert_eq!(may.matches("**Standup").count(), 4, "one line per date: {may}");
    assert!(may.contains("entries: 4") && may.contains("**Standup (moved)**"), "{may}");

    // And live sync again afterwards keeps it that way.
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let after = read(&drive, &format!("{CAL}/Work/2026-05.md"));
    assert_eq!(after.matches("**Standup").count(), 4, "{after}");
}

#[tokio::test]
async fn a_live_calendar_history_saved_before_its_key_changed_survives_the_next_sync() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    mock_work_calendar(&server).await;
    let mut standup = event("e1", "Standup", "2026-05-04T12:00:00Z", "2026-05-04T12:15:00Z");
    standup["iCalUID"] = json!("e1@google.com");
    let mut offsite = event("e2", "Offsite", "2026-05-20T12:00:00Z", "2026-05-20T17:00:00Z");
    offsite["iCalUID"] = json!("e2@google.com");
    get("/calendar/v3/calendars/work-cal/events")
        .and(query_param_is_missing("syncToken"))
        .respond_with(ok(json!({ "items": [standup, offsite], "nextSyncToken": "w-1" })))
        .mount(&server)
        .await;
    let mut review = event("e3", "Design review", "2026-05-12T12:00:00Z", "2026-05-12T12:30:00Z");
    review["iCalUID"] = json!("e3@google.com");
    get("/calendar/v3/calendars/work-cal/events")
        .and(query_param("syncToken", "w-1"))
        .respond_with(ok(json!({ "items": [review], "nextSyncToken": "w-2" })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["calendar"]);
    let secrets = signed_in();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    // Put the month back where the previous version kept it: under the key with the names joined
    // by spaces (its sync state is the same as today's).
    for entry in std::fs::read_dir(drive.state_dir()).unwrap().flatten() {
        if entry.file_name().to_string_lossy().starts_with("ledger calendar personal alex@gmail.com Work ") {
            std::fs::remove_file(entry.path()).unwrap();
        }
    }
    let at = |d: u32| chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 5, d, 12, 0, 0).single().unwrap();
    let mut old = savant_core::ingest::ledger::Ledger::new(format!("calendar personal {ACCOUNT} Work")).with_moves();
    old.add(at(4), "e1@google.com", "**Standup** · until 12:15");
    old.add(at(20), "e2@google.com", "**Offsite** · until 17:00");
    let folder = savant_core::VPath::parse(&format!("/{CAL}/Work")).unwrap();
    old.write(&drive, &folder, "Work", "Google Calendar", &mut savant_core::ingest::Report::default()).unwrap();

    // The next sync brings one new May event: the ones filed before stay.
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let may = read(&drive, &format!("{CAL}/Work/2026-05.md"));
    assert!(
        may.contains("Standup") && may.contains("Offsite") && may.contains("Design review"),
        "the month lost the events filed before: {may}"
    );
    assert!(may.contains("entries: 3"), "{may}");
}

// ---------------------------------------------------------------------------------------------
// Contacts

const PEOPLE: &str = "/v1/people/me/connections";

fn person(id: &str, etag: &str, name: &str, email: &str) -> Value {
    json!({ "resourceName": id, "etag": etag, "names": [{ "displayName": name }],
            "emailAddresses": [{ "value": email, "formattedType": "Work" }] })
}

#[tokio::test]
async fn contacts_become_one_document_each_and_follow_changes() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    get(PEOPLE)
        .and(query_param_is_missing("syncToken"))
        .and(query_param("requestSyncToken", "true"))
        .and(query_param("personFields", "names,emailAddresses,phoneNumbers,organizations,birthdays,biographies,urls"))
        .respond_with(ok(json!({ "connections": [
            person("people/c1", "a1", "Sarah Chen", "sarah@northstar.vc"),
            person("people/c2", "b1", "Bob Li", "bob@example.com"),
            person("people/c3", "c1", "Sarah Chen", "sarah.chen@school.edu")
        ], "nextSyncToken": "ct-1" })))
        .expect(1)
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["contacts"]);
    let secrets = signed_in();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(report.outcome("contacts").unwrap().report.as_ref().unwrap().added, 3);
    let base = "personal/contacts/alex@gmail.com";
    assert!(read(&drive, &format!("{base}/Sarah Chen.md")).contains("emails: [\"sarah@northstar.vc\"]"));
    assert!(
        read(&drive, &format!("{base}/Sarah Chen (2).md")).contains("sarah.chen@school.edu"),
        "two people, one name"
    );
    assert!(read(&drive, &format!("{base}/Bob Li.md")).contains("- Email: bob@example.com (work)"));

    // Changes only: Sarah renamed (her file stays put), Bob deleted (his file stays, marked).
    server.reset().await;
    mock_token_refresh(&server).await;
    let mut renamed = person("people/c1", "a2", "Sarah Chen-Park", "sarah@northstar.vc");
    renamed["phoneNumbers"] = json!([{ "value": "+1 415 555 0100", "formattedType": "Mobile" }]);
    get(PEOPLE)
        .and(query_param("syncToken", "ct-1"))
        .respond_with(ok(json!({ "connections": [
            renamed.clone(),
            { "resourceName": "people/c2", "etag": "b2", "metadata": { "deleted": true } }
        ], "nextSyncToken": "ct-2" })))
        .expect(1)
        .mount(&server)
        .await;
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let contacts = report.outcome("contacts").unwrap().report.clone().unwrap();
    assert_eq!((contacts.added, contacts.updated), (0, 2), "{contacts:?}");
    let sarah = read(&drive, &format!("{base}/Sarah Chen.md"));
    assert!(sarah.contains("# Sarah Chen-Park") && sarah.contains("- Phone: +1 415 555 0100 (mobile)"), "{sarah}");
    let bob = read(&drive, &format!("{base}/Bob Li.md"));
    assert!(bob.starts_with("---\nremoved: \"") && bob.contains("bob@example.com"), "{bob}");

    // The sync token expired (Contacts keeps them a week): everyone is listed again, nothing changes.
    server.reset().await;
    mock_token_refresh(&server).await;
    get(PEOPLE)
        .and(query_param("syncToken", "ct-2"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "error": { "code": 400,
            "message": "Sync token is expired. Clear local cache and retry call without the sync token.",
            "status": "FAILED_PRECONDITION", "details": [{ "reason": "EXPIRED_SYNC_TOKEN" }] } })))
        .expect(1)
        .mount(&server)
        .await;
    get(PEOPLE)
        .and(query_param_is_missing("syncToken"))
        .respond_with(ok(
            json!({ "connections": [renamed, person("people/c3", "c1", "Sarah Chen", "sarah.chen@school.edu")],
            "nextSyncToken": "ct-3" }),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let contacts = report.outcome("contacts").unwrap().report.clone().unwrap();
    assert_eq!((contacts.added, contacts.updated, contacts.unchanged), (0, 0, 2), "{contacts:?}");
    assert_eq!(read(&drive, &format!("{base}/Bob Li.md")), bob, "marked once");
}

// ---------------------------------------------------------------------------------------------
// YouTube

async fn mock_youtube(server: &MockServer, liked_titles: &[&str]) {
    let videos: Vec<Value> = liked_titles
        .iter()
        .enumerate()
        .map(|(i, title)| json!({ "id": format!("vid{i:08}"), "snippet": { "title": title, "channelTitle": "Y Combinator", "channelId": "UCyc" } }))
        .collect();
    let (first, rest) = videos.split_at(1);
    get("/youtube/v3/videos")
        .and(query_param("myRating", "like"))
        .and(query_param_is_missing("pageToken"))
        .respond_with(ok(json!({ "items": first, "nextPageToken": "p2" })))
        .mount(server)
        .await;
    get("/youtube/v3/videos")
        .and(query_param("myRating", "like"))
        .and(query_param("pageToken", "p2"))
        .respond_with(ok(json!({ "items": rest })))
        .mount(server)
        .await;
    get("/youtube/v3/subscriptions")
        .and(query_param("mine", "true"))
        .respond_with(ok(json!({ "items": [
            { "snippet": { "title": "Veritasium", "resourceId": { "channelId": "UCvt" } } },
            { "snippet": { "title": "Acquired", "resourceId": { "channelId": "UCaq" } } }
        ] })))
        .mount(server)
        .await;
    get("/youtube/v3/playlists")
        .and(query_param("mine", "true"))
        .respond_with(ok(
            json!({ "items": [{ "id": "PL1", "snippet": { "title": "Road trip", "description": "For the drive" } }] }),
        ))
        .mount(server)
        .await;
    get("/youtube/v3/playlistItems")
        .and(query_param("playlistId", "PL1"))
        .respond_with(ok(json!({ "items": [{
            "snippet": { "title": "How to raise a seed round", "publishedAt": "2026-05-12T10:00:00Z", "videoOwnerChannelTitle": "Y Combinator" },
            "contentDetails": { "videoId": "abc123DEF45" }
        }] })))
        .mount(server)
        .await;
}

#[tokio::test]
async fn youtube_lists_land_in_the_same_files_as_takeout() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    mock_youtube(&server, &["How to raise a seed round", "Pricing your product"]).await;

    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["youtube"]);
    // A Takeout import filed subscriptions here before; live sync keeps the same file up to date.
    let takeout = dir.path().join("Takeout/YouTube and YouTube Music/subscriptions");
    std::fs::create_dir_all(&takeout).unwrap();
    std::fs::write(
        takeout.join("subscriptions.csv"),
        "Channel Id,Channel Url,Channel Title\nUCvt,http://www.youtube.com/channel/UCvt,Veritasium\n",
    )
    .unwrap();
    savant_core::connectors::import(&drive, "youtube", &dir.path().join("Takeout"), "personal", Some(ACCOUNT)).unwrap();

    let secrets = signed_in();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let youtube = report.outcome("youtube").unwrap().report.clone().unwrap();
    assert_eq!((youtube.added, youtube.updated), (2, 1), "liked and playlist new, subscriptions updated: {youtube:?}");
    let base = "personal/youtube/alex@gmail.com";
    let liked = read(&drive, &format!("{base}/liked videos.md"));
    assert!(liked.contains("- [How to raise a seed round](https://youtu.be/vid00000000) — [Y Combinator](https://www.youtube.com/channel/UCyc)"), "{liked}");
    assert!(liked.contains("Pricing your product"), "every page is read: {liked}");
    let subs = read(&drive, &format!("{base}/subscriptions.md"));
    assert!(
        subs.contains("# YouTube subscriptions\n\n- [Acquired](https://www.youtube.com/channel/UCaq)\n- [Veritasium]"),
        "{subs}"
    );
    let playlist = read(&drive, &format!("{base}/playlists/Road trip.md"));
    assert!(
        playlist
            .contains("- [How to raise a seed round](https://youtu.be/abc123DEF45) — Y Combinator · added 2026-05-12"),
        "{playlist}"
    );

    // Read again with nothing new: nothing is rewritten. Then a new like updates one list.
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let youtube = report.outcome("youtube").unwrap().report.clone().unwrap();
    assert_eq!((youtube.added, youtube.updated, youtube.unchanged), (0, 0, 3), "{youtube:?}");
    server.reset().await;
    mock_token_refresh(&server).await;
    mock_youtube(&server, &["How to raise a seed round", "Pricing your product", "Hiring your first engineer"]).await;
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let youtube = report.outcome("youtube").unwrap().report.clone().unwrap();
    assert_eq!((youtube.added, youtube.updated, youtube.unchanged), (0, 1, 2), "{youtube:?}");
    assert!(read(&drive, &format!("{base}/liked videos.md")).contains("Hiring your first engineer"));
}

async fn mock_youtube_playlists(server: &MockServer, playlists: &[(&str, &str)]) {
    get("/youtube/v3/videos").respond_with(ok(json!({ "items": [] }))).mount(server).await;
    get("/youtube/v3/subscriptions").respond_with(ok(json!({ "items": [] }))).mount(server).await;
    let items: Vec<Value> = playlists
        .iter()
        .map(|(id, title)| json!({ "id": id, "snippet": { "title": title, "description": format!("Playlist {id}") } }))
        .collect();
    get("/youtube/v3/playlists").respond_with(ok(json!({ "items": items }))).mount(server).await;
    get("/youtube/v3/playlistItems").respond_with(ok(json!({ "items": [] }))).mount(server).await;
}

#[tokio::test]
async fn youtube_playlists_whose_names_clean_up_the_same_each_keep_their_own_file() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    mock_youtube_playlists(&server, &[("PL1", "Road/trip"), ("PL2", "Road:trip"), ("PL3", "Road trip (2)")]).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["youtube"]);
    let secrets = signed_in();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let base = "personal/youtube/alex@gmail.com/playlists";
    let files = [("Road trip", "PL1"), ("Road trip (2)", "PL2"), ("Road trip (2) (2)", "PL3")];
    for (file, id) in files {
        assert!(read(&drive, &format!("{base}/{file}.md")).contains(&format!("Playlist {id}")), "{file}");
    }

    // The first one is deleted on YouTube: the others stay where they are.
    server.reset().await;
    mock_token_refresh(&server).await;
    mock_youtube_playlists(&server, &[("PL3", "Road trip (2)"), ("PL2", "Road:trip")]).await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    for (file, id) in &files[1..] {
        assert!(read(&drive, &format!("{base}/{file}.md")).contains(&format!("Playlist {id}")), "{file}");
    }
    assert!(read(&drive, &format!("{base}/Road trip.md")).contains("Playlist PL1"), "the old file is left as it was");
}

// ---------------------------------------------------------------------------------------------
// Failures

#[tokio::test]
async fn one_google_service_failing_does_not_stop_the_others() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    get("/calendar/v3/users/me/calendarList")
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({ "error": { "code": 403,
            "message": "Google Calendar API has not been used in project 123 before or it is disabled." } })))
        .mount(&server)
        .await;
    get(PEOPLE)
        .respond_with(ok(json!({ "connections": [person("people/c1", "a1", "Sarah Chen", "sarah@northstar.vc")], "nextSyncToken": "ct-1" })))
        .mount(&server)
        .await;
    mock_youtube(&server, &["How to raise a seed round"]).await;

    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["calendar", "contacts", "youtube"]);
    let secrets = signed_in();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let calendar = report.outcome("calendar").unwrap();
    assert!(calendar.error.as_deref().unwrap().contains("Calendar API has not been used"), "{calendar:?}");
    assert_eq!(report.outcome("contacts").unwrap().report.as_ref().unwrap().added, 1);
    assert_eq!(report.outcome("youtube").unwrap().report.as_ref().unwrap().added, 3);
    let summary = report.summary();
    assert!(
        summary.contains("Google Calendar: Google said: 403") && summary.contains("Google Contacts: 1 new contact"),
        "{summary}"
    );
    assert!(drive.config().unwrap().connection_for("google", ACCOUNT).unwrap().last_sync.is_some());
}

#[tokio::test]
async fn an_expired_google_sign_in_is_reported_for_the_new_services_too() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(
            json!({ "error": "invalid_grant", "error_description": "Token has been expired or revoked." }),
        ))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["calendar", "contacts", "youtube"]);
    let secrets = signed_in();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let err = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap_err();
    assert!(matches!(err, savant_sync::Error::SignInExpired), "{err}");
    assert_eq!(err.to_string(), "the Google sign-in has expired or was revoked — connect the account again");
    assert!(drive.config().unwrap().connection_for("google", ACCOUNT).unwrap().last_sync.is_none());
}

#[tokio::test]
async fn only_the_google_services_allowed_on_the_consent_page_are_connected() {
    let server = MockServer::start().await;
    let claims = URL_SAFE_NO_PAD.encode(br#"{"email":"alex@gmail.com"}"#);
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .respond_with(ok(json!({
            "access_token": "at", "expires_in": 3600, "refresh_token": "rt-new",
            "scope": "openid email https://www.googleapis.com/auth/calendar.readonly https://www.googleapis.com/auth/youtube.readonly",
            "id_token": format!("header.{claims}.sig"),
        })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &[]);
    let secrets = MemoryStore::default();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let services: Vec<String> = ["calendar", "contacts", "youtube"].iter().map(|s| (*s).to_owned()).collect();
    let connection = syncer
        .connect_google("personal", &services, None, |url| {
            let url = url::Url::parse(url).unwrap();
            let param = |k: &str| url.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned()).unwrap();
            let scope = param("scope");
            for wanted in ["calendar.readonly", "contacts.readonly", "youtube.readonly"] {
                assert!(scope.contains(wanted), "{scope}");
            }
            assert!(!scope.contains("gmail"), "only what was asked for: {scope}");
            let redirect = url::Url::parse(&param("redirect_uri")).unwrap();
            let state = param("state");
            std::thread::spawn(move || {
                let mut stream = std::net::TcpStream::connect(redirect.socket_addrs(|| None).unwrap()[0]).unwrap();
                write!(stream, "GET /?code=the-code&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
                let mut response = String::new();
                stream.read_to_string(&mut response).unwrap();
            });
            Ok(())
        })
        .await
        .unwrap();
    // Contacts was unticked on the consent page.
    assert_eq!(connection.services, ["calendar", "youtube"]);
    assert_eq!(secrets.get(&google_key(ACCOUNT)).unwrap().as_deref(), Some("rt-new"));

    let err = syncer.connect_google("personal", &["photos".into()], None, |_| Ok(())).await.unwrap_err();
    assert!(err.to_string().contains("gmail, drive, calendar, contacts, youtube"), "{err}");
}

#[tokio::test]
async fn an_ics_import_and_live_sync_of_one_calendar_keep_each_event_once() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    get("/calendar/v3/users/me/calendarList")
        .respond_with(ok(json!({ "items": [{ "id": "work-cal", "summary": "Work" }] })))
        .mount(&server)
        .await;
    let mut review = event("e1", "Design review", "2026-05-12T12:00:00Z", "2026-05-12T12:30:00Z");
    review["iCalUID"] = json!("review-1@google.com");
    get("/calendar/v3/calendars/work-cal/events")
        .respond_with(ok(json!({ "items": [review], "nextSyncToken": "w-1" })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["calendar"]);
    let secrets = signed_in();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    // The same calendar exported as .ics (Google Calendar → Export): the same event, and one more.
    let ics = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Work\r\nBEGIN:VEVENT\r\nUID:review-1@google.com\r\nDTSTART:20260512T120000Z\r\n\
DTEND:20260512T123000Z\r\nSUMMARY:Design review\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:offsite-1@google.com\r\n\
DTSTART;VALUE=DATE:20260520\r\nDTEND;VALUE=DATE:20260521\r\nSUMMARY:Team offsite\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let file = dir.path().join("Work.ics");
    std::fs::write(&file, ics).unwrap();
    savant_core::connectors::import(&drive, "calendar", &file, "personal", Some(ACCOUNT)).unwrap();

    let may = read(&drive, &format!("{CAL}/Work/2026-05.md"));
    assert_eq!(may.matches("Design review").count(), 1, "{may}");
    assert!(may.contains("- **Team offsite** · all day") && may.contains("entries: 2"), "{may}");

    // And a live sync after the import keeps both.
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let after = read(&drive, &format!("{CAL}/Work/2026-05.md"));
    assert!(after.contains("Team offsite") && after.matches("Design review").count() == 1, "{after}");
}
