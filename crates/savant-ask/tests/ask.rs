#![allow(clippy::unwrap_used)]

//! The answer loop against a fake Messages API (wiremock). Nothing here calls Anthropic.

use savant_ask::{AskOptions, Asker, Error};
use savant_core::ingest::folder::import_folder;
use savant_core::{Drive, VPath, activity};
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn drive() -> (tempfile::TempDir, Drive) {
    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::init(&dir.path().join("Savant")).unwrap();
    drive.add_vault("Work").unwrap();
    drive.add_vault("Startup").unwrap();
    let write = |rel: &str, text: &str| {
        let p = dir.path().join("src").join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write("startup/sarah.md", "Sarah: start talking to seed investors once the prototype works.\n");
    write("personal/diary.md", "Private: seed investors make me nervous.\n");
    import_folder(&drive, &dir.path().join("src/startup"), &VPath::parse("/startup/local").unwrap()).unwrap();
    import_folder(&drive, &dir.path().join("src/personal"), &VPath::parse("/personal/local").unwrap()).unwrap();
    (dir, drive)
}

fn opts(vaults: &[&str]) -> AskOptions {
    AskOptions { vaults: vaults.iter().map(|v| (*v).to_owned()).collect(), ..Default::default() }
}

fn message(stop: &str, content: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "id": "msg", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
        "stop_reason": stop, "content": content,
        "usage": { "input_tokens": 10, "output_tokens": 10 }
    }))
}

/// First call: Claude greps. Second call (carrying the tool result): Claude answers.
async fn two_step_claude(server: &MockServer, grep_args: Value) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_string_contains("tool_result"))
        .respond_with(message(
            "end_turn",
            json!([
                { "type": "thinking", "thinking": "", "signature": "sig" },
                { "type": "text", "text": "Sarah said to talk to seed investors once the prototype works.\n\nSources:\n- `/startup/local/sarah.md`\n- /personal/local/diary.md" }
            ]),
        ))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(message(
            "tool_use",
            json!([
                { "type": "thinking", "thinking": "", "signature": "sig1" },
                { "type": "tool_use", "id": "toolu_1", "name": "grep", "input": grep_args }
            ]),
        ))
        .mount(server)
        .await;
}

#[tokio::test]
async fn claude_searches_the_chosen_vaults_and_answers_with_sources() {
    let server = MockServer::start().await;
    two_step_claude(&server, json!({ "pattern": "seed investors" })).await;
    let (_dir, drive) = drive();
    let asker = Asker::with_url("sk-test", format!("{}/v1/messages", server.uri()));
    let steps = std::sync::Mutex::new(Vec::new());
    let answer = asker
        .ask(&drive, "What did Sarah say about seed investors?", &opts(&["startup"]), &|s| {
            steps.lock().unwrap().push(s.to_owned());
        })
        .await
        .unwrap();

    assert!(answer.text.starts_with("Sarah said"), "{}", answer.text);
    assert!(!answer.text.contains("Sources:"));
    // The personal diary is outside the chosen vaults, so it's never offered as a source.
    assert_eq!(answer.sources, ["/startup/local/sarah.md"]);
    assert_eq!(steps.into_inner().unwrap(), ["Searched for “seed investors”"]);

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    let first: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(first["model"], "claude-opus-5-5");
    assert_eq!(first["fallbacks"], "default");
    assert_eq!(first["cache_control"]["type"], "ephemeral");
    assert!(first["tools"].as_array().unwrap().iter().any(|t| t["name"] == "grep"));
    for request in &requests {
        assert_eq!(request.headers.get("x-api-key").unwrap(), "sk-test");
        assert_eq!(request.headers.get("anthropic-version").unwrap(), "2023-06-01");
        assert_eq!(request.headers.get("anthropic-beta").unwrap(), "server-side-fallback-2026-07-01");
    }

    // The second request echoes the assistant turn unchanged and returns the tool result.
    let second: Value = serde_json::from_slice(&requests[1].body).unwrap();
    let turns = second["messages"].as_array().unwrap();
    assert_eq!(turns[1]["role"], "assistant");
    assert_eq!(turns[1]["content"][0]["signature"], "sig1");
    let result = &turns[2]["content"][0];
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["tool_use_id"], "toolu_1");
    let text = result["content"].as_str().unwrap();
    assert!(text.contains("/startup/local/sarah.md"), "{text}");
    assert!(!text.contains("diary"), "the personal vault must stay invisible: {text}");

    let log = activity::recent(&drive, Some("savant-ask"), 10).unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].paths, ["/startup/local/sarah.md"]);
}

#[tokio::test]
async fn a_folder_outside_the_chosen_vaults_comes_back_as_not_found() {
    let server = MockServer::start().await;
    two_step_claude(&server, json!({ "pattern": "seed", "path": "/personal" })).await;
    let (_dir, drive) = drive();
    let asker = Asker::with_url("sk-test", format!("{}/v1/messages", server.uri()));
    asker.ask(&drive, "q", &opts(&["startup"]), &|_| {}).await.unwrap();
    let requests = server.received_requests().await.unwrap();
    let second: Value = serde_json::from_slice(&requests[1].body).unwrap();
    let result = &second["messages"][2]["content"][0];
    assert_eq!(result["is_error"], true);
    assert!(result["content"].as_str().unwrap().contains("not found"));
}

#[tokio::test]
async fn a_declined_question_says_so() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(message("refusal", json!([]))).mount(&server).await;
    let (_dir, drive) = drive();
    let asker = Asker::with_url("sk-test", format!("{}/v1/messages", server.uri()));
    let answer = asker.ask(&drive, "q", &opts(&["startup"]), &|_| {}).await.unwrap();
    assert_eq!(answer.note.as_deref(), Some("declined"));
}

#[tokio::test]
async fn a_rejected_key_and_a_busy_api_read_plainly() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(header("x-api-key", "bad"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({ "error": { "message": "invalid x-api-key" } })))
        .mount(&server)
        .await;
    let (_dir, drive) = drive();
    let bad = Asker::with_url("bad", format!("{}/v1/messages", server.uri()));
    assert!(matches!(bad.ask(&drive, "q", &opts(&["startup"]), &|_| {}).await, Err(Error::BadApiKey)));
    assert!(matches!(Asker::new("").ask(&drive, "q", &opts(&["startup"]), &|_| {}).await, Err(Error::NoApiKey)));
    assert!(matches!(Asker::new("sk").ask(&drive, "q", &opts(&[]), &|_| {}).await, Err(Error::NoVaults)));
}

#[tokio::test]
async fn a_rate_limit_is_retried_after_the_wait_the_api_asks_for() {
    let server = MockServer::start().await;
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = calls.clone();
    Mock::given(method("POST"))
        .respond_with(move |_: &Request| {
            if counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                ResponseTemplate::new(429)
                    .insert_header("retry-after", "0")
                    .set_body_json(json!({ "error": { "message": "slow down" } }))
            } else {
                message("end_turn", json!([{ "type": "text", "text": "Nothing about that in your drive." }]))
            }
        })
        .mount(&server)
        .await;
    let (_dir, drive) = drive();
    let asker = Asker::with_url("sk-test", format!("{}/v1/messages", server.uri()));
    let answer = asker.ask(&drive, "q", &opts(&["startup"]), &|_| {}).await.unwrap();
    assert_eq!(answer.text, "Nothing about that in your drive.");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_follow_up_carries_the_conversation_so_far() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(message("end_turn", json!([{ "type": "text", "text": "Hi Sarah, the prototype works, so…" }])))
        .mount(&server)
        .await;
    let (_dir, drive) = drive();
    let asker = Asker::with_url("sk-test", format!("{}/v1/messages", server.uri()));
    let mut options = opts(&["startup"]);
    options.history = vec![savant_ask::Exchange {
        question: "What did Sarah say about seed investors?".into(),
        answer: "Talk to them once the prototype works.\n\nSources:\n- /startup/local/sarah.md".into(),
    }];
    let answer = asker.ask(&drive, "Draft her a short email saying it works now", &options, &|_| {}).await.unwrap();
    assert!(answer.text.starts_with("Hi Sarah"), "{}", answer.text);

    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let turns = body["messages"].as_array().unwrap();
    assert_eq!(turns.len(), 3, "the earlier question, its answer, then the follow-up");
    assert_eq!(
        (turns[0]["role"].as_str(), turns[1]["role"].as_str(), turns[2]["role"].as_str()),
        (Some("user"), Some("assistant"), Some("user"))
    );
    assert!(turns[1]["content"].as_str().unwrap().contains("/startup/local/sarah.md"), "its sources go along");
    assert!(turns[2]["content"].as_str().unwrap().starts_with("Draft her a short email"));
}

fn sse(events: &[Value]) -> String {
    events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap())).collect()
}

fn streamed(events: &[Value]) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(sse(events), "text/event-stream")
}

#[tokio::test]
async fn a_saved_conversation_streams_its_answer_and_keeps_the_tools_it_ran() {
    use savant_ask::Event;
    use savant_core::chats::{Message, Part, Role};
    let server = MockServer::start().await;
    // Second round (carrying the tool result): the answer, streamed in two pieces.
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_string_contains("tool_result"))
        .respond_with(streamed(&[
            json!({ "type": "message_start", "message": { "model": "claude-opus-5-5", "content": [], "usage": { "input_tokens": 1200, "cache_read_input_tokens": 300 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Sarah said " } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "wait for the prototype.\n\nSources:\n- /startup/local/sarah.md" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 40 } }),
            json!({ "type": "message_stop" }),
        ]))
        .mount(&server)
        .await;
    // First round: a grep, its arguments streamed as JSON pieces.
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(streamed(&[
            json!({ "type": "message_start", "message": { "model": "claude-opus-5-5", "content": [], "usage": { "input_tokens": 1000 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "toolu_9", "name": "grep", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"pattern\":" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": " \"seed investors\"}" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 25 } }),
            json!({ "type": "message_stop" }),
        ]))
        .mount(&server)
        .await;
    let (_dir, drive) = drive();
    let asker = Asker::with_url("sk-test", format!("{}/v1/messages", server.uri()));
    let question = Message::new(Role::User, None, vec![Part::Text { text: "What did Sarah say?".into() }]);
    let heard = std::sync::Mutex::new(Vec::new());
    let stop = std::sync::atomic::AtomicBool::new(false);
    let reply = asker
        .reply(
            &drive,
            &[&question],
            &opts(&["startup"]),
            &|e| {
                heard.lock().unwrap().push(match e {
                    Event::Step { label, .. } => format!("step {label}"),
                    Event::Delta(text) => format!("text {text}"),
                    Event::Approval { label, .. } => format!("approve {label}"),
                });
            },
            &stop,
        )
        .await
        .unwrap();

    let heard = heard.into_inner().unwrap();
    assert_eq!(heard[0], "step Searched for “seed investors”");
    assert_eq!(heard[1], "text Sarah said ");
    assert!(matches!(&reply.parts[0], Part::Tool { id, output, .. } if id == "toolu_9" && output.contains("sarah.md")));
    assert!(
        matches!(&reply.parts[1], Part::Text { text } if text == "Sarah said wait for the prototype."),
        "{:?}",
        reply.parts
    );
    assert_eq!(reply.sources, ["/startup/local/sarah.md"]);
    assert!(!reply.stopped);
    // Both rounds' tokens, cached input included.
    assert_eq!(reply.usage, savant_ask::Usage { input: 2500, output: 65 });
}

#[tokio::test]
async fn stop_keeps_what_was_written() {
    use savant_core::chats::{Message, Part, Role};
    let server = MockServer::start().await;
    let (_dir, drive) = drive();
    let asker = Asker::with_url("sk-test", format!("{}/v1/messages", server.uri()));
    let question = Message::new(Role::User, None, vec![Part::Text { text: "Anything".into() }]);
    let stop = std::sync::atomic::AtomicBool::new(true);
    let reply = asker.reply(&drive, &[&question], &opts(&["startup"]), &|_| {}, &stop).await.unwrap();
    assert!(reply.stopped && reply.note.as_deref() == Some("Stopped."));
    assert!(server.received_requests().await.unwrap().is_empty(), "nothing sent once stopped");
}

/// Claude asks to save a file, then answers once it hears back.
async fn claude_wants_to_save(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_string_contains("tool_result"))
        .respond_with(message("end_turn", json!([{ "type": "text", "text": "Done." }])))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(message(
            "tool_use",
            json!([{ "type": "tool_use", "id": "toolu_s", "name": "save_file", "input": {
                "folder": "/startup", "name": "Plan.md", "text": "Talk to investors in May."
            } }]),
        ))
        .mount(server)
        .await;
}

#[tokio::test]
async fn ask_changes_files_only_when_the_person_allows_it() {
    use savant_ask::{Approvals, Event};
    use savant_core::chats::{Message, Part, Role};
    for allow in [true, false] {
        let server = MockServer::start().await;
        claude_wants_to_save(&server).await;
        let (_dir, drive) = drive();
        let asker = Asker::with_url("sk-test", format!("{}/v1/messages", server.uri()));
        let approvals = Approvals::default();
        let mut options = opts(&["startup"]);
        options.approvals = Some(approvals.clone());
        let question = Message::new(Role::User, None, vec![Part::Text { text: "Save my plan".into() }]);
        let asked = std::sync::Mutex::new(Vec::new());
        let stop = std::sync::atomic::AtomicBool::new(false);
        let reply = asker
            .reply(
                &drive,
                &[&question],
                &options,
                &|e| {
                    if let Event::Approval { id, label, detail } = e {
                        asked.lock().unwrap().push((label.to_owned(), detail.to_owned()));
                        assert!(approvals.decide(id, allow));
                    }
                },
                &stop,
            )
            .await
            .unwrap();
        let asked = asked.into_inner().unwrap();
        assert_eq!(asked.len(), 1, "it asked first");
        assert_eq!(asked[0].0, "Save “Plan.md” in /startup");
        assert!(asked[0].1.contains("investors in May"), "the person sees what would be written");
        let saved = drive.root().join("startup/Plan.md");
        assert_eq!(saved.exists(), allow, "saved only when allowed");
        let told = &reply.parts[0];
        assert!(matches!(told, Part::Tool { error, .. } if *error != allow), "{told:?}");
    }
}

#[tokio::test]
async fn without_a_way_to_ask_the_person_nothing_changes() {
    let server = MockServer::start().await;
    claude_wants_to_save(&server).await;
    let (_dir, drive) = drive();
    let asker = Asker::with_url("sk-test", format!("{}/v1/messages", server.uri()));
    // The command line: no approvals, so no actions offered, and one asked for anyway is refused.
    asker.ask(&drive, "Save my plan", &opts(&["startup"]), &|_| {}).await.unwrap();
    assert!(!drive.root().join("startup/Plan.md").exists());
    let first: Value = serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert!(!first["tools"].as_array().unwrap().iter().any(|t| t["name"] == "save_file"));
}

#[tokio::test]
async fn ask_never_writes_into_a_folder_excluded_from_ai() {
    use savant_ask::{Approvals, Event};
    use savant_core::chats::{Message, Part, Role};
    use savant_core::modes::{self, Mode};
    let server = MockServer::start().await;
    claude_wants_to_save(&server).await;
    let (_dir, drive) = drive();
    modes::set_mode(&drive, &VPath::parse("/startup").unwrap(), Mode::Excluded).unwrap();
    let asker = Asker::with_url("sk-test", format!("{}/v1/messages", server.uri()));
    let approvals = Approvals::default();
    let mut options = opts(&["startup"]);
    options.approvals = Some(approvals.clone());
    let question = Message::new(Role::User, None, vec![Part::Text { text: "Save my plan".into() }]);
    let stop = std::sync::atomic::AtomicBool::new(false);
    let reply = asker
        .reply(
            &drive,
            &[&question],
            &options,
            &|e| {
                if let Event::Approval { id, .. } = e {
                    approvals.decide(id, true);
                }
            },
            &stop,
        )
        .await
        .unwrap();
    assert!(!drive.root().join("startup/Plan.md").exists(), "excluded from AI means no AI writes there either");
    assert!(matches!(&reply.parts[0], Part::Tool { error: true, .. }));
}
