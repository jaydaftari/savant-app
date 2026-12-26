#![allow(clippy::unwrap_used)]

//! The code in GitHub repos read live against a fake GitHub (wiremock): repos and their files
//! listed, a file read, grep through GitHub's code search with real lines (over every owner's
//! repos), a repo too big for one tree, and searches that give up softly when GitHub says to slow
//! down. Nothing here talks to the real GitHub.

use std::sync::Arc;
use std::time::{Duration, Instant};

use savant_core::tools::{self, GrepOptions, TextSource};
use savant_core::{Access, Connection, Drive, VPath};
use savant_sync::live::LiveProvider;
use savant_sync::secrets::{MemoryStore, SecretStore, secret_key};
use savant_sync::{Endpoints, Syncer};
use serde_json::{Value, json};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "github_pat_test";

fn p(s: &str) -> VPath {
    VPath::parse(s).unwrap()
}

/// A drive with a GitHub connection whose code is searched live, and its live sources pointed at
/// the fake GitHub.
fn drive_with_code(dir: &std::path::Path, login: &str, server: &MockServer) -> (Drive, Arc<MemoryStore>) {
    let drive = Drive::init(&dir.join("Savant")).unwrap();
    drive.add_vault("Work").unwrap();
    let mut config = drive.config().unwrap();
    config.connections.push(Connection {
        provider: "github".into(),
        account: login.into(),
        vault: "work".into(),
        services: vec!["code".into()],
        since: None,
        last_sync: None,
        live: Vec::new(),
        recent_days: None,
    });
    drive.save_config(&config).unwrap();
    let secrets = Arc::new(MemoryStore::default());
    secrets.set(&secret_key("github", login), TOKEN).unwrap();
    let provider = LiveProvider::with_endpoints(secrets.clone(), Endpoints::all_at(&server.uri()));
    savant_core::live::install(drive.root(), Arc::new(provider));
    (drive, secrets)
}

fn get(server_path: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET")).and(path(server_path)).and(header("authorization", format!("Bearer {TOKEN}").as_str()))
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

const LIB_RS: &str =
    "pub fn rank(results: &mut Vec<Hit>) {\n    // Rank the seed results by score.\n    results.sort();\n}\n";

async fn mock_repo(server: &MockServer, owner: &str) {
    get("/user/repos")
        .and(query_param("affiliation", "owner,collaborator,organization_member"))
        .respond_with(ok(json!([
            { "name": "savant", "owner": { "login": owner }, "default_branch": "main" },
            { "name": "website", "owner": { "login": "savant-ai", "type": "Organization" }, "default_branch": "trunk" },
        ])))
        .mount(server)
        .await;
    get("/repos/{owner}/savant/git/trees/main".replace("{owner}", owner).as_str())
        .and(query_param("recursive", "1"))
        .respond_with(ok(json!({ "tree": [
            { "path": "README.md", "type": "blob", "size": 20 },
            { "path": "src", "type": "tree" },
            { "path": "src/lib.rs", "type": "blob", "size": LIB_RS.len() },
            { "path": "assets/logo.png", "type": "blob", "size": 5_000_000 },
        ] })))
        .mount(server)
        .await;
    get(&format!("/repos/{owner}/savant/contents/src/lib.rs"))
        .and(header("accept", "application/vnd.github.raw+json"))
        .respond_with(ResponseTemplate::new(200).set_body_string(LIB_RS))
        .mount(server)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn code_is_listed_read_and_searched_on_github() {
    const LOGIN: &str = "octocat";
    let server = MockServer::start().await;
    mock_repo(&server, LOGIN).await;
    get("/search/code")
        .and(query_param("q", "\"seed results\" user:octocat org:savant-ai"))
        .respond_with(ok(json!({ "total_count": 1, "items": [
            { "path": "src/lib.rs", "repository": { "full_name": "octocat/savant" } },
        ] })))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let (drive, _) = drive_with_code(dir.path(), LOGIN, &server);
    let code = "/work/github/octocat/code";
    let names = |folder: &str| -> Vec<String> {
        tools::ls(&drive, &Access::Owner, &p(folder)).unwrap().into_iter().map(|e| e.name).collect()
    };

    // Repos by owner, then their files as in the repo.
    assert_eq!(names("/work/github/octocat"), ["code"]);
    assert_eq!(names(code), ["octocat", "savant-ai"]);
    assert_eq!(names(&format!("{code}/octocat")), ["savant"]);
    assert_eq!(names(&format!("{code}/octocat/savant")), ["assets", "src", "README.md"]);

    let lib = p(&format!("{code}/octocat/savant/src/lib.rs"));
    let text = tools::cat(&drive, &Access::Owner, &lib, 1, 0).unwrap();
    assert_eq!(text.source, TextSource::Live);
    assert_eq!(text.lines, LIB_RS.lines().collect::<Vec<_>>());
    let stat = tools::stat(&drive, &Access::Owner, &lib).unwrap();
    assert_eq!(stat.link.as_deref(), Some(format!("{}/octocat/savant/blob/main/src/lib.rs", server.uri()).as_str()));
    // Too large to read here: it says where to see it.
    let logo = tools::cat(&drive, &Access::Owner, &p(&format!("{code}/octocat/savant/assets/logo.png")), 1, 0).unwrap();
    assert_eq!(logo.lines, ["(file, 5.0 MB — open it on GitHub)"]);

    // grep asks GitHub's code search (over the repos of every owner listed), and the lines are the
    // file's own.
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("seed results")).unwrap();
    assert_eq!(found.files().iter().map(ToString::to_string).collect::<Vec<_>>(), [lib.to_string()]);
    assert_eq!((found.matches[0].line, found.matches[0].text.as_str()), (2, "    // Rank the seed results by score."));

    // The copy-sync leaves code alone: there's nothing of it to copy.
    let secrets = MemoryStore::default();
    secrets.set(&secret_key("github", LOGIN), TOKEN).unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let report = syncer.sync_account(LOGIN, &|_| {}).await.unwrap();
    assert!(report.services.is_empty(), "{report:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn code_search_gives_up_softly_when_github_says_to_slow_down() {
    const LOGIN: &str = "busycat";
    let server = MockServer::start().await;
    mock_repo(&server, LOGIN).await;
    get("/search/code")
        .respond_with(
            ResponseTemplate::new(403)
                .insert_header("x-ratelimit-remaining", "0")
                .insert_header("x-ratelimit-reset", (chrono::Utc::now().timestamp() + 30).to_string().as_str())
                .set_body_json(json!({ "message": "API rate limit exceeded" })),
        )
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let (drive, _) = drive_with_code(dir.path(), LOGIN, &server);
    std::fs::create_dir_all(drive.root().join("work/notes")).unwrap();
    std::fs::write(drive.root().join("work/notes/plan.md"), "The seed results are in.\n").unwrap();

    // What's on disk is still found, at once: no waiting for GitHub's limit to reset.
    let started = Instant::now();
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("seed results")).unwrap();
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert_eq!(found.files().iter().map(ToString::to_string).collect::<Vec<_>>(), ["/work/notes/plan.md"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn code_search_keeps_to_githubs_ten_a_minute() {
    const LOGIN: &str = "quickcat";
    let server = MockServer::start().await;
    mock_repo(&server, LOGIN).await;
    get("/search/code").respond_with(ok(json!({ "total_count": 0, "items": [] }))).expect(9).mount(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let (drive, _) = drive_with_code(dir.path(), LOGIN, &server);
    for word in ["alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet", "kilo"] {
        let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new(word)).unwrap();
        assert_eq!(found.files_matched, 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_word_never_acts_as_a_qualifier() {
    const LOGIN: &str = "carefulcat";
    let server = MockServer::start().await;
    mock_repo(&server, LOGIN).await;
    get("/search/code")
        .and(query_param("q", "\"repo:someone/secret\" user:carefulcat org:savant-ai"))
        .respond_with(ok(json!({ "total_count": 0, "items": [] })))
        .expect(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let (drive, _) = drive_with_code(dir.path(), LOGIN, &server);
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("repo:someone/secret")).unwrap();
    assert_eq!(found.files_matched, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_found_in_a_repo_too_big_for_one_tree_is_listed_and_read() {
    const LOGIN: &str = "monocat";
    const RATES: &str = "const SURCHARGE_RATE: f64 = 0.07;\n";
    let server = MockServer::start().await;
    get("/user/repos")
        .respond_with(ok(json!([{ "name": "mono", "owner": { "login": LOGIN }, "default_branch": "main" }])))
        .mount(&server)
        .await;
    // GitHub stops a recursive tree at 100,000 entries / 7 MB, and says so.
    get(&format!("/repos/{LOGIN}/mono/git/trees/main"))
        .respond_with(ok(json!({ "truncated": true, "tree": [
            { "path": "README.md", "type": "blob", "size": 10 },
        ] })))
        .mount(&server)
        .await;
    get("/search/code")
        .respond_with(ok(json!({ "total_count": 1, "items": [
            { "path": "services/billing/rates.rs", "repository": { "full_name": format!("{LOGIN}/mono") } },
        ] })))
        .mount(&server)
        .await;
    // The contents API: what's at a path (a folder's items, or a file's details), and the file.
    let contents = |at: &str| get(&format!("/repos/{LOGIN}/mono/contents{at}")).and(query_param("ref", "main"));
    let json_accept = || header("accept", "application/vnd.github+json");
    contents("")
        .and(json_accept())
        .respond_with(ok(json!([
            { "name": "README.md", "type": "file", "size": 10 },
            { "name": "services", "type": "dir" },
            { "name": "vendor", "type": "submodule" },
        ])))
        .mount(&server)
        .await;
    contents("/services")
        .and(json_accept())
        .respond_with(ok(json!([{ "name": "billing", "type": "dir" }])))
        .mount(&server)
        .await;
    contents("/services/billing/rates.rs")
        .and(json_accept())
        .respond_with(ok(json!({ "name": "rates.rs", "type": "file", "size": RATES.len() })))
        .mount(&server)
        .await;
    contents("/services/billing/rates.rs")
        .and(header("accept", "application/vnd.github.raw+json"))
        .respond_with(ResponseTemplate::new(200).set_body_string(RATES))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let (drive, _) = drive_with_code(dir.path(), LOGIN, &server);
    let repo = format!("/work/github/{LOGIN}/code/{LOGIN}/mono");
    let names = |folder: &str| -> Vec<String> {
        tools::ls(&drive, &Access::Owner, &p(folder)).unwrap().into_iter().map(|e| e.name).collect()
    };

    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("SURCHARGE_RATE")).unwrap();
    let files: Vec<String> = found.files().iter().map(ToString::to_string).collect();
    let rates = format!("{repo}/services/billing/rates.rs");
    assert_eq!(files, std::slice::from_ref(&rates));
    savant_core::live::clear_cache();
    let text = tools::cat(&drive, &Access::Owner, &p(&rates), 1, 0).unwrap();
    assert_eq!(text.lines, ["const SURCHARGE_RATE: f64 = 0.07;"]);
    // Folders are listed as GitHub has them (the tree only had part of the repo).
    assert_eq!(names(&repo), ["services", "README.md"]);
    assert_eq!(names(&format!("{repo}/services")), ["billing"]);
    assert!(matches!(
        tools::cat(&drive, &Access::Owner, &p(&format!("{repo}/services/billing/missing.rs")), 1, 0),
        Err(savant_core::Error::NotFound(_))
    ));
}
