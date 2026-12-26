#![allow(clippy::unwrap_used)]

//! GitHub sync against a fake GitHub (wiremock): connecting with a token, first sync, changes, a
//! sync that changes nothing, a rejected token, and one service failing while the others go on.
//! Nothing here talks to the real GitHub.

use savant_core::{Connection, Drive};
use savant_sync::secrets::{MemoryStore, SecretStore, secret_key};
use savant_sync::{Endpoints, Syncer};
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

const LOGIN: &str = "octocat";
const TOKEN: &str = "github_pat_test";
const BASE: &str = "work/github/octocat";

fn drive_with_github(dir: &std::path::Path, services: &[&str]) -> Drive {
    let drive = Drive::init(&dir.join("Savant")).unwrap();
    drive.add_vault("Work").unwrap();
    let mut config = drive.config().unwrap();
    config.connections.push(Connection {
        provider: "github".into(),
        account: LOGIN.into(),
        vault: "work".into(),
        services: services.iter().map(|s| (*s).to_owned()).collect(),
        since: None,
        last_sync: None,
        live: Vec::new(),
        recent_days: None,
    });
    drive.save_config(&config).unwrap();
    drive
}

fn with_token() -> MemoryStore {
    let secrets = MemoryStore::default();
    secrets.set(&secret_key("github", LOGIN), TOKEN).unwrap();
    secrets
}

fn get(server_path: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET"))
        .and(path(server_path))
        .and(header("authorization", format!("Bearer {TOKEN}").as_str()))
        .and(header("x-github-api-version", "2022-11-28"))
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

fn repo(name: &str, stars: u64, pushed: &str) -> Value {
    json!({ "name": name, "full_name": format!("octocat/{name}"), "html_url": format!("https://github.com/octocat/{name}"),
            "description": format!("The {name} project"), "topics": ["ai", "rust"], "language": "Rust",
            "stargazers_count": stars, "pushed_at": pushed, "created_at": "2024-01-01T00:00:00Z", "private": false })
}

fn issue(node: &str, number: u64, title: &str, repo: &str, updated: &str) -> Value {
    json!({ "node_id": node, "number": number, "title": title, "state": "open", "body": "It crashes when I open it.",
            "repository_url": format!("https://api.github.com/repos/{repo}"), "html_url": format!("https://github.com/{repo}/issues/{number}"),
            "created_at": "2026-05-01T10:00:00Z", "updated_at": updated, "labels": [{ "name": "bug" }] })
}

async fn mock_repos(server: &MockServer, savant_stars: u64, savant_pushed: &str) {
    get("/user/repos")
        .and(query_param("affiliation", "owner"))
        .and(query_param_is_missing("page"))
        .respond_with(ok(json!([repo("savant", savant_stars, savant_pushed)])).insert_header(
            "link",
            format!("<{}/user/repos?affiliation=owner&per_page=100&page=2>; rel=\"next\"", server.uri()).as_str(),
        ))
        .mount(server)
        .await;
    get("/user/repos")
        .and(query_param("page", "2"))
        .respond_with(ok(json!([repo("notes", 0, "2025-01-01T00:00:00Z")])))
        .mount(server)
        .await;
}

async fn mock_stars(server: &MockServer) {
    get("/user/starred")
        .and(header("accept", "application/vnd.github.star+json"))
        .respond_with(ok(json!([{ "starred_at": "2026-04-01T10:00:00Z", "repo": {
            "full_name": "rust-lang/rust", "html_url": "https://github.com/rust-lang/rust",
            "description": "Empowering everyone to build reliable and efficient software.", "language": "Rust" } }])))
        .mount(server)
        .await;
}

async fn mock_search(server: &MockServer, query: &str, items: Vec<Value>) {
    get("/search/issues")
        .and(query_param("q", query))
        .respond_with(ok(json!({ "total_count": items.len(), "incomplete_results": false, "items": items })))
        .expect(1)
        .mount(server)
        .await;
}

fn read(drive: &Drive, path: &str) -> String {
    std::fs::read_to_string(drive.root().join(path.trim_start_matches('/'))).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn ignore_progress(_: savant_sync::Progress) {}

fn since_yesterday() -> String {
    chrono::Utc::now().date_naive().pred_opt().unwrap().format("%Y-%m-%d").to_string()
}

#[tokio::test]
async fn github_first_sync_files_repos_stars_issues_and_gists_then_only_what_changed() {
    let server = MockServer::start().await;
    mock_repos(&server, 12, "2026-05-01T00:00:00Z").await;
    get("/repos/octocat/savant/readme")
        .and(header("accept", "application/vnd.github.raw+json"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("# Savant\n\nYour private AI drive.\n")
                .insert_header("etag", "\"r1\""),
        )
        .expect(1)
        .mount(&server)
        .await;
    get("/repos/octocat/notes/readme")
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({ "message": "Not Found" })))
        .expect(1)
        .mount(&server)
        .await;
    mock_stars(&server).await;
    mock_search(
        &server,
        "author:octocat is:issue",
        vec![issue("I_1", 123, "Crash on startup", "rust-lang/rust", "2026-05-02T10:00:00Z")],
    )
    .await;
    let mut pr = issue("PR_7", 7, "Add live sync", "octocat/savant", "2026-05-03T10:00:00Z");
    pr["pull_request"] = json!({ "merged_at": "2026-05-03T10:00:00Z" });
    pr["state"] = json!("closed");
    mock_search(&server, "author:octocat is:pr", vec![pr]).await;
    get("/gists")
        .and(query_param_is_missing("since"))
        .respond_with(ok(json!([{ "id": "g1", "description": "Shell helpers", "updated_at": "2026-05-01T00:00:00Z",
            "files": { "backup.sh": { "filename": "backup.sh" } } }])))
        .mount(&server)
        .await;
    get("/gists/g1")
        .respond_with(ok(json!({ "id": "g1", "description": "Shell helpers", "updated_at": "2026-05-01T00:00:00Z",
            "files": { "backup.sh": { "filename": "backup.sh", "content": "#!/bin/sh\necho backing up\n", "truncated": false } } })))
        .expect(1)
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_github(dir.path(), &["repos", "starred", "issues", "gists"]);
    let secrets = with_token();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let report = syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    for (service, added) in [("repos", 2), ("starred", 1), ("issues", 2), ("gists", 1)] {
        let r = report.outcome(service).unwrap().report.clone().unwrap_or_else(|| panic!("{service}: {report:?}"));
        assert_eq!(r.added, added, "{service}: {r:?}");
    }
    let savant = read(&drive, &format!("{BASE}/repos/savant.md"));
    assert!(
        savant.contains("repo: \"octocat/savant\"")
            && savant.contains("stars: 12")
            && savant.contains("topics: [\"ai\",\"rust\"]"),
        "{savant}"
    );
    assert!(
        savant.contains("The savant project") && savant.contains("## README\n\n# Savant\n\nYour private AI drive."),
        "{savant}"
    );
    assert!(!read(&drive, &format!("{BASE}/repos/notes.md")).contains("README"), "no README there");
    assert!(
        read(&drive, &format!("{BASE}/starred.md"))
            .contains("- [rust-lang/rust](https://github.com/rust-lang/rust) — Empowering everyone")
    );
    let crash = read(&drive, &format!("{BASE}/issues/rust-lang/rust/123 Crash on startup.md"));
    assert!(
        crash.contains("kind: \"issue\"") && crash.contains("labels: [\"bug\"]") && crash.contains("It crashes"),
        "{crash}"
    );
    let pull = read(&drive, &format!("{BASE}/pull requests/octocat/savant/7 Add live sync.md"));
    assert!(pull.contains("state: \"merged\""), "{pull}");
    assert_eq!(read(&drive, &format!("{BASE}/gists/Shell helpers/backup.sh")), "#!/bin/sh\necho backing up\n");
    assert!(
        server.received_requests().await.unwrap().iter().all(|r| r.url.path() != "/user"),
        "the login comes from the connection"
    );

    // Next time: a push (README unchanged: GitHub answers "not modified"), a new star count, a retitled
    // issue (its file stays put), and no gist changes. Searches only ask for what's updated since.
    server.reset().await;
    mock_repos(&server, 13, "2026-06-01T00:00:00Z").await;
    get("/repos/octocat/savant/readme")
        .and(header("if-none-match", "\"r1\""))
        .respond_with(ResponseTemplate::new(304))
        .expect(1)
        .mount(&server)
        .await;
    get("/repos/octocat/notes/readme").respond_with(ResponseTemplate::new(404)).expect(0).mount(&server).await;
    mock_stars(&server).await;
    let since = since_yesterday();
    mock_search(
        &server,
        &format!("author:octocat is:issue updated:>={since}"),
        vec![issue("I_1", 123, "Crash on startup on macOS", "rust-lang/rust", "2026-06-02T10:00:00Z")],
    )
    .await;
    mock_search(&server, &format!("author:octocat is:pr updated:>={since}"), vec![]).await;
    get("/gists")
        .and(wiremock::matchers::query_param_contains("since", "T"))
        .respond_with(ok(json!([])))
        .expect(1)
        .mount(&server)
        .await;
    let report = syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    let outcome = |s: &str| report.outcome(s).unwrap().report.clone().unwrap();
    assert_eq!((outcome("repos").updated, outcome("repos").unchanged), (1, 1), "{:?}", outcome("repos"));
    assert_eq!((outcome("starred").added, outcome("starred").updated), (0, 0));
    assert_eq!((outcome("issues").added, outcome("issues").updated), (0, 1));
    assert_eq!((outcome("gists").added, outcome("gists").updated), (0, 0));
    let savant = read(&drive, &format!("{BASE}/repos/savant.md"));
    assert!(savant.contains("stars: 13") && savant.contains("Your private AI drive."), "the README is kept: {savant}");
    let crash = read(&drive, &format!("{BASE}/issues/rust-lang/rust/123 Crash on startup.md"));
    assert!(crash.contains("# Crash on startup on macOS"), "{crash}");

    // Nothing changed: nothing is rewritten, and no README is asked for.
    server.reset().await;
    mock_repos(&server, 13, "2026-06-01T00:00:00Z").await;
    get("/repos/octocat/savant/readme").respond_with(ResponseTemplate::new(304)).expect(0).mount(&server).await;
    mock_stars(&server).await;
    mock_search(
        &server,
        &format!("author:octocat is:issue updated:>={since}"),
        vec![issue("I_1", 123, "Crash on startup on macOS", "rust-lang/rust", "2026-06-02T10:00:00Z")],
    )
    .await;
    mock_search(&server, &format!("author:octocat is:pr updated:>={since}"), vec![]).await;
    get("/gists").respond_with(ok(json!([]))).mount(&server).await;
    let report = syncer.sync_account("github:octocat", &ignore_progress).await.unwrap();
    for service in ["repos", "starred", "issues", "gists"] {
        let r = report.outcome(service).unwrap().report.clone().unwrap();
        assert_eq!((r.added, r.updated, r.bytes_written), (0, 0, 0), "{service}: {r:?}");
    }
}

#[tokio::test]
async fn a_rejected_github_token_says_so() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({ "message": "Bad credentials" })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_github(dir.path(), &["repos", "starred"]);
    let secrets = with_token();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let err = syncer.sync_account(LOGIN, &ignore_progress).await.unwrap_err();
    assert!(matches!(err, savant_sync::Error::Expired("GitHub")), "{err}");
    assert_eq!(err.to_string(), "the GitHub sign-in has expired or was revoked — connect the account again");
    assert!(drive.config().unwrap().connection_for("github", LOGIN).unwrap().last_sync.is_none());

    // Connecting with a bad token is refused, and nothing is kept.
    let fresh = MemoryStore::default();
    let syncer = Syncer::with_endpoints(&drive, &fresh, Endpoints::all_at(&server.uri()));
    let err = syncer.connect_github("work", "ghp_wrong", &[]).await.unwrap_err();
    assert!(err.to_string().contains("GitHub didn't accept that token"), "{err}");
    assert!(fresh.get(&secret_key("github", LOGIN)).unwrap().is_none());
}

#[tokio::test]
async fn one_github_service_failing_does_not_stop_the_others() {
    let server = MockServer::start().await;
    get("/user/starred")
        .respond_with(
            ResponseTemplate::new(403)
                .set_body_json(json!({ "message": "Resource not accessible by personal access token" })),
        )
        .mount(&server)
        .await;
    get("/gists").respond_with(ok(json!([]))).mount(&server).await;
    mock_search(
        &server,
        "author:octocat is:issue",
        vec![issue("I_1", 123, "Crash on startup", "rust-lang/rust", "2026-05-02T10:00:00Z")],
    )
    .await;
    mock_search(&server, "author:octocat is:pr", vec![]).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_github(dir.path(), &["starred", "issues", "gists"]);
    let secrets = with_token();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let report = syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    let starred = report.outcome("starred").unwrap();
    assert!(starred.error.as_deref().unwrap().contains("check what the token may read"), "{starred:?}");
    assert_eq!(report.outcome("issues").unwrap().report.as_ref().unwrap().added, 1);
    assert!(report.outcome("gists").unwrap().error.is_none());
    assert!(report.summary().contains("GitHub stars: GitHub didn't allow it"), "{}", report.summary());
}

#[tokio::test]
async fn connecting_github_checks_the_token_and_keeps_it_in_the_keychain() {
    let server = MockServer::start().await;
    get("/user")
        .respond_with(ok(json!({ "login": LOGIN, "created_at": "2020-01-01T00:00:00Z" })))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::init(&dir.path().join("Savant")).unwrap();
    drive.add_vault("Work").unwrap();
    let secrets = MemoryStore::default();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let connection = syncer.connect_github("work", &format!("  {TOKEN}\n"), &[]).await.unwrap();
    assert_eq!(
        (connection.provider.as_str(), connection.account.as_str(), connection.vault.as_str()),
        ("github", LOGIN, "work")
    );
    assert_eq!(connection.services, ["repos", "starred", "issues", "gists", "code"]);
    assert_eq!(secrets.get(&secret_key("github", LOGIN)).unwrap().as_deref(), Some(TOKEN));
    let settings = std::fs::read_to_string(drive.root().join(".savant/config.toml")).unwrap();
    assert!(!settings.contains(TOKEN), "the token never touches the drive");
    assert!(settings.contains("provider = \"github\""), "{settings}");

    let err = syncer.connect_github("work", TOKEN, &["wikis".into()]).await.unwrap_err();
    assert!(err.to_string().contains("repos, starred, issues, gists, code"), "{err}");
    syncer.disconnect("octocat").unwrap();
    assert!(secrets.get(&secret_key("github", LOGIN)).unwrap().is_none());
}

fn no_readme() -> ResponseTemplate {
    ResponseTemplate::new(404).set_body_json(json!({ "message": "Not Found" }))
}

#[tokio::test]
async fn repos_and_gist_files_whose_names_clean_up_the_same_each_keep_their_own_file() {
    let server = MockServer::start().await;
    let elsewhere = MockServer::start().await;
    // A file over 1 MB comes from its raw address (not GitHub's API), as it is: here, not text.
    let picture: Vec<u8> = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0xff, 0xfe, 0x00, 0xc3];
    Mock::given(method("GET"))
        .and(path("/raw/data.bin"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(picture.clone()))
        .mount(&elsewhere)
        .await;
    get("/user/repos")
        .respond_with(ok(json!([
            repo(".dotfiles", 1, "2026-05-01T00:00:00Z"),
            repo("dotfiles", 2, "2026-05-01T00:00:00Z")
        ])))
        .mount(&server)
        .await;
    get("/repos/octocat/.dotfiles/readme").respond_with(no_readme()).mount(&server).await;
    get("/repos/octocat/dotfiles/readme").respond_with(no_readme()).mount(&server).await;
    get("/gists")
        .respond_with(ok(json!([{ "id": "g1", "description": "Config", "updated_at": "2026-05-01T00:00:00Z" }])))
        .mount(&server)
        .await;
    get("/gists/g1")
        .respond_with(ok(json!({ "id": "g1", "description": "Config", "updated_at": "2026-05-01T00:00:00Z", "files": {
            ".env": { "filename": ".env", "content": "A=1\n", "truncated": false },
            "env": { "filename": "env", "content": "B=2\n", "truncated": false },
            "data.bin": { "filename": "data.bin", "size": 2_000_000, "truncated": true,
                          "raw_url": format!("{}/raw/data.bin", elsewhere.uri()) }
        } })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_github(dir.path(), &["repos", "gists"]);
    let secrets = with_token();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    let check = || {
        assert!(read(&drive, &format!("{BASE}/repos/dotfiles.md")).contains("repo: \"octocat/dotfiles\""));
        assert!(read(&drive, &format!("{BASE}/repos/dotfiles (2).md")).contains("repo: \"octocat/.dotfiles\""));
        assert_eq!(read(&drive, &format!("{BASE}/gists/Config/env")), "B=2\n");
        assert_eq!(read(&drive, &format!("{BASE}/gists/Config/env (2)")), "A=1\n");
    };
    check();
    assert_eq!(std::fs::read(drive.root().join(format!("{BASE}/gists/Config/data.bin"))).unwrap(), picture);
    let raw = elsewhere.received_requests().await.unwrap();
    assert!(raw.iter().all(|r| !r.headers.contains_key("authorization")), "the token only goes to GitHub's API");

    // Next time (the gist changed): the same files for the same names.
    server.reset().await;
    get("/user/repos")
        .respond_with(ok(json!([
            repo("dotfiles", 2, "2026-05-01T00:00:00Z"),
            repo(".dotfiles", 1, "2026-05-01T00:00:00Z")
        ])))
        .mount(&server)
        .await;
    get("/gists")
        .respond_with(ok(json!([{ "id": "g1", "description": "Config", "updated_at": "2026-06-01T00:00:00Z" }])))
        .mount(&server)
        .await;
    get("/gists/g1")
        .respond_with(ok(json!({ "id": "g1", "description": "Config", "updated_at": "2026-06-01T00:00:00Z", "files": {
            "env": { "filename": "env", "content": "B=2\n", "truncated": false },
            ".env": { "filename": ".env", "content": "A=1\n", "truncated": false }
        } })))
        .mount(&server)
        .await;
    syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    check();
}

#[tokio::test]
async fn a_renamed_repo_keeps_one_document_under_its_new_name() {
    let server = MockServer::start().await;
    let notes = |name: &str, id: Option<u64>| {
        let mut repo = repo(name, 3, "2026-05-01T00:00:00Z");
        if let Some(id) = id {
            repo["id"] = json!(id);
        }
        repo
    };
    let readme = || ResponseTemplate::new(200).set_body_string("# Notes\n\nWhat I'm working on.\n");
    // Filed as older versions did, by name (GitHub's answer without an id is kept that way).
    get("/user/repos").respond_with(ok(json!([notes("notes", None)]))).mount(&server).await;
    get("/repos/octocat/notes/readme").respond_with(readme()).mount(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_github(dir.path(), &["repos"]);
    let secrets = with_token();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    let repos = || -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(drive.root().join(format!("{BASE}/repos")))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };

    // Now with its id: the same document.
    server.reset().await;
    get("/user/repos").respond_with(ok(json!([notes("notes", Some(42))]))).mount(&server).await;
    syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    assert_eq!(repos(), ["notes.md"]);

    // Renamed on GitHub: the document moves to the new name.
    server.reset().await;
    get("/user/repos").respond_with(ok(json!([notes("journal", Some(42))]))).mount(&server).await;
    syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    assert_eq!(repos(), ["journal.md"], "one repo, one document");
    let doc = read(&drive, &format!("{BASE}/repos/journal.md"));
    assert!(doc.contains("repo: \"octocat/journal\"") && doc.contains("What I'm working on."), "{doc}");
}

#[tokio::test]
async fn readmes_are_kept_in_their_documents_not_in_the_sync_state() {
    let server = MockServer::start().await;
    get("/user/repos").respond_with(ok(json!([repo("savant", 12, "2026-05-01T00:00:00Z")]))).mount(&server).await;
    get("/repos/octocat/savant/readme")
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("# Savant\n\nYour private AI drive.\n")
                .insert_header("etag", "\"r1\""),
        )
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_github(dir.path(), &["repos"]);
    let secrets = with_token();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    let state: String = std::fs::read_dir(drive.state_dir())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("sync_github_work_octocat"))
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect();
    assert!(state.contains("r1") && !state.contains("private AI drive"), "{state}");

    // The document went missing: the README is asked for in full (not "if changed").
    std::fs::remove_file(drive.root().join(format!("{BASE}/repos/savant.md"))).unwrap();
    syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    assert!(read(&drive, &format!("{BASE}/repos/savant.md")).contains("Your private AI drive."));
    let asked = server.received_requests().await.unwrap();
    let readmes: Vec<_> = asked.iter().filter(|r| r.url.path() == "/repos/octocat/savant/readme").collect();
    assert_eq!(readmes.len(), 2);
    assert!(!readmes[1].headers.contains_key("if-none-match"));
}

#[tokio::test]
async fn a_secondary_rate_limit_is_not_reported_as_the_hourly_limit() {
    let server = MockServer::start().await;
    let reset = (chrono::Utc::now().timestamp() + 3000).to_string();
    let limited = |retry_after: &str| {
        ResponseTemplate::new(403)
            .insert_header("retry-after", retry_after)
            .insert_header("x-ratelimit-remaining", "4321")
            .insert_header("x-ratelimit-reset", reset.as_str())
            .set_body_json(json!({ "message": "You have exceeded a secondary rate limit. Please wait a few minutes before you try again." }))
    };
    // Told to wait a second: it does, and tries again.
    get("/user/starred").respond_with(limited("1")).up_to_n_times(1).with_priority(1).mount(&server).await;
    mock_stars(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_github(dir.path(), &["starred"]);
    let secrets = with_token();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let report = syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    assert_eq!(report.outcome("starred").unwrap().report.as_ref().unwrap().added, 1, "{report:?}");

    // Told to wait an hour: it says so, without blaming the hourly limit.
    server.reset().await;
    get("/user/starred").respond_with(limited("3600")).expect(1).mount(&server).await;
    let report = syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    let error = report.outcome("starred").unwrap().error.clone().unwrap();
    assert_eq!(error, "GitHub asked to slow down — sync again in 60 minutes");
}

#[tokio::test]
async fn github_pages_are_only_followed_on_githubs_own_address() {
    let server = MockServer::start().await;
    let elsewhere = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ok(json!([]))).mount(&elsewhere).await;
    // A next page that starts like the API's address but goes somewhere else.
    let sneaky = format!("{}@{}/user/repos?page=2", server.uri(), elsewhere.address());
    get("/user/repos")
        .respond_with(
            ok(json!([repo("savant", 1, "2026-05-01T00:00:00Z")]))
                .insert_header("link", format!("<{sneaky}>; rel=\"next\"").as_str()),
        )
        .mount(&server)
        .await;
    get("/repos/octocat/savant/readme").respond_with(no_readme()).mount(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_github(dir.path(), &["repos"]);
    let secrets = with_token();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(LOGIN, &ignore_progress).await.unwrap();
    assert!(elsewhere.received_requests().await.unwrap().is_empty(), "nothing (and no token) went elsewhere");
}
