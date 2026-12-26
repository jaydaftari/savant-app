#![allow(clippy::unwrap_used)]

//! `savant serve` end to end: a real server on a free port, called the way an assistant on a
//! server (plain JSON) or a ChatGPT / Claude connector (MCP over HTTP) would.

use savant_core::ingest::folder::import_folder;
use savant_core::{ClientDef, Drive, VPath};
use savant_mcp::http::{fingerprint, new_key, serve_on};
use serde_json::{Value, json};

struct Server {
    _dir: tempfile::TempDir,
    drive: Drive,
    base: String,
    key: String,
    http: reqwest::Client,
}

/// A drive with a startup note and a private diary, and one app ("instinct") allowed only
/// /startup, with a key.
async fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::init(&dir.path().join("Savant")).unwrap();
    drive.add_vault("Startup").unwrap();
    let src = dir.path().join("src");
    std::fs::create_dir_all(src.join("startup")).unwrap();
    std::fs::create_dir_all(src.join("personal")).unwrap();
    std::fs::write(src.join("startup/plan.md"), "Talk to seed investors in May.\n").unwrap();
    std::fs::write(src.join("personal/diary.txt"), "Private: seed investors make me nervous.\n").unwrap();
    import_folder(&drive, &src.join("startup"), &VPath::parse("/startup/local").unwrap()).unwrap();
    import_folder(&drive, &src.join("personal"), &VPath::parse("/personal/local").unwrap()).unwrap();
    let key = new_key();
    let mut config = drive.config().unwrap();
    config.clients.push(ClientDef {
        id: "instinct".into(),
        name: "Instinct".into(),
        allow: vec!["/startup".into()],
        key_sha256: Some(fingerprint(&key)),
        ..Default::default()
    });
    drive.save_config(&config).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(serve_on(listener, drive.clone()));
    Server { _dir: dir, drive, base, key, http: reqwest::Client::new() }
}

impl Server {
    async fn api(&self, tool: &str, args: Value, key: Option<&str>) -> (u16, Value) {
        let mut request = self.http.post(format!("{}/api/{tool}", self.base)).json(&args);
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        let response = request.send().await.unwrap();
        (response.status().as_u16(), response.json().await.unwrap())
    }

    /// One MCP message over HTTP; returns the reply to `id` (from JSON or an event stream).
    async fn mcp(&self, session: Option<&str>, message: Value) -> (Option<String>, Option<Value>) {
        let mut request = self
            .http
            .post(format!("{}/mcp", self.base))
            .bearer_auth(&self.key)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-06-18")
            .json(&message);
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session);
        }
        let response = request.send().await.unwrap();
        assert!(response.status().is_success(), "{}", response.status());
        let session = response.headers().get("mcp-session-id").map(|v| v.to_str().unwrap().to_owned());
        let body = response.text().await.unwrap();
        let reply = body
            .lines()
            .map(|l| l.strip_prefix("data:").unwrap_or(l).trim())
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| v.get("id") == message.get("id") && message.get("id").is_some());
        (session, reply)
    }
}

#[tokio::test]
async fn nothing_gets_in_without_a_key() {
    let s = server().await;
    let health: Value = s.http.get(format!("{}/", s.base)).send().await.unwrap().json().await.unwrap();
    assert_eq!(health["ok"], true);
    let (status, body) = s.api("grep", json!({ "pattern": "seed" }), None).await;
    assert_eq!(status, 401);
    assert!(body["error"].as_str().unwrap().contains("app key"));
    let (status, _) = s.api("grep", json!({ "pattern": "seed" }), Some("svk_not-a-real-key")).await;
    assert_eq!(status, 401);
    let mcp = s.http.post(format!("{}/mcp", s.base)).json(&json!({})).send().await.unwrap();
    assert_eq!(mcp.status().as_u16(), 401);
}

#[tokio::test]
async fn an_app_sees_only_its_folders_over_the_network() {
    let s = server().await;
    let (status, body) = s.api("grep", json!({ "pattern": "seed investors" }), Some(&s.key)).await;
    assert_eq!(status, 200);
    let text = body["text"].as_str().unwrap();
    assert!(body["ok"] == true && text.contains("/startup/local/plan.md"), "{body}");
    assert!(!text.contains("diary"), "personal files stay invisible: {text}");
    let (_, body) = s.api("cat", json!({ "path": "/personal/local/diary.txt" }), Some(&s.key)).await;
    assert!(body["ok"] == false && body["error"].as_str().unwrap().contains("not found"), "{body}");
    let (_, body) = s.api("tally", json!({ "by": "folder" }), Some(&s.key)).await;
    assert!(body["text"].as_str().unwrap().contains("startup"), "{body}");
    let (_, body) = s.api("recall", json!({ "query": "seed investors" }), Some(&s.key)).await;
    let text = body["text"].as_str().unwrap();
    assert!(text.contains("/startup/local/plan.md") && !text.contains("diary"), "{body}");
    // Every call is in the activity log, under the app's name.
    let log = std::fs::read_to_string(s.drive.root().join(".savant/activity.jsonl")).unwrap();
    assert!(log.contains("\"instinct\"") && log.contains("grep") && log.contains("recall"), "{log}");
}

#[tokio::test]
async fn the_tools_are_listed_and_bad_calls_say_why() {
    let s = server().await;
    let list: Value =
        s.http.get(format!("{}/api", s.base)).bearer_auth(&s.key).send().await.unwrap().json().await.unwrap();
    let names: Vec<&str> = list["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for tool in ["recall", "grep", "tally", "find", "cat", "add_note"] {
        assert!(names.contains(&tool), "{names:?}");
    }
    let (status, body) = s.api("rm", json!({}), Some(&s.key)).await;
    assert_eq!(status, 404, "{body}");
    let (status, body) = s.api("grep", json!({ "pattern": 42 }), Some(&s.key)).await;
    assert_eq!(status, 400, "{body}");
}

#[tokio::test]
async fn an_app_adds_notes_only_once_its_owner_allows_it() {
    let s = server().await;
    let note = json!({ "title": "Investor list", "text": "Ask Northstar about the seed round." });
    let (_, body) = s.api("add_note", note.clone(), Some(&s.key)).await;
    assert!(body["ok"] == false && body["error"].as_str().unwrap().contains("can't add notes"), "{body}");

    let mut config = s.drive.config().unwrap();
    config.client_mut("instinct").unwrap().notes = Some("/startup/notes/instinct".into());
    s.drive.save_config(&config).unwrap();
    let (_, body) = s.api("add_note", note, Some(&s.key)).await;
    let text = body["text"].as_str().unwrap();
    assert!(body["ok"] == true && text.contains("/startup/notes/instinct/"), "{body}");
    // And it's there to find.
    let (_, found) = s.api("grep", json!({ "pattern": "Northstar" }), Some(&s.key)).await;
    assert!(found["text"].as_str().unwrap().contains("Investor list.md"), "{found}");
}

#[tokio::test]
async fn a_removed_key_stops_working_at_once() {
    let s = server().await;
    assert_eq!(s.api("ls", json!({}), Some(&s.key)).await.0, 200);
    let mut config = s.drive.config().unwrap();
    config.client_mut("instinct").unwrap().key_sha256 = None;
    s.drive.save_config(&config).unwrap();
    assert_eq!(s.api("ls", json!({}), Some(&s.key)).await.0, 401);
}

#[tokio::test]
async fn mcp_clients_get_the_same_tools_over_http() {
    let s = server().await;
    let (session, init) = s
        .mcp(
            None,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" }
            } }),
        )
        .await;
    let init = init.unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "savant");
    let session = session.unwrap();
    s.mcp(Some(&session), json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;
    let (_, call) = s
        .mcp(
            Some(&session),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                "name": "grep", "arguments": { "pattern": "seed investors" }
            } }),
        )
        .await;
    let text = call.unwrap()["result"]["content"][0]["text"].as_str().unwrap().to_owned();
    assert!(text.contains("/startup/local/plan.md") && !text.contains("diary"), "{text}");
}

#[tokio::test]
async fn a_link_with_the_key_in_it_works_without_any_header() {
    let s = server().await;
    let link = savant_mcp::web::link(&s.base, &s.key);
    let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "claude-web", "version": "1" }
    } });
    let response =
        s.http.post(&link).header("Accept", "application/json, text/event-stream").json(&init).send().await.unwrap();
    assert!(response.status().is_success(), "{}", response.status());
    let session = response.headers().get("mcp-session-id").map(|v| v.to_str().unwrap().to_owned()).unwrap();
    let body = response.text().await.unwrap();
    assert!(body.contains("\"savant\""), "{body}");
    s.http
        .post(&link)
        .header("Accept", "application/json, text/event-stream")
        .header("Mcp-Session-Id", &session)
        .json(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .send()
        .await
        .unwrap();
    let call = s
        .http
        .post(&link)
        .header("Accept", "application/json, text/event-stream")
        .header("Mcp-Session-Id", &session)
        .json(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "grep", "arguments": { "pattern": "seed investors" } } }))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(call.contains("/startup/local/plan.md") && !call.contains("diary"), "{call}");
    // A wrong key in the link gets nothing.
    let wrong = s.http.post(savant_mcp::web::link(&s.base, "svk_wrong")).json(&init).send().await.unwrap();
    assert_eq!(wrong.status().as_u16(), 401);
}

#[tokio::test]
async fn the_link_alone_explains_itself_and_serves_the_plain_api() {
    let s = server().await;
    let link = savant_mcp::web::link(&s.base, &s.key);
    // Opened plainly, it says how to use it, with this very link.
    let how: Value = s.http.get(&link).send().await.unwrap().json().await.unwrap();
    let text = how["text"].as_str().unwrap();
    assert!(text.contains(&format!("POST {link}/api/<tool>")) && text.contains("add_file"), "{text}");
    // The plain API with the key in the link: no header needed, same permissions.
    let tools: Value = s.http.get(format!("{link}/api")).send().await.unwrap().json().await.unwrap();
    assert!(tools["tools"].as_array().unwrap().iter().any(|t| t["name"] == "grep"));
    let found: Value = s
        .http
        .post(format!("{link}/api/grep"))
        .json(&json!({ "pattern": "seed investors" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let text = found["text"].as_str().unwrap();
    assert!(text.contains("/startup/local/plan.md") && !text.contains("diary"), "{text}");
    // A wrong key in the link still gets nothing.
    let wrong = s.http.get(format!("{}/api", savant_mcp::web::link(&s.base, "svk_wrong"))).send().await.unwrap();
    assert_eq!(wrong.status().as_u16(), 401);
}

#[tokio::test]
async fn an_app_saves_files_in_the_call_or_through_a_one_time_link() {
    let s = server().await;
    let mut config = s.drive.config().unwrap();
    config.client_mut("instinct").unwrap().notes = Some("/startup/notes/instinct".into());
    s.drive.save_config(&config).unwrap();

    // In the call: base64 for any file, text for a text file.
    let (_, body) = s.api("add_file", json!({ "name": "Resume.pdf", "base64": "JVBERi0xLjQK" }), Some(&s.key)).await;
    let text = body["text"].as_str().unwrap_or_default();
    assert!(body["ok"] == true && text.contains("/startup/notes/instinct/") && text.contains("Resume.pdf"), "{body}");
    let (_, body) = s.api("add_file", json!({ "name": "plan.tex", "text": "\\section{Seed}" }), Some(&s.key)).await;
    assert!(body["ok"] == true, "{body}");
    let (_, body) = s.api("add_file", json!({ "name": "x.pdf", "text": "a", "base64": "YQ" }), Some(&s.key)).await;
    assert!(body["ok"] == false, "one way only: {body}");

    // Nothing in the call: a one-time link to upload it to.
    let link = |body: &Value| {
        let text = body["text"].as_str().unwrap_or_default();
        let start = text.find("http://").unwrap();
        text[start..].split('"').next().unwrap().to_owned()
    };
    let (_, body) = s.api("add_file", json!({ "name": "Deck.pdf" }), Some(&s.key)).await;
    let upload = link(&body);
    assert!(upload.contains("/upload/svu_"), "{body}");
    // A form is turned away without using the link up…
    let form = s
        .http
        .post(&upload)
        .header("Content-Type", "multipart/form-data; boundary=x")
        .body("--x--")
        .send()
        .await
        .unwrap();
    assert_eq!(form.status().as_u16(), 400);
    // …and the file itself, no key needed, is saved.
    let put = s.http.put(&upload).body(b"%PDF-1.7\n%\xe2\xe3\n".to_vec()).send().await.unwrap();
    let saved: Value = put.json().await.unwrap();
    assert!(saved["ok"] == true && saved["text"].as_str().unwrap().contains("Deck.pdf"), "{saved}");
    let again = s.http.put(&upload).body(b"%PDF-1.7\n".to_vec()).send().await.unwrap();
    assert_eq!(again.status().as_u16(), 404, "a link works once");

    // A file that isn't what its name says isn't kept.
    let (_, body) = s.api("add_file", json!({ "name": "Deck.pdf" }), Some(&s.key)).await;
    let garbled = s.http.put(link(&body)).body("\\documentclass{article}").send().await.unwrap();
    let garbled: Value = garbled.json().await.unwrap();
    assert!(garbled["ok"] == false && garbled["error"].as_str().unwrap().contains("isn't a PDF"), "{garbled}");

    let log = std::fs::read_to_string(s.drive.root().join(".savant/activity.jsonl")).unwrap();
    assert!(log.contains("uploaded"), "uploads are in the activity log: {log}");
}

#[tokio::test]
async fn chatgpt_is_told_add_file_takes_an_attached_file() {
    let s = server().await;
    let (session, _) = s
        .mcp(
            None,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" }
            } }),
        )
        .await;
    let session = session.unwrap();
    s.mcp(Some(&session), json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await;
    let (_, list) = s.mcp(Some(&session), json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).await;
    let list = list.unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    let add_file = tools.iter().find(|t| t["name"] == "add_file").unwrap();
    assert_eq!(add_file["_meta"]["openai/fileParams"], json!(["file"]), "{add_file}");
    // The file object exactly as ChatGPT describes it: two required strings, two optional ones.
    let schema = &add_file["inputSchema"];
    assert_eq!(schema["properties"]["file"]["$ref"], "#/$defs/AttachedFile", "{add_file}");
    let attached = &schema["$defs"]["AttachedFile"];
    assert_eq!(attached["required"], json!(["download_url", "file_id"]), "{attached}");
    for field in ["download_url", "file_id", "mime_type", "file_name"] {
        assert_eq!(attached["properties"][field]["type"], "string", "{attached}");
    }
    assert_eq!(attached["additionalProperties"], false);
}
