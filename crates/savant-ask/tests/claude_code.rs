#![allow(clippy::unwrap_used)]
#![cfg(unix)]
//! Answers through Claude Code. These tests start a stand-in `claude` (a shell script that prints
//! what Claude Code prints); the last one, ignored unless asked for, starts the real one.
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use savant_ask::claude_code::DriveTools;
use savant_ask::{AskOptions, Asker, Event};
use savant_core::Drive;
use savant_core::chats::{Message, Part, Role};
use serde_json::{Value, json};

fn drive() -> (tempfile::TempDir, Drive) {
    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::init(&dir.path().join("Savant")).unwrap();
    std::fs::write(
        drive.root().join("personal/trip.md"),
        "The flight to Lisbon leaves on 14 December from gate B22.\n",
    )
    .unwrap();
    (dir, drive)
}

fn opts(model: &str) -> AskOptions {
    AskOptions { model: model.into(), vaults: vec!["personal".into()], ..Default::default() }
}

fn question(text: &str) -> Message {
    Message::new(Role::User, None, vec![Part::Text { text: text.into() }])
}

fn tools() -> DriveTools {
    DriveTools { command: "/nowhere/savant".into(), args: vec!["mcp".into(), "--ask".into(), "personal".into()] }
}

/// A `claude` that keeps what it was started with and given, then prints `lines` and does `after`.
fn stand_in(dir: &Path, lines: &[Value], after: &str) -> PathBuf {
    let printed = dir.join("printed.jsonl");
    std::fs::write(&printed, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    let script = dir.join("claude");
    let body = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{args}'\ncat > '{asked}'\ncat '{printed}'\n{after}\n",
        args = dir.join("args.txt").display(),
        asked = dir.join("asked.txt").display(),
        printed = printed.display(),
    );
    std::fs::write(&script, body).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

fn init() -> Value {
    json!({ "type": "system", "subtype": "init", "model": "claude-opus-5-5",
            "mcp_servers": [{ "name": "savant", "status": "connected" }] })
}
fn delta(text: &str) -> Value {
    json!({ "type": "stream_event", "event": { "type": "content_block_delta", "index": 0,
            "delta": { "type": "text_delta", "text": text } } })
}
fn says(block: Value) -> Value {
    json!({ "type": "assistant", "message": { "id": "msg_1", "model": "claude-opus-5-5", "content": [block] } })
}
fn result(text: &str, error: bool) -> Value {
    json!({ "type": "result", "subtype": "success", "is_error": error, "result": text,
            "usage": { "input_tokens": 3, "cache_read_input_tokens": 900, "output_tokens": 40 } })
}

#[tokio::test]
async fn an_answer_is_put_together_from_what_claude_code_prints() {
    let (dir, drive) = drive();
    let answer = "It leaves on 14 December from gate B22.\n\nSources:\n- /personal/trip.md";
    let lines = [
        init(),
        json!({ "type": "rate_limit_event", "rate_limit_info": {} }),
        says(json!({ "type": "thinking", "thinking": "", "signature": "s" })),
        delta("Let me look."),
        says(json!({ "type": "text", "text": "Let me look." })),
        says(
            json!({ "type": "tool_use", "id": "t1", "name": "mcp__savant__recall", "input": { "query": "flight Lisbon" } }),
        ),
        // Claude Code may show a call again: it is one step.
        says(
            json!({ "type": "tool_use", "id": "t1", "name": "mcp__savant__recall", "input": { "query": "flight Lisbon" } }),
        ),
        json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "t1",
                "content": [{ "type": "text", "text": "/personal/trip.md:1\nThe flight to Lisbon leaves on 14 December" }] }] } }),
        says(
            json!({ "type": "tool_use", "id": "t2", "name": "mcp__savant__cat", "input": { "path": "/personal/trip.md" } }),
        ),
        json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "t2", "is_error": true,
                "content": "not found" }] } }),
        json!({ "type": "something_new", "detail": 1 }),
        delta("It leaves on 14 December"),
        says(json!({ "type": "text", "text": answer })),
        result(answer, false),
    ];
    let claude = stand_in(dir.path(), &lines, "");
    let seen = Mutex::new(Vec::new());
    let on_event = |event: Event<'_>| {
        seen.lock().unwrap().push(match event {
            Event::Step { name, label, path, .. } => format!("step {name}: {label} {}", path.unwrap_or("-")),
            Event::Delta(text) => format!("delta {text}"),
            Event::Approval { .. } => "approval".into(),
        });
    };
    let earlier = [
        question("Where am I flying?"),
        Message::new(Role::Assistant, None, vec![Part::Text { text: "To Lisbon.".into() }]),
        question("When does it leave?"),
    ];
    let branch: Vec<&Message> = earlier.iter().collect();
    let reply = Asker::claude_code(&claude, tools())
        .reply(&drive, &branch, &opts("opus"), &on_event, &AtomicBool::new(false))
        .await
        .unwrap();

    assert_eq!(reply.text(), "Let me look.It leaves on 14 December from gate B22.");
    assert_eq!(reply.sources, ["/personal/trip.md"]);
    assert_eq!(
        (reply.provider, reply.model.as_str(), reply.model_name.as_str()),
        ("claudecode", "claude-opus-5-5", "Claude Opus 5.5")
    );
    assert_eq!((reply.usage.input, reply.usage.output), (903, 40));
    assert!(!reply.stopped && reply.note.is_none());
    let steps: Vec<_> = reply
        .parts
        .iter()
        .filter_map(|p| match p {
            Part::Tool { name, output, error, label, .. } => {
                Some((name.as_str(), output.as_str(), *error, label.as_str()))
            }
            Part::Text { .. } => None,
        })
        .collect();
    assert_eq!(steps.len(), 2, "{steps:?}");
    assert_eq!((steps[0].0, steps[0].2, steps[0].3), ("recall", false, "Recalled “flight Lisbon”"));
    assert!(steps[0].1.contains("14 December"));
    assert_eq!((steps[1].0, steps[1].1, steps[1].2), ("cat", "not found", true));
    assert_eq!(
        *seen.lock().unwrap(),
        [
            "delta Let me look.",
            "step recall: Recalled “flight Lisbon” -",
            "step cat: Read trip /personal/trip.md",
            "delta It leaves on 14 December"
        ]
    );

    // What Claude Code was started with, and given.
    let args = std::fs::read_to_string(dir.path().join("args.txt")).unwrap();
    assert!(args.contains("--model\nopus\n") && args.contains("--tools\n\n") && args.contains("mcp__savant__recall"));
    assert!(args.contains("/nowhere/savant") && args.contains("--permission-prompts\nnone\n"));
    let asked = std::fs::read_to_string(dir.path().join("asked.txt")).unwrap();
    assert!(asked.contains("<user>\nWhere am I flying?\n</user>") && asked.contains("To Lisbon."));
    assert!(asked.contains("When does it leave?") && asked.contains("You can read these vaults: personal"));
}

#[tokio::test]
async fn not_being_signed_in_or_installed_says_so() {
    let (dir, drive) = drive();
    let ask = [question("Hello?")];
    let branch: Vec<&Message> = ask.iter().collect();
    let stop = AtomicBool::new(false);

    let claude = stand_in(dir.path(), &[init(), result("Invalid API key · Please run /login", true)], "exit 1");
    let error = Asker::claude_code(&claude, tools()).reply(&drive, &branch, &opts("default"), &|_| {}, &stop).await;
    assert!(matches!(error, Err(savant_ask::Error::ClaudeCodeSignIn)), "{error:?}");
    assert!(!std::fs::read_to_string(dir.path().join("args.txt")).unwrap().contains("--model"), "the plan's own model");

    let claude = stand_in(dir.path(), &[init(), result("You've hit your limit · resets 3pm", true)], "exit 1");
    let error = Asker::claude_code(&claude, tools()).reply(&drive, &branch, &opts("opus"), &|_| {}, &stop).await;
    assert_eq!(error.unwrap_err().to_string(), "Claude Code said: You've hit your limit · resets 3pm");

    // It ended without its closing line: what it printed about that is passed on.
    let claude = stand_in(dir.path(), &[init()], "echo 'something broke' >&2; exit 3");
    let error = Asker::claude_code(&claude, tools()).reply(&drive, &branch, &opts("opus"), &|_| {}, &stop).await;
    assert_eq!(error.unwrap_err().to_string(), "Claude Code said: something broke");

    // Savant's tools didn't start inside it: no answer made up without the drive.
    let broken =
        json!({ "type": "system", "subtype": "init", "mcp_servers": [{ "name": "savant", "status": "failed" }] });
    let claude = stand_in(dir.path(), &[broken, result("I can't look that up.", false)], "");
    let error = Asker::claude_code(&claude, tools()).reply(&drive, &branch, &opts("opus"), &|_| {}, &stop).await;
    assert!(error.unwrap_err().to_string().contains("drive tools didn't start"));

    let missing = dir.path().join("no-such-claude");
    let error = Asker::claude_code(&missing, tools()).reply(&drive, &branch, &opts("opus"), &|_| {}, &stop).await;
    assert!(matches!(error, Err(savant_ask::Error::NoClaudeCode)), "{error:?}");

    // An answer may only read the vaults chosen for it.
    let none = AskOptions { vaults: vec!["nowhere".into()], ..opts("opus") };
    let claude = stand_in(dir.path(), &[init(), result("hi", false)], "");
    let error = Asker::claude_code(&claude, tools()).reply(&drive, &branch, &none, &|_| {}, &stop).await;
    assert!(error.is_ok() || matches!(error, Err(savant_ask::Error::NoVaults)), "{error:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_ends_claude_code_and_keeps_what_was_written() {
    let (dir, drive) = drive();
    // Writes the start of an answer, then would go on for a minute.
    let claude =
        stand_in(dir.path(), &[init(), delta("So far"), says(json!({ "type": "text", "text": "So far" }))], "sleep 60");
    let ask = [question("Tell me a long story")];
    let branch: Vec<&Message> = ask.iter().collect();
    let stop = AtomicBool::new(false);
    let on_event = |event: Event<'_>| {
        if matches!(event, Event::Delta(_)) {
            stop.store(true, Ordering::Relaxed);
        }
    };
    let started = std::time::Instant::now();
    let reply =
        Asker::claude_code(&claude, tools()).reply(&drive, &branch, &opts("opus"), &on_event, &stop).await.unwrap();
    assert!(reply.stopped && reply.text() == "So far" && reply.note.as_deref() == Some("Stopped."));
    assert_eq!(reply.provider, "claudecode");
    assert!(started.elapsed() < std::time::Duration::from_secs(20), "it didn't wait for the program to finish");
}

/// The real thing: `SAVANT_LIVE_CLAUDE_CODE=/path/to/savant-desktop cargo test … -- --ignored`.
/// Uses the Claude Code installed and signed in on this computer, so it spends a little of that plan.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "starts the real Claude Code and uses the signed-in plan"]
async fn the_real_claude_code_answers_from_the_drive() {
    let Ok(savant) = std::env::var("SAVANT_LIVE_CLAUDE_CODE") else {
        eprintln!("SAVANT_LIVE_CLAUDE_CODE not set; skipping");
        return;
    };
    let claude = savant_ask::claude_code::find().expect("Claude Code installed");
    let (_dir, drive) = drive();
    let tools = DriveTools {
        command: savant.into(),
        args: ["mcp", "--drive", &drive.root().to_string_lossy(), "--ask", "personal"].map(str::to_owned).to_vec(),
    };
    let ask = [question("When does my flight to Lisbon leave, and from which gate?")];
    let branch: Vec<&Message> = ask.iter().collect();
    let steps = Mutex::new(Vec::new());
    let on_event = |event: Event<'_>| {
        if let Event::Step { label, .. } = event {
            steps.lock().unwrap().push(label.to_owned());
        }
    };
    let model = std::env::var("SAVANT_LIVE_CLAUDE_MODEL").unwrap_or_else(|_| "haiku".into());
    let reply = Asker::claude_code(claude, tools)
        .reply(&drive, &branch, &opts(&model), &on_event, &AtomicBool::new(false))
        .await
        .unwrap();
    eprintln!("model: {} ({})", reply.model, reply.model_name);
    eprintln!("steps: {:?}", steps.lock().unwrap());
    eprintln!("sources: {:?}", reply.sources);
    eprintln!("usage: {} in, {} out", reply.usage.input, reply.usage.output);
    eprintln!("answer: {}", reply.text());
    assert!(reply.text().contains("14 December") && reply.text().contains("B22"), "{}", reply.text());
    assert!(!steps.lock().unwrap().is_empty(), "it looked in the drive");
    assert_eq!(reply.sources, ["/personal/trip.md"]);
    assert_eq!(reply.provider, "claudecode");
}
