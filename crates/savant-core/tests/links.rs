#![allow(clippy::unwrap_used)]

//! Folders and browsers linked in place: read through the same tools as files, with nothing
//! copied into the drive.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{Local, TimeZone};
use common::{new_drive, p, pdf_with_text, write};
use savant_core::live::{self, Mount, MountProvider};
use savant_core::tools::{self, GrepOptions, Kind, TextSource};
use savant_core::{Access, Drive, Error, Link, LinkKind, links};

/// Gives the drive its links, as `savant-sync`'s provider does.
struct Links;

impl MountProvider for Links {
    fn mounts(&self, drive: &Drive) -> Vec<Mount> {
        links::mounts(drive, &drive.config().unwrap())
    }
}

fn folder_link(name: &str, path: &Path) -> Link {
    Link {
        kind: LinkKind::Folder,
        vault: "personal".into(),
        name: name.into(),
        path: path.to_string_lossy().into_owned(),
        browser: None,
    }
}

fn browser_link(browser: &str, name: &str, profile: &Path) -> Link {
    Link {
        kind: LinkKind::Browser,
        vault: "personal".into(),
        name: name.into(),
        path: profile.to_string_lossy().into_owned(),
        browser: Some(browser.into()),
    }
}

/// Every file in the drive (Savant's own folder included), with its size and when it changed.
fn snapshot(root: &Path) -> BTreeMap<String, (u64, std::time::SystemTime)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for item in std::fs::read_dir(&dir).unwrap().flatten() {
            let meta = std::fs::symlink_metadata(item.path()).unwrap();
            if meta.is_dir() {
                stack.push(item.path());
            }
            out.insert(item.path().display().to_string(), (meta.len(), meta.modified().unwrap()));
        }
    }
    out
}

fn names(entries: &[tools::Entry]) -> Vec<&str> {
    entries.iter().map(|e| e.name.as_str()).collect()
}

#[test]
fn a_linked_folder_is_read_where_it_is() {
    let (_dir, drive) = new_drive();
    let linked = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let folder = linked.path();
    let notes_text = b"First line\nThe quarterly plan is here.\nLast line\n";
    write(folder, "notes.md", notes_text);
    write(folder, "sub/deep.txt", b"a\nb\nquarterly numbers, deep down\n");
    write(folder, "report.pdf", &pdf_with_text("Quarterly report in a PDF"));
    write(folder, "README", b"plain text without an extension, quarterly too\n");
    write(folder, "photo.jpg", b"\xff\xd8\xff quarterly");
    write(folder, ".secret.md", b"quarterly secret\n");
    write(folder, "node_modules/pkg/index.js", b"// quarterly\n");
    let mut big = b"quarterly\n".to_vec();
    big.resize(usize::try_from(links::MAX_FILE_BYTES).unwrap() + 1, b'x');
    write(folder, "big.txt", &big);
    write(elsewhere.path(), "leak.md", b"quarterly leak\n");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(elsewhere.path(), folder.join("escape")).unwrap();
        std::os::unix::fs::symlink(elsewhere.path().join("leak.md"), folder.join("leak.md")).unwrap();
    }

    let link = drive.add_link(folder_link("Notes", folder)).unwrap();
    assert_eq!(Path::new(&link.path), std::fs::canonicalize(folder).unwrap(), "saved as its real path");
    live::install(drive.root(), Arc::new(Links));
    let before = snapshot(drive.root());

    let owner = &Access::Owner;
    assert_eq!(names(&tools::ls(&drive, owner, &p("/personal/local")).unwrap()), ["Notes"]);
    let top = tools::ls(&drive, owner, &p("/personal/local/Notes")).unwrap();
    assert_eq!(names(&top), ["sub", "big.txt", "notes.md", "photo.jpg", "README", "report.pdf"]);
    assert!(top.iter().all(|e| e.live));
    assert_eq!(top.iter().find(|e| e.name == "notes.md").unwrap().size, Some(notes_text.len() as u64));

    let notes = p("/personal/local/Notes/notes.md");
    let text = tools::cat(&drive, owner, &notes, 2, 1).unwrap();
    assert_eq!(
        (text.source, text.lines.as_slice()),
        (TextSource::Live, ["The quarterly plan is here.".to_owned()].as_slice())
    );
    let pdf = tools::cat(&drive, owner, &p("/personal/local/Notes/report.pdf"), 1, 0).unwrap();
    assert!(pdf.lines.iter().any(|l| l.contains("Quarterly report in a PDF")), "{:?}", pdf.lines);
    assert!(tools::cat(&drive, owner, &p("/personal/local/Notes/big.txt"), 1, 0).is_err(), "over the size cap");
    assert!(tools::cat(&drive, owner, &p("/personal/local/Notes/photo.jpg"), 1, 0).is_err());
    // (Hidden names aren't paths at all: `.secret.md` can't even be asked for.)
    for hidden in ["escape/leak.md", "leak.md", "node_modules/pkg/index.js"] {
        let path = p(&format!("/personal/local/Notes/{hidden}"));
        assert!(matches!(tools::cat(&drive, owner, &path, 1, 0), Err(Error::NotFound(_))), "{hidden}");
    }
    assert!(matches!(tools::ls(&drive, owner, &p("/personal/local/Notes/escape")), Err(Error::NotFound(_))));

    let stat = tools::stat(&drive, owner, &notes).unwrap();
    assert_eq!((stat.kind, stat.size, stat.text), (Kind::File, Some(notes_text.len() as u64), Some(TextSource::Live)));
    assert!(stat.modified.is_some() && stat.link.as_deref().is_some_and(|l| l.starts_with("file://")));
    let sub = tools::stat(&drive, owner, &p("/personal/local/Notes/sub")).unwrap();
    assert_eq!((sub.kind, sub.items), (Kind::Folder, Some(1)));

    let found = tools::grep(&drive, owner, &GrepOptions::new("quarterly")).unwrap();
    let mut lines: Vec<(String, u64)> = found.matches.iter().map(|m| (m.path.to_string(), m.line)).collect();
    lines.sort();
    assert_eq!(
        lines,
        [
            ("/personal/local/Notes/README".to_owned(), 1),
            // Searched as it streams by, like ripgrep: only cat stops at the size cap.
            ("/personal/local/Notes/big.txt".to_owned(), 1),
            ("/personal/local/Notes/notes.md".to_owned(), 2),
            ("/personal/local/Notes/report.pdf".to_owned(), 1),
            ("/personal/local/Notes/sub/deep.txt".to_owned(), 3),
        ]
    );
    let mut opts = GrepOptions::new("quarterly");
    opts.path = p("/personal/local/Notes/sub");
    let deep = tools::grep(&drive, owner, &opts).unwrap();
    assert_eq!(deep.files().iter().map(|f| f.to_string()).collect::<Vec<_>>(), ["/personal/local/Notes/sub/deep.txt"]);

    let result = savant_core::search::search(&drive, owner, "quarterly plan", 10).unwrap();
    assert_eq!(result.hits[0].path, notes);

    // An app sees it only where it may.
    let app =
        Access::Client { id: "a".into(), name: "A".into(), allow: vec![p("/personal/local/Notes/sub")], deny: vec![] };
    assert_eq!(tools::grep(&drive, &app, &GrepOptions::new("quarterly")).unwrap().files_matched, 1);
    assert!(matches!(tools::cat(&drive, &app, &notes, 1, 0), Err(Error::NotFound(_))));

    // Vaults are untouched. Only a document's extracted text is kept, in `.savant`, so the next
    // search doesn't pull it out again.
    // By folder name, not by "/": Windows spells the path with backslashes.
    let vaults = |all: BTreeMap<String, _>| -> Vec<String> {
        all.into_keys().filter(|k| !Path::new(k).components().any(|c| c.as_os_str() == ".savant")).collect()
    };
    assert_eq!(vaults(snapshot(drive.root())), vaults(before), "nothing was written into the vaults");
}

/// A Chrome profile with a History database and a Bookmarks file.
fn chrome_profile(dir: &Path) -> i64 {
    let conn = rusqlite::Connection::open(dir.join("History")).unwrap();
    conn.execute_batch(
        "CREATE TABLE urls(id INTEGER PRIMARY KEY, url LONGVARCHAR, title LONGVARCHAR, visit_count INTEGER, last_visit_time INTEGER);
         CREATE TABLE visits(id INTEGER PRIMARY KEY, url INTEGER NOT NULL, visit_time INTEGER NOT NULL, from_visit INTEGER, transition INTEGER);",
    )
    .unwrap();
    let chrome = |at: i64| (at + 11_644_473_600) * 1_000_000;
    let may = Local.with_ymd_and_hms(2026, 5, 12, 14, 30, 0).unwrap().timestamp();
    let april = Local.with_ymd_and_hms(2026, 4, 3, 9, 5, 0).unwrap().timestamp();
    let urls = [
        (1, "https://www.youtube.com/watch?v=abc", "Seed round explained - YouTube"),
        (2, "https://news.ycombinator.com/", "Hacker News"),
        (3, "chrome://newtab/", "New Tab"),
    ];
    for (id, url, title) in urls {
        conn.execute("INSERT INTO urls(id, url, title) VALUES (?1, ?2, ?3)", rusqlite::params![id, url, title])
            .unwrap();
    }
    for (url, at) in [(1, may), (1, may + 20), (2, april), (3, may + 60)] {
        conn.execute("INSERT INTO visits(url, visit_time) VALUES (?1, ?2)", rusqlite::params![url, chrome(at)])
            .unwrap();
    }
    let bookmarks = serde_json::json!({ "roots": {
        "bookmark_bar": { "name": "Bookmarks bar", "type": "folder", "children": [
            { "type": "folder", "name": "Fundraising", "children": [
                { "type": "url", "name": "SAFE documents", "url": "https://www.ycombinator.com/documents" }
            ] }
        ] },
        "other": { "name": "Other bookmarks", "type": "folder", "children": [
            { "type": "url", "name": "Hacker News", "url": "https://news.ycombinator.com/" }
        ] }
    } });
    std::fs::write(dir.join("Bookmarks"), bookmarks.to_string()).unwrap();
    may
}

#[test]
fn chrome_history_and_bookmarks_are_read_in_place() {
    let (_dir, drive) = new_drive();
    let profile = tempfile::tempdir().unwrap();
    chrome_profile(profile.path());
    drive.add_link(browser_link("chrome", "me", profile.path())).unwrap();
    live::install(drive.root(), Arc::new(Links));
    let before = snapshot(drive.root());
    let owner = &Access::Owner;

    assert_eq!(names(&tools::ls(&drive, owner, &p("/personal/chrome")).unwrap()), ["me"]);
    assert_eq!(names(&tools::ls(&drive, owner, &p("/personal/chrome/me")).unwrap()), ["history", "bookmarks.md"]);
    let months = tools::ls(&drive, owner, &p("/personal/chrome/me/history")).unwrap();
    assert_eq!(names(&months), ["2026-04.md", "2026-05.md"]);

    let may = p("/personal/chrome/me/history/2026-05.md");
    let text = tools::cat(&drive, owner, &may, 1, 0).unwrap();
    let visit = "- 14:30 · [Seed round explained - YouTube](https://www.youtube.com/watch?v=abc) · youtube.com";
    let at = text.lines.iter().position(|l| l == visit).unwrap_or_else(|| panic!("{:#?}", text.lines));
    assert!(text.lines.contains(&"# Browsing history — May 2026".to_owned()));
    assert!(text.lines.contains(&"## Tuesday 12 May".to_owned()));
    assert_eq!(text.lines.iter().filter(|l| l.contains("youtube.com/watch")).count(), 1, "a reload is one visit");
    assert!(!text.lines.iter().any(|l| l.contains("chrome://")), "the browser's own pages are left out");

    let found = tools::grep(&drive, owner, &GrepOptions::new("seed round")).unwrap();
    assert_eq!(found.matches.len(), 1);
    assert_eq!((found.matches[0].path.clone(), found.matches[0].line), (may.clone(), at as u64 + 1));

    let bookmarks = tools::cat(&drive, owner, &p("/personal/chrome/me/bookmarks.md"), 1, 0).unwrap();
    assert!(bookmarks.lines.contains(&"### Fundraising".to_owned()), "{:#?}", bookmarks.lines);
    assert!(bookmarks.lines.contains(&"- [SAFE documents](https://www.ycombinator.com/documents)".to_owned()));
    let found = tools::grep(&drive, owner, &GrepOptions::new("SAFE documents")).unwrap();
    assert_eq!(found.files().iter().map(|f| f.to_string()).collect::<Vec<_>>(), ["/personal/chrome/me/bookmarks.md"]);
    let found = tools::grep(&drive, owner, &GrepOptions::new("hacker news")).unwrap();
    let mut files: Vec<String> = found.files().iter().map(|f| f.to_string()).collect();
    files.sort();
    assert_eq!(files, ["/personal/chrome/me/bookmarks.md", "/personal/chrome/me/history/2026-04.md"]);

    let stat = tools::stat(&drive, owner, &may).unwrap();
    assert_eq!((stat.kind, stat.text), (Kind::File, Some(TextSource::Live)));
    assert!(matches!(
        tools::cat(&drive, owner, &p("/personal/chrome/me/history/2019-01.md"), 1, 0),
        Err(Error::NotFound(_))
    ));
    assert_eq!(snapshot(drive.root()), before, "nothing was written into the drive");
}

/// A Safari profile: `History.db` and a binary `Bookmarks.plist`.
fn safari_profile(dir: &Path) {
    let conn = rusqlite::Connection::open(dir.join("History.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE history_items(id INTEGER PRIMARY KEY, url TEXT NOT NULL UNIQUE, visit_count INTEGER);
         CREATE TABLE history_visits(id INTEGER PRIMARY KEY, history_item INTEGER NOT NULL, visit_time REAL NOT NULL, title TEXT);",
    )
    .unwrap();
    let at = Local.with_ymd_and_hms(2026, 3, 8, 21, 15, 0).unwrap().timestamp();
    conn.execute("INSERT INTO history_items(id, url) VALUES (1, 'https://www.apple.com/macbook-air/')", []).unwrap();
    conn.execute(
        "INSERT INTO history_visits(history_item, visit_time, title) VALUES (1, ?1, 'MacBook Air - Apple')",
        [(at - 978_307_200) as f64 + 0.25],
    )
    .unwrap();

    let leaf = |title: &str, url: &str| {
        let mut uri = plist::Dictionary::new();
        uri.insert("title".into(), title.into());
        let mut leaf = plist::Dictionary::new();
        leaf.insert("WebBookmarkType".into(), "WebBookmarkTypeLeaf".into());
        leaf.insert("URLString".into(), url.into());
        leaf.insert("URIDictionary".into(), uri.into());
        plist::Value::Dictionary(leaf)
    };
    let list = |title: &str, children: Vec<plist::Value>| {
        let mut list = plist::Dictionary::new();
        list.insert("WebBookmarkType".into(), "WebBookmarkTypeList".into());
        list.insert("Title".into(), title.into());
        list.insert("Children".into(), plist::Value::Array(children));
        plist::Value::Dictionary(list)
    };
    let root = list(
        "",
        vec![
            list("BookmarksBar", vec![leaf("Apple", "https://www.apple.com/")]),
            list("com.apple.ReadingList", vec![leaf("A long read", "https://example.com/long-read")]),
        ],
    );
    root.to_file_binary(dir.join("Bookmarks.plist")).unwrap();
}

#[test]
fn safari_history_and_bookmarks_are_read_in_place() {
    let (_dir, drive) = new_drive();
    let profile = tempfile::tempdir().unwrap();
    safari_profile(profile.path());
    drive.add_link(browser_link("safari", "me", profile.path())).unwrap();
    live::install(drive.root(), Arc::new(Links));
    let owner = &Access::Owner;

    let months = tools::ls(&drive, owner, &p("/personal/safari/me/history")).unwrap();
    assert_eq!(names(&months), ["2026-03.md"]);
    let found = tools::grep(&drive, owner, &GrepOptions::new("macbook")).unwrap();
    assert_eq!(found.matches.len(), 1);
    assert_eq!(found.matches[0].path, p("/personal/safari/me/history/2026-03.md"));
    assert!(found.matches[0].text.starts_with("- 21:15 · [MacBook Air - Apple](https://www.apple.com/macbook-air/)"));
    let bookmarks = tools::cat(&drive, owner, &p("/personal/safari/me/bookmarks.md"), 1, 0).unwrap();
    for line in ["## Favourites", "- [Apple](https://www.apple.com/)", "## Reading List"] {
        assert!(bookmarks.lines.contains(&line.to_owned()), "{line}: {:#?}", bookmarks.lines);
    }
}

#[cfg(unix)]
#[test]
fn safari_without_full_disk_access_says_how_to_allow_it() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, drive) = new_drive();
    let profile = tempfile::tempdir().unwrap();
    safari_profile(profile.path());
    let db = profile.path().join("History.db");
    std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::File::open(&db).is_ok() {
        return; // Running as root: nothing is denied.
    }
    drive.add_link(browser_link("safari", "me", profile.path())).unwrap();
    live::install(drive.root(), Arc::new(Links));
    let refused = tools::ls(&drive, &Access::Owner, &p("/personal/safari/me")).unwrap_err();
    std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(&refused, Error::Live(m) if m.contains("Full Disk Access")), "{refused}");
}

#[test]
fn links_are_checked_before_they_are_saved() {
    let (dir, drive) = new_drive();
    let folder = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    chrome_profile(profile.path());

    let refused = |link: Link| drive.add_link(link).unwrap_err().to_string();
    assert!(refused(folder_link("Inside", &drive.root().join("personal"))).contains("inside your Savant drive"));
    assert!(refused(folder_link("Around", dir.path())).contains("drive is inside that folder"));
    assert!(refused(folder_link("Gone", &folder.path().join("missing"))).contains("isn't a folder"));
    assert!(refused(browser_link("firefox", "me", profile.path())).contains("the browser is one of"));
    assert!(refused(browser_link("brave", "me", &profile.path().join("missing"))).contains("no Brave profile"));
    assert!(matches!(
        drive.add_link(Link { vault: "nope".into(), ..folder_link("X", folder.path()) }),
        Err(Error::UnknownVault(_))
    ));

    drive.add_link(folder_link("Notes", folder.path())).unwrap();
    assert!(refused(folder_link("notes", folder.path())).contains("linked already"));
    assert!(refused(folder_link("Again", folder.path())).contains("linked already, at /personal/local/Notes"));
    drive.add_link(browser_link("chrome", "me", profile.path())).unwrap();
    assert!(refused(browser_link("chrome", "me", profile.path())).contains("linked already"));
    drive.add_link(browser_link("edge", "me", profile.path())).unwrap();
    assert_eq!(drive.config().unwrap().links.len(), 3);

    // Two browsers' "me": say which.
    assert!(drive.remove_link("personal", "me", LinkKind::Browser).is_err());
    drive.remove_link("personal", "edge/me", LinkKind::Browser).unwrap();
    drive.remove_link("personal", "me", LinkKind::Browser).unwrap();
    drive.remove_link("personal", "Notes", LinkKind::Folder).unwrap();
    assert!(matches!(drive.remove_link("personal", "Notes", LinkKind::Folder), Err(Error::NotFound(_))));
    assert!(drive.config().unwrap().links.is_empty());
    assert!(folder.path().is_dir() && profile.path().join("History").is_file(), "nothing on the computer is touched");
}

#[test]
fn a_linked_file_edited_shows_its_new_text_and_opens_as_itself() {
    let (_dir, drive) = new_drive();
    let linked = tempfile::tempdir().unwrap();
    write(linked.path(), "plan.md", b"Version one\n");
    drive.add_link(folder_link("Notes", linked.path())).unwrap();
    live::install(drive.root(), std::sync::Arc::new(Links));
    let plan = savant_core::VPath::parse("/personal/local/Notes/plan.md").unwrap();
    assert_eq!(tools::cat(&drive, &Access::Owner, &plan, 1, 0).unwrap().lines, ["Version one"]);
    write(linked.path(), "plan.md", b"Version two\n");
    assert_eq!(tools::cat(&drive, &Access::Owner, &plan, 1, 0).unwrap().lines, ["Version two"], "never an old copy");
    let original = tools::get_original(&drive, &Access::Owner, &plan).unwrap();
    assert_eq!(original.local_path, linked.path().join("plan.md").canonicalize().unwrap());
}

fn client(allow: &[&str], deny: &[&str]) -> Access {
    let paths = |v: &[&str]| v.iter().map(|s| p(s)).collect();
    Access::Client { id: "a".into(), name: "A".into(), allow: paths(allow), deny: paths(deny) }
}

/// macOS: every path under /private (temp folders included) is also reachable through the
/// /System/Volumes/Data firmlink, and `canonicalize` keeps whichever spelling it's given.
fn firmlink_alias(path: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(path).ok()?;
    let alias = PathBuf::from(format!("/System/Volumes/Data{}", real.display()));
    alias.is_dir().then_some(alias)
}

#[test]
fn the_drive_cant_be_linked_through_another_spelling_of_its_path() {
    let (dir, drive) = new_drive();
    write(drive.root(), "work/secret.md", b"top secret work plan\n");
    let Some(around) = firmlink_alias(dir.path()) else { return };
    let internal = firmlink_alias(&drive.root().join(".savant")).unwrap();
    let refused = |link: Link| drive.add_link(link).unwrap_err().to_string();
    assert!(refused(folder_link("Home", &around)).contains("drive is inside that folder"));
    assert!(refused(folder_link("Internal", &internal)).contains("inside your Savant drive"));

    // Settings edited by hand: the drive inside the link stays hidden, and the drive itself (by
    // another spelling) isn't linked at all.
    let mut config = drive.config().unwrap();
    config.links.push(folder_link("Home", &around));
    config.links.push(folder_link("Internal", &internal));
    drive.save_config(&config).unwrap();
    live::install(drive.root(), Arc::new(Links));
    let app = client(&["/personal/local/Home"], &[]);
    assert!(tools::ls(&drive, &app, &p("/personal/local/Home")).unwrap().iter().all(|e| e.name != "Savant"));
    assert!(tools::cat(&drive, &app, &p("/personal/local/Home/Savant/work/secret.md"), 1, 0).is_err());
    assert!(tools::cat(&drive, &Access::Owner, &p("/personal/local/Internal/config.toml"), 1, 0).is_err());
}

#[test]
fn the_hidden_drive_cant_be_reached_by_another_spelling_of_its_name() {
    let (dir, drive) = new_drive();
    write(drive.root(), "work/secret.md", b"top secret work plan\n");
    if !dir.path().join("\u{17f}avant").is_dir() {
        return; // a disk that doesn't take a long s for an s
    }
    let mut config = drive.config().unwrap();
    config.links.push(folder_link("Home", &std::fs::canonicalize(dir.path()).unwrap()));
    drive.save_config(&config).unwrap();
    live::install(drive.root(), Arc::new(Links));
    let app = client(&["/personal/local/Home"], &[]);
    assert!(tools::ls(&drive, &app, &p("/personal/local/Home")).unwrap().iter().all(|e| e.name != "Savant"));
    let spelled = p("/personal/local/Home/\u{17f}avant/work/secret.md");
    assert!(matches!(tools::cat(&drive, &app, &spelled, 1, 0), Err(Error::NotFound(_))));
}

#[test]
fn a_deny_rule_cant_be_dodged_in_a_linked_folder_by_another_spelling() {
    let (_dir, drive) = new_drive();
    let linked = tempfile::tempdir().unwrap();
    write(linked.path(), "secret/plan.md", b"linked secret plan\n");
    write(linked.path(), "finance/q3.md", b"linked finance\n");
    if !linked.path().join("\u{17f}ecret").is_dir() {
        return; // a disk that doesn't take a long s for an s
    }
    drive.add_link(folder_link("Docs", linked.path())).unwrap();
    live::install(drive.root(), Arc::new(Links));
    let app = client(&["/personal"], &["/personal/local/Docs/secret", "/personal/local/Docs/finance"]);
    // "ſecret" (long s) and "ﬁnance" (fi ligature) open "secret" and "finance" on a Mac.
    for path in ["/personal/local/Docs/\u{17f}ecret/plan.md", "/personal/local/Docs/\u{fb01}nance/q3.md"] {
        assert!(matches!(tools::cat(&drive, &app, &p(path), 1, 0), Err(Error::NotFound(_))), "{path}");
    }
    assert!(tools::ls(&drive, &app, &p("/personal/local/Docs/\u{17f}ecret")).is_err());
    let mut opts = GrepOptions::new("linked");
    opts.path = p("/personal/local/Docs/\u{17f}ecret");
    assert!(tools::grep(&drive, &app, &opts).unwrap().matches.is_empty());
    opts.path = p("/personal/local/Docs");
    assert!(tools::grep(&drive, &app, &opts).unwrap().matches.is_empty(), "both folders are denied");
    // The owner reaches it by its real name, and by other case, which access rules know.
    let real = tools::cat(&drive, &Access::Owner, &p("/personal/local/Docs/SECRET/plan.md"), 1, 0).unwrap();
    assert_eq!(real.path, p("/personal/local/Docs/secret/plan.md"), "shown by its real name");
}

#[test]
fn allow_on_a_link_doesnt_stretch_to_other_case() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "personal/Diary/day.md", b"dear diary\n");
    let linked = tempfile::tempdir().unwrap();
    write(linked.path(), "secret.md", b"linked secret\n");
    drive.add_link(folder_link("Notes", linked.path())).unwrap();
    live::install(drive.root(), Arc::new(Links));
    let app = client(&["/personal/diary", "/personal/local/notes"], &[]);
    assert!(matches!(tools::cat(&drive, &app, &p("/personal/diary/day.md"), 1, 0), Err(Error::NotFound(_))));
    let secret = p("/personal/local/notes/secret.md");
    assert!(matches!(tools::cat(&drive, &app, &secret, 1, 0), Err(Error::NotFound(_))));
    assert!(matches!(tools::ls(&drive, &app, &p("/personal/local/notes")), Err(Error::NotFound(_))));
    assert!(matches!(tools::stat(&drive, &app, &secret), Err(Error::NotFound(_))));
    assert!(matches!(tools::get_original(&drive, &app, &secret), Err(Error::NotFound(_))));
    let mut opts = GrepOptions::new("linked");
    opts.path = p("/personal/local/notes");
    assert!(matches!(tools::grep(&drive, &app, &opts), Err(Error::NotFound(_))));
    let exact = client(&["/personal/local/Notes"], &[]);
    assert_eq!(tools::cat(&drive, &exact, &secret, 1, 0).unwrap().path, p("/personal/local/Notes/secret.md"));
}

#[test]
fn a_folder_is_linked_once_never_inside_or_around_another_link() {
    let (_dir, drive) = new_drive();
    let outer = tempfile::tempdir().unwrap();
    write(outer.path(), "inner/a.md", b"a\n");
    let refused = |link: Link| drive.add_link(link).unwrap_err().to_string();
    let in_work = |link: Link| Link { vault: "work".into(), ..link };
    drive.add_link(folder_link("Outer", outer.path())).unwrap();
    assert!(refused(in_work(folder_link("Same", outer.path()))).contains("linked already, at /personal/local/Outer"));
    assert!(refused(in_work(folder_link("Inner", &outer.path().join("inner")))).contains("inside one linked already"));
    drive.remove_link("personal", "Outer", LinkKind::Folder).unwrap();
    drive.add_link(folder_link("Inner", &outer.path().join("inner"))).unwrap();
    assert!(refused(in_work(folder_link("Outer", outer.path()))).contains("holds one linked already"));

    // Another drive's own folder (its settings and sign-ins) is never linked.
    let other = tempfile::tempdir().unwrap();
    Drive::init(other.path()).unwrap();
    assert!(refused(folder_link("Other", &other.path().join(".savant"))).contains("Savant drive's own folder"));
}

#[test]
fn a_linked_folders_grep_finds_every_match_like_the_drives() {
    let (_dir, drive) = new_drive();
    let linked = tempfile::tempdir().unwrap();
    for i in 0..30 {
        write(linked.path(), &format!("many/note{i:02}.md"), b"the quarterly plan\n");
    }
    for i in 0..3 {
        write(linked.path(), &format!("few/note{i:02}.md"), b"the quarterly plan\n");
    }
    drive.add_link(folder_link("Notes", linked.path())).unwrap();
    live::install(drive.root(), Arc::new(Links));
    // Read file by file, not through a service's capped search.
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("quarterly")).unwrap();
    assert_eq!((found.files_matched, found.truncated), (33, false));
    let mut few = GrepOptions::new("quarterly");
    few.path = p("/personal/local/Notes/few");
    let found = tools::grep(&drive, &Access::Owner, &few).unwrap();
    assert_eq!((found.files_matched, found.truncated), (3, false));
}

#[test]
fn web_pages_in_a_linked_folder_are_searched_by_their_text() {
    let (_dir, drive) = new_drive();
    let linked = tempfile::tempdir().unwrap();
    write(
        linked.path(),
        "page.html",
        b"<html><body><p>We spent the seed\nround on R&amp;D budget items.</p></body></html>",
    );
    drive.add_link(folder_link("Web", linked.path())).unwrap();
    live::install(drive.root(), Arc::new(Links));
    let text = tools::cat(&drive, &Access::Owner, &p("/personal/local/Web/page.html"), 1, 0).unwrap().lines.join("\n");
    assert!(text.contains("seed round") && text.contains("R&D budget"), "{text}");
    for pattern in ["seed round", "R&D budget"] {
        let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new(pattern)).unwrap();
        assert_eq!(found.files_matched, 1, "{pattern:?}");
    }
}

#[test]
fn a_linked_folder_is_searched_with_any_regular_expression() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "personal/disk.md", b"invoice-2041\n");
    let linked = tempfile::tempdir().unwrap();
    write(linked.path(), "bills.md", b"invoice-1093\n");
    write(linked.path(), "plan.md", b"the seed money\n");
    write(linked.path(), "seedling.md", b"seedlings\n");
    drive.add_link(folder_link("Notes", linked.path())).unwrap();
    live::install(drive.root(), Arc::new(Links));
    let grep = |pattern: &str| {
        let mut opts = GrepOptions::new(pattern);
        opts.regex = true;
        let found = tools::grep(&drive, &Access::Owner, &opts).unwrap();
        found.files().iter().map(|f| f.to_string()).collect::<Vec<_>>()
    };
    assert_eq!(grep(r"invoice-\d+"), ["/personal/disk.md", "/personal/local/Notes/bills.md"]);
    assert_eq!(grep(r"\<seed\>"), ["/personal/local/Notes/plan.md"], "word boundaries");
}

#[test]
fn grep_on_one_linked_file_keeps_to_the_glob() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "personal/disk.md", b"quarterly\n");
    let linked = tempfile::tempdir().unwrap();
    write(linked.path(), "notes.md", b"quarterly\n");
    drive.add_link(folder_link("Notes", linked.path())).unwrap();
    live::install(drive.root(), Arc::new(Links));
    let mut opts = GrepOptions::new("quarterly");
    opts.glob = Some("*.pdf".into());
    for path in ["/personal/disk.md", "/personal/local/Notes/notes.md"] {
        opts.path = p(path);
        assert!(tools::grep(&drive, &Access::Owner, &opts).unwrap().matches.is_empty(), "{path}");
    }
    opts.glob = Some("*.md".into());
    assert_eq!(tools::grep(&drive, &Access::Owner, &opts).unwrap().matches.len(), 1);
}

#[test]
fn history_search_finds_what_cat_shows_in_any_case() {
    let (_dir, drive) = new_drive();
    let profile = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(profile.path().join("History")).unwrap();
    conn.execute_batch(
        "CREATE TABLE urls(id INTEGER PRIMARY KEY, url LONGVARCHAR, title LONGVARCHAR);
         CREATE TABLE visits(id INTEGER PRIMARY KEY, url INTEGER NOT NULL, visit_time INTEGER NOT NULL);
         INSERT INTO urls VALUES (1, 'https://example.de/team', 'Über uns – Example GmbH');",
    )
    .unwrap();
    let at = Local.with_ymd_and_hms(2026, 5, 12, 14, 30, 0).unwrap().timestamp();
    conn.execute("INSERT INTO visits(url, visit_time) VALUES (1, ?1)", [(at + 11_644_473_600) * 1_000_000]).unwrap();
    drop(conn);
    drive.add_link(browser_link("chrome", "me", profile.path())).unwrap();
    live::install(drive.root(), Arc::new(Links));
    let month = tools::cat(&drive, &Access::Owner, &p("/personal/chrome/me/history/2026-05.md"), 1, 0).unwrap();
    let shown = ["## Tuesday 12 May", "- 14:30 · [Über uns – Example GmbH](https://example.de/team) · example.de"];
    for line in shown {
        assert!(month.lines.iter().any(|l| l == line), "{line}: {:#?}", month.lines);
    }
    // All lowercase, so any case: "über" finds "Über", which SQL's LIKE wouldn't.
    for pattern in ["über uns", "Tuesday 12 May", "14:30", "GmbH](https://example.de/team) · example.de"] {
        let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new(pattern)).unwrap();
        assert_eq!(found.files_matched, 1, "{pattern:?}");
    }
}
