#![allow(clippy::unwrap_used)]

//! Live sync against a fake Google (wiremock): sign-in, Gmail first sync and history, Drive first
//! sync and changes. Nothing here talks to the real Google.

use std::io::{Read, Write};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use savant_core::tools::{self, GrepOptions};
use savant_core::{Access, Connection, Drive, GoogleApp, VPath};
use savant_sync::secrets::{MemoryStore, SecretStore, google_key};
use savant_sync::{Endpoints, Syncer};
use serde_json::json;
use wiremock::matchers::{body_string_contains, header, method, path, path_regex, query_param};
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

async fn mock_token_refresh(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=rt"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "access_token": "at", "expires_in": 3600 })))
        .mount(server)
        .await;
}

fn get(server_path: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET")).and(path(server_path)).and(header("authorization", "Bearer at"))
}

fn grep(drive: &Drive, pattern: &str) -> Vec<String> {
    let result = tools::grep(drive, &Access::Owner, &GrepOptions::new(pattern)).unwrap();
    result.files().into_iter().map(ToString::to_string).collect()
}

fn ignore_progress(_: savant_sync::Progress) {}

// ---------------------------------------------------------------------------------------------
// Sign-in

#[tokio::test]
async fn signing_in_remembers_the_account_and_keeps_the_token_in_the_keychain() {
    let server = MockServer::start().await;
    let claims = URL_SAFE_NO_PAD.encode(br#"{"email":"Alex@Gmail.com"}"#);
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains("code=the-code"))
        .and(body_string_contains("code_verifier="))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at", "expires_in": 3600, "refresh_token": "rt-new",
            "scope": "openid https://www.googleapis.com/auth/gmail.readonly email",
            "id_token": format!("header.{claims}.sig"),
        })))
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &[]);
    let secrets = MemoryStore::default();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));

    // Play the browser: follow Google's redirect back to the local address with a code.
    let connection = syncer
        .connect_google("personal", &["gmail".into(), "drive".into()], None, |url| {
            let url = url::Url::parse(url).unwrap();
            let param = |k: &str| url.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned()).unwrap();
            assert_eq!(param("code_challenge_method"), "S256");
            assert_eq!(param("access_type"), "offline");
            assert!(param("scope").contains("gmail.readonly"));
            let redirect = url::Url::parse(&param("redirect_uri")).unwrap();
            let state = param("state");
            std::thread::spawn(move || {
                // A stray request (like a favicon) is ignored, then the real answer arrives.
                for target in ["/favicon.ico".to_owned(), format!("/?code=the-code&state={state}")] {
                    let mut stream = std::net::TcpStream::connect(redirect.socket_addrs(|| None).unwrap()[0]).unwrap();
                    write!(stream, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
                    let mut response = String::new();
                    stream.read_to_string(&mut response).unwrap();
                }
            });
            Ok(())
        })
        .await
        .unwrap();

    assert_eq!(connection.account, "alex@gmail.com");
    // Drive wasn't granted on the consent page, so only Gmail is synced.
    assert_eq!(connection.services, ["gmail"]);
    // A new account reads Gmail live, with no email copied.
    assert_eq!(connection.live, ["gmail"]);
    assert_eq!(connection.recent_days, Some(savant_core::config::RECENT_DAYS_DEFAULT));
    assert_eq!(secrets.get(&google_key(ACCOUNT)).unwrap().as_deref(), Some("rt-new"));
    let config = drive.config().unwrap();
    assert_eq!(config.connections.len(), 1);
    assert!(!std::fs::read_to_string(drive.root().join(".savant/config.toml")).unwrap().contains("rt-new"));
}

#[tokio::test]
async fn a_tampered_sign_in_answer_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &[]);
    let secrets = MemoryStore::default();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at("http://127.0.0.1:9"));
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        syncer.connect_google("personal", &["gmail".into()], None, |url| {
            let url = url::Url::parse(url).unwrap();
            let redirect = url.query_pairs().find(|(k, _)| k == "redirect_uri").map(|(_, v)| v.into_owned()).unwrap();
            let addr = url::Url::parse(&redirect).unwrap().socket_addrs(|| None).unwrap()[0];
            std::thread::spawn(move || {
                let mut stream = std::net::TcpStream::connect(addr).unwrap();
                write!(stream, "GET /?code=stolen&state=wrong HTTP/1.1\r\n\r\n").unwrap();
                let mut response = String::new();
                stream.read_to_string(&mut response).unwrap();
                assert!(response.contains("expired"), "{response}");
            });
            Ok(())
        }),
    )
    .await;
    // Still waiting for a genuine answer: the wrong `state` was not accepted.
    assert!(result.is_err());
    assert!(secrets.get(&google_key(ACCOUNT)).unwrap().is_none());
}

// ---------------------------------------------------------------------------------------------
// Gmail

fn email(id: &str, subject: &str, body: &str) -> String {
    let raw = format!(
        "Message-ID: <{id}@example.com>\r\nFrom: Sarah Chen <sarah@northstar.vc>\r\nTo: alex@gmail.com\r\n\
         Date: Tue, 12 May 2026 09:14:00 -0700\r\nSubject: {subject}\r\n\r\n{body}\r\n"
    );
    URL_SAFE_NO_PAD.encode(raw)
}

async fn mock_gmail_basics(server: &MockServer) {
    mock_token_refresh(server).await;
    get("/gmail/v1/users/me/labels")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "labels": [
            { "id": "INBOX", "name": "INBOX" }, { "id": "Label_1", "name": "Fundraising" } ] })))
        .mount(server)
        .await;
    for (id, subject, body) in [
        ("m1", "Re: Seed timing", "Start talking to seed investors once the prototype works."),
        ("m2", "Dinner", "Lisbon restaurants list attached."),
        ("m3", "Term sheet", "Pre-money valuation is 10M."),
    ] {
        get(&format!("/gmail/v1/users/me/messages/{id}"))
            .and(query_param("format", "raw"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": id, "threadId": format!("t-{id}"), "labelIds": ["INBOX", "Label_1"], "raw": email(id, subject, body)
            })))
            .mount(server)
            .await;
    }
}

#[tokio::test]
async fn gmail_first_sync_files_every_email_with_its_labels() {
    let server = MockServer::start().await;
    mock_gmail_basics(&server).await;
    get("/gmail/v1/users/me/profile")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "historyId": "100" })))
        .mount(&server)
        .await;
    get("/gmail/v1/users/me/messages")
        .and(query_param("q", "-in:drafts"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "messages": [{ "id": "m1" }, { "id": "m2" }] })))
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["gmail"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));

    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let gmail = report.gmail.unwrap().report.unwrap();
    assert_eq!(gmail.added, 2, "{gmail:?}");
    assert_eq!(
        grep(&drive, "seed investors"),
        ["/personal/gmail/alex@gmail.com/2026/05/12 Re Seed timing – Sarah Chen/message.md"]
    );
    let mut labels = GrepOptions::new(r#"^labels: \["Inbox","Fundraising"\]"#);
    labels.regex = true;
    assert_eq!(tools::grep(&drive, &Access::Owner, &labels).unwrap().files_matched, 2);
    assert!(drive.config().unwrap().connection(ACCOUNT).unwrap().last_sync.is_some());

    // Next time, only what Gmail's history says is new is downloaded.
    server.reset().await;
    mock_gmail_basics(&server).await;
    get("/gmail/v1/users/me/history")
        .and(query_param("startHistoryId", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "history": [
                { "messagesAdded": [{ "message": { "id": "m3", "labelIds": ["INBOX"] } }] },
                { "messagesAdded": [{ "message": { "id": "m1", "labelIds": ["INBOX"] } }] },
                { "messagesAdded": [{ "message": { "id": "spam1", "labelIds": ["SPAM"] } }] }
            ],
            "historyId": "120"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(report.gmail.unwrap().report.unwrap().added, 1);
    assert_eq!(grep(&drive, "Pre-money").len(), 1);

    // When Gmail no longer has history that old, Savant lists everything again — without duplicates.
    server.reset().await;
    mock_gmail_basics(&server).await;
    get("/gmail/v1/users/me/history")
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({ "error": { "message": "Requested entity was not found." } })),
        )
        .mount(&server)
        .await;
    get("/gmail/v1/users/me/profile")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "historyId": "500" })))
        .mount(&server)
        .await;
    get("/gmail/v1/users/me/messages")
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "messages": [{ "id": "m1" }, { "id": "m2" }, { "id": "m3" }] })),
        )
        .mount(&server)
        .await;
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(report.gmail.unwrap().report.unwrap().added, 0);
    let month =
        tools::ls(&drive, &Access::Owner, &VPath::parse("/personal/gmail/alex@gmail.com/2026/05").unwrap()).unwrap();
    assert_eq!(month.len(), 3);
}

#[tokio::test]
async fn an_expired_sign_in_says_so() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(
            json!({ "error": "invalid_grant", "error_description": "Token has been expired or revoked." }),
        ))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["gmail"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let err = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap_err();
    assert!(matches!(err, savant_sync::Error::SignInExpired), "{err}");
}

#[tokio::test]
async fn disconnecting_forgets_the_sign_in_but_keeps_the_files() {
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["gmail"]);
    std::fs::create_dir_all(drive.root().join("personal/gmail/alex@gmail.com")).unwrap();
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::new(&drive, &secrets);
    syncer.disconnect("Alex@Gmail.com").unwrap();
    assert!(drive.config().unwrap().connections.is_empty());
    assert!(secrets.get(&google_key(ACCOUNT)).unwrap().is_none());
    assert!(drive.root().join("personal/gmail/alex@gmail.com").is_dir());
}

// ---------------------------------------------------------------------------------------------
// Google Drive

fn docx(text: &str) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    let mut zip = zip_writer(&mut buf);
    zip_file(
        &mut zip,
        "word/document.xml",
        &format!("<w:document><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>"),
    );
    drop(zip);
    buf.into_inner()
}

// A tiny stored-only zip writer, so this test needs no zip library.
struct MiniZip<'a> {
    out: &'a mut std::io::Cursor<Vec<u8>>,
    entries: Vec<(String, u32, u32, u32)>,
}

fn zip_writer(out: &mut std::io::Cursor<Vec<u8>>) -> MiniZip<'_> {
    MiniZip { out, entries: Vec::new() }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn zip_file(zip: &mut MiniZip<'_>, name: &str, body: &str) {
    let offset = zip.out.position() as u32;
    let (crc, len) = (crc32(body.as_bytes()), body.len() as u32);
    let w = &mut zip.out;
    w.write_all(&0x0403_4b50u32.to_le_bytes()).unwrap();
    w.write_all(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
    w.write_all(&crc.to_le_bytes()).unwrap();
    w.write_all(&len.to_le_bytes()).unwrap();
    w.write_all(&len.to_le_bytes()).unwrap();
    w.write_all(&(name.len() as u16).to_le_bytes()).unwrap();
    w.write_all(&0u16.to_le_bytes()).unwrap();
    w.write_all(name.as_bytes()).unwrap();
    w.write_all(body.as_bytes()).unwrap();
    zip.entries.push((name.to_owned(), crc, len, offset));
}

impl Drop for MiniZip<'_> {
    fn drop(&mut self) {
        let start = self.out.position() as u32;
        for (name, crc, len, offset) in &self.entries {
            let w = &mut self.out;
            w.write_all(&0x0201_4b50u32.to_le_bytes()).unwrap();
            w.write_all(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap();
            w.write_all(&crc.to_le_bytes()).unwrap();
            w.write_all(&len.to_le_bytes()).unwrap();
            w.write_all(&len.to_le_bytes()).unwrap();
            w.write_all(&(name.len() as u16).to_le_bytes()).unwrap();
            w.write_all(&[0; 12]).unwrap();
            w.write_all(&offset.to_le_bytes()).unwrap();
            w.write_all(name.as_bytes()).unwrap();
        }
        let size = self.out.position() as u32 - start;
        let n = self.entries.len() as u16;
        let w = &mut self.out;
        w.write_all(&0x0605_4b50u32.to_le_bytes()).unwrap();
        w.write_all(&[0, 0, 0, 0]).unwrap();
        w.write_all(&n.to_le_bytes()).unwrap();
        w.write_all(&n.to_le_bytes()).unwrap();
        w.write_all(&size.to_le_bytes()).unwrap();
        w.write_all(&start.to_le_bytes()).unwrap();
        w.write_all(&0u16.to_le_bytes()).unwrap();
    }
}

#[tokio::test]
async fn drive_first_sync_copies_folders_exports_docs_and_follows_changes() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    get("/drive/v3/files/root")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "root" })))
        .mount(&server)
        .await;
    get("/drive/v3/changes/startPageToken")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "startPageToken": "10" })))
        .mount(&server)
        .await;
    get("/drive/v3/files")
        .and(query_param("q", "trashed = false"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "files": [
            { "id": "f-legal", "name": "Legal", "mimeType": "application/vnd.google-apps.folder", "parents": ["root"], "modifiedTime": "2026-05-01T10:00:00Z" },
            { "id": "d1", "name": "Agreement.txt", "mimeType": "text/plain", "parents": ["f-legal"], "modifiedTime": "2026-05-15T10:00:00Z", "size": "40" },
            { "id": "d2", "name": "Pricing plan", "mimeType": "application/vnd.google-apps.document", "parents": ["root"], "modifiedTime": "2026-05-20T10:00:00Z" },
            { "id": "d3", "name": "Survey", "mimeType": "application/vnd.google-apps.form", "parents": ["root"], "modifiedTime": "2026-05-20T10:00:00Z" },
            { "id": "d4", "name": "Team: notes?.txt", "mimeType": "text/plain", "parents": ["someone-elses-folder"], "modifiedTime": "2026-05-21T10:00:00Z" },
            { "id": "d5", "name": "huge.mov", "mimeType": "video/quicktime", "parents": ["root"], "modifiedTime": "2026-05-21T10:00:00Z", "size": "999999999999" }
        ] })))
        .mount(&server)
        .await;
    get("/drive/v3/files/d1")
        .and(query_param("alt", "media"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"SIMPLE AGREEMENT FOR FUTURE EQUITY\n".to_vec()))
        .mount(&server)
        .await;
    get("/drive/v3/files/d2/export")
        .and(query_param("mimeType", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(docx("Usage-based pricing with a free tier")))
        .mount(&server)
        .await;
    get("/drive/v3/files/d4")
        .and(query_param("alt", "media"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"shared team notes\n".to_vec()))
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["drive"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));

    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let files = report.drive.unwrap().report.unwrap();
    assert_eq!(files.added, 3, "{files:?}");
    assert!(files.warnings.iter().any(|w| w.contains("huge.mov")), "{:?}", files.warnings);
    let base = "/personal/drive/alex@gmail.com";
    assert_eq!(grep(&drive, "FUTURE EQUITY"), [format!("{base}/Legal/Agreement.txt")]);
    assert_eq!(grep(&drive, "free tier"), [format!("{base}/Pricing plan.docx")]);
    assert_eq!(grep(&drive, "team notes"), [format!("{base}/Shared with me/Team notes .txt")]);

    // A rename upstream moves the file; unchanged files aren't downloaded again.
    server.reset().await;
    mock_token_refresh(&server).await;
    get("/drive/v3/changes")
        .and(query_param("pageToken", "10"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "changes": [{ "fileId": "d1", "removed": false, "file":
                { "id": "d1", "name": "Agreement v2.txt", "mimeType": "text/plain", "parents": ["f-legal"], "modifiedTime": "2026-06-01T10:00:00Z" } }],
            "newStartPageToken": "11"
        })))
        .mount(&server)
        .await;
    get("/drive/v3/files/d1")
        .and(query_param("alt", "media"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"SIMPLE AGREEMENT FOR FUTURE EQUITY v2\n".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    let report = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(report.drive.unwrap().report.unwrap().updated, 1);
    assert_eq!(grep(&drive, "FUTURE EQUITY"), [format!("{base}/Legal/Agreement v2.txt")]);
    assert!(!drive.root().join("personal/drive/alex@gmail.com/Legal/Agreement.txt").exists());
}

// ---------------------------------------------------------------------------------------------
// Nothing is ever skipped for good

async fn mock_gmail_list(server: &MockServer, ids: &[&str]) {
    get("/gmail/v1/users/me/profile")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "historyId": "100" })))
        .mount(server)
        .await;
    let messages: Vec<Value> = ids.iter().map(|id| json!({ "id": id })).collect();
    get("/gmail/v1/users/me/messages")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "messages": messages })))
        .mount(server)
        .await;
}

use serde_json::Value;

#[tokio::test]
async fn an_email_that_failed_to_download_arrives_on_the_next_sync() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    get("/gmail/v1/users/me/labels")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "labels": [] })))
        .mount(&server)
        .await;
    mock_gmail_list(&server, &["m1", "m2"]).await;
    get("/gmail/v1/users/me/messages/m1")
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({ "id": "m1", "threadId": "t", "labelIds": [], "raw": email("m1", "One", "first") }),
            ),
        )
        .mount(&server)
        .await;
    get("/gmail/v1/users/me/messages/m2")
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({ "error": { "message": "forbidden for now" } })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["gmail"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let first = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(first.gmail.unwrap().report.unwrap().added, 1);

    // Next run: m2 works now. It must be fetched even though history has nothing new.
    server.reset().await;
    mock_token_refresh(&server).await;
    get("/gmail/v1/users/me/labels")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "labels": [] })))
        .mount(&server)
        .await;
    mock_gmail_list(&server, &["m1", "m2"]).await;
    get("/gmail/v1/users/me/history")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "historyId": "130" })))
        .mount(&server)
        .await;
    get("/gmail/v1/users/me/messages/m2")
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({ "id": "m2", "threadId": "t", "labelIds": [], "raw": email("m2", "Two", "second") }),
            ),
        )
        .expect(1)
        .mount(&server)
        .await;
    let second = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(second.gmail.unwrap().report.unwrap().added, 1);
    assert_eq!(grep(&drive, "second").len(), 1);
}

#[tokio::test]
async fn an_email_that_could_not_be_saved_is_tried_again() {
    let server = MockServer::start().await;
    mock_gmail_basics(&server).await;
    mock_gmail_list(&server, &["m1"]).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["gmail"]);
    // Something in the way: a file where the year's folder goes, so saving fails.
    let blocker = drive.root().join("personal/gmail/alex@gmail.com/2026");
    std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
    std::fs::write(&blocker, "").unwrap();
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let first = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap().gmail.unwrap().report.unwrap();
    assert_eq!(first.added, 0);
    assert!(first.warnings.iter().any(|w| w.contains("couldn't be saved")), "{:?}", first.warnings);

    std::fs::remove_file(&blocker).unwrap();
    server.reset().await;
    mock_gmail_basics(&server).await;
    mock_gmail_list(&server, &["m1"]).await;
    get("/gmail/v1/users/me/history")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "historyId": "130" })))
        .mount(&server)
        .await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(grep(&drive, "seed investors").len(), 1);
}

#[tokio::test]
async fn an_email_deleted_before_it_downloads_does_not_hold_up_later_syncs() {
    let server = MockServer::start().await;
    mock_gmail_basics(&server).await;
    mock_gmail_list(&server, &["m1", "gone"]).await;
    get("/gmail/v1/users/me/messages/gone")
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({ "error": { "message": "Not Found" } })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["gmail"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let first = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(first.gmail.unwrap().report.unwrap().added, 1);

    // Next time only what's new is asked for — no second full listing, no retrying the deleted one.
    server.reset().await;
    mock_gmail_basics(&server).await;
    get("/gmail/v1/users/me/history")
        .and(query_param("startHistoryId", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "historyId": "130" })))
        .expect(1)
        .mount(&server)
        .await;
    get("/gmail/v1/users/me/messages")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "messages": [] })))
        .expect(0)
        .mount(&server)
        .await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
}

#[tokio::test]
async fn an_email_that_keeps_failing_never_holds_back_new_mail_and_arrives_once_it_can() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["gmail"]);
    // Emails from 2026 can't be saved for now; older ones can.
    let blocker = drive.root().join("personal/gmail/alex@gmail.com/2026");
    std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
    std::fs::write(&blocker, "").unwrap();
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    mock_gmail_basics(&server).await;
    mock_gmail_list(&server, &["m1"]).await;
    let first = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap().gmail.unwrap().report.unwrap();
    assert!(first.warnings.iter().any(|w| w.contains("will try again")), "{:?}", first.warnings);

    // New mail arrives from the history point, while the stuck one is tried again (still stuck).
    let older = URL_SAFE_NO_PAD.encode(
        "Message-ID: <old@example.com>\r\nFrom: Sam <sam@example.com>\r\nDate: Tue, 12 May 2025 09:00:00 +0000\r\n\
         Subject: Archive\r\n\r\nThe archive arrived.\r\n",
    );
    for (round, history_from) in [(2, "100"), (3, "130")] {
        server.reset().await;
        mock_gmail_basics(&server).await;
        let added = if round == 2 { json!([{ "messagesAdded": [{ "message": { "id": "m9" } }] }]) } else { json!([]) };
        get("/gmail/v1/users/me/history")
            .and(query_param("startHistoryId", history_from))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "history": added, "historyId": "130" })))
            .expect(1)
            .mount(&server)
            .await;
        get("/gmail/v1/users/me/messages/m9")
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "id": "m9", "threadId": "t9", "labelIds": [], "raw": older })),
            )
            .mount(&server)
            .await;
        if round == 3 {
            std::fs::remove_file(&blocker).unwrap();
        }
        syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
        assert_eq!(grep(&drive, "archive arrived").len(), 1, "round {round}");
        assert_eq!(grep(&drive, "seed investors").len(), usize::from(round == 3), "round {round}");
    }
}

#[tokio::test]
async fn an_email_moved_to_spam_before_its_retry_is_not_filed() {
    let server = MockServer::start().await;
    mock_token_refresh(&server).await;
    get("/gmail/v1/users/me/labels")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "labels": [] })))
        .mount(&server)
        .await;
    mock_gmail_list(&server, &["m1"]).await;
    get("/gmail/v1/users/me/messages/m1").respond_with(ResponseTemplate::new(403)).mount(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["gmail"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    for round in [2, 3] {
        server.reset().await;
        mock_token_refresh(&server).await;
        get("/gmail/v1/users/me/labels")
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "labels": [] })))
            .mount(&server)
            .await;
        get("/gmail/v1/users/me/history")
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "historyId": "130" })))
            .mount(&server)
            .await;
        get("/gmail/v1/users/me/messages/m1")
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "id": "m1", "threadId": "t", "labelIds": ["SPAM"], "raw": email("m1", "Win", "a prize") }),
            ))
            .expect(if round == 2 { 1 } else { 0 })
            .mount(&server)
            .await;
        syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
        assert!(grep(&drive, "a prize").is_empty());
    }
}

#[tokio::test]
async fn a_trial_sync_does_not_lose_the_rest_of_the_mailbox() {
    let server = MockServer::start().await;
    mock_gmail_basics(&server).await;
    mock_gmail_list(&server, &["m1", "m2", "m3"]).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["gmail"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let trial = savant_sync::SyncOptions { max_messages: Some(1), ..Default::default() };
    let first = syncer.sync_account_with(ACCOUNT, trial, &ignore_progress).await.unwrap();
    assert_eq!(first.gmail.unwrap().report.unwrap().added, 1);
    let full = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(full.gmail.unwrap().report.unwrap().added, 2);
}

async fn mock_drive_first_sync(server: &MockServer, files: Value) {
    mock_token_refresh(server).await;
    get("/drive/v3/files/root")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "root" })))
        .mount(server)
        .await;
    get("/drive/v3/changes/startPageToken")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "startPageToken": "10" })))
        .mount(server)
        .await;
    get("/drive/v3/files")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "files": files })))
        .mount(server)
        .await;
}

async fn mock_no_changes(server: &MockServer) {
    get("/drive/v3/changes")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "changes": [], "newStartPageToken": "11" })))
        .mount(server)
        .await;
}

fn txt(id: &str, name: &str, parent: &str, modified: &str) -> Value {
    json!({ "id": id, "name": name, "mimeType": "text/plain", "parents": [parent], "modifiedTime": modified })
}

fn folder(id: &str, name: &str, parent: &str) -> Value {
    json!({ "id": id, "name": name, "mimeType": "application/vnd.google-apps.folder", "parents": [parent], "modifiedTime": "2026-05-01T00:00:00Z" })
}

#[tokio::test]
async fn a_drive_file_that_failed_is_tried_again_until_it_arrives() {
    let server = MockServer::start().await;
    mock_drive_first_sync(
        &server,
        json!([
            txt("f1", "one.txt", "root", "2026-05-01T00:00:00Z"),
            txt("f2", "two.txt", "root", "2026-05-01T00:00:00Z")
        ]),
    )
    .await;
    get("/drive/v3/files/f1")
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"one\n".to_vec()))
        .mount(&server)
        .await;
    get("/drive/v3/files/f2")
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({ "error": { "message": "nope" } })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["drive"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    server.reset().await;
    mock_token_refresh(&server).await;
    mock_no_changes(&server).await;
    get("/drive/v3/files/f2")
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"two\n".to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert!(drive.root().join("personal/drive/alex@gmail.com/two.txt").is_file());
}

#[tokio::test]
async fn a_renamed_folder_takes_its_files_along_and_case_only_renames_stay_one_file() {
    let server = MockServer::start().await;
    mock_drive_first_sync(
        &server,
        json!([
            folder("legal", "Legal", "root"),
            txt("nda", "nda.txt", "legal", "2026-05-01T00:00:00Z"),
            txt("rep", "report.txt", "root", "2026-05-01T00:00:00Z")
        ]),
    )
    .await;
    get("/drive/v3/files/nda")
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"nda\n".to_vec()))
        .mount(&server)
        .await;
    get("/drive/v3/files/rep")
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"report\n".to_vec()))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["drive"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    server.reset().await;
    mock_token_refresh(&server).await;
    get("/drive/v3/changes")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "changes": [
                { "fileId": "legal", "removed": false, "file": folder("legal", "Contracts", "root") },
                { "fileId": "rep", "removed": false, "file": txt("rep", "Report.txt", "root", "2026-05-01T00:00:00Z") }
            ],
            "newStartPageToken": "11"
        })))
        .mount(&server)
        .await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let base = drive.root().join("personal/drive/alex@gmail.com");
    assert!(base.join("Contracts/nda.txt").is_file(), "the file moved with its folder");
    assert!(!base.join("Legal").exists(), "the emptied folder is removed");
    let names: Vec<String> =
        std::fs::read_dir(&base).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(names.contains(&"Report.txt".to_owned()) && !names.iter().any(|n| n.contains("(2)")), "{names:?}");
}

async fn mock_download(server: &MockServer, id: &str, body: &str) {
    get(&format!("/drive/v3/files/{id}"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body.as_bytes().to_vec()))
        .mount(server)
        .await;
}

fn names_in(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[tokio::test]
async fn files_from_a_sync_cut_short_by_sign_in_still_arrive_later() {
    let server = MockServer::start().await;
    mock_drive_first_sync(&server, json!([])).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["drive"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    // Two new files; Google signs you out while the second downloads.
    let new_files = json!({
        "changes": [
            { "fileId": "f1", "removed": false, "file": txt("f1", "one.txt", "root", "2026-06-01T00:00:00Z") },
            { "fileId": "f2", "removed": false, "file": txt("f2", "two.txt", "root", "2026-06-01T00:00:00Z") }
        ],
        "newStartPageToken": "11"
    });
    server.reset().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "access_token": "at", "expires_in": 3600 })))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "error": "invalid_grant" })))
        .mount(&server)
        .await;
    get("/drive/v3/changes")
        .and(query_param("pageToken", "10"))
        .respond_with(ResponseTemplate::new(200).set_body_json(new_files.clone()))
        .mount(&server)
        .await;
    mock_download(&server, "f1", "one\n").await;
    get("/drive/v3/files/f2").respond_with(ResponseTemplate::new(401)).mount(&server).await;
    let err = syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap_err();
    assert!(matches!(err, savant_sync::Error::SignInExpired), "{err}");

    // Signed in again: the same changes are asked for, and the missing file arrives.
    server.reset().await;
    mock_token_refresh(&server).await;
    get("/drive/v3/changes")
        .and(query_param("pageToken", "10"))
        .respond_with(ResponseTemplate::new(200).set_body_json(new_files))
        .mount(&server)
        .await;
    get("/drive/v3/changes")
        .and(query_param("pageToken", "11"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "changes": [], "newStartPageToken": "11" })))
        .mount(&server)
        .await;
    mock_download(&server, "f1", "one\n").await;
    mock_download(&server, "f2", "two\n").await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let base = drive.root().join("personal/drive/alex@gmail.com");
    assert_eq!(names_in(&base), ["one.txt", "two.txt"]);
}

#[tokio::test]
async fn folder_changes_are_followed_by_folder_not_by_name() {
    let server = MockServer::start().await;
    mock_drive_first_sync(
        &server,
        json!([
            folder("projects", "Projects", "root"),
            folder("plans", "Plans", "projects"),
            txt("plan", "plan.txt", "plans", "2026-05-01T00:00:00Z"),
            folder("legal", "Legal", "root"),
            txt("nda", "nda.txt", "legal", "2026-05-01T00:00:00Z"),
            txt("terms", "terms.txt", "legal", "2026-05-01T00:00:00Z"),
            folder("notes1", "Notes", "root"),
            folder("notes2", "Notes", "root"),
            txt("a1", "a.txt", "notes1", "2026-05-01T00:00:00Z"),
            txt("a2", "a.txt", "notes2", "2026-05-01T00:00:00Z"),
            folder("q", "Q3/Q4", "root"),
            txt("s", "s.txt", "q", "2026-05-01T00:00:00Z")
        ]),
    )
    .await;
    for (id, body) in [
        ("plan", "plan"),
        ("nda", "nda"),
        ("terms", "terms"),
        ("a1", "first notes"),
        ("a2", "second notes"),
        ("s", "s"),
    ] {
        mock_download(&server, id, body).await;
    }
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["drive"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let base = drive.root().join("personal/drive/alex@gmail.com");
    assert_eq!(names_in(&base.join("Notes")), ["a (2).txt", "a.txt"]);
    assert!(base.join("Q3 Q4/s.txt").is_file());

    // All at once: a folder and the folder inside it renamed, a rename that only changes case, one
    // of two "Notes" renamed, and a name with a slash renamed.
    server.reset().await;
    mock_token_refresh(&server).await;
    let change = |f: Value| json!({ "fileId": f["id"], "removed": false, "file": f });
    get("/drive/v3/changes")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "changes": [
                change(folder("projects", "Work", "root")),
                change(folder("plans", "Roadmap", "projects")),
                change(folder("legal", "legal", "root")),
                change(folder("notes2", "Ideas", "root")),
                change(folder("q", "Q3/Q4 final", "root"))
            ],
            "newStartPageToken": "11"
        })))
        .mount(&server)
        .await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    assert_eq!(names_in(&base), ["Ideas", "Notes", "Q3 Q4 final", "Work", "legal"]);
    assert_eq!(std::fs::read_to_string(base.join("Work/Roadmap/plan.txt")).unwrap(), "plan");
    assert_eq!(names_in(&base.join("legal")), ["nda.txt", "terms.txt"]);
    assert_eq!(names_in(&base.join("Notes")), ["a.txt"]);
    assert_eq!(std::fs::read_to_string(base.join("Notes/a.txt")).unwrap(), "first notes");
    assert_eq!(std::fs::read_to_string(base.join("Ideas/a.txt")).unwrap(), "second notes");
    assert_eq!(names_in(&base.join("Q3 Q4 final")), ["s.txt"]);
    // Search sees each file once, at its new place.
    assert_eq!(grep(&drive, "second notes"), ["/personal/drive/alex@gmail.com/Ideas/a.txt"]);
}

/// The Drive sync's state file, where this version keeps it (a readable name and a fingerprint).
fn drive_state_file(drive: &Drive) -> std::path::PathBuf {
    let found = std::fs::read_dir(drive.state_dir()).unwrap().flatten().map(|e| e.path()).find(|p| {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        name.starts_with("sync_drive_personal_alex@gmail.com-") && name.ends_with(".json")
    });
    found.unwrap()
}

#[tokio::test]
async fn a_failed_file_is_not_forgotten_when_a_sync_stops_after_saving_progress() {
    let server = MockServer::start().await;
    mock_drive_first_sync(&server, json!([txt("lost", "lost.txt", "root", "2026-05-01T00:00:00Z")])).await;
    get("/drive/v3/files/lost").respond_with(ResponseTemplate::new(403)).mount(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["drive"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    // A big batch: progress is saved after 200 files, then the app quits while the retry is slow.
    let many: Vec<Value> = (0..201)
        .map(|i| {
            json!({ "fileId": format!("n{i}"), "removed": false,
            "file": txt(&format!("n{i}"), &format!("n{i}.txt"), "root", "2026-06-01T00:00:00Z") })
        })
        .collect();
    let batch = json!({ "changes": many, "newStartPageToken": "11" });
    let mount_batch = |lost: ResponseTemplate| {
        let (server, batch) = (&server, batch.clone());
        async move {
            mock_token_refresh(server).await;
            get("/drive/v3/changes")
                .and(query_param("pageToken", "10"))
                .respond_with(ResponseTemplate::new(200).set_body_json(batch))
                .mount(server)
                .await;
            Mock::given(method("GET"))
                .and(path_regex(r"^/drive/v3/files/n\d+$"))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(b"n\n".to_vec()))
                .mount(server)
                .await;
            get("/drive/v3/files/lost").respond_with(lost).mount(server).await;
        }
    };
    server.reset().await;
    mount_batch(
        ResponseTemplate::new(200).set_body_bytes(b"lost\n".to_vec()).set_delay(std::time::Duration::from_secs(30)),
    )
    .await;
    let quit = tokio::time::timeout(std::time::Duration::from_secs(4), syncer.sync_account(ACCOUNT, &ignore_progress));
    assert!(quit.await.is_err(), "the sync was meant to be cut short");

    server.reset().await;
    mount_batch(ResponseTemplate::new(200).set_body_bytes(b"lost\n".to_vec())).await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert!(drive.root().join("personal/drive/alex@gmail.com/lost.txt").is_file());
}

#[tokio::test]
async fn a_file_already_moved_by_a_sync_that_stopped_is_not_copied_twice() {
    let server = MockServer::start().await;
    mock_drive_first_sync(
        &server,
        json!([folder("legal", "Legal", "root"), txt("nda", "nda.txt", "legal", "2026-05-01T00:00:00Z")]),
    )
    .await;
    mock_download(&server, "nda", "v1").await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["drive"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    // The folder was renamed; a sync moved the file on disk, then stopped before remembering it.
    let base = drive.root().join("personal/drive/alex@gmail.com");
    std::fs::create_dir_all(base.join("Contracts")).unwrap();
    std::fs::rename(base.join("Legal/nda.txt"), base.join("Contracts/nda.txt")).unwrap();
    server.reset().await;
    mock_token_refresh(&server).await;
    get("/drive/v3/changes")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "changes": [{ "fileId": "legal", "removed": false, "file": folder("legal", "Contracts", "root") }],
            "newStartPageToken": "11"
        })))
        .mount(&server)
        .await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    // Then the file changes: the new version replaces the one there, no "nda (2).txt".
    server.reset().await;
    mock_token_refresh(&server).await;
    get("/drive/v3/changes")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "changes": [{ "fileId": "nda", "removed": false, "file": txt("nda", "nda.txt", "legal", "2026-06-01T00:00:00Z") }],
            "newStartPageToken": "12"
        })))
        .mount(&server)
        .await;
    mock_download(&server, "nda", "v2").await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(names_in(&base.join("Contracts")), ["nda.txt"]);
    assert_eq!(std::fs::read_to_string(base.join("Contracts/nda.txt")).unwrap(), "v2");
}

#[tokio::test]
async fn a_file_of_your_own_is_never_taken_for_a_moved_drive_file() {
    let server = MockServer::start().await;
    mock_drive_first_sync(
        &server,
        json!([
            folder("a", "A", "root"),
            folder("c", "C", "root"),
            txt("notes", "notes.txt", "a", "2026-05-01T00:00:00Z")
        ]),
    )
    .await;
    mock_download(&server, "notes", "DRIVE NOTES").await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["drive"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    // You delete Savant's copy and keep notes of your own in C, under the same name.
    let base = drive.root().join("personal/drive/alex@gmail.com");
    std::fs::remove_file(base.join("A/notes.txt")).unwrap();
    std::fs::create_dir_all(base.join("C")).unwrap();
    std::fs::write(base.join("C/notes.txt"), "MY OWN NOTES").unwrap();
    // Then the Drive file moves to C and changes.
    server.reset().await;
    mock_token_refresh(&server).await;
    get("/drive/v3/changes")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "changes": [{ "fileId": "notes", "removed": false, "file": txt("notes", "notes.txt", "c", "2026-06-01T00:00:00Z") }],
            "newStartPageToken": "11"
        })))
        .mount(&server)
        .await;
    mock_download(&server, "notes", "DRIVE NOTES v2").await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(std::fs::read_to_string(base.join("C/notes.txt")).unwrap(), "MY OWN NOTES");
    assert_eq!(std::fs::read_to_string(base.join("C/notes (2).txt")).unwrap(), "DRIVE NOTES v2");
}

#[tokio::test]
async fn a_file_moved_and_changed_by_a_sync_that_stopped_is_not_copied_twice() {
    let server = MockServer::start().await;
    mock_drive_first_sync(
        &server,
        json!([folder("a", "A", "root"), folder("c", "C", "root"), txt("f", "f.txt", "a", "2026-05-01T00:00:00Z")]),
    )
    .await;
    mock_download(&server, "f", "v1").await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["drive"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    // Moved to C and changed in Drive; a sync moved it and wrote the new version, then stopped
    // before remembering it.
    let base = drive.root().join("personal/drive/alex@gmail.com");
    std::fs::create_dir_all(base.join("C")).unwrap();
    std::fs::rename(base.join("A/f.txt"), base.join("C/f.txt")).unwrap();
    std::fs::write(base.join("C/f.txt"), "v2").unwrap();
    let new_time = chrono::DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z").unwrap().timestamp();
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(new_time.try_into().unwrap());
    std::fs::File::options().write(true).open(base.join("C/f.txt")).unwrap().set_modified(at).unwrap();

    server.reset().await;
    mock_token_refresh(&server).await;
    let moved = json!({ "id": "f", "name": "f.txt", "mimeType": "text/plain", "parents": ["c"],
        "modifiedTime": "2026-06-01T00:00:00Z", "size": "2" });
    get("/drive/v3/changes")
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "changes": [{ "fileId": "f", "removed": false, "file": moved }], "newStartPageToken": "11"
        })))
        .mount(&server)
        .await;
    mock_download(&server, "f", "v2").await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(names_in(&base.join("C")), ["f.txt"]);
}

#[tokio::test]
async fn files_saved_by_an_older_version_still_follow_their_folder() {
    let server = MockServer::start().await;
    let first = json!([
        folder("legal", "Legal", "root"),
        txt("nda", "nda.txt", "legal", "2026-05-01T00:00:00Z"),
        txt("terms", "terms.txt", "legal", "2026-05-01T00:00:00Z")
    ]);
    mock_drive_first_sync(&server, first).await;
    mock_download(&server, "nda", "nda").await;
    mock_download(&server, "terms", "terms").await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["drive"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    // What an older version saved, under the name it used: no folder ids for files.
    let file = drive_state_file(&drive);
    let mut state: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let file = drive.state_dir().join("sync_drive_personal_alex@gmail.com.json");
    state.as_object_mut().unwrap().remove("folders_learned");
    for info in state["files"].as_object_mut().unwrap().values_mut() {
        let info = info.as_object_mut().unwrap();
        for field in ["parent", "name", "place"] {
            info.remove(field);
        }
    }
    std::fs::write(&file, state.to_string()).unwrap();

    // The folder is renamed: one full listing teaches the folders, and both files move.
    server.reset().await;
    mock_drive_first_sync(
        &server,
        json!([
            folder("legal", "Contracts", "root"),
            txt("nda", "nda.txt", "legal", "2026-05-01T00:00:00Z"),
            txt("terms", "terms.txt", "legal", "2026-05-01T00:00:00Z")
        ]),
    )
    .await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let base = drive.root().join("personal/drive/alex@gmail.com");
    assert_eq!(names_in(&base), ["Contracts"]);
    assert_eq!(names_in(&base.join("Contracts")), ["nda.txt", "terms.txt"]);
    assert!(!file.exists(), "the state moved to the name this version uses");

    // From then on, only changes are asked for.
    server.reset().await;
    mock_token_refresh(&server).await;
    mock_no_changes(&server).await;
    get("/drive/v3/files").respond_with(ResponseTemplate::new(500)).expect(0).mount(&server).await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
}

#[tokio::test]
async fn a_folder_move_that_was_blocked_happens_once_the_way_is_clear() {
    let server = MockServer::start().await;
    mock_drive_first_sync(
        &server,
        json!([
            folder("arch", "Archive", "root"),
            txt("old", "old.txt", "arch", "2026-05-01T00:00:00Z"),
            txt("x", "x.txt", "root", "2026-05-01T00:00:00Z")
        ]),
    )
    .await;
    mock_download(&server, "old", "old").await;
    mock_download(&server, "x", "x").await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &["drive"]);
    let secrets = MemoryStore::default();
    secrets.set(&google_key(ACCOUNT), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();

    // The folder takes the name of a file next to it: it can't move yet.
    let change = |changes: Value, token: &str| {
        let (server, token) = (&server, token.to_owned());
        async move {
            server.reset().await;
            mock_token_refresh(server).await;
            get("/drive/v3/changes")
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({ "changes": changes, "newStartPageToken": token })),
                )
                .mount(server)
                .await;
        }
    };
    let entry = |f: Value| json!({ "fileId": f["id"], "removed": false, "file": f });
    change(json!([entry(folder("arch", "x.txt", "root"))]), "11").await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    let base = drive.root().join("personal/drive/alex@gmail.com");
    assert!(base.join("Archive/old.txt").is_file());

    // The file is renamed; on the next sync the folder moves.
    change(json!([entry(txt("x", "y.txt", "root", "2026-05-01T00:00:00Z"))]), "12").await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    change(json!([]), "13").await;
    syncer.sync_account(ACCOUNT, &ignore_progress).await.unwrap();
    assert_eq!(names_in(&base), ["x.txt", "y.txt"]);
    assert!(base.join("x.txt/old.txt").is_file());
}

#[tokio::test]
async fn a_silent_connection_does_not_block_signing_in() {
    let server = MockServer::start().await;
    let claims = URL_SAFE_NO_PAD.encode(br#"{"email":"alex@gmail.com"}"#);
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "at", "refresh_token": "rt", "id_token": format!("h.{claims}.s"),
            "scope": "https://www.googleapis.com/auth/gmail.readonly"
        })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_google(dir.path(), &[]);
    let secrets = MemoryStore::default();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        syncer.connect_google("personal", &["gmail".into()], None, |url| {
            let url = url::Url::parse(url).unwrap();
            let param = |k: &str| url.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned()).unwrap();
            let addr = url::Url::parse(&param("redirect_uri")).unwrap().socket_addrs(|| None).unwrap()[0];
            let state = param("state");
            std::thread::spawn(move || {
                // A connection that never says anything…
                let _idle = std::net::TcpStream::connect(addr).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(200));
                // …then the real answer.
                let mut stream = std::net::TcpStream::connect(addr).unwrap();
                write!(stream, "GET /?code=c&state={state} HTTP/1.1\r\n\r\n").unwrap();
                let mut response = String::new();
                stream.read_to_string(&mut response).unwrap();
                std::thread::sleep(std::time::Duration::from_secs(2));
            });
            Ok(())
        }),
    )
    .await;
    assert!(result.expect("sign-in finished despite the idle connection").is_ok());
}
