#![allow(clippy::unwrap_used)]

mod common;

use common::{app, new_drive, p, pdf_with_text, write};
use savant_core::ingest::folder::import_folder;
use savant_core::tools::{self, FindOptions, GrepOptions, Kind, TextSource};
use savant_core::{Access, Error};

/// A drive with a startup folder (PDF + notes), a work folder and a personal folder.
fn sample() -> (tempfile::TempDir, savant_core::Drive) {
    let (dir, drive) = new_drive();
    let src = dir.path().join("src");
    write(&src, "startup/Legal/Investor_Agreement.pdf", &pdf_with_text("SIMPLE AGREEMENT FOR FUTURE EQUITY"));
    write(
        &src,
        "startup/Fundraising/notes.md",
        b"# Seed round\nStart talking to seed investors once the prototype works.\n",
    );
    write(&src, "work/Legal/Employment_Agreement.txt", b"Employment agreement between Alex Morgan and Fieldstone.\n");
    write(&src, "personal/Finance/taxes.txt", b"Tax return 2025: seed investors are not involved here.\n");
    for (from, to) in [("startup", "/startup/drive"), ("work", "/work/drive"), ("personal", "/personal/local")] {
        let report = import_folder(&drive, &src.join(from), &p(to)).unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    }
    (dir, drive)
}

#[test]
fn grep_finds_words_inside_a_pdf_and_points_at_the_original() {
    let (_dir, drive) = sample();
    let result = tools::grep(&drive, &Access::Owner, &GrepOptions::new("future equity")).unwrap();
    assert_eq!(result.files(), [&p("/startup/drive/Legal/Investor_Agreement.pdf")]);
    let cat = tools::cat(&drive, &Access::Owner, &p("/startup/drive/Legal/Investor_Agreement.pdf"), 1, 0).unwrap();
    assert_eq!(cat.source, TextSource::Extracted);
    assert!(cat.lines.join("\n").contains("SIMPLE AGREEMENT FOR FUTURE EQUITY"));
}

#[test]
fn smart_case_and_regex_work_like_ripgrep() {
    let (_dir, drive) = sample();
    let lower = tools::grep(&drive, &Access::Owner, &GrepOptions::new("seed investors")).unwrap();
    assert_eq!(lower.files_matched, 2);
    let capital = tools::grep(&drive, &Access::Owner, &GrepOptions::new("Seed round")).unwrap();
    assert_eq!(capital.files_matched, 1);
    let mut regex = GrepOptions::new(r"Employ\w+ agreement");
    regex.regex = true;
    assert_eq!(tools::grep(&drive, &Access::Owner, &regex).unwrap().files_matched, 1);
}

#[test]
fn an_app_only_finds_text_in_folders_it_is_allowed() {
    let (_dir, drive) = sample();
    let claude = app(&drive, "claude-desktop", &["/startup"], &[]);
    let result = tools::grep(&drive, &claude, &GrepOptions::new("seed investors")).unwrap();
    assert_eq!(result.files(), [&p("/startup/drive/Fundraising/notes.md")]);
}

#[test]
fn hidden_folders_do_not_exist_for_an_app() {
    let (_dir, drive) = sample();
    let claude = app(&drive, "claude-desktop", &["/startup"], &[]);
    let names: Vec<_> = tools::ls(&drive, &claude, &p("/")).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["startup"]);

    // Asking for a hidden file looks exactly like asking for one that doesn't exist.
    let hidden = tools::cat(&drive, &claude, &p("/personal/local/Finance/taxes.txt"), 1, 0).unwrap_err();
    let missing = tools::cat(&drive, &claude, &p("/startup/nope.txt"), 1, 0).unwrap_err();
    assert!(matches!(hidden, Error::NotFound(_)) && matches!(missing, Error::NotFound(_)));
    assert!(tools::stat(&drive, &claude, &p("/work")).is_err());
    assert!(tools::get_original(&drive, &claude, &p("/work/drive/Legal/Employment_Agreement.txt")).is_err());
}

#[test]
fn deny_hides_a_subfolder_from_every_tool() {
    let (_dir, drive) = sample();
    let app = app(&drive, "travel", &["/startup"], &["/startup/drive/Legal"]);
    let all = tools::find(&drive, &app, &FindOptions { path: p("/startup"), ..Default::default() }).unwrap();
    assert!(all.entries.iter().all(|e| !e.path.to_string().contains("Legal")), "{:?}", all.entries);
    assert_eq!(tools::grep(&drive, &app, &GrepOptions::new("equity")).unwrap().matches.len(), 0);
    assert!(tools::ls(&drive, &app, &p("/startup/drive/Legal")).is_err());
}

#[test]
fn revoking_access_applies_to_the_next_request() {
    let (_dir, drive) = sample();
    app(&drive, "cursor", &["/startup"], &[]);
    let fresh = |drive: &savant_core::Drive| Access::for_client(&drive.config().unwrap(), "cursor").unwrap();
    assert!(tools::ls(&drive, &fresh(&drive), &p("/startup")).is_ok());
    app(&drive, "cursor", &[], &[]);
    assert!(tools::ls(&drive, &fresh(&drive), &p("/startup")).is_err());
}

#[test]
fn an_app_allowed_one_deep_folder_can_walk_down_to_it() {
    let (_dir, drive) = sample();
    let app = app(&drive, "legal-bot", &["/work/drive/Legal"], &[]);
    let at = |path: &str| -> Vec<String> {
        tools::ls(&drive, &app, &p(path)).unwrap().into_iter().map(|e| e.name).collect()
    };
    assert_eq!(at("/"), ["work"]);
    assert_eq!(at("/work"), ["drive"]);
    assert_eq!(at("/work/drive/Legal"), ["Employment_Agreement.txt"]);
}

#[test]
fn find_filters_by_name_and_kind() {
    let (_dir, drive) = sample();
    let pdfs =
        tools::find(&drive, &Access::Owner, &FindOptions { name: Some("*.PDF".into()), ..Default::default() }).unwrap();
    assert_eq!(pdfs.entries.len(), 1);
    assert!(pdfs.entries[0].searchable);
    let folders = tools::find(
        &drive,
        &Access::Owner,
        &FindOptions { path: p("/startup"), kind: Some(Kind::Folder), ..Default::default() },
    )
    .unwrap();
    let names: Vec<_> = folders.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["drive", "Fundraising", "Legal"]);
}

#[test]
fn cat_reads_a_window_of_lines() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("src");
    let long: String = (1..=50).map(|n| format!("line {n}\n")).collect();
    write(&src, "long.txt", long.as_bytes());
    import_folder(&drive, &src, &p("/personal/local")).unwrap();
    let cat = tools::cat(&drive, &Access::Owner, &p("/personal/local/long.txt"), 10, 5).unwrap();
    assert_eq!(cat.lines, ["line 10", "line 11", "line 12", "line 13", "line 14"]);
    assert_eq!((cat.start_line, cat.total_lines, cat.truncated), (10, 50, true));
}

#[test]
fn files_without_text_say_so_and_still_have_their_original() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("src");
    write(&src, "photo.jpg", &[0xff, 0xd8, 0xff, 0x00, 0x01]);
    import_folder(&drive, &src, &p("/personal/local")).unwrap();
    let path = p("/personal/local/photo.jpg");
    assert!(matches!(tools::cat(&drive, &Access::Owner, &path, 1, 0), Err(Error::NoText(_))));
    let original = tools::get_original(&drive, &Access::Owner, &path).unwrap();
    assert_eq!((original.size, original.file_type.as_str()), (5, "image/jpeg"));
    assert!(original.file_uri.starts_with("file://"));
}

#[cfg(unix)]
#[test]
fn links_inside_the_drive_cannot_lead_outside_it() {
    let (dir, drive) = new_drive();
    write(dir.path(), "secret.txt", b"password: hunter2\n");
    std::os::unix::fs::symlink(dir.path().join("secret.txt"), drive.root().join("personal/secret.txt")).unwrap();
    std::os::unix::fs::symlink(dir.path(), drive.root().join("personal/outside")).unwrap();
    assert!(tools::cat(&drive, &Access::Owner, &p("/personal/secret.txt"), 1, 0).is_err());
    assert!(tools::ls(&drive, &Access::Owner, &p("/personal/outside")).is_err());
    assert_eq!(tools::grep(&drive, &Access::Owner, &GrepOptions::new("hunter2")).unwrap().matches.len(), 0);
    assert!(tools::ls(&drive, &Access::Owner, &p("/personal")).unwrap().is_empty());
}

#[test]
fn search_puts_files_matching_more_of_the_question_first() {
    let (_dir, drive) = sample();
    let result =
        savant_core::search::search(&drive, &Access::Owner, "When should we talk to seed investors?", 10).unwrap();
    assert_eq!(result.terms, ["talk", "seed", "investors"]);
    let paths: Vec<String> = result.hits.iter().map(|h| h.path.to_string()).collect();
    // All three words, then two, then a file that only has "investor" in its name.
    assert_eq!(
        paths,
        [
            "/startup/drive/Fundraising/notes.md",
            "/personal/local/Finance/taxes.txt",
            "/startup/drive/Legal/Investor_Agreement.pdf"
        ]
    );
    assert_eq!(result.hits[0].terms_found, ["talk", "seed", "investors"]);
}

#[test]
fn search_prefers_files_named_after_what_you_asked() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("src");
    write(&src, "a-meeting-notes.txt", b"Notes: Sarah joined late, fundraising later.\nSarah again.\n");
    write(&src, "Re Seed timing - Sarah Chen.txt", b"Start talking to investors after the prototype.\n");
    import_folder(&drive, &src, &p("/startup/local")).unwrap();
    let result = savant_core::search::search(&drive, &Access::Owner, "What did Sarah say?", 10).unwrap();
    assert_eq!(result.hits[0].path.to_string(), "/startup/local/Re Seed timing - Sarah Chen.txt");
}

#[test]
fn search_respects_what_an_app_may_see() {
    let (_dir, drive) = sample();
    let claude = app(&drive, "claude-desktop", &["/personal"], &[]);
    let result = savant_core::search::search(&drive, &claude, "seed investors", 10).unwrap();
    let paths: Vec<String> = result.hits.iter().map(|h| h.path.to_string()).collect();
    assert_eq!(paths, ["/personal/local/Finance/taxes.txt"]);
}

#[test]
fn savants_own_folder_never_shows_up() {
    let (_dir, drive) = sample();
    let names: Vec<_> = tools::ls(&drive, &Access::Owner, &p("/")).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["personal", "startup", "work"]);
    // Extracted text exists in .savant, but grep reports only the original.
    let result = tools::grep(&drive, &Access::Owner, &GrepOptions::new("EQUITY")).unwrap();
    assert!(result.matches.iter().all(|m| !m.path.to_string().contains("savant")));
}

/// A work vault with gmail (denied), slack (allowed) and café (denied) folders.
fn work_drive() -> (tempfile::TempDir, savant_core::Drive, Access) {
    let (dir, drive) = new_drive();
    let src = dir.path().join("src");
    write(&src, "gmail/acct/msg.md", b"SECRET gmail content\n");
    write(&src, "slack/general.md", b"standup at ten\n");
    write(&src, "caf\u{e9}/menu.txt", b"CAFE SECRET\n");
    import_folder(&drive, &src, &p("/work")).unwrap();
    let app = app(&drive, "app1", &["/work"], &["/work/gmail", "/work/caf\u{e9}"]);
    (dir, drive, app)
}

#[test]
fn a_hidden_folder_stays_hidden_whatever_case_you_type() {
    let (_dir, drive, app) = work_drive();
    for path in ["/work/GMAIL/acct/msg.md", "/work/Gmail/acct/msg.md", "/work/gmail/acct/msg.md"] {
        assert!(matches!(tools::cat(&drive, &app, &p(path), 1, 0), Err(Error::NotFound(_))), "{path}");
        assert!(tools::get_original(&drive, &app, &p(path)).is_err(), "{path}");
        assert!(tools::stat(&drive, &app, &p(path)).is_err(), "{path}");
    }
    assert!(tools::ls(&drive, &app, &p("/work/GMAIL")).is_err());
    let mut grep = GrepOptions::new("SECRET");
    grep.path = p("/work/GMAIL");
    assert!(tools::grep(&drive, &app, &grep).is_err());
    // The error names the path as typed, so it doesn't reveal the real spelling.
    let err = tools::cat(&drive, &app, &p("/work/GMAIL/acct/msg.md"), 1, 0).unwrap_err().to_string();
    assert!(err.contains("/work/GMAIL/acct/msg.md"), "{err}");
}

#[test]
fn a_hidden_folder_stays_hidden_whatever_unicode_spelling_you_type() {
    let (_dir, drive, app) = work_drive();
    for path in ["/work/cafe\u{301}/menu.txt", "/work/caf\u{e9}/menu.txt", "/work/CAF\u{c9}/menu.txt"] {
        assert!(tools::cat(&drive, &app, &p(path), 1, 0).is_err(), "{path:?}");
    }
    assert_eq!(tools::grep(&drive, &app, &GrepOptions::new("CAFE SECRET")).unwrap().matches.len(), 0);
}

#[test]
fn you_can_still_open_files_typed_in_another_case() {
    let (_dir, drive, app) = work_drive();
    let cat = tools::cat(&drive, &app, &p("/work/SLACK/General.md"), 1, 0).unwrap();
    assert_eq!(cat.path.to_string(), "/work/slack/general.md");
}

#[cfg(unix)]
#[test]
fn links_in_the_middle_of_a_path_lead_nowhere() {
    let (dir, drive, app) = work_drive();
    write(&drive.root().join("personal"), "secret/diary.md", b"PERSONAL SECRET\n");
    std::os::unix::fs::symlink(drive.root().join("personal"), drive.root().join("work/link")).unwrap();
    write(dir.path(), "outside/hosts", b"127.0.0.1 localhost\n");
    std::os::unix::fs::symlink(dir.path().join("outside"), drive.root().join("work/etclink")).unwrap();
    for (access, label) in [(&app, "app"), (&Access::Owner, "you")] {
        assert!(tools::cat(&drive, access, &p("/work/link/secret/diary.md"), 1, 0).is_err(), "{label}");
        assert!(tools::get_original(&drive, access, &p("/work/etclink/hosts")).is_err(), "{label}");
        assert!(tools::stat(&drive, access, &p("/work/link/secret")).is_err(), "{label}");
        let mut grep = GrepOptions::new("SECRET");
        grep.path = p("/work/link");
        assert!(tools::grep(&drive, access, &grep).is_err(), "{label}");
    }
}

#[test]
fn headers_survive_a_long_email_full_of_accents() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("src");
    // 3-byte characters, shifted 0–2 bytes, so the 16 KB read cuts through a character at least once.
    for pad in 0..3 {
        let body = format!("{}{}", "x".repeat(pad), "€".repeat(9_000));
        write(&src, &format!("mail{pad}.md"), format!("---\nfrom: \"Zoë\"\n---\n{body}\n").as_bytes());
    }
    import_folder(&drive, &src, &p("/personal/local")).unwrap();
    for pad in 0..3 {
        let stat = tools::stat(&drive, &Access::Owner, &p(&format!("/personal/local/mail{pad}.md"))).unwrap();
        assert_eq!(stat.headers.get("from").and_then(|v| v.as_str()), Some("Zoë"), "pad {pad}");
    }
}

#[test]
fn every_word_on_a_long_line_counts_and_the_snippet_shows_the_match() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("src");
    let long = format!("{} The acquisition offer from Helios came in at 40M.\n", "budget notes ".repeat(200));
    write(&src, "mail.md", long.as_bytes());
    write(&src, "other.md", b"Helios due diligence checklist\n");
    import_folder(&drive, &src, &p("/work/local")).unwrap();
    let result =
        savant_core::search::search(&drive, &Access::Owner, "What was the Helios acquisition offer?", 5).unwrap();
    assert_eq!(result.terms, ["helios", "acquisition", "offer"]);
    assert_eq!(result.hits[0].path.to_string(), "/work/local/mail.md");
    assert_eq!(result.hits[0].terms_found, ["helios", "acquisition", "offer"]);
    assert!(result.hits[0].lines[0].text.contains("acquisition offer"), "{}", result.hits[0].lines[0].text);
    let grep = tools::grep(&drive, &Access::Owner, &GrepOptions::new("40M")).unwrap();
    assert!(grep.matches[0].text.contains("40M"), "{}", grep.matches[0].text);
}

#[test]
fn a_rare_word_is_not_buried_under_common_ones() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("src");
    for n in 0..60 {
        write(&src, &format!("notes/meeting-{n:02}.txt"), b"weekly meeting notes\nmeeting again\n");
    }
    write(&src, "notes/zz-board.txt", b"The acquisition offer came in today.\n");
    import_folder(&drive, &src, &p("/work/local")).unwrap();
    let result = savant_core::search::search(&drive, &Access::Owner, "acquisition meeting", 3).unwrap();
    assert_eq!(result.hits[0].path.to_string(), "/work/local/notes/zz-board.txt");
}
