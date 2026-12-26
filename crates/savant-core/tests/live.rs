#![allow(clippy::unwrap_used)]

//! Accounts read live: a fake service mounted into a drive, read through the same tools as files.

mod common;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use common::{new_drive, p};
use savant_core::live::{self, LiveDoc, LiveEntry, LiveHit, LiveQuery, LiveSource, Mount, MountProvider, Terms};
use savant_core::tally::{self, TallyOptions};
use savant_core::tools::{self, FileFilter, GrepOptions, Kind, TextSource};
use savant_core::{Access, Drive, Error};

/// A pretend mailbox: two old emails only the service has.
struct FakeMail {
    name: String,
    docs: BTreeMap<Vec<String>, String>,
    searches: AtomicUsize,
    reads: AtomicUsize,
    queries: Mutex<Vec<LiveQuery>>,
}

impl FakeMail {
    fn new(name: &str) -> Arc<Self> {
        let mut docs = BTreeMap::new();
        let key = |s: &str| s.split('/').map(str::to_owned).collect::<Vec<_>>();
        docs.insert(
            key("2019/03/04 Term sheet – Sarah/message.md"),
            "---\nfrom: Sarah <sarah@vc.com>\nsubject: Term sheet\n---\n\nThe term sheet for the seed round is attached.\nThanks!\n".into(),
        );
        docs.insert(key("2019/05/20 Lunch/message.md"), "---\nsubject: Lunch\n---\n\nLunch on Friday?\n".into());
        docs.insert(key("2026/05/12 Recent copy/message.md"), "Seed round notes, also on disk.\n".into());
        Arc::new(Self {
            name: name.into(),
            docs,
            searches: AtomicUsize::new(0),
            reads: AtomicUsize::new(0),
            queries: Mutex::new(Vec::new()),
        })
    }
}

impl LiveSource for FakeMail {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn list(&self, rel: &[String]) -> savant_core::Result<Vec<LiveEntry>> {
        if self.docs.contains_key(rel) {
            return Err(Error::NotAFolder(rel.join("/")));
        }
        let mut out: Vec<LiveEntry> = Vec::new();
        for path in self.docs.keys() {
            if path.len() > rel.len() && path.starts_with(rel) {
                let name = &path[rel.len()];
                if out.iter().any(|e| &e.name == name) {
                    continue;
                }
                out.push(if path.len() == rel.len() + 1 {
                    LiveEntry::file(name.clone(), Some(10), None)
                } else {
                    LiveEntry::folder(name.clone())
                });
            }
        }
        if out.is_empty() && !rel.is_empty() {
            return Err(Error::NotFound(rel.join("/")));
        }
        Ok(out)
    }

    fn read(&self, rel: &[String]) -> savant_core::Result<LiveDoc> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let text = self.docs.get(rel).ok_or_else(|| Error::NotFound(rel.join("/")))?;
        let mut headers = BTreeMap::new();
        headers.insert("subject".to_owned(), serde_json::json!("Term sheet"));
        Ok(LiveDoc { text: text.clone(), headers, link: Some("https://mail.example/1".into()), ..Default::default() })
    }

    fn search(&self, query: &LiveQuery) -> savant_core::Result<Vec<LiveHit>> {
        self.searches.fetch_add(1, Ordering::SeqCst);
        self.queries.lock().unwrap().push(query.clone());
        let words: Vec<String> = query.terms.words().iter().map(|w| w.to_lowercase()).collect();
        Ok(self
            .docs
            .iter()
            .filter(|(path, _)| path.starts_with(&query.within))
            .filter(|(_, text)| {
                let text = text.to_lowercase();
                match &query.terms {
                    Terms::All(_) => words.iter().all(|w| text.contains(w.as_str())),
                    Terms::Any(_) => words.iter().any(|w| text.contains(w.as_str())),
                }
            })
            .map(|(path, _)| LiveHit { rel: path.clone(), text: None })
            .collect())
    }
}

fn put(drive: &Drive, path: &str, text: &str) {
    let os = drive.root().join(path.trim_start_matches('/'));
    std::fs::create_dir_all(os.parent().unwrap()).unwrap();
    std::fs::write(os, text).unwrap();
}

struct Provider(Vec<(String, Arc<FakeMail>)>);

impl MountProvider for Provider {
    fn mounts(&self, _: &Drive) -> Vec<Mount> {
        self.0.iter().map(|(at, source)| Mount { at: p(at), source: source.clone() as Arc<dyn LiveSource> }).collect()
    }
}

fn drive_with_live_mail() -> (tempfile::TempDir, Drive, Arc<FakeMail>) {
    let (dir, drive) = new_drive();
    let mail = FakeMail::new(&format!("gmail alex {}", dir.path().display()));
    live::install(drive.root(), Arc::new(Provider(vec![("/personal/gmail/alex@gmail.com".into(), mail.clone())])));
    (dir, drive, mail)
}

#[test]
fn a_live_account_shows_up_as_folders_and_files_next_to_what_is_on_disk() {
    let (_dir, drive, _mail) = drive_with_live_mail();
    // Nothing copied yet: the way to the account is there all the same.
    let gmail = tools::ls(&drive, &Access::Owner, &p("/personal/gmail")).unwrap();
    assert_eq!(gmail.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["alex@gmail.com"]);
    let years = tools::ls(&drive, &Access::Owner, &p("/personal/gmail/alex@gmail.com")).unwrap();
    assert_eq!(years.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["2019", "2026"]);
    assert!(years.iter().all(|e| e.live && e.kind == Kind::Folder));

    // A recent copy on disk merges in, and the disk's copy wins where both have it.
    put(&drive, "/personal/gmail/alex@gmail.com/2026/05/12 Recent copy/message.md", "Seed round notes, on disk.\n");
    let may = tools::ls(&drive, &Access::Owner, &p("/personal/gmail/alex@gmail.com/2026/05")).unwrap();
    assert_eq!(may.len(), 1);
    assert!(!may[0].live, "the copy on disk wins");

    let mail = p("/personal/gmail/alex@gmail.com/2019/03/04 Term sheet – Sarah/message.md");
    let text = tools::cat(&drive, &Access::Owner, &mail, 1, 0).unwrap();
    assert_eq!(text.source, TextSource::Live);
    assert!(text.lines.iter().any(|l| l.contains("term sheet for the seed round")));
    let stat = tools::stat(&drive, &Access::Owner, &mail).unwrap();
    assert_eq!(
        (stat.kind, stat.text, stat.link.as_deref()),
        (Kind::File, Some(TextSource::Live), Some("https://mail.example/1"))
    );
    assert_eq!(stat.headers["subject"], "Term sheet");
    assert!(
        matches!(tools::get_original(&drive, &Access::Owner, &mail), Err(Error::Live(m)) if m.contains("https://mail.example/1"))
    );
    assert!(matches!(
        tools::cat(&drive, &Access::Owner, &p("/personal/gmail/alex@gmail.com/2019"), 1, 0),
        Err(Error::IsAFolder(_))
    ));
    assert!(matches!(
        tools::ls(&drive, &Access::Owner, &p("/personal/gmail/alex@gmail.com/1999")),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn grep_asks_the_service_and_returns_only_lines_that_really_match() {
    let (_dir, drive, mail) = drive_with_live_mail();
    put(&drive, "/personal/gmail/alex@gmail.com/2026/05/12 Recent copy/message.md", "Seed round notes, on disk.\n");
    put(&drive, "/personal/local/notes.md", "Our seed round plan.\n");

    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("seed round")).unwrap();
    let files: Vec<String> = found.files().iter().map(|f| f.to_string()).collect();
    assert_eq!(
        files,
        [
            "/personal/gmail/alex@gmail.com/2026/05/12 Recent copy/message.md",
            "/personal/local/notes.md",
            "/personal/gmail/alex@gmail.com/2019/03/04 Term sheet – Sarah/message.md",
        ],
        "the copy on disk once, then what only the service has"
    );
    let live_line = found.matches.iter().find(|m| m.path.to_string().contains("Term sheet")).unwrap();
    assert_eq!((live_line.line, live_line.text.as_str()), (6, "The term sheet for the seed round is attached."));
    assert_eq!(mail.queries.lock().unwrap()[0].terms, Terms::All(vec!["seed round".into()]));

    // Plain-language search reaches it too (its words, any of them).
    let result =
        savant_core::search::search(&drive, &Access::Owner, "What did Sarah send about the term sheet?", 10).unwrap();
    assert_eq!(
        result.hits[0].path.to_string(),
        "/personal/gmail/alex@gmail.com/2019/03/04 Term sheet – Sarah/message.md"
    );

    // Inside one live folder only, and in one live file.
    let mut opts = GrepOptions::new("lunch");
    opts.path = p("/personal/gmail/alex@gmail.com/2019/05");
    assert_eq!(tools::grep(&drive, &Access::Owner, &opts).unwrap().files_matched, 1);
    opts.path = p("/personal/gmail/alex@gmail.com/2019/05/20 Lunch/message.md");
    let lines: Vec<String> =
        tools::grep(&drive, &Access::Owner, &opts).unwrap().matches.into_iter().map(|m| m.text).collect();
    assert_eq!(lines, ["subject: Lunch", "Lunch on Friday?"]);

    // A pattern a service can't run (not words) only searches the disk.
    let before = mail.searches.load(Ordering::SeqCst);
    let mut regex = GrepOptions::new(r"seed\s+round");
    regex.regex = true;
    assert_eq!(tools::grep(&drive, &Access::Owner, &regex).unwrap().files_matched, 2);
    assert_eq!(mail.searches.load(Ordering::SeqCst), before);
}

#[test]
fn an_app_sees_a_live_account_only_where_it_may() {
    let (_dir, drive, mail) = drive_with_live_mail();
    let app = Access::Client {
        id: "claude".into(),
        name: "Claude".into(),
        allow: vec![p("/personal/gmail/alex@gmail.com/2019/05")],
        deny: vec![],
    };
    let found = tools::grep(&drive, &app, &GrepOptions::new("seed round")).unwrap();
    assert_eq!(found.files_matched, 0, "the term sheet is outside what it may read");
    let years = tools::ls(&drive, &app, &p("/personal/gmail/alex@gmail.com")).unwrap();
    assert_eq!(years.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["2019"]);
    let hidden = p("/personal/gmail/alex@gmail.com/2019/03/04 Term sheet – Sarah/message.md");
    assert!(matches!(tools::cat(&drive, &app, &hidden, 1, 0), Err(Error::NotFound(_))));
    assert!(matches!(tools::stat(&drive, &app, &hidden), Err(Error::NotFound(_))));
    let reads = mail.reads.load(Ordering::SeqCst);
    let lunch = p("/personal/gmail/alex@gmail.com/2019/05/20 Lunch/message.md");
    assert!(tools::cat(&drive, &app, &lunch, 1, 0).is_ok());
    assert!(tools::cat(&drive, &app, &lunch, 1, 0).is_ok());
    assert_eq!(mail.reads.load(Ordering::SeqCst), reads + 1, "read once, then from memory");
}

#[test]
fn every_call_is_timed() {
    let (_dir, drive, mail) = drive_with_live_mail();
    tools::grep(&drive, &Access::Owner, &GrepOptions::new("lunch")).unwrap();
    let timings = live::timings();
    let mine: Vec<_> = timings.iter().filter(|t| t.source == mail.name()).collect();
    assert!(mine.iter().any(|t| t.op == "search" && t.calls == 1), "{timings:?}");
    assert!(mine.iter().any(|t| t.op == "read" && t.calls == 1), "{timings:?}");
    live::save_timings(&drive).unwrap();
    assert!(live::saved_timings(&drive).iter().any(|t| t.source == mail.name()));
    assert!(live::advice(&timings).iter().any(|a| a.source == mail.name() && !a.keep_a_copy));
}

/// Any sources, mounted where given.
struct Sources(Vec<(String, Arc<dyn LiveSource>)>);

impl MountProvider for Sources {
    fn mounts(&self, _: &Drive) -> Vec<Mount> {
        self.0.iter().map(|(at, source)| Mount { at: p(at), source: source.clone() }).collect()
    }
}

/// A service whose search always has more than it's asked for.
struct Plenty;

impl LiveSource for Plenty {
    fn name(&self) -> String {
        "plenty".into()
    }

    fn list(&self, _: &[String]) -> savant_core::Result<Vec<LiveEntry>> {
        Ok(Vec::new())
    }

    fn read(&self, rel: &[String]) -> savant_core::Result<LiveDoc> {
        Err(Error::NotFound(rel.join("/")))
    }

    fn search(&self, query: &LiveQuery) -> savant_core::Result<Vec<LiveHit>> {
        let hit = |i| LiveHit { rel: vec![format!("note {i}.md")], text: Some("the quarterly plan\n".into()) };
        Ok((0..100).map(hit).take(query.limit).collect())
    }
}

#[test]
fn a_service_search_that_gives_all_it_was_asked_for_says_there_may_be_more() {
    let (_dir, drive) = new_drive();
    live::install(drive.root(), Arc::new(Sources(vec![("/personal/notes/plenty".into(), Arc::new(Plenty))])));
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("quarterly")).unwrap();
    assert_eq!((found.files_matched, found.truncated), (25, true));
}

#[test]
fn a_word_too_short_for_a_service_leaves_the_rest_of_the_search_standing() {
    let (_dir, drive, mail) = drive_with_live_mail();
    let result = savant_core::search::search(&drive, &Access::Owner, "term sheet $5", 10).unwrap();
    assert_eq!(
        result.hits.first().map(|h| h.path.to_string()).as_deref(),
        Some("/personal/gmail/alex@gmail.com/2019/03/04 Term sheet – Sarah/message.md")
    );
    assert_eq!(mail.queries.lock().unwrap()[0].terms, Terms::Any(vec!["term".into(), "sheet".into()]));
}

#[test]
fn allow_on_a_live_account_doesnt_stretch_to_other_case() {
    let (_dir, drive, _mail) = drive_with_live_mail();
    let lunch = "2019/05/20 Lunch/message.md";
    let app = Access::Client {
        id: "claude".into(),
        name: "Claude".into(),
        allow: vec![p("/personal/gmail/ALEX@gmail.com")],
        deny: vec![],
    };
    let typed = p(&format!("/personal/gmail/ALEX@gmail.com/{lunch}"));
    assert!(matches!(tools::cat(&drive, &app, &typed, 1, 0), Err(Error::NotFound(_))));
    assert!(matches!(tools::ls(&drive, &app, &p("/personal/gmail/ALEX@gmail.com")), Err(Error::NotFound(_))));
    assert!(tools::grep(&drive, &app, &GrepOptions::new("lunch")).unwrap().matches.is_empty());
    let shown = tools::cat(&drive, &Access::Owner, &typed, 1, 0).unwrap();
    assert_eq!(shown.path, p(&format!("/personal/gmail/alex@gmail.com/{lunch}")), "by the account's own spelling");
}

#[test]
fn two_drives_reading_one_account_keep_their_answers_apart() {
    let mails: Vec<(tempfile::TempDir, Drive, Arc<FakeMail>)> = (0..2)
        .map(|_| {
            let (dir, drive) = new_drive();
            // The same account in both, each drive with a source of its own.
            let mail = FakeMail::new("gmail shared@gmail.com");
            live::install(drive.root(), Arc::new(Provider(vec![("/personal/gmail/shared".into(), mail.clone())])));
            (dir, drive, mail)
        })
        .collect();
    let lunch = p("/personal/gmail/shared/2019/05/20 Lunch/message.md");
    for (_, drive, mail) in &mails {
        tools::cat(drive, &Access::Owner, &lunch, 1, 0).unwrap();
        tools::cat(drive, &Access::Owner, &lunch, 1, 0).unwrap();
        assert_eq!(mail.reads.load(Ordering::SeqCst), 1, "read once by each drive's source, then from memory");
    }
}

#[test]
fn saving_timings_from_many_threads_at_once_never_fails() {
    let (_dir, drive, _mail) = drive_with_live_mail();
    tools::grep(&drive, &Access::Owner, &GrepOptions::new("lunch")).unwrap();
    let drive = Arc::new(drive);
    let errors: Vec<String> = (0..8)
        .map(|_| {
            let drive = drive.clone();
            std::thread::spawn(move || {
                (0..100).filter_map(|_| live::save_timings(&drive).err().map(|e| e.to_string())).collect::<Vec<_>>()
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .flat_map(|t| t.join().unwrap())
        .collect();
    assert!(errors.is_empty(), "{} failed saves, e.g. {:?}", errors.len(), errors.first());
    assert!(!live::saved_timings(&drive).is_empty(), "a whole file, never torn");
}

#[test]
fn counting_says_which_live_accounts_it_could_not_count() {
    let (_dir, drive, mail) = drive_with_live_mail();
    put(&drive, "/personal/local/notes.md", "Seed round notes\n");
    let result =
        tally::tally(&drive, &Access::Owner, &TallyOptions { path: p("/personal"), ..Default::default() }).unwrap();
    assert_eq!(result.total, 1, "only what's kept in the drive is counted");
    assert_eq!(result.not_counted, [p("/personal/gmail/alex@gmail.com")]);
    assert!(savant_core::format::tally(&result).contains("Not counted"));
    // Counting never pages through the service.
    assert_eq!(mail.searches.load(Ordering::SeqCst), 0);
    let inside = tally::tally(
        &drive,
        &Access::Owner,
        &TallyOptions { path: p("/personal/gmail/alex@gmail.com"), ..Default::default() },
    )
    .unwrap();
    assert_eq!((inside.total, inside.not_counted.len()), (0, 1));
}

#[test]
fn header_filters_apply_to_live_files_by_what_the_service_says() {
    let (_dir, drive, _mail) = drive_with_live_mail();
    let mut opts = GrepOptions::new("term sheet");
    opts.path = p("/personal/gmail");
    assert_eq!(tools::grep(&drive, &Access::Owner, &opts).unwrap().files_matched, 1);
    opts.filter = FileFilter { headers: vec![("subject".into(), "lunch".into())], ..Default::default() };
    assert_eq!(tools::grep(&drive, &Access::Owner, &opts).unwrap().files_matched, 0);
    opts.filter = FileFilter { headers: vec![("subject".into(), "term".into())], ..Default::default() };
    assert_eq!(tools::grep(&drive, &Access::Owner, &opts).unwrap().files_matched, 1);
}
