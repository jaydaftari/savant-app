#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_savant");

fn savant(drive: &Path, args: &[&str]) -> (bool, String, String) {
    let out = Command::new(BIN).arg("--drive").arg(drive).args(args).output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn ok(drive: &Path, args: &[&str]) -> String {
    let (success, stdout, stderr) = savant(drive, args);
    assert!(success, "savant {args:?} failed: {stderr}");
    stdout
}

/// A drive with startup notes, a personal note, and Claude Desktop allowed `/startup`.
fn setup() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let drive = dir.path().join("Savant");
    let write = |rel: &str, text: &str| {
        let path = dir.path().join("src").join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write("startup/Fundraising/notes.md", "Start talking to seed investors once the prototype works.\n");
    write("personal/diary.txt", "Private: thinking about seed investors and my rent.\n");
    ok(&drive, &["init"]);
    ok(&drive, &["vault", "add", "Personal"]);
    ok(&drive, &["vault", "add", "Startup"]);
    let src = dir.path().join("src");
    ok(&drive, &["import", "folder", src.join("startup").to_str().unwrap(), "--to", "/startup/local"]);
    ok(&drive, &["import", "folder", src.join("personal").to_str().unwrap(), "--to", "/personal/local"]);
    ok(&drive, &["client", "add", "claude-desktop", "--name", "Claude Desktop", "--allow", "/startup"]);
    (dir, drive)
}

#[test]
fn import_then_grep_from_the_command_line() {
    let (_dir, drive) = setup();
    let out = ok(&drive, &["grep", "seed investors"]);
    assert!(out.contains("/startup/local/Fundraising/notes.md") && out.contains("/personal/local/diary.txt"), "{out}");
    let status = ok(&drive, &["status"]);
    assert!(status.contains("Startup — ") && status.contains("Personal — "), "{status}");
}

#[test]
fn the_as_flag_shows_exactly_what_an_app_sees() {
    let (_dir, drive) = setup();
    let out = ok(&drive, &["grep", "seed investors", "--as", "claude-desktop"]);
    assert!(out.contains("/startup/local/Fundraising/notes.md"), "{out}");
    assert!(!out.contains("diary"), "{out}");
    assert_eq!(ok(&drive, &["ls", "/", "--as", "claude-desktop"]).trim(), "startup/");
    let (success, _, stderr) = savant(&drive, &["cat", "/personal/local/diary.txt", "--as", "claude-desktop"]);
    assert!(!success && stderr.contains("not found"), "{stderr}");
}

#[test]
fn json_output_is_machine_readable() {
    let (_dir, drive) = setup();
    let out: Value = serde_json::from_str(&ok(&drive, &["ls", "/startup/local", "--json"])).unwrap();
    assert_eq!(out[0]["name"], "Fundraising");
    assert_eq!(out[0]["kind"], "folder");
}

#[test]
fn mcp_config_points_at_this_binary_and_drive() {
    let (_dir, drive) = setup();
    let out: Value = serde_json::from_str(&ok(&drive, &["mcp-config", "--client", "claude-desktop"])).unwrap();
    let server = &out["mcpServers"]["savant"];
    assert!(server["command"].as_str().unwrap().ends_with(BIN.rsplit(['/', '\\']).next().unwrap()));
    assert_eq!(server["args"], json!(["--drive", drive, "mcp", "--client", "claude-desktop"]));
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Session {
    fn start(drive: &Path, client: &str, protocol: &str) -> (Self, Value) {
        let mut child = Command::new(BIN)
            .arg("--drive")
            .arg(drive)
            .args(["mcp", "--client", client])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut session = Self { child, stdin, stdout, next_id: 1 };
        let init = session.request(
            "initialize",
            json!({ "protocolVersion": protocol, "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }),
        );
        session.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        (session, init)
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let mut line = String::new();
            assert!(self.stdout.read_line(&mut line).unwrap() > 0, "server closed the connection");
            let message: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}"));
            if message["id"] == id {
                return message["result"].clone();
            }
        }
    }

    /// (is_error, text)
    fn call(&mut self, tool: &str, args: Value) -> (bool, String) {
        let result = self.request("tools/call", json!({ "name": tool, "arguments": args }));
        (
            result["isError"].as_bool().unwrap_or(false),
            result["content"][0]["text"].as_str().unwrap_or_default().to_owned(),
        )
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn an_ai_app_gets_the_tools_and_only_its_folders_over_mcp() {
    let (_dir, drive) = setup();
    for protocol in ["2025-06-18", "2025-11-25"] {
        let (mut mcp, init) = Session::start(&drive, "claude-desktop", protocol);
        assert_eq!(init["serverInfo"]["name"], "savant");
        assert!(init["instructions"].as_str().unwrap().contains("grep"));

        let tools = mcp.request("tools/list", json!({}));
        let mut names: Vec<_> =
            tools["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "add_file",
                "add_note",
                "cat",
                "find",
                "get_original",
                "get_permissions",
                "grep",
                "ls",
                "recall",
                "stat",
                "tally"
            ]
        );
        // Everything only reads, except adding a note or a file, which never changes or deletes anything.
        for tool in tools["tools"].as_array().unwrap() {
            let writes = tool["name"] == "add_note" || tool["name"] == "add_file";
            assert_eq!(tool["annotations"]["readOnlyHint"], !writes, "{tool}");
            if writes {
                assert_eq!(tool["annotations"]["destructiveHint"], false, "{tool}");
            }
        }
        let (error, text) = mcp.call("add_note", json!({ "title": "x", "text": "y" }));
        assert!(error && text.contains("can't add notes"), "{text}");
        let (error, text) = mcp.call("add_file", json!({ "name": "x.csv", "text": "a,b" }));
        assert!(error && text.contains("can't add notes or files"), "{text}");
        // On stdio there's nowhere to upload to: the content comes in the call.
        let (error, text) = mcp.call("add_file", json!({ "name": "Deck.pdf" }));
        assert!(error && text.contains("text or base64"), "{text}");

        let (error, text) = mcp.call("grep", json!({ "pattern": "seed investors" }));
        assert!(!error && text.contains("/startup/local/Fundraising/notes.md"), "{text}");
        assert!(!text.contains("diary"), "personal files must stay invisible: {text}");

        let (error, text) = mcp.call("cat", json!({ "path": "/personal/local/diary.txt" }));
        assert!(error && text.contains("not found"), "{text}");

        // Counting sees only what the app may see, too.
        let (error, text) = mcp.call("tally", json!({ "pattern": "seed investors", "by": "folder" }));
        assert!(!error && text.starts_with("1 file counted in /"), "{text}");
        assert!(text.contains("startup") && !text.contains("personal"), "{text}");
        let (error, text) = mcp.call("grep", json!({ "pattern": "seed", "output": "count" }));
        assert!(!error && text.contains("1 matching line in 1 file"), "{text}");
        let (error, text) = mcp.call("tally", json!({ "path": "/personal" }));
        assert!(error && text.contains("not found"), "{text}");

        let (error, text) = mcp.call("ls", json!({ "path": "/startup/../personal" }));
        assert!(error && text.contains("not allowed"), "{text}");
    }
    let activity = ok(&drive, &["activity", "--client", "claude-desktop"]);
    assert!(activity.contains("grep \"seed investors\""), "{activity}");
    assert!(activity.contains("tally / by folder"), "{activity}");
}

#[test]
fn an_app_gets_a_notes_folder_and_a_key_from_the_command_line() {
    let (_dir, drive) = setup();
    let out = ok(&drive, &["client", "notes", "claude-desktop"]);
    assert!(out.contains("/personal/notes/claude-desktop") && out.contains("can't change or delete"), "{out}");
    let list = ok(&drive, &["client", "list"]);
    assert!(list.contains("Can add notes in /personal/notes/claude-desktop"), "{list}");
    let (mut mcp, _) = Session::start(&drive, "claude-desktop", "2025-06-18");
    let (error, text) = mcp.call("add_note", json!({ "title": "Remember", "text": "The demo is on Friday." }));
    assert!(!error && text.contains("/personal/notes/claude-desktop/"), "{text}");
    let (error, text) = mcp.call("grep", json!({ "pattern": "demo is on Friday" }));
    assert!(!error && text.contains("Remember.md"), "it can read its own notes back: {text}");
    let (error, text) = mcp.call("add_file", json!({ "name": "Resume.pdf", "base64": "JVBERi0xLjQK" }));
    assert!(!error && text.contains("/personal/notes/claude-desktop/") && text.contains("Resume.pdf"), "{text}");
    // With web access open in the app, Claude Desktop's Savant hands out upload links to it too.
    let (error, text) = mcp.call("add_file", json!({ "name": "Deck.pdf" }));
    assert!(error && text.contains("web access"), "{text}");
    std::fs::write(drive.join(".savant/web.json"), r#"{"url":"https://example.ngrok-free.dev"}"#).unwrap();
    let (error, text) = mcp.call("add_file", json!({ "name": "Deck.pdf" }));
    assert!(!error && text.contains("https://example.ngrok-free.dev/upload/svu_"), "{text}");

    let key = ok(&drive, &["client", "key", "claude-desktop"]);
    let key = key.trim();
    assert!(key.starts_with("svk_") && key.len() == 68, "only the key goes to stdout: {key}");
    let config = std::fs::read_to_string(drive.join(".savant/config.toml")).unwrap();
    assert!(config.contains("key_sha256 = ") && !config.contains(key), "the key itself is never kept");
    assert!(ok(&drive, &["client", "list"]).contains("Has a key"));
    ok(&drive, &["client", "key", "claude-desktop", "--remove"]);
    assert!(!std::fs::read_to_string(drive.join(".savant/config.toml")).unwrap().contains("key_sha256 = "));

    let toml = ok(&drive, &["mcp-config", "--client", "claude-desktop", "--format", "toml"]);
    assert!(
        toml.starts_with("[mcp_servers.savant]\ncommand = ") && toml.contains("\"--client\", \"claude-desktop\"]"),
        "{toml}"
    );
}

#[test]
fn tally_counts_from_the_command_line() {
    let (_dir, drive) = setup();
    let out = ok(&drive, &["tally", "--by", "folder", "--pattern", "seed investors"]);
    assert!(out.starts_with("2 files counted in /"), "{out}");
    assert!(out.contains("Startup") || out.contains("startup"), "{out}");
    let files = ok(&drive, &["grep", "seed", "--files"]);
    assert!(files.contains("2 files match (2 lines"), "{files}");
}

#[test]
fn revoking_access_takes_effect_in_a_running_session() {
    let (_dir, drive) = setup();
    let (mut mcp, _) = Session::start(&drive, "claude-desktop", "2025-06-18");
    assert!(!mcp.call("ls", json!({ "path": "/startup" })).0);
    ok(&drive, &["client", "revoke", "claude-desktop"]);
    let (error, text) = mcp.call("ls", json!({ "path": "/startup" }));
    assert!(error && text.contains("not found"), "{text}");
    ok(&drive, &["client", "remove", "claude-desktop"]);
    let (error, text) = mcp.call("ls", json!({}));
    assert!(error && text.contains("no longer has access"), "{text}");
}

#[test]
fn an_unknown_app_cannot_start_a_session() {
    let (_dir, drive) = setup();
    let (success, _, stderr) = savant(&drive, &["mcp", "--client", "stranger"]);
    assert!(!success && stderr.contains("unknown AI app"), "{stderr}");
}

#[test]
fn a_new_drive_starts_with_the_persona_and_vaults_can_be_added_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let drive = dir.path().join("Savant");
    assert!(ok(&drive, &["init"]).contains("Vaults: Persona\n"));
    assert!(drive.join("persona/about-me.md").is_file());
    assert!(ok(&drive, &["vault", "add", "Side projects"]).contains("Added Side projects"));
    let list = ok(&drive, &["vault", "list"]);
    assert!(list.contains("persona") && list.contains("side-projects"), "{list}");

    // Something filed in it.
    let notes = dir.path().join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(notes.join("idea.md"), "An idea.\n").unwrap();
    ok(&drive, &["import", "folder", notes.to_str().unwrap(), "--to", "/side-projects/local"]);

    // Deleting asks first: the wrong answer keeps it.
    let mut wrong = Command::new(BIN)
        .arg("--drive")
        .arg(&drive)
        .args(["vault", "delete", "side-projects"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wrong.stdin.take().unwrap().write_all(b"personal\n").unwrap();
    let out = wrong.wait_with_output().unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("1 file"));
    assert!(drive.join("side-projects/local/idea.md").is_file());

    assert!(ok(&drive, &["vault", "delete", "side-projects", "--yes"]).contains("Deleted Side projects"));
    assert!(!drive.join("side-projects").exists());
    let (deleted, _, err) = savant(&drive, &["vault", "delete", "persona", "--yes"]);
    assert!(!deleted && err.contains("always stays"), "{err}");
}
