#![allow(clippy::unwrap_used)]

mod common;

use std::fs;

use common::{new_drive, p};
use savant_core::activity::{self, Actor, Event, Filter};
use savant_core::{manage, modes};

#[test]
fn owner_changes_record_plain_words_and_the_paths_touched() {
    let (dir, drive) = new_drive();
    let folder = manage::new_folder(&drive, &p("/personal"), "Ideas").unwrap();
    let file = manage::create_file(&drive, &folder, "trip.txt", b"private contents").unwrap();
    let renamed = manage::rename(&drive, &file, "plan.txt").unwrap();
    let moved = manage::move_into(&drive, &renamed, &p("/work")).unwrap();
    let copy = manage::copy_into(&drive, &moved, &folder).unwrap();
    let source = dir.path().join("local.txt");
    fs::write(&source, "private contents").unwrap();
    let added = manage::add_from_computer(&drive, &source, &folder).unwrap();
    modes::set_mode(&drive, &copy, modes::Mode::Archive).unwrap();
    modes::set_mode(&drive, &copy, modes::Mode::Excluded).unwrap();
    modes::set_mode(&drive, &copy, modes::Mode::Active).unwrap();
    let events = activity::recent(&drive, None, 100).unwrap();
    assert_eq!(events.len(), 9);
    assert!(events.iter().all(|event| event.actor == Actor::You && event.error.is_none()));
    assert_eq!(
        events.iter().map(|event| event.tool.as_str()).collect::<Vec<_>>(),
        [
            "new_folder", "create_file", "rename", "move", "copy", "add_file", "storage_mode", "storage_mode",
            "storage_mode",
        ]
    );
    assert_eq!(events[2].paths, [file.to_string(), renamed.to_string()]);
    assert_eq!(events[3].paths, [renamed.to_string(), moved.to_string()]);
    assert_eq!(events[4].paths, [moved.to_string(), copy.to_string()]);
    assert_eq!(events[5].paths, [added.to_string()]);
    assert_eq!(events[6].detail, format!("Archived {copy}"));
    let log = fs::read_to_string(drive.internal_dir().join("activity.jsonl")).unwrap();
    assert!(!log.contains("private contents"));
    assert!(!log.contains(&source.to_string_lossy().to_string()), "local source paths are not logged");
}

#[test]
fn failed_changes_and_no_op_moves_do_not_claim_something_changed() {
    let (_dir, drive) = new_drive();
    let file = manage::create_file(&drive, &p("/personal"), "note.txt", b"text").unwrap();
    manage::rename(&drive, &file, "note.txt").unwrap();
    manage::move_into(&drive, &file, &p("/personal")).unwrap();
    assert!(manage::rename(&drive, &p("/personal/missing"), "new.txt").is_err());
    assert!(modes::set_mode(&drive, &p("/personal/missing"), modes::Mode::Excluded).is_err());
    assert_eq!(activity::recent(&drive, None, 100).unwrap().len(), 1);
}

#[test]
fn old_lines_are_ai_requests_and_broken_lines_do_not_hide_later_events() {
    let (_dir, drive) = new_drive();
    fs::write(drive.internal_dir().join("activity.jsonl"), concat!(
        "{\"at\":\"2026-01-01T12:00:00Z\",\"client\":\"you\",\"tool\":\"ls\",\"detail\":\"ls /\"}\n",
        "broken line\n",
        "{\"at\":\"2026-01-01T12:01:00Z\",\"client\":\"claude\",\"tool\":\"cat\",\"detail\":\"cat /personal/a.txt\",\"paths\":[\"/personal/a.txt\"],\"error\":\"not found\"}\n",
    )).unwrap();
    activity::record(&drive, Event::owner("web_access", "Turned web access on", &[])).unwrap();
    let all = activity::recent_filtered(&drive, Filter::All, None, 100).unwrap();
    assert_eq!(all.events.len(), 3);
    let ai = activity::recent_filtered(&drive, Filter::Ai, None, 100).unwrap();
    assert_eq!(ai.events.len(), 2);
    assert!(ai.events.iter().all(|event| event.actor == Actor::Ai));
    assert!(ai.events[1].paths.is_empty());
    assert_eq!(ai.events[0].error.as_deref(), Some("not found"));
    let owner = activity::recent_filtered(&drive, Filter::You, None, 100).unwrap();
    assert_eq!(owner.events.len(), 1);
    assert_eq!(owner.events[0].detail, "Turned web access on");
    assert_eq!(activity::recent(&drive, Some("you"), 100).unwrap().len(), 1);
}

#[test]
fn paging_keeps_equal_instants_together_and_compares_time_zones() {
    let (_dir, drive) = new_drive();
    for (at, detail) in [
        ("2026-01-01T12:00:00Z", "oldest"),
        ("2026-01-01T13:00:00+01:00", "same instant"),
        ("2026-01-01T11:30:00-01:00", "newest"),
        ("2026-01-01T12:15:00Z", "middle"),
    ] {
        let mut event = Event::new("app", "cat", detail);
        event.at = at.into();
        activity::record(&drive, event).unwrap();
    }
    let first = activity::recent_filtered(&drive, Filter::All, None, 1).unwrap();
    assert_eq!(first.events[0].detail, "newest");
    let second = activity::recent_filtered(&drive, Filter::All, first.before.as_deref(), 1).unwrap();
    assert_eq!(second.events[0].detail, "middle");
    let third = activity::recent_filtered(&drive, Filter::All, second.before.as_deref(), 1).unwrap();
    assert_eq!(third.events.iter().map(|e| e.detail.as_str()).collect::<Vec<_>>(), ["same instant", "oldest"]);
    assert!(third.before.is_none());
    assert!(activity::recent_filtered(&drive, Filter::All, Some("yesterday"), 1).is_err());
    assert!(activity::recent_filtered(&drive, Filter::All, Some("2025-01-01T00:00:00Z"), 1).unwrap().events.is_empty());
    assert_eq!(activity::recent_filtered(&drive, Filter::All, None, 0).unwrap().events.len(), 1);
}

#[test]
fn summaries_cover_seven_days_independently_of_the_filter_and_page() {
    let (_dir, drive) = new_drive();
    for (client, tool, days, error) in [
        ("app", "cat", 1, false),
        ("app", "grep", 2, false),
        ("app", "cat", 3, true),
        ("app", "add_file", 4, false),
        ("app", "cat", 8, false),
        ("app", "find", 1, false),
        ("app", "tally", 1, false),
        ("removed-app", "cat", 1, false),
    ] {
        let mut event = Event::new(client, tool, "request");
        event.at = (chrono::Utc::now() - chrono::Duration::days(days)).to_rfc3339();
        event.paths = if tool == "add_file" || error {
            vec!["/personal/not-shared.txt".into()]
        } else {
            vec!["/personal/shared.txt".into()]
        };
        event.error = error.then(|| "not found".into());
        activity::record(&drive, event).unwrap();
    }
    activity::record(&drive, Event::owner("new_folder", "Created folder", &[&p("/personal/folder")])).unwrap();
    for filter in [Filter::All, Filter::Ai, Filter::You] {
        let page = activity::recent_filtered(&drive, filter, Some("2020-01-01T00:00:00Z"), 1).unwrap();
        assert!(page.events.is_empty());
        assert_eq!(page.summary.len(), 2);
        assert_eq!(page.summary[0].client, "app");
        assert_eq!(page.summary[0].requests, 6);
        assert_eq!(page.summary[0].files_shared, 1);
        assert_eq!(page.summary[1].client, "removed-app");
    }
}

#[test]
fn an_empty_log_has_no_page_and_a_closed_drive_cannot_be_read() {
    let (_dir, drive) = new_drive();
    let page = activity::recent_filtered(&drive, Filter::All, None, 30).unwrap();
    assert!(page.events.is_empty() && page.before.is_none() && page.summary.is_empty());
    activity::record(&drive, Event::new("app", "cat", "private")).unwrap();
    fs::remove_file(drive.internal_dir().join("config.toml")).unwrap();
    assert!(activity::recent_filtered(&drive, Filter::All, None, 30).is_err());
    assert!(activity::recent(&drive, None, 30).is_err());
}

#[test]
fn paging_applies_the_actor_filter_before_choosing_the_boundary() {
    let (_dir, drive) = new_drive();
    for (hour, owner) in [(10, true), (11, false), (12, true), (13, false)] {
        let mut event = if owner {
            Event::owner("web_access", "Turned web access on", &[])
        } else {
            Event::new("app", "cat", "Read file")
        };
        event.at = format!("2026-01-01T{hour}:00:00Z");
        activity::record(&drive, event).unwrap();
    }
    for (filter, first_hour, second_hour) in [(Filter::You, 12, 10), (Filter::Ai, 13, 11)] {
        let first = activity::recent_filtered(&drive, filter, None, 1).unwrap();
        assert_eq!(first.events.len(), 1);
        assert_eq!(first.events[0].at, format!("2026-01-01T{first_hour}:00:00Z"));
        let second = activity::recent_filtered(&drive, filter, first.before.as_deref(), 1).unwrap();
        assert_eq!(second.events.len(), 1);
        assert_eq!(second.events[0].at, format!("2026-01-01T{second_hour}:00:00Z"));
        assert!(second.before.is_none());
    }
}

#[test]
fn repeated_paths_are_listed_once_without_changing_their_order() {
    let (_dir, drive) = new_drive();
    let mut event = Event::new("app", "grep", "Searched");
    event.paths = vec!["/personal/a".into(), "/personal/b".into(), "/personal/a".into()];
    activity::record(&drive, event).unwrap();
    assert_eq!(activity::recent(&drive, None, 1).unwrap()[0].paths, ["/personal/a", "/personal/b"]);
}
