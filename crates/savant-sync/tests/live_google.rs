#![allow(clippy::unwrap_used)]

//! Gmail and Google Drive read live against a fake Google (wiremock), through the same tools as
//! files: years, months and emails listed, an email read, grep finding old mail through Gmail's
//! search, copied mail shown once, the recent copy, Drive's search and exports, and switching
//! between live and copied. Nothing here talks to the real Google.

use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{Datelike, NaiveDate};
use savant_core::tools::{self, FindOptions, GrepOptions, Kind, Sort, TextSource};
use savant_core::{Access, Connection, Drive, GoogleApp, VPath};
use savant_sync::live::LiveProvider;
use savant_sync::secrets::{MemoryStore, SecretStore, google_key};
use savant_sync::{Endpoints, Syncer};
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, header, method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn p(s: &str) -> VPath {
    VPath::parse(s).unwrap()
}

fn drive_with(dir: &std::path::Path, account: &str, services: &[&str], live: &[&str]) -> Drive {
    let drive = Drive::init(&dir.join("Savant")).unwrap();
    let mut config = drive.config().unwrap();
    config.google = Some(GoogleApp { client_id: "cid".into(), client_secret: "secret".into() });
    config.connections.push(Connection {
        provider: "google".into(),
        account: account.into(),
        vault: "personal".into(),
        services: services.iter().map(|s| (*s).to_owned()).collect(),
        since: None,
        last_sync: None,
        live: live.iter().map(|s| (*s).to_owned()).collect(),
        recent_days: live.contains(&"gmail").then_some(90),
    });
    drive.save_config(&config).unwrap();
    drive
}

/// The sign-in, kept in memory, and the drive's live sources pointed at the fake Google.
fn signed_in(drive: &Drive, account: &str, server: &MockServer) -> Arc<MemoryStore> {
    let secrets = Arc::new(MemoryStore::default());
    secrets.set(&google_key(account), "rt").unwrap();
    let provider = LiveProvider::with_endpoints(secrets.clone(), Endpoints::all_at(&server.uri()));
    savant_core::live::install(drive.root(), Arc::new(provider));
    secrets
}

fn get(server_path: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET")).and(path(server_path)).and(header("authorization", "Bearer at"))
}

async fn mock_token_refresh(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "access_token": "at", "expires_in": 3600 })))
        .mount(server)
        .await;
}

fn names(drive: &Drive, folder: &str) -> Vec<String> {
    tools::ls(drive, &Access::Owner, &p(folder)).unwrap().into_iter().map(|e| e.name).collect()
}

fn ignore_progress(_: savant_sync::Progress) {}

/// How many emails are copied under a folder on disk.
fn emails_on_disk(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).fold(0, |n, path| {
        if path.is_dir() {
            n + emails_on_disk(&path)
        } else {
            n + usize::from(path.file_name().is_some_and(|f| f == "message.md"))
        }
    })
}

// ---------------------------------------------------------------------------------------------
// A fake mailbox: Gmail's list (with its search words and dates) and its messages. Gmail's dates
// are when it got each email, which can be long after the Date header says it was sent.

#[derive(Clone)]
struct Mail {
    id: String,
    /// The day in its Date header.
    day: NaiveDate,
    /// When Gmail got it (ms): noon that day, unless it came later.
    received_ms: i64,
    subject: String,
    from: String,
    body: String,
    message_id: Option<String>,
}

fn noon(day: NaiveDate) -> chrono::DateTime<chrono::Utc> {
    day.and_hms_opt(12, 0, 0).unwrap().and_utc()
}

impl Mail {
    fn new(id: &str, day: NaiveDate, subject: &str, from: &str, body: &str) -> Self {
        Self {
            id: id.to_owned(),
            day,
            received_ms: noon(day).timestamp_millis(),
            subject: subject.to_owned(),
            from: from.to_owned(),
            body: body.to_owned(),
            message_id: Some(format!("<{id}@example.com>")),
        }
    }

    fn raw(&self) -> String {
        let mut raw = self.message_id.as_ref().map(|m| format!("Message-ID: {m}\r\n")).unwrap_or_default();
        raw.push_str(&format!(
            "From: {}\r\nTo: alex@gmail.com\r\nDate: {}\r\nSubject: {}\r\n\r\n{}\r\n",
            self.from,
            self.date(),
            self.subject,
            self.body
        ));
        raw
    }

    fn date(&self) -> String {
        noon(self.day).to_rfc2822()
    }

    /// The month folder it goes in, and the day in its name.
    fn place(&self) -> (String, String) {
        (format!("{:04}/{:02}", self.day.year(), self.day.month()), format!("{:02}", self.day.day()))
    }
}

fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

fn mailbox() -> Vec<Mail> {
    vec![
        Mail::new(
            "18a0000000f00001",
            NaiveDate::from_ymd_opt(2019, 3, 4).unwrap(),
            "Term sheet",
            "Sarah Chen <sarah@northstar.vc>",
            "Hi Alex,\r\n\r\nThe term sheet for the seed round is attached.\r\nThanks!",
        ),
        Mail::new(
            "18a0000000f00002",
            NaiveDate::from_ymd_opt(2019, 5, 20).unwrap(),
            "Lunch",
            "Bob <bob@example.com>",
            "Lunch on Friday?",
        ),
        Mail::new(
            "18a0000000f00003",
            today() - chrono::Days::new(200),
            "Investor update",
            "Alex <alex@gmail.com>",
            "Monthly investor update: revenue is up.",
        ),
        Mail::new(
            "18a0000000f00004",
            today() - chrono::Days::new(3),
            "Seed round notes",
            "Sarah Chen <sarah@northstar.vc>",
            "Seed round notes for the board.",
        ),
    ]
}

fn param(request: &Request, key: &str) -> Option<String> {
    request.url.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned())
}

/// Gmail's `messages.list`: `after:`/`before:` (seconds or days, by when Gmail got the mail),
/// `rfc822msgid:`, and quoted words (any of them in braces), newest first, a page at a time.
fn list_mail(mail: Vec<Mail>) -> impl Fn(&Request) -> ResponseTemplate + Send + Sync {
    move |request: &Request| {
        let q = param(request, "q").unwrap_or_default();
        let max: usize = param(request, "maxResults").and_then(|m| m.parse().ok()).unwrap_or(100);
        let bound = |key: &str| {
            let value = q.split_whitespace().find_map(|w| w.strip_prefix(key))?;
            match value.parse::<i64>() {
                Ok(seconds) => Some(seconds * 1000),
                Err(_) => NaiveDate::parse_from_str(value, "%Y/%m/%d")
                    .ok()
                    .map(|d| d.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp_millis()),
            }
        };
        let (after, before) = (bound("after:"), bound("before:"));
        let message_id = q.split_whitespace().find_map(|w| w.strip_prefix("rfc822msgid:")).map(|m| format!("<{m}>"));
        let words: Vec<String> = q.split('"').skip(1).step_by(2).map(str::to_lowercase).collect();
        let any = q.contains('{');
        let mut found: Vec<&Mail> = mail
            .iter()
            .filter(|m| after.is_none_or(|a| m.received_ms >= a) && before.is_none_or(|b| m.received_ms < b))
            .filter(|m| message_id.is_none() || m.message_id == message_id)
            .filter(|m| {
                let text = format!("{} {}", m.subject, m.body).to_lowercase();
                let has = |w: &String| text.contains(w.as_str());
                words.is_empty() || if any { words.iter().any(has) } else { words.iter().all(has) }
            })
            .collect();
        found.sort_by_key(|m| std::cmp::Reverse(m.received_ms));
        let from: usize = param(request, "pageToken").and_then(|t| t.parse().ok()).unwrap_or(0);
        let page: Vec<&Mail> = found.iter().skip(from).take(max).copied().collect();
        let messages: Vec<Value> = page.iter().map(|m| json!({ "id": m.id, "threadId": m.id })).collect();
        if messages.is_empty() {
            return ResponseTemplate::new(200).set_body_json(json!({ "resultSizeEstimate": 0 }));
        }
        let mut body = json!({ "messages": messages });
        if from + max < found.len() {
            body["nextPageToken"] = json!((from + max).to_string());
        }
        ResponseTemplate::new(200).set_body_json(body)
    }
}

/// Gmail's `messages.get`, as headers only or the whole raw email.
fn get_mail(mail: Vec<Mail>) -> impl Fn(&Request) -> ResponseTemplate + Send + Sync {
    move |request: &Request| {
        let id = request.url.path().rsplit('/').next().unwrap_or_default();
        let Some(m) = mail.iter().find(|m| m.id == id) else {
            return ResponseTemplate::new(404).set_body_json(json!({ "error": { "message": "Not Found" } }));
        };
        let mut body = json!({
            "id": m.id, "threadId": m.id, "labelIds": ["INBOX"],
            "internalDate": m.received_ms.to_string(), "sizeEstimate": m.raw().len(),
        });
        match param(request, "format").as_deref() {
            Some("metadata") => {
                let mut headers = vec![
                    json!({ "name": "From", "value": m.from }),
                    json!({ "name": "Subject", "value": m.subject }),
                    json!({ "name": "Date", "value": m.date() }),
                ];
                if let Some(message_id) = &m.message_id {
                    headers.push(json!({ "name": "Message-ID", "value": message_id }));
                }
                body["payload"] = json!({ "headers": headers });
            }
            Some("minimal") => {}
            _ => body["raw"] = json!(URL_SAFE_NO_PAD.encode(m.raw())),
        }
        ResponseTemplate::new(200).set_body_json(body)
    }
}

async fn mock_gmail(server: &MockServer, mail: Vec<Mail>) {
    mock_token_refresh(server).await;
    get("/gmail/v1/users/me/labels")
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "labels": [{ "id": "INBOX", "name": "INBOX" }] })),
        )
        .mount(server)
        .await;
    get("/gmail/v1/users/me/profile")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "historyId": "100" })))
        .mount(server)
        .await;
    get("/gmail/v1/users/me/history")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "historyId": "101" })))
        .mount(server)
        .await;
    get("/gmail/v1/users/me/messages").respond_with(list_mail(mail.clone())).mount(server).await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/gmail/v1/users/me/messages/[^/]+$"))
        .respond_with(get_mail(mail))
        .mount(server)
        .await;
}

/// The searches Gmail was asked for (not the date probes).
async fn gmail_searches(server: &MockServer) -> Vec<String> {
    let requests = server.received_requests().await.unwrap_or_default();
    requests
        .iter()
        .filter(|r| r.url.path() == "/gmail/v1/users/me/messages")
        .filter_map(|r| param(r, "q"))
        .filter(|q| q.contains('"'))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Gmail

#[tokio::test(flavor = "multi_thread")]
async fn live_gmail_shows_years_months_and_emails_and_reads_them() {
    const ACCOUNT: &str = "browse@gmail.com";
    let server = MockServer::start().await;
    mock_gmail(&server, mailbox()).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["gmail"], &["gmail"]);
    signed_in(&drive, ACCOUNT, &server);
    let base = format!("/personal/gmail/{ACCOUNT}");

    // Nothing copied: the account is there all the same, read from Gmail.
    assert_eq!(names(&drive, "/personal/gmail"), [ACCOUNT]);
    let years = names(&drive, &base);
    assert!(years.contains(&"2019".to_owned()) && years.contains(&format!("{}", today().year())), "{years:?}");
    assert!(!years.contains(&"2018".to_owned()), "{years:?}");
    assert_eq!(names(&drive, &format!("{base}/2019")), ["03", "05"]);
    let march = tools::ls(&drive, &Access::Owner, &p(&format!("{base}/2019/03"))).unwrap();
    assert_eq!(march.len(), 1);
    assert_eq!(march[0].name, "04 Term sheet – Sarah Chen #18a0000000f00001", "the copy's name, plus the Gmail id");
    assert!(march[0].live && march[0].kind == Kind::Folder);
    let folder = format!("{base}/2019/03/04 Term sheet – Sarah Chen #18a0000000f00001");
    assert_eq!(names(&drive, &folder), ["message.md"]);

    // Read like a copied email: the same message.md, its headers, and a link to it in Gmail.
    let message = p(&format!("{folder}/message.md"));
    let text = tools::cat(&drive, &Access::Owner, &message, 1, 0).unwrap();
    assert_eq!(text.source, TextSource::Live);
    assert_eq!(text.lines.first().map(String::as_str), Some("---"), "{:?}", text.lines);
    assert!(text.lines.iter().any(|l| l == "subject: \"Term sheet\""), "{:?}", text.lines);
    assert!(text.lines.iter().any(|l| l == "The term sheet for the seed round is attached."));
    let stat = tools::stat(&drive, &Access::Owner, &message).unwrap();
    assert_eq!((stat.kind, stat.text), (Kind::File, Some(TextSource::Live)));
    assert_eq!(stat.headers["subject"], "Term sheet");
    assert_eq!(stat.headers["from"], "Sarah Chen <sarah@northstar.vc>");
    assert!(
        stat.link
            .as_deref()
            .is_some_and(|l| l.starts_with("https://mail.google.com/") && l.ends_with("18a0000000f00001"))
    );

    // A path that leads nowhere is missing, like any other.
    assert!(matches!(
        tools::ls(&drive, &Access::Owner, &p(&format!("{base}/2018"))),
        Err(savant_core::Error::NotFound(_))
    ));
    assert!(
        tools::cat(&drive, &Access::Owner, &p(&format!("{base}/2019/03/04 Nope #abcdef/message.md")), 1, 0).is_err()
    );
    // An email's own id under another name or month leads nowhere either.
    for wrong in ["2019/03/04 Lunch – Bob #18a0000000f00001", "2019/05/04 Term sheet – Sarah Chen #18a0000000f00001"]
    {
        assert!(
            tools::cat(&drive, &Access::Owner, &p(&format!("{base}/{wrong}/message.md")), 1, 0).is_err(),
            "{wrong}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn grep_finds_old_mail_through_gmail_search_and_copied_mail_only_once() {
    const ACCOUNT: &str = "search@gmail.com";
    let server = MockServer::start().await;
    mock_gmail(&server, mailbox()).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["gmail"], &["gmail"]);
    let secrets = signed_in(&drive, ACCOUNT, &server);
    let base = format!("/personal/gmail/{ACCOUNT}");

    // Gmail is live: the sync copies only the last 90 days.
    let syncer = Syncer::with_endpoints(&drive, secrets.as_ref(), Endpoints::all_at(&server.uri()));
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(report.gmail.unwrap().report.unwrap().added, 1);
    let recent = &mailbox()[3];
    let (month, day) = recent.place();
    let copied = format!("{base}/{month}/{day} Seed round notes – Sarah Chen/message.md");
    assert!(drive.os_path(&p(&copied)).is_file());
    let copied_files = emails_on_disk(&drive.os_path(&p(&base)));
    assert_eq!(copied_files, 1, "only recent mail is copied");

    // grep: the copy from disk, then what only Gmail has; the copied email isn't found twice.
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("seed round")).unwrap();
    let files: Vec<String> = found.files().iter().map(ToString::to_string).collect();
    let old = format!("{base}/2019/03/04 Term sheet – Sarah Chen #18a0000000f00001/message.md");
    assert_eq!(files, [copied.clone(), old.clone()]);
    let line = found.matches.iter().find(|m| m.path.to_string() == old).unwrap();
    assert_eq!(line.text, "The term sheet for the seed round is attached.");
    // The line number is the line in the email, as cat shows it.
    let same = tools::cat(&drive, &Access::Owner, &p(&old), line.line as usize, 1).unwrap();
    assert_eq!(same.lines[0], line.text);
    assert!(gmail_searches(&server).await.iter().any(|q| q.starts_with("\"seed round\"")), "Gmail's own search");

    // Its month shows the copy once (from disk), not a live one beside it.
    let listed = tools::ls(&drive, &Access::Owner, &p(&format!("{base}/{month}"))).unwrap();
    let recent_ones: Vec<_> = listed.iter().filter(|e| e.name.contains("Seed round notes")).collect();
    assert_eq!(recent_ones.len(), 1, "{listed:?}");
    assert!(!recent_ones[0].live);

    // Within one month: Gmail's search only covers it.
    let mut opts = GrepOptions::new("lunch");
    opts.path = p(&format!("{base}/2019/05"));
    let found = tools::grep(&drive, &Access::Owner, &opts).unwrap();
    assert_eq!(found.files_matched, 1);
    assert!(gmail_searches(&server).await.iter().any(|q| q.contains("\"lunch\"") && q.contains("after:")));
}

#[tokio::test(flavor = "multi_thread")]
async fn find_newest_gives_the_latest_live_emails_by_gmails_own_dates() {
    const ACCOUNT: &str = "newest@gmail.com";
    let server = MockServer::start().await;
    mock_gmail(&server, mailbox()).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["gmail"], &["gmail"]);
    signed_in(&drive, ACCOUNT, &server);
    let base = format!("/personal/gmail/{ACCOUNT}");
    let newest = |path: &str, limit: usize| {
        let opts = FindOptions {
            path: p(path),
            name: Some("message.md".into()),
            sort: Sort::Newest,
            limit,
            ..Default::default()
        };
        let found = tools::find(&drive, &Access::Owner, &opts).unwrap();
        assert!(found.entries.iter().all(|e| e.live && e.kind == Kind::File && e.modified.is_some()));
        found.entries.iter().map(|e| e.path.to_string()).collect::<Vec<_>>()
    };

    // Nothing is copied, so there's no file to walk: Gmail says which emails are the newest.
    let (month, day) = mailbox()[3].place();
    let (older_month, older_day) = mailbox()[2].place();
    assert_eq!(
        newest("/", 2),
        [
            format!("{base}/{month}/{day} Seed round notes – Sarah Chen #18a0000000f00004/message.md"),
            format!("{base}/{older_month}/{older_day} Investor update – Alex #18a0000000f00003/message.md"),
        ]
    );
    // No word was searched for: the mailbox was listed, newest first.
    assert!(gmail_searches(&server).await.is_empty());

    // Within a year: that year's newest.
    assert_eq!(
        newest(&format!("{base}/2019"), 5),
        [
            format!("{base}/2019/05/20 Lunch – Bob #18a0000000f00002/message.md"),
            format!("{base}/2019/03/04 Term sheet – Sarah Chen #18a0000000f00001/message.md"),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn gmail_switches_between_copied_and_live_with_the_recent_window() {
    const ACCOUNT: &str = "switch@gmail.com";
    let server = MockServer::start().await;
    mock_gmail(&server, mailbox()).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["gmail"], &[]);
    let secrets = signed_in(&drive, ACCOUNT, &server);
    let syncer = Syncer::with_endpoints(&drive, secrets.as_ref(), Endpoints::all_at(&server.uri()));
    let base = format!("/personal/gmail/{ACCOUNT}");
    let old = p(&format!("{base}/2019/03/04 Term sheet – Sarah Chen/message.md"));
    let investor = &mailbox()[2];
    let (investor_month, investor_day) = investor.place();
    let older = p(&format!("{base}/{investor_month}/{investor_day} Investor update – Alex/message.md"));
    let (month, day) = mailbox()[3].place();
    let recent = p(&format!("{base}/{month}/{day} Seed round notes – Sarah Chen/message.md"));
    let on_disk = |path: &VPath| drive.os_path(path).is_file();

    // An existing connection copies everything, as before.
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(report.gmail.unwrap().report.unwrap().added, 4);
    assert!(on_disk(&old) && on_disk(&older) && on_disk(&recent));

    // Only Gmail, Drive and the like can be read live, and only what the connection syncs.
    let err = syncer.set_live(ACCOUNT, vec!["calendar".into()], None, false).unwrap_err();
    assert!(err.to_string().contains("only gmail"), "{err}");
    assert!(syncer.set_live(ACCOUNT, vec!["drive".into()], None, false).is_err());

    // Read live, keeping the copy for now: the next sync removes what's older than the window.
    let connection = syncer.set_live(ACCOUNT, vec!["gmail".into()], Some(30), false).unwrap();
    assert_eq!((connection.live.as_slice(), connection.recent_days), (&["gmail".to_owned()][..], Some(30)));
    assert!(on_disk(&old), "kept until the next sync");
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let gmail = report.gmail.unwrap().report.unwrap();
    assert!(gmail.info.iter().any(|i| i.contains("3 emails older than 30 days removed")), "{gmail:?}");
    assert!(!on_disk(&old) && !on_disk(&older) && on_disk(&recent));
    assert!(!drive.os_path(&p(&format!("{base}/2019"))).exists(), "empty month and year folders go too");
    // That mail is read from Gmail now.
    assert_eq!(names(&drive, &format!("{base}/2019/03")), ["04 Term sheet – Sarah Chen #18a0000000f00001"]);
    assert!(tools::ls(&drive, &Access::Owner, &p(&format!("{base}/2019/03"))).unwrap()[0].live);

    // Copied again: the next sync brings everything back.
    syncer.set_live(ACCOUNT, Vec::new(), None, false).unwrap();
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(report.gmail.unwrap().report.unwrap().added, 3);
    assert!(on_disk(&old) && on_disk(&older) && on_disk(&recent));

    // Live again, removing the copy at once: live keeps no email, so every copy Gmail still has goes.
    let connection = syncer.set_live(ACCOUNT, vec!["gmail".into()], None, true).unwrap();
    assert_eq!(connection.recent_days, Some(0));
    assert_eq!(connection.recent_days, Some(savant_core::config::RECENT_DAYS_DEFAULT));
    assert!(!on_disk(&old) && !on_disk(&older) && !on_disk(&recent));
    // A sync downloads nothing, so Gmail has no line of its own in the summary.
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert!(report.gmail.is_none(), "{}", report.summary());
    assert!(!on_disk(&old) && !on_disk(&older) && !on_disk(&recent));
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("investor update")).unwrap();
    assert_eq!(found.files_matched, 1);
    assert!(found.matches[0].path.to_string().ends_with("Investor update – Alex #18a0000000f00003/message.md"));

    // Copied again, then live while keeping the copy for now: the next sync clears it.
    syncer.set_live(ACCOUNT, Vec::new(), None, false).unwrap();
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert!(on_disk(&old) && on_disk(&older) && on_disk(&recent));
    syncer.set_live(ACCOUNT, vec!["gmail".into()], None, false).unwrap();
    assert!(on_disk(&old) && on_disk(&recent), "kept until the next sync");
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert!(report.gmail.is_none(), "{}", report.summary());
    assert!(!on_disk(&old) && !on_disk(&older) && !on_disk(&recent));
}

// ---------------------------------------------------------------------------------------------
// Google Drive

/// A minimal one-page PDF whose page shows `text` in Helvetica.
fn pdf_with_text(text: &str) -> Vec<u8> {
    let content = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes(),
    );
    out
}

fn drive_file(id: &str, name: &str, mime: &str, parent: &str, size: Option<u64>) -> Value {
    let mut file = json!({
        "id": id, "name": name, "mimeType": mime, "parents": [parent],
        "modifiedTime": "2026-04-01T10:00:00.000Z", "webViewLink": format!("https://drive.google.com/file/d/{id}/view"),
    });
    if let Some(size) = size {
        file["size"] = json!(size.to_string());
    }
    file
}

async fn mock_drive(server: &MockServer) {
    mock_token_refresh(server).await;
    let files = |files: Vec<Value>| ResponseTemplate::new(200).set_body_json(json!({ "files": files }));
    get("/drive/v3/files/root")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "root-id" })))
        .mount(server)
        .await;
    get("/drive/v3/files")
        .and(query_param("q", "'root-id' in parents and trashed = false"))
        .respond_with(files(vec![
            drive_file("f1", "Startup", "application/vnd.google-apps.folder", "root-id", None),
            drive_file("d1", "Plan", "application/vnd.google-apps.document", "root-id", None),
            drive_file("v1", "Demo.mp4", "video/mp4", "root-id", Some(1_200_000_000)),
            drive_file("x1", "Survey", "application/vnd.google-apps.form", "root-id", None),
        ]))
        .mount(server)
        .await;
    get("/drive/v3/files")
        .and(query_param("q", "'f1' in parents and trashed = false"))
        .respond_with(files(vec![drive_file("p1", "Deck.pdf", "application/pdf", "f1", Some(900))]))
        .mount(server)
        .await;
    get("/drive/v3/files")
        .and(query_param("q", "trashed = false and (fullText contains 'seed round')"))
        .respond_with(files(vec![
            drive_file("p1", "Deck.pdf", "application/pdf", "f1", Some(900)),
            drive_file("d1", "Plan", "application/vnd.google-apps.document", "root-id", None),
        ]))
        .mount(server)
        .await;
    get("/drive/v3/files")
        .and(query_param("q", "trashed = false and (fullText contains 'seed round') and 'f1' in parents"))
        .respond_with(files(vec![drive_file("p1", "Deck.pdf", "application/pdf", "f1", Some(900))]))
        .mount(server)
        .await;
    get("/drive/v3/files/f1")
        .and(query_param("fields", "id,name,parents"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "id": "f1", "name": "Startup", "parents": ["root-id"] })),
        )
        .mount(server)
        .await;
    get("/drive/v3/files/d1/export")
        .and(query_param("mimeType", "text/plain"))
        .respond_with(ResponseTemplate::new(200).set_body_string("Plan\r\nWe raise a seed round in May.\r\n"))
        .mount(server)
        .await;
    get("/drive/v3/files/p1")
        .and(query_param("alt", "media"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(pdf_with_text("Seed round deck for investors")))
        .mount(server)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn live_drive_lists_folders_reads_exports_and_uses_drives_search() {
    const ACCOUNT: &str = "files@gmail.com";
    let server = MockServer::start().await;
    mock_drive(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["drive"], &["drive"]);
    signed_in(&drive, ACCOUNT, &server);
    let base = format!("/personal/drive/{ACCOUNT}");

    // The copy's layout: folders, Google Docs named as the copy saves them, forms left out.
    assert_eq!(names(&drive, &base), ["Shared with me", "Startup", "Demo.mp4", "Plan.docx"]);
    assert_eq!(names(&drive, &format!("{base}/Startup")), ["Deck.pdf"]);

    // A Google Doc reads as its text, a PDF as what's in it; a video says where to see it.
    let plan = p(&format!("{base}/Plan.docx"));
    let text = tools::cat(&drive, &Access::Owner, &plan, 1, 0).unwrap();
    assert_eq!(text.lines, ["Plan", "We raise a seed round in May."]);
    let stat = tools::stat(&drive, &Access::Owner, &plan).unwrap();
    assert_eq!(stat.link.as_deref(), Some("https://drive.google.com/file/d/d1/view"));
    let video = tools::cat(&drive, &Access::Owner, &p(&format!("{base}/Demo.mp4")), 1, 0).unwrap();
    assert_eq!(video.lines[0], "(video, 1.2 GB — open it in Drive)");

    // grep asks Drive's full-text search, then matches the lines itself.
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("seed round")).unwrap();
    let mut files: Vec<String> = found.files().iter().map(ToString::to_string).collect();
    files.sort();
    assert_eq!(files, [format!("{base}/Plan.docx"), format!("{base}/Startup/Deck.pdf")]);
    let plan_line = found.matches.iter().find(|m| m.path == plan).unwrap();
    assert_eq!((plan_line.line, plan_line.text.as_str()), (2, "We raise a seed round in May."));
    assert!(found.matches.iter().any(|m| m.text.contains("Seed round deck for investors")));

    // Within a folder: only what's in it.
    let mut opts = GrepOptions::new("seed round");
    opts.path = p(&format!("{base}/Startup"));
    let found = tools::grep(&drive, &Access::Owner, &opts).unwrap();
    assert_eq!(found.files().iter().map(ToString::to_string).collect::<Vec<_>>(), [format!("{base}/Startup/Deck.pdf")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn drive_read_live_removes_only_the_copies_drive_still_has() {
    const ACCOUNT: &str = "copied-files@gmail.com";
    let server = MockServer::start().await;
    mock_drive(&server).await;
    // What the copy-sync sees: a Google Doc, and notes since deleted in Drive.
    let files = |files: Vec<Value>| ResponseTemplate::new(200).set_body_json(json!({ "files": files }));
    get("/drive/v3/files")
        .and(query_param("q", "trashed = false"))
        .respond_with(files(vec![
            drive_file("d1", "Plan", "application/vnd.google-apps.document", "root-id", None),
            drive_file("gone1", "Old notes.txt", "text/plain", "root-id", Some(13)),
        ]))
        .mount(&server)
        .await;
    get("/drive/v3/changes/startPageToken")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "startPageToken": "7" })))
        .mount(&server)
        .await;
    get("/drive/v3/files/d1/export")
        .and(query_param("mimeType", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"docx bytes".to_vec()))
        .mount(&server)
        .await;
    get("/drive/v3/files/gone1")
        .and(query_param("alt", "media"))
        .respond_with(ResponseTemplate::new(200).set_body_string("copied before"))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["drive"], &[]);
    let secrets = signed_in(&drive, ACCOUNT, &server);
    let syncer = Syncer::with_endpoints(&drive, secrets.as_ref(), Endpoints::all_at(&server.uri()));
    let base = format!("/personal/drive/{ACCOUNT}");
    let plan = p(&format!("{base}/Plan.docx"));
    let notes = p(&format!("{base}/Old notes.txt"));
    // A file of your own in the copy's folder (not from Drive).
    let mine = p(&format!("{base}/Taxes 2019.txt"));
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(report.drive.unwrap().report.unwrap().added, 2);
    std::fs::write(drive.os_path(&mine), "AGI 123456").unwrap();
    assert!(drive.os_path(&plan).is_file() && drive.os_path(&notes).is_file());

    // Since then, the notes were deleted in Drive (Drive still has the plan).
    get("/drive/v3/files/d1")
        .and(query_param("fields", "id,trashed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "d1", "trashed": false })))
        .mount(&server)
        .await;
    let connection = syncer.set_live(ACCOUNT, vec!["drive".into()], None, true).unwrap();
    assert_eq!((connection.live.as_slice(), connection.recent_days), (&["drive".to_owned()][..], None));
    assert!(!drive.os_path(&plan).exists(), "Drive has it: read live instead");
    assert!(drive.os_path(&notes).is_file(), "the only copy left of a file deleted in Drive stays");
    assert!(drive.os_path(&mine).is_file(), "files that never came from Drive stay");
    let listed = tools::ls(&drive, &Access::Owner, &p(&base)).unwrap();
    let plan_entry = listed.iter().find(|e| e.name == "Plan.docx").unwrap();
    assert!(plan_entry.live);
    assert!(listed.iter().any(|e| e.name == "Old notes.txt" && !e.live), "{listed:?}");

    // Syncing doesn't copy Drive while it's live.
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert!(report.drive.is_none(), "{report:?}");
    let requests = server.received_requests().await.unwrap_or_default();
    assert!(!requests.iter().any(|r| r.url.path().contains("/changes") && !r.url.path().ends_with("startPageToken")));

    // Copied again: what was removed comes back, and what was kept isn't downloaded twice.
    syncer.set_live(ACCOUNT, Vec::new(), None, false).unwrap();
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let drive_report = report.drive.unwrap().report.unwrap();
    assert_eq!((drive_report.added, drive_report.unchanged), (1, 1), "{drive_report:?}");
    assert!(drive.os_path(&plan).is_file() && drive.os_path(&notes).is_file());
    assert!(!drive.os_path(&p(&format!("{base}/Old notes (2).txt"))).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn drive_read_live_keeps_the_copy_when_drive_cant_be_asked() {
    const ACCOUNT: &str = "offline-files@gmail.com";
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["drive"], &[]);
    let secrets = signed_in(&drive, ACCOUNT, &server);
    let syncer = Syncer::with_endpoints(&drive, secrets.as_ref(), Endpoints::all_at(&server.uri()));
    // A file the copy kept after it was deleted in Drive ("Files deleted in Google Drive are kept
    // in Savant"), never known to sync: nothing to ask Drive, so it stays.
    let kept = p(&format!("/personal/drive/{ACCOUNT}/Taxes 2019.txt"));
    std::fs::create_dir_all(drive.os_path(&kept).parent().unwrap()).unwrap();
    std::fs::write(drive.os_path(&kept), "AGI 123456").unwrap();
    syncer.set_live(ACCOUNT, vec!["drive".into()], None, true).unwrap();
    assert!(drive.os_path(&kept).is_file());

    // Without the sign-in, nothing changes: not the copy, not the setting.
    syncer.set_live(ACCOUNT, Vec::new(), None, false).unwrap();
    secrets.delete(&google_key(ACCOUNT)).unwrap();
    assert!(syncer.set_live(ACCOUNT, vec!["drive".into()], None, true).is_err());
    assert!(drive.config().unwrap().connections[0].live.is_empty());
    assert!(drive.os_path(&kept).is_file());
}

// ---------------------------------------------------------------------------------------------
// Copies are only removed while Gmail still has the email.

fn write_mbox(dir: &std::path::Path, raws: &[String]) -> std::path::PathBuf {
    let path = dir.join("All mail.mbox");
    let mbox: String =
        raws.iter().map(|raw| format!("From 1@xxx Mon Jan 01 00:00:00 +0000 2018\r\n{raw}\r\n")).collect();
    std::fs::write(&path, mbox).unwrap();
    path
}

#[tokio::test(flavor = "multi_thread")]
async fn read_live_with_remove_copy_keeps_takeout_mail_gmail_no_longer_has() {
    const ACCOUNT: &str = "takeout@gmail.com";
    let server = MockServer::start().await;
    mock_gmail(&server, mailbox()).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["gmail"], &[]);
    let secrets = signed_in(&drive, ACCOUNT, &server);
    let base = format!("/personal/gmail/{ACCOUNT}");
    // A Takeout from years ago: an email Gmail still has, one deleted from Gmail since, and one
    // without a Message-ID (nothing to look it up by).
    let mut no_id =
        Mail::new("x", NaiveDate::from_ymd_opt(2018, 2, 1).unwrap(), "Receipt", "Shop <s@shop.com>", "Paid.");
    no_id.message_id = None;
    let deleted = Mail::new(
        "takeout-only",
        NaiveDate::from_ymd_opt(2018, 1, 10).unwrap(),
        "Signed contract",
        "Lawyer <law@firm.com>",
        "The signed shareholder contract.",
    );
    let mbox = write_mbox(dir.path(), &[mailbox()[0].raw(), deleted.raw(), no_id.raw()]);
    savant_core::ingest::mbox::import_gmail_mbox(&drive, &mbox, "personal", ACCOUNT).unwrap();
    let still_in_gmail = p(&format!("{base}/2019/03/04 Term sheet – Sarah Chen/message.md"));
    let gone_from_gmail = p(&format!("{base}/2018/01/10 Signed contract – Lawyer/message.md"));
    let unchecked = p(&format!("{base}/2018/02/01 Receipt – Shop/message.md"));
    for path in [&still_in_gmail, &gone_from_gmail, &unchecked] {
        assert!(drive.os_path(path).is_file(), "{path}");
    }

    // What the app's "Read live" button does: live, and the copy removed at once.
    let syncer = Syncer::with_endpoints(&drive, secrets.as_ref(), Endpoints::all_at(&server.uri()));
    syncer.set_live(ACCOUNT, vec!["gmail".into()], None, true).unwrap();
    assert!(!drive.os_path(&still_in_gmail).exists(), "Gmail has it (found by its Message-ID): read live instead");
    assert!(drive.os_path(&gone_from_gmail).is_file(), "the only copy left of an email deleted in Gmail stays");
    assert!(drive.os_path(&unchecked).is_file(), "can't be looked up in Gmail, so it stays");
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("shareholder contract")).unwrap();
    assert_eq!(found.files().iter().map(ToString::to_string).collect::<Vec<_>>(), [gone_from_gmail.to_string()]);
    assert_eq!(names(&drive, &format!("{base}/2019/03")), ["04 Term sheet – Sarah Chen #18a0000000f00001"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn recent_window_prune_keeps_copies_gmail_no_longer_has() {
    const ACCOUNT: &str = "prune@gmail.com";
    let server = MockServer::start().await;
    mock_gmail(&server, mailbox()).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["gmail"], &[]);
    let secrets = signed_in(&drive, ACCOUNT, &server);
    let syncer = Syncer::with_endpoints(&drive, secrets.as_ref(), Endpoints::all_at(&server.uri()));
    let base = format!("/personal/gmail/{ACCOUNT}");

    // A full copy, as before.
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(report.gmail.unwrap().report.unwrap().added, 4);
    let deleted = p(&format!("{base}/2019/03/04 Term sheet – Sarah Chen/message.md"));
    let lunch = p(&format!("{base}/2019/05/20 Lunch – Bob/message.md"));
    assert!(drive.os_path(&deleted).is_file() && drive.os_path(&lunch).is_file());

    // The term sheet is deleted in Gmail (the copy keeps it: sync never removes mail).
    server.reset().await;
    mock_gmail(&server, mailbox().into_iter().skip(1).collect()).await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert!(drive.os_path(&deleted).is_file(), "the copy keeps mail deleted in Gmail");

    // Read live (keeping the copy for now); the next sync prunes what's older than 30 days, but
    // only what Gmail still has.
    syncer.set_live(ACCOUNT, vec!["gmail".into()], Some(30), false).unwrap();
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let gmail = report.gmail.unwrap().report.unwrap();
    assert!(gmail.info.iter().any(|i| i.contains("2 emails older than 30 days removed")), "{gmail:?}");
    assert!(!drive.os_path(&lunch).exists(), "Gmail has it: read live instead");
    assert!(drive.os_path(&deleted).is_file(), "the only copy left of an email deleted in Gmail stays");
    // Gmail no longer has it at all: it isn't asked about again on every sync.
    let asked = || async {
        let requests = server.received_requests().await.unwrap_or_default();
        requests
            .iter()
            .filter(|r| r.url.path().ends_with("/18a0000000f00001") && param(r, "format").as_deref() == Some("minimal"))
            .count()
    };
    let before = asked().await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!((before, asked().await), (1, 1));

    // When Gmail can't be asked, nothing is pruned that run.
    syncer.set_live(ACCOUNT, Vec::new(), None, false).unwrap();
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert!(drive.os_path(&lunch).is_file(), "copied again");
    syncer.set_live(ACCOUNT, vec!["gmail".into()], Some(30), false).unwrap();
    Mock::given(method("GET"))
        .and(path_regex(r"^/gmail/v1/users/me/messages/[^/]+$"))
        .and(query_param("format", "minimal"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "error": { "message": "Bad request" } })))
        .with_priority(1)
        .mount(&server)
        .await;
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let gmail = report.gmail.unwrap().report.unwrap();
    assert!(gmail.info.iter().any(|i| i.contains("older copies kept for now")), "{gmail:?}");
    assert!(drive.os_path(&lunch).is_file() && drive.os_path(&deleted).is_file());
}

// ---------------------------------------------------------------------------------------------
// Live email paths lead back to the email, in any process.

/// What a new process would have: new sources (nothing remembered) and an empty cache.
fn fresh_process(drive: &Drive, secrets: &Arc<MemoryStore>, server: &MockServer) {
    let provider = LiveProvider::with_endpoints(secrets.clone(), Endpoints::all_at(&server.uri()));
    savant_core::live::install(drive.root(), Arc::new(provider));
    savant_core::live::clear_cache();
}

#[tokio::test(flavor = "multi_thread")]
async fn gmail_email_gmail_got_long_after_it_was_sent_is_listed_and_read_by_its_path() {
    const ACCOUNT: &str = "skew@gmail.com";
    let mut mail = mailbox();
    let mut fetched = Mail::new(
        "18a0000000f0beef",
        NaiveDate::from_ymd_opt(2019, 3, 10).unwrap(),
        "Old invoice",
        "Vendor <billing@vendor.com>",
        "Invoice number 4471 for the warehouse lease.",
    );
    // Brought into Gmail two years later (a POP fetch or an import keeps the old Date header).
    fetched.received_ms = noon(NaiveDate::from_ymd_opt(2021, 6, 15).unwrap()).timestamp_millis();
    mail.push(fetched);
    let server = MockServer::start().await;
    mock_gmail(&server, mail).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["gmail"], &["gmail"]);
    let secrets = signed_in(&drive, ACCOUNT, &server);
    let base = format!("/personal/gmail/{ACCOUNT}");

    // It goes by the day Gmail got it, where its month lists it.
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("warehouse lease")).unwrap();
    let files: Vec<String> = found.files().iter().map(ToString::to_string).collect();
    let path = format!("{base}/2021/06/15 Old invoice – Vendor #18a0000000f0beef/message.md");
    assert_eq!(files, std::slice::from_ref(&path));

    // Another process (the MCP server after a sync rebuilt its sources, or `savant cat`).
    fresh_process(&drive, &secrets, &server);
    let text = tools::cat(&drive, &Access::Owner, &p(&path), 1, 0).unwrap();
    assert!(text.lines.iter().any(|l| l.contains("warehouse lease")), "{:?}", text.lines);
    fresh_process(&drive, &secrets, &server);
    assert_eq!(names(&drive, &format!("{base}/2021/06")), ["15 Old invoice – Vendor #18a0000000f0beef"]);
    assert_eq!(names(&drive, &format!("{base}/2019/03")), ["04 Term sheet – Sarah Chen #18a0000000f00001"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn gmail_path_resolves_on_a_busy_day_and_a_busy_month_says_it_shows_the_newest() {
    const ACCOUNT: &str = "busy@gmail.com";
    let day = NaiveDate::from_ymd_opt(2020, 2, 12).unwrap();
    let mut mail: Vec<Mail> = (0..600)
        .map(|i| {
            let mut m =
                Mail::new(&format!("18b00000000{i:05}"), day, &format!("Newsletter {i}"), "News <n@x.com>", "news");
            m.received_ms = (noon(day) + chrono::Duration::minutes(i - 300)).timestamp_millis();
            m
        })
        .collect();
    // The one wanted arrived first that day (not among the newest 500).
    mail[0].subject = "Board minutes".into();
    mail[0].body = "Minutes of the quarterly board meeting.".into();
    let server = MockServer::start().await;
    mock_gmail(&server, mail).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["gmail"], &["gmail"]);
    let secrets = signed_in(&drive, ACCOUNT, &server);
    let base = format!("/personal/gmail/{ACCOUNT}");

    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("quarterly board meeting")).unwrap();
    let files: Vec<String> = found.files().iter().map(ToString::to_string).collect();
    assert_eq!(files, [format!("{base}/2020/02/12 Board minutes – News #18b0000000000000/message.md")]);
    fresh_process(&drive, &secrets, &server);
    let read = tools::cat(&drive, &Access::Owner, &p(&files[0]), 1, 0).unwrap();
    assert!(read.lines.iter().any(|l| l.contains("quarterly board meeting")));

    // The month lists its newest 500, and says there are more.
    let month = names(&drive, &format!("{base}/2020/02"));
    assert_eq!(month.len(), 501, "{:?}", &month[..3]);
    assert!(month.contains(&"More emails in Gmail.md".to_owned()));
    let more =
        tools::cat(&drive, &Access::Owner, &p(&format!("{base}/2020/02/More emails in Gmail.md")), 1, 0).unwrap();
    assert!(more.lines[0].contains("more than 500 emails"), "{:?}", more.lines);
}

#[tokio::test(flavor = "multi_thread")]
async fn takeout_email_without_message_id_is_not_shown_twice() {
    const ACCOUNT: &str = "no-message-id@gmail.com";
    let mut mail = mailbox();
    mail[1].message_id = None;
    let lunch = mail[1].clone();
    let server = MockServer::start().await;
    mock_gmail(&server, mail).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["gmail"], &["gmail"]);
    signed_in(&drive, ACCOUNT, &server);
    // The same email from a Takeout (Takeout puts Gmail's headers on top).
    let raw = format!("X-GM-THRID: 1\r\nX-Gmail-Labels: Inbox\r\n{}", lunch.raw());
    let mbox = write_mbox(dir.path(), &[raw]);
    savant_core::ingest::mbox::import_gmail_mbox(&drive, &mbox, "personal", ACCOUNT).unwrap();

    let month = tools::ls(&drive, &Access::Owner, &p(&format!("/personal/gmail/{ACCOUNT}/2019/05"))).unwrap();
    assert_eq!(month.len(), 1, "the same email twice: {month:?}");
    assert!(!month[0].live, "the copy, from disk");
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("lunch on friday")).unwrap();
    assert_eq!(found.files_matched, 1, "{:?}", found.files());
}

// ---------------------------------------------------------------------------------------------
// What's listed keeps up: with a sync, and with new mail and files.

#[tokio::test(flavor = "multi_thread")]
async fn gmail_ls_after_sync_does_not_show_the_copied_email_twice() {
    const ACCOUNT: &str = "after-sync@gmail.com";
    let server = MockServer::start().await;
    mock_gmail(&server, mailbox()).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["gmail"], &["gmail"]);
    let secrets = signed_in(&drive, ACCOUNT, &server);
    let (month, _) = mailbox()[3].place();
    let month = format!("/personal/gmail/{ACCOUNT}/{month}");
    let before = tools::ls(&drive, &Access::Owner, &p(&month)).unwrap();
    let recent: Vec<_> = before.iter().filter(|e| e.name.contains("Seed round notes")).collect();
    assert_eq!(recent.len(), 1, "{before:?}");
    assert!(recent[0].live);

    // The background sync copies the recent email: it shows once, from disk.
    let syncer = Syncer::with_endpoints(&drive, secrets.as_ref(), Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let after = tools::ls(&drive, &Access::Owner, &p(&month)).unwrap();
    let recent: Vec<_> = after.iter().filter(|e| e.name.contains("Seed round notes")).collect();
    assert_eq!(recent.len(), 1, "copied and live side by side: {after:?}");
    assert!(!recent[0].live);
}

#[tokio::test(flavor = "multi_thread")]
async fn gmail_month_listing_picks_up_new_mail_once_the_listing_expires() {
    const ACCOUNT: &str = "new-mail@gmail.com";
    let server = MockServer::start().await;
    mock_gmail(&server, mailbox()).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["gmail"], &["gmail"]);
    signed_in(&drive, ACCOUNT, &server);
    let month = format!("/personal/gmail/{ACCOUNT}/2019/03");
    assert_eq!(names(&drive, &month).len(), 1);

    let mut mail = mailbox();
    let late =
        Mail::new("18a0000000f0new1", NaiveDate::from_ymd_opt(2019, 3, 20).unwrap(), "Late", "Bob <b@x.com>", "hi");
    mail.push(late);
    server.reset().await;
    mock_gmail(&server, mail).await;
    savant_core::live::clear_cache(); // as when the 5-minute listing expires
    assert_eq!(names(&drive, &month).len(), 2, "new mail shows in a month listed before");
}

async fn mount_root(server: &MockServer, files: Vec<Value>) {
    mock_token_refresh(server).await;
    get("/drive/v3/files/root")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "root-id" })))
        .mount(server)
        .await;
    get("/drive/v3/files")
        .and(query_param("q", "'root-id' in parents and trashed = false"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "files": files })))
        .mount(server)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn drive_listing_picks_up_new_files_once_the_listing_expires() {
    const ACCOUNT: &str = "new-files@gmail.com";
    let server = MockServer::start().await;
    mount_root(&server, vec![drive_file("a1", "a.txt", "text/plain", "root-id", Some(1))]).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["drive"], &["drive"]);
    signed_in(&drive, ACCOUNT, &server);
    let base = format!("/personal/drive/{ACCOUNT}");
    assert_eq!(names(&drive, &base), ["Shared with me", "a.txt"]);

    server.reset().await;
    let both = vec![
        drive_file("a1", "a.txt", "text/plain", "root-id", Some(1)),
        drive_file("b1", "b.txt", "text/plain", "root-id", Some(1)),
    ];
    mount_root(&server, both).await;
    savant_core::live::clear_cache(); // as when the 5-minute listing expires
    assert_eq!(names(&drive, &base), ["Shared with me", "a.txt", "b.txt"], "a new Drive file shows");
}

// ---------------------------------------------------------------------------------------------
// Drive: folders and files with the same name.

const FOLDER: &str = "application/vnd.google-apps.folder";

async fn mock_drive_same_names(server: &MockServer) {
    mock_token_refresh(server).await;
    let files = |files: Vec<Value>| ResponseTemplate::new(200).set_body_json(json!({ "files": files }));
    get("/drive/v3/files/root")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "root-id" })))
        .mount(server)
        .await;
    get("/drive/v3/files")
        .and(query_param("q", "'root-id' in parents and trashed = false"))
        .respond_with(files(vec![
            drive_file("fA", "Notes", FOLDER, "root-id", None),
            drive_file("fB", "Notes", FOLDER, "root-id", None),
            drive_file("t1", "todo.txt", "text/plain", "root-id", Some(20)),
            drive_file("t2", "todo.txt", "text/plain", "root-id", Some(20)),
        ]))
        .mount(server)
        .await;
    for (folder, file) in [("fA", "nA"), ("fB", "nB")] {
        get("/drive/v3/files")
            .and(query_param("q", format!("'{folder}' in parents and trashed = false").as_str()))
            .respond_with(files(vec![drive_file(file, "plan.txt", "text/plain", folder, Some(20))]))
            .mount(server)
            .await;
    }
    get("/drive/v3/files")
        .and(query_param("q", "trashed = false and (fullText contains 'warehouse')"))
        .respond_with(files(vec![drive_file("nB", "plan.txt", "text/plain", "fB", Some(20))]))
        .mount(server)
        .await;
    get("/drive/v3/files")
        .and(query_param("q", "trashed = false and (fullText contains 'payroll')"))
        .respond_with(files(vec![drive_file("t2", "todo.txt", "text/plain", "root-id", Some(20))]))
        .mount(server)
        .await;
    get("/drive/v3/files/fB")
        .and(query_param("fields", "id,name,parents"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "id": "fB", "name": "Notes", "parents": ["root-id"] })),
        )
        .mount(server)
        .await;
    for (id, text) in [
        ("nA", "plan A: hire a designer\n"),
        ("nB", "plan B: sign the warehouse lease\n"),
        ("t1", "todo 1: buy milk\n"),
        ("t2", "todo 2: run payroll\n"),
    ] {
        get(&format!("/drive/v3/files/{id}"))
            .and(query_param("alt", "media"))
            .respond_with(ResponseTemplate::new(200).set_body_string(text))
            .mount(server)
            .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn drive_grep_path_in_a_same_named_folder_reads_the_file_grep_matched() {
    const ACCOUNT: &str = "same-folders@gmail.com";
    let server = MockServer::start().await;
    mock_drive_same_names(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["drive"], &["drive"]);
    let secrets = signed_in(&drive, ACCOUNT, &server);
    let base = format!("/personal/drive/{ACCOUNT}");

    assert_eq!(names(&drive, &base), ["Notes", "Notes (2)", "Shared with me", "todo (2).txt", "todo.txt"]);
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("warehouse")).unwrap();
    let files: Vec<String> = found.files().iter().map(ToString::to_string).collect();
    assert_eq!(files, [format!("{base}/Notes (2)/plan.txt")]);
    // The path reads what grep matched, here and in another process.
    let _ = names(&drive, &format!("{base}/Notes"));
    let text = tools::cat(&drive, &Access::Owner, &p(&files[0]), 1, 0).unwrap();
    assert_eq!(text.lines, ["plan B: sign the warehouse lease"]);
    fresh_process(&drive, &secrets, &server);
    let text = tools::cat(&drive, &Access::Owner, &p(&files[0]), 1, 0).unwrap();
    assert_eq!(text.lines, ["plan B: sign the warehouse lease"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn drive_grep_path_of_a_same_named_file_reads_the_file_grep_matched() {
    const ACCOUNT: &str = "same-files@gmail.com";
    let server = MockServer::start().await;
    mock_drive_same_names(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with(dir.path(), ACCOUNT, &["drive"], &["drive"]);
    let secrets = signed_in(&drive, ACCOUNT, &server);

    // grep first (nothing listed yet), then read the path in a fresh process.
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("payroll")).unwrap();
    let files: Vec<String> = found.files().iter().map(ToString::to_string).collect();
    assert_eq!(files, [format!("/personal/drive/{ACCOUNT}/todo (2).txt")]);
    fresh_process(&drive, &secrets, &server);
    let text = tools::cat(&drive, &Access::Owner, &p(&files[0]), 1, 0).unwrap();
    assert_eq!(text.lines, ["todo 2: run payroll"]);
}
