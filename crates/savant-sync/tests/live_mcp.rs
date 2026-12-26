#![allow(clippy::unwrap_used)]

//! Notion and Slack read live through their MCP servers, against a fake (wiremock): signing in
//! (metadata, registration for Notion, the person's own app for Slack, PKCE on a loopback
//! address), then `grep`, `cat`, `ls` and `stat` through the tools, a refreshed token, a lost
//! session, too many requests, disconnecting, and a second workspace beside the first. Nothing here
//! talks to Notion or Slack.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use savant_core::config::SlackApp;
use savant_core::live;
use savant_core::tools::{self, GrepOptions, Kind, TextSource};
use savant_core::{Access, Drive, Error, VPath};
use savant_sync::live::LiveProvider;
use savant_sync::secrets::{MemoryStore, SecretStore, secret_key};
use savant_sync::{Endpoints, Syncer};
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const PAGE: &str = "1a2b3c4d5e6f708192a3b4c5d6e7f809";

/// One test at a time: installing a drive's live sources makes every drive's sources again, which
/// forgets what another test's Notion or Slack source found.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const HIRING: &str = "00000000000000000000000000000abc";

fn p(path: &str) -> VPath {
    VPath::parse(path).unwrap()
}

/// What the fake MCP server does, changed as the test goes.
struct Fake {
    notion: bool,
    /// Access tokens it takes.
    accepted: Mutex<Vec<String>>,
    /// The session it knows.
    session: Mutex<String>,
    busy: AtomicBool,
    /// Tools called, with their arguments.
    calls: Mutex<Vec<(String, Value)>>,
    initialized: Mutex<usize>,
}

impl Fake {
    fn new(notion: bool, token: &str) -> Arc<Self> {
        Arc::new(Self {
            notion,
            accepted: Mutex::new(vec![token.to_owned()]),
            session: Mutex::new("s-1".into()),
            busy: AtomicBool::new(false),
            calls: Mutex::new(Vec::new()),
            initialized: Mutex::new(0),
        })
    }

    fn accept_only(&self, token: &str) {
        *self.accepted.lock().unwrap() = vec![token.to_owned()];
    }

    fn called(&self, tool: &str) -> Vec<Value> {
        self.calls.lock().unwrap().iter().filter(|(t, _)| t == tool).map(|(_, a)| a.clone()).collect()
    }
}

fn text_result(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }] })
}

/// An answer as a short event stream: a notification first, then the answer.
fn streamed(message: &Value) -> ResponseTemplate {
    let body = format!(
        "event: message\ndata: {}\n\nevent: message\ndata: {}\n\n",
        json!({ "jsonrpc": "2.0", "method": "notifications/message", "params": { "level": "info", "data": "searching" } }),
        message
    );
    ResponseTemplate::new(200).set_body_raw(body, "text/event-stream")
}

struct McpEndpoint(Arc<Fake>);

impl Respond for McpEndpoint {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let fake = &self.0;
        let header =
            |name: &str| request.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
        let token = header("authorization").strip_prefix("Bearer ").unwrap_or_default().to_owned();
        if !fake.accepted.lock().unwrap().contains(&token) {
            return ResponseTemplate::new(401).insert_header("www-authenticate", "Bearer error=\"invalid_token\"");
        }
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let rpc_method = body["method"].as_str().unwrap_or_default().to_owned();
        let session = fake.session.lock().unwrap().clone();
        if rpc_method == "initialize" {
            *fake.initialized.lock().unwrap() += 1;
            let result = json!({ "protocolVersion": "2025-06-18", "capabilities": { "tools": {} }, "serverInfo": { "name": "fake" } });
            return ResponseTemplate::new(200)
                .insert_header("mcp-session-id", session.as_str())
                .set_body_json(json!({ "jsonrpc": "2.0", "id": body["id"], "result": result }));
        }
        // Every later request carries the session, or it's unknown.
        if header("mcp-session-id") != session {
            return ResponseTemplate::new(404);
        }
        assert_eq!(header("mcp-protocol-version"), "2025-06-18");
        if rpc_method == "notifications/initialized" {
            return ResponseTemplate::new(202);
        }
        let id = body["id"].clone();
        let answer = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
        match rpc_method.as_str() {
            "tools/list" => {
                let tools = if fake.notion {
                    json!([
                        { "name": "notion-search", "inputSchema": { "type": "object", "properties": { "query": {}, "query_type": {}, "filters": {} } } },
                        { "name": "notion-fetch", "inputSchema": { "type": "object", "properties": { "id": {} } } },
                        { "name": "notion-get-users", "inputSchema": { "type": "object", "properties": { "user_id": {}, "query": {} } } },
                    ])
                } else {
                    json!([
                        { "name": "slack_search_public_and_private", "inputSchema": { "type": "object", "properties": { "query": {}, "include_context": {}, "sort": {} } } },
                        { "name": "slack_read_thread", "inputSchema": { "type": "object", "properties": { "channel_id": {}, "message_ts": {} } } },
                        { "name": "slack_send_message", "inputSchema": { "type": "object", "properties": { "channel_id": {}, "message": {} } } },
                    ])
                };
                ResponseTemplate::new(200).set_body_json(answer(json!({ "tools": tools })))
            }
            "tools/call" => {
                let tool = body["params"]["name"].as_str().unwrap().to_owned();
                let arguments = body["params"]["arguments"].clone();
                fake.calls.lock().unwrap().push((tool.clone(), arguments.clone()));
                let busy = fake.busy.load(Ordering::SeqCst);
                if fake.notion {
                    notion_tool(&tool, &arguments, busy, answer)
                } else {
                    slack_tool(&tool, &arguments, busy, answer)
                }
            }
            other => panic!("unexpected {other}"),
        }
    }
}

fn notion_tool(tool: &str, arguments: &Value, busy: bool, answer: impl Fn(Value) -> Value) -> ResponseTemplate {
    match tool {
        "notion-search" => {
            if busy {
                return ResponseTemplate::new(429).insert_header("retry-after", "7");
            }
            let query = arguments["query"].as_str().unwrap().to_lowercase();
            let results = if query.contains("seed") {
                json!([{ "id": "1a2b3c4d-5e6f-7081-92a3-b4c5d6e7f809", "title": "Seed round plan", "type": "page",
                    "url": format!("https://www.notion.so/Seed-round-plan-{PAGE}"), "highlight": "…the seed round…", "timestamp": "2026-09-30T10:00:00Z" }])
            } else if query.contains("hiring") {
                json!([{ "id": HIRING, "title": "Hiring", "type": "page", "url": format!("https://www.notion.so/{HIRING}") }])
            } else {
                json!([])
            };
            streamed(&answer(text_result(&json!({ "type": "workspace_search", "results": results }).to_string())))
        }
        "notion-fetch" => {
            let page = match arguments["id"].as_str().unwrap() {
                PAGE => {
                    json!({ "title": "Seed round plan", "url": format!("https://www.notion.so/Seed-round-plan-{PAGE}"),
                    "page_last_edited_at": "2026-09-30T10:00:00Z",
                    "text": "We raise $2.5M in the seed round.\nLead investor: Sarah at Northwind.\n" })
                }
                HIRING => {
                    json!({ "title": "Hiring", "url": format!("https://www.notion.so/{HIRING}"), "text": "Hiring plan: two engineers by March.\n" })
                }
                other => panic!("no page {other}"),
            };
            ResponseTemplate::new(200).set_body_json(answer(text_result(&page.to_string())))
        }
        "notion-get-users" => {
            assert_eq!(arguments["user_id"], "self");
            let users =
                json!({ "results": [{ "id": "u1", "type": "person", "name": "Alex Kim", "email": "Alex@Acme.com" }] });
            ResponseTemplate::new(200).set_body_json(answer(text_result(&users.to_string())))
        }
        other => panic!("unexpected tool {other}"),
    }
}

fn slack_tool(tool: &str, arguments: &Value, busy: bool, answer: impl Fn(Value) -> Value) -> ResponseTemplate {
    match tool {
        "slack_search_public_and_private" => {
            if busy {
                let error = json!({ "content": [{ "type": "text", "text": "{\"ok\":false,\"error\":\"ratelimited\"}" }], "isError": true });
                return ResponseTemplate::new(200).set_body_json(answer(error));
            }
            let query = arguments["query"].as_str().unwrap().to_lowercase();
            let text = if query.contains("launch") {
                "# Search results for \"launch date\"\n\n\
                 ## #general\n**Alex** — The launch date is March 3.\n\
                 Link: https://acme.slack.com/archives/C0123ABCD/p1736071234000100\n\n\
                 **Sam** — moving the launch date? (<https://acme.slack.com/archives/C0123ABCD/p1736071299000200?thread_ts=1736071234.000100&cid=C0123ABCD>)\n"
            } else {
                "No results."
            };
            streamed(&answer(text_result(text)))
        }
        "slack_read_thread" => {
            assert_eq!(
                (arguments["channel_id"].as_str(), arguments["message_ts"].as_str()),
                (Some("C0123ABCD"), Some("1736071234.000100"))
            );
            let thread = json!({ "messages": [
                { "user": "U1", "user_name": "Alex", "ts": "1736071234.000100", "text": "The launch date is March 3." },
                { "user": "U2", "user_name": "Sam", "ts": "1736071299.000200", "text": "Great, moving the launch date on the calendar." },
            ]});
            ResponseTemplate::new(200).set_body_json(answer(text_result(&thread.to_string())))
        }
        other => panic!("unexpected tool {other}"),
    }
}

/// Plays the browser on its own thread: answers on the loopback callback with a code. Hands back
/// the authorization page's parameters.
fn browser(url: &str) -> std::collections::HashMap<String, String> {
    let url = url::Url::parse(url).unwrap();
    let params: std::collections::HashMap<String, String> =
        url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    let redirect = url::Url::parse(&params["redirect_uri"]).unwrap();
    assert_eq!(redirect.path(), "/callback");
    let port = redirect.port().unwrap();
    let state = params["state"].clone();
    std::thread::spawn(move || {
        // Something at the wrong path is ignored; then the real answer arrives.
        for target in [format!("/?code=nope&state={state}"), format!("/callback?code=the-code&state={state}")] {
            let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(stream, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
        }
    });
    params
}

async fn ok_json(server: &MockServer, http_method: &str, at: &str, body: Value) {
    Mock::given(method(http_method))
        .and(path(at))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn files(found: &tools::GrepResult) -> Vec<String> {
    found.files().iter().map(|f| f.to_string()).collect()
}

fn names(drive: &Drive, at: &str) -> Vec<String> {
    tools::ls(drive, &Access::Owner, &p(at)).unwrap().into_iter().map(|e| e.name).collect()
}

#[tokio::test]
async fn notion_signs_in_once_and_is_searched_and_read_live() {
    let _one = ONE_AT_A_TIME.lock().await;
    let server = MockServer::start().await;
    let uri = server.uri();
    ok_json(
        &server,
        "GET",
        "/.well-known/oauth-protected-resource/notion/mcp",
        json!({ "resource": format!("{uri}/notion/mcp"), "authorization_servers": [format!("{uri}/notion")] }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/.well-known/oauth-authorization-server/notion",
        json!({
        "issuer": format!("{uri}/notion"), "authorization_endpoint": format!("{uri}/notion/authorize"),
        "token_endpoint": format!("{uri}/notion/token"), "registration_endpoint": format!("{uri}/notion/register"),
        "code_challenge_methods_supported": ["S256"] }),
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/notion/register"))
        .and(body_string_contains("\"token_endpoint_auth_method\":\"none\""))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "client_id": "notion-client-1" })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/notion/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains("code=the-code"))
        .and(body_string_contains("code_verifier="))
        .and(body_string_contains("client_id=notion-client-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "n-access-1", "token_type": "Bearer", "expires_in": 28800, "refresh_token": "n-refresh-1",
            "workspace_id": "w1", "email_domain": "acme.com" })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/notion/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=n-refresh-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "n-access-2", "token_type": "Bearer", "expires_in": 28800, "refresh_token": "n-refresh-2" })))
        .expect(1)
        .mount(&server)
        .await;
    let fake = Fake::new(true, "n-access-1");
    Mock::given(method("POST")).and(path("/notion/mcp")).respond_with(McpEndpoint(fake.clone())).mount(&server).await;

    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::init(&dir.path().join("Savant")).unwrap();
    let secrets = Arc::new(MemoryStore::default());
    let endpoints = Endpoints::all_at(&uri);
    let syncer = Syncer::with_endpoints(&drive, &*secrets, endpoints.clone());

    let seen = Mutex::new(None);
    let connection = syncer
        .connect_notion("personal", |url| {
            *seen.lock().unwrap() = Some(browser(url));
            Ok(())
        })
        .await
        .unwrap();
    let params = seen.lock().unwrap().take().unwrap();
    assert_eq!(params["client_id"], "notion-client-1");
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(params["resource"], format!("{uri}/notion/mcp"));
    assert_eq!(url::Url::parse(&params["redirect_uri"]).unwrap().host_str(), Some("127.0.0.1"));
    assert_eq!(
        (connection.account.as_str(), connection.services.as_slice(), connection.live.as_slice()),
        ("alex@acme.com", &["pages".to_owned()][..], &["pages".to_owned()][..]),
        "the account is the Notion user's email"
    );
    assert_eq!(drive.config().unwrap().connections, [connection]);
    let key = secret_key("notion", "alex@acme.com");
    let saved = secrets.get(&key).unwrap().unwrap();
    assert!(saved.contains("n-refresh-1") && saved.contains("n-access-1"), "{saved}");
    assert!(!std::fs::read_to_string(drive.internal_dir().join("config.toml")).unwrap().contains("n-refresh-1"));
    assert!(secrets.get(&format!("mcp-client:{uri}/notion/mcp")).unwrap().unwrap().contains("notion-client-1"));

    live::install(drive.root(), Arc::new(LiveProvider::with_endpoints(secrets.clone(), endpoints.clone())));
    let account = "/personal/notion/alex@acme.com";
    assert_eq!(names(&drive, "/personal/notion"), ["alex@acme.com"]);
    assert_eq!(names(&drive, account), ["About this folder.md"], "nothing found yet");
    assert!(
        tools::cat(&drive, &Access::Owner, &p(&format!("{account}/About this folder.md")), 1, 0)
            .unwrap()
            .lines
            .iter()
            .any(|l| l.contains("grep finds pages"))
    );

    // A word finds the page through Notion's search, with the lines that really match.
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("seed round")).unwrap();
    let page = format!("{account}/Seed round plan {PAGE}.md");
    assert_eq!(files(&found), std::slice::from_ref(&page));
    let lines: Vec<(u64, &str)> = found.matches.iter().map(|m| (m.line, m.text.as_str())).collect();
    assert_eq!(lines, [(1, "# Seed round plan"), (3, "We raise $2.5M in the seed round.")]);
    assert_eq!(fake.called("notion-search")[0]["query"], "seed round");

    let text = tools::cat(&drive, &Access::Owner, &p(&page), 1, 0).unwrap();
    assert_eq!(text.source, TextSource::Live);
    assert_eq!(text.lines.first().map(String::as_str), Some("# Seed round plan"));
    assert!(text.lines.iter().any(|l| l == "Lead investor: Sarah at Northwind."));
    let stat = tools::stat(&drive, &Access::Owner, &p(&page)).unwrap();
    assert_eq!(
        (stat.kind, stat.link.as_deref()),
        (Kind::File, Some(format!("https://www.notion.so/Seed-round-plan-{PAGE}").as_str()))
    );
    // What was found shows up in the folder (once the listing kept in memory is let go).
    live::clear_cache();
    assert_eq!(names(&drive, account), ["About this folder.md".to_owned(), format!("Seed round plan {PAGE}.md")]);

    // A path from another run (nothing remembered): its name says which page it is.
    live::install(drive.root(), Arc::new(LiveProvider::with_endpoints(secrets.clone(), endpoints.clone())));
    let hiring = format!("{account}/Hiring {HIRING}.md");
    assert!(
        tools::cat(&drive, &Access::Owner, &p(&hiring), 1, 0)
            .unwrap()
            .lines
            .iter()
            .any(|l| l.contains("two engineers"))
    );
    assert!(matches!(
        tools::cat(&drive, &Access::Owner, &p(&format!("{account}/Hiring.md")), 1, 0),
        Err(Error::NotFound(_))
    ));

    // The server forgot the session: a new one starts.
    let before = *fake.initialized.lock().unwrap();
    *fake.session.lock().unwrap() = "s-2".into();
    live::clear_cache();
    assert_eq!(tools::grep(&drive, &Access::Owner, &GrepOptions::new("hiring")).unwrap().files_matched, 1);
    assert_eq!(*fake.initialized.lock().unwrap(), before + 1);

    // The access token stopped working: it's refreshed once, and the new tokens are kept.
    fake.accept_only("n-access-2");
    live::clear_cache();
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("seed round")).unwrap();
    assert_eq!(files(&found), std::slice::from_ref(&page));
    let saved = secrets.get(&key).unwrap().unwrap();
    assert!(saved.contains("n-refresh-2") && saved.contains("n-access-2"), "{saved}");

    // Too many searches: grep carries on with what it has, and reading says why it can't.
    fake.busy.store(true, Ordering::SeqCst);
    live::clear_cache();
    std::fs::create_dir_all(drive.root().join("personal/local")).unwrap();
    std::fs::write(drive.root().join("personal/local/notes.md"), "seed round notes\n").unwrap();
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("seed round")).unwrap();
    assert_eq!(files(&found), ["/personal/local/notes.md"]);
    let calls = fake.called("notion-search").len();
    assert!(calls >= 4, "the search was tried: {calls}");
    let failed = live::timings().into_iter().find(|t| t.source == "notion alex@acme.com" && t.op == "search").unwrap();
    assert!(failed.failures >= 1);
    let (mount, _) = live::mount_of(&drive, &p(account)).unwrap();
    let query = live::LiveQuery { terms: live::Terms::All(vec!["seed".into()]), within: Vec::new(), limit: 5 };
    let err = mount.source.search(&query).unwrap_err();
    assert!(
        matches!(&err, Error::Live(m) if m.contains("too many requests") && m.contains("7 seconds")),
        "a plain message: {err}"
    );
    fake.busy.store(false, Ordering::SeqCst);

    // Disconnecting forgets the sign-in (the registration stays, for next time) and the folder.
    syncer.disconnect("notion:alex@acme.com").unwrap();
    assert_eq!(secrets.get(&key).unwrap(), None);
    assert!(secrets.get(&format!("mcp-client:{uri}/notion/mcp")).unwrap().is_some());
    assert!(drive.config().unwrap().connections.is_empty());
    assert!(matches!(tools::ls(&drive, &Access::Owner, &p("/personal/notion")), Err(Error::NotFound(_))));
}

#[tokio::test]
async fn slack_signs_in_with_your_app_and_is_searched_and_read_live() {
    let _one = ONE_AT_A_TIME.lock().await;
    let server = MockServer::start().await;
    let uri = server.uri();
    ok_json(
        &server,
        "GET",
        "/.well-known/oauth-protected-resource/slack/mcp",
        json!({ "resource": format!("{uri}/slack/mcp"), "authorization_servers": [format!("{uri}/slack")] }),
    )
    .await;
    ok_json(&server, "GET", "/.well-known/oauth-authorization-server/slack", json!({
        "issuer": format!("{uri}/slack"), "authorization_endpoint": format!("{uri}/slack/oauth/v2_user/authorize"),
        "token_endpoint": format!("{uri}/slack/api/oauth.v2.user.access"), "token_endpoint_auth_methods_supported": ["client_secret_post"] })).await;
    Mock::given(method("POST"))
        .and(path("/slack/api/oauth.v2.user.access"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains("client_id=111.222"))
        .and(body_string_contains("client_secret=shh"))
        .and(body_string_contains("code_verifier="))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true, "team": { "id": "T1", "name": "Acme" },
            "authed_user": { "id": "U1", "access_token": "xoxp-1", "refresh_token": "xoxe-1", "expires_in": 43200, "token_type": "user" } })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/slack/api/oauth.v2.user.access"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains("refresh_token=xoxe-1"))
        .and(body_string_contains("client_secret=shh"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true, "access_token": "xoxp-2", "refresh_token": "xoxe-2", "expires_in": 43200, "token_type": "user" })))
        .expect(1)
        .mount(&server)
        .await;
    let fake = Fake::new(false, "xoxp-1");
    Mock::given(method("POST")).and(path("/slack/mcp")).respond_with(McpEndpoint(fake.clone())).mount(&server).await;

    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::init(&dir.path().join("Savant")).unwrap();
    let secrets = Arc::new(MemoryStore::default());
    let endpoints = Endpoints::all_at(&uri);
    let syncer = Syncer::with_endpoints(&drive, &*secrets, endpoints.clone());

    // Slack needs your own app first.
    let err = syncer.connect_slack("personal", |_| Ok(())).await.unwrap_err();
    assert!(matches!(err, savant_sync::Error::NoSlackApp), "{err}");
    let mut config = drive.config().unwrap();
    config.slack = Some(SlackApp { client_id: "111.222".into(), client_secret: Some("shh".into()) });
    drive.save_config(&config).unwrap();

    let seen = Mutex::new(None);
    let connection = syncer
        .connect_slack("personal", |url| {
            *seen.lock().unwrap() = Some(browser(url));
            Ok(())
        })
        .await
        .unwrap();
    let params = seen.lock().unwrap().take().unwrap();
    assert_eq!(params["client_id"], "111.222");
    assert!(params["scope"].split(' ').any(|s| s == "search:read.public"));
    assert!(!params["scope"].contains("write"), "nothing that writes: {}", params["scope"]);
    assert_eq!(url::Url::parse(&params["redirect_uri"]).unwrap().host_str(), Some("localhost"));
    assert_eq!((connection.provider.as_str(), connection.account.as_str()), ("slack", "Acme"), "the workspace's name");
    assert_eq!(connection.live, ["messages"]);
    let key = secret_key("slack", "Acme");
    assert!(secrets.get(&key).unwrap().unwrap().contains("xoxe-1"));

    live::install(drive.root(), Arc::new(LiveProvider::with_endpoints(secrets.clone(), endpoints.clone())));
    let account = "/personal/slack/Acme";
    assert_eq!(names(&drive, account), ["About this folder.md"]);

    // A search finds the thread (the reply's link points into the same one): its lines match.
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("launch date")).unwrap();
    let thread = format!("{account}/C0123ABCD/2025-01-05 1736071234.000100.md");
    assert_eq!(files(&found), std::slice::from_ref(&thread));
    let lines: Vec<(u64, &str)> = found.matches.iter().map(|m| (m.line, m.text.as_str())).collect();
    assert_eq!(lines, [(4, "The launch date is March 3."), (7, "Great, moving the launch date on the calendar.")]);
    assert_eq!(
        fake.called("slack_search_public_and_private")[0],
        json!({ "query": "\"launch date\"", "include_context": false }),
        "a phrase"
    );

    let text = tools::cat(&drive, &Access::Owner, &p(&thread), 1, 0).unwrap();
    assert_eq!(text.lines[0], "# Slack thread in C0123ABCD, 2025-01-05");
    assert_eq!(text.lines[2], "**Alex** · 2025-01-05 10:00 UTC");
    let stat = tools::stat(&drive, &Access::Owner, &p(&thread)).unwrap();
    assert_eq!(stat.link.as_deref(), Some("https://acme.slack.com/archives/C0123ABCD/p1736071234000100"));
    live::clear_cache();
    assert_eq!(names(&drive, account), ["C0123ABCD", "About this folder.md"]);
    assert_eq!(names(&drive, &format!("{account}/C0123ABCD")), ["2025-01-05 1736071234.000100.md"]);

    // Inside one channel's folder only.
    let mut opts = GrepOptions::new("launch");
    opts.path = p(&format!("{account}/C0123ABCD"));
    assert_eq!(tools::grep(&drive, &Access::Owner, &opts).unwrap().files_matched, 1);
    opts.path = p(&format!("{account}/C0999ZZZZ"));
    assert_eq!(tools::grep(&drive, &Access::Owner, &opts).unwrap().files_matched, 0);

    // The access token stopped working: refreshed with the app's secret, and kept.
    fake.accept_only("xoxp-2");
    live::clear_cache();
    live::install(drive.root(), Arc::new(LiveProvider::with_endpoints(secrets.clone(), endpoints.clone())));
    let text = tools::cat(&drive, &Access::Owner, &p(&thread), 1, 0).unwrap();
    assert!(text.lines.iter().any(|l| l.contains("Great, moving the launch date")));
    assert!(secrets.get(&key).unwrap().unwrap().contains("xoxe-2"));

    // Slack says too many requests: grep carries on without it.
    fake.busy.store(true, Ordering::SeqCst);
    live::clear_cache();
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("launch date")).unwrap();
    assert!(found.matches.is_empty());
    let failed = live::timings().into_iter().find(|t| t.source == "slack Acme" && t.op == "search").unwrap();
    assert!(failed.failures >= 1);

    syncer.disconnect("slack:Acme").unwrap();
    assert_eq!(secrets.get(&key).unwrap(), None);
    assert!(drive.config().unwrap().connections.is_empty());
}

/// Notion's token endpoint for sign-ins to these workspaces, one after another.
struct Workspaces(Mutex<Vec<&'static str>>);

impl Respond for Workspaces {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        let workspace = self.0.lock().unwrap().remove(0);
        ResponseTemplate::new(200).set_body_json(json!({
            "access_token": format!("{workspace}-access"), "refresh_token": format!("{workspace}-refresh"),
            "expires_in": 28800, "workspace_id": workspace, "workspace_name": format!("Workspace {workspace}") }))
    }
}

#[tokio::test]
async fn a_second_notion_workspace_gets_its_own_connection() {
    let _one = ONE_AT_A_TIME.lock().await;
    let server = MockServer::start().await;
    let uri = server.uri();
    ok_json(
        &server,
        "GET",
        "/.well-known/oauth-protected-resource/notion/mcp",
        json!({ "authorization_servers": [format!("{uri}/notion")] }),
    )
    .await;
    ok_json(
        &server,
        "GET",
        "/.well-known/oauth-authorization-server/notion",
        json!({ "authorization_endpoint": format!("{uri}/notion/authorize"), "token_endpoint": format!("{uri}/notion/token"),
                "registration_endpoint": format!("{uri}/notion/register") }),
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/notion/register"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "client_id": "c1" })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/notion/token"))
        .respond_with(Workspaces(Mutex::new(vec!["w1", "w2", "w1"])))
        .mount(&server)
        .await;
    let fake = Fake::new(true, "w1-access");
    fake.accepted.lock().unwrap().push("w2-access".into());
    Mock::given(method("POST")).and(path("/notion/mcp")).respond_with(McpEndpoint(fake)).mount(&server).await;

    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::init(&dir.path().join("Savant")).unwrap();
    let secrets = Arc::new(MemoryStore::default());
    let syncer = Syncer::with_endpoints(&drive, &*secrets, Endpoints::all_at(&uri));
    let sign_in = |url: &str| {
        browser(url);
        Ok(())
    };
    let token = |account: &str| secrets.get(&secret_key("notion", account)).unwrap().unwrap_or_default();

    // The same person in two workspaces: the first keeps the plain name, the second has its own.
    let first = syncer.connect_notion("personal", sign_in).await.unwrap();
    let second = syncer.connect_notion("personal", sign_in).await.unwrap();
    assert_eq!((first.account.as_str(), second.account.as_str()), ("alex@acme.com", "alex@acme.com (Workspace w2)"));
    assert_eq!(drive.config().unwrap().connections, [first.clone(), second.clone()]);
    assert!(token(&first.account).contains("w1-access") && token(&second.account).contains("w2-access"));

    // Signing in to the first workspace again keeps its connection.
    let again = syncer.connect_notion("personal", sign_in).await.unwrap();
    assert_eq!(again.account, first.account);
    assert_eq!(drive.config().unwrap().connections.len(), 2);
    assert!(token(&second.account).contains("w2-access"));
}
