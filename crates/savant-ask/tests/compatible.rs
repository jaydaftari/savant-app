#![allow(clippy::unwrap_used)]
//! Compatible services and remote catalogs use only local wiremock servers in tests.
use savant_ask::{
    AskOptions, Asker, Event,
    catalog::{self, Catalog, MockCatalog, RemoteCatalog},
};
use savant_core::{
    Drive, VPath,
    chats::{Message, Part, Role},
    ingest::folder::import_folder,
};
use serde_json::{Value, json};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{body_string_contains, header, method, path},
};

fn drive() -> (tempfile::TempDir, Drive) {
    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::init(&dir.path().join("Savant")).unwrap();
    drive.add_vault("Work").unwrap();
    let src = dir.path().join("src");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("invoice.md"), "Invoice 42 from Sarah").unwrap();
    import_folder(&drive, &src, &VPath::parse("/personal/local").unwrap()).unwrap();
    import_folder(&drive, &src, &VPath::parse("/work/local").unwrap()).unwrap();
    (dir, drive)
}
fn opts() -> AskOptions {
    AskOptions { model: "test-model".into(), vaults: vec!["personal".into()], ..Default::default() }
}
fn question() -> Message {
    Message::new(Role::User, None, vec![Part::Text { text: "Find the invoice".into() }])
}
fn event(delta: Value, reason: Value) -> Value {
    json!({"choices": [{"index": 0, "delta": delta, "finish_reason": reason}]})
}
fn stream(events: Vec<Value>) -> ResponseTemplate {
    let body = events.iter().map(|v| format!("data: {v}\r\n\r\n")).collect::<String>() + "data: [DONE]\r\n\r\n";
    ResponseTemplate::new(200).insert_header("content-type", "text/event-stream").set_body_string(body)
}
fn answer(text: &str) -> ResponseTemplate {
    stream(vec![event(json!({"content": text}), json!("stop"))])
}
fn call(tool: &str, args: &str) -> ResponseTemplate {
    stream(vec![event(
        json!({"tool_calls": [{"index": 0, "id": "c1", "type": "function", "function": {"name": tool, "arguments": args}}]}),
        json!("tool_calls"),
    )])
}

#[tokio::test]
async fn streamed_calls_are_assembled_and_results_go_back_before_the_answer() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v1/chat/completions")).and(header("authorization", "Bearer fake-key"))
        .respond_with(stream(vec![
            event(json!({"content": "Looking. ", "tool_calls": [{"index": 0, "id": "c1", "type": "function", "function": {"name": "cat", "arguments": "{\"path\":"}}]}), Value::Null),
            event(json!({"tool_calls": [{"index": 0, "function": {"arguments": "\"/personal/local/invoice.md\"}"}}]}), json!("tool_calls")),
        ])).expect(1).mount(&server).await;
    Mock::given(method("POST"))
        .and(body_string_contains("tool_call_id"))
        .respond_with(answer("Sarah sent invoice 42.\n\nSources:\n- /personal/local/invoice.md"))
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    let (_dir, drive) = drive();
    let deltas = Mutex::new(String::new());
    let q = question();
    let reply = Asker::compatible(format!("{}/v1/", server.uri()), "fake-key")
        .reply(
            &drive,
            &[&q],
            &opts(),
            &|e| {
                if let Event::Delta(s) = e {
                    deltas.lock().unwrap().push_str(s);
                }
            },
            &AtomicBool::new(false),
        )
        .await
        .unwrap();
    assert_eq!(reply.provider, "compatible");
    assert_eq!(reply.sources, ["/personal/local/invoice.md"]);
    assert!(reply.text().contains("Sarah sent invoice 42"));
    assert!(deltas.lock().unwrap().starts_with("Looking. Sarah"));
    let requests = server.received_requests().await.unwrap();
    let second: Value = requests[1].body_json().unwrap();
    let messages = second["messages"].as_array().unwrap();
    assert!(
        messages
            .iter()
            .any(|m| m["role"] == "tool" && m["content"].as_str().unwrap_or_default().contains("Invoice 42"))
    );
    let names: Vec<&str> =
        second["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["find_person", "recall", "grep", "tally", "find", "cat", "ls", "stat"]);
}

#[tokio::test]
async fn stop_keeps_partial_text_and_does_not_run_a_queued_tool() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(stream(vec![
        event(json!({"content": "First words"}), Value::Null),
        event(json!({"content": " discarded", "tool_calls": [{"index": 0, "id": "c1", "function": {"name": "ls", "arguments": "{}"}}]}), json!("tool_calls")),
    ])).expect(1).mount(&server).await;
    let (_dir, drive) = drive();
    let stop = AtomicBool::new(false);
    let q = question();
    let reply = Asker::compatible(server.uri(), "")
        .reply(
            &drive,
            &[&q],
            &opts(),
            &|e| {
                if matches!(e, Event::Delta(_)) {
                    stop.store(true, Ordering::Relaxed);
                } else {
                    panic!("no tool may start after Stop");
                }
            },
            &stop,
        )
        .await
        .unwrap();
    assert!(reply.stopped);
    assert_eq!(reply.text(), "First words");
}

#[tokio::test]
async fn stop_interrupts_waiting_for_the_service() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(answer("Too late").set_delay(Duration::from_secs(5))).mount(&server).await;
    let (_dir, drive) = drive();
    let stop = AtomicBool::new(false);
    let q = question();
    let asker = Asker::compatible(server.uri(), "");
    let options = opts();
    let branch = [&q];
    let reply = asker.reply(&drive, &branch, &options, &|_| {}, &stop);
    let stop_soon = async {
        tokio::time::sleep(Duration::from_millis(60)).await;
        stop.store(true, Ordering::Relaxed);
    };
    let (reply, ()) =
        tokio::time::timeout(Duration::from_secs(1), async { tokio::join!(reply, stop_soon) }).await.unwrap();
    assert!(reply.unwrap().stopped);
}

#[tokio::test]
async fn models_without_tools_answer_without_drive_results_or_a_vault() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(answer("I can help with general questions."))
        .expect(1)
        .mount(&server)
        .await;
    let (_dir, drive) = drive();
    let model = MockCatalog.models().await.into_iter().find(|m| !m.tools).unwrap();
    let q = question();
    let old = Message::new(
        Role::Assistant,
        None,
        vec![Part::Tool {
            id: "old".into(),
            name: "cat".into(),
            args: json!({}),
            output: "private tool output".into(),
            error: false,
            label: "Read a file".into(),
        }],
    );
    let q2 = question();
    let reply = Asker::compatible(server.uri(), "")
        .with_model_info(model.clone())
        .reply(
            &drive,
            &[&q, &old, &q2],
            &AskOptions { vaults: vec![], ..opts() },
            &|e| assert!(matches!(e, Event::Delta(_))),
            &AtomicBool::new(false),
        )
        .await
        .unwrap();
    assert_eq!(reply.model, model.id);
    assert!(reply.note.unwrap().contains("cannot search your drive"));
    assert!(reply.sources.is_empty());
    let requests = server.received_requests().await.unwrap();
    let body: Value = requests[0].body_json().unwrap();
    assert!(body.get("tools").is_none());
    assert!(!body.to_string().contains("private tool output"));
    assert!(requests[0].headers.get("authorization").is_none());
}

#[tokio::test]
async fn hidden_files_remain_missing_to_a_compatible_model() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(call("cat", r#"{"path":"/work/local/invoice.md"}"#))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_string_contains("tool_call_id"))
        .respond_with(answer("I could not find it."))
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    let (_dir, drive) = drive();
    let reply = Asker::compatible(server.uri(), "").ask(&drive, "Read work", &opts(), &|_| {}).await.unwrap();
    assert!(reply.sources.is_empty());
    let requests = server.received_requests().await.unwrap();
    let body: Value = requests[1].body_json().unwrap();
    let result = body["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap();
    assert!(result.to_lowercase().contains("not found"));
    assert!(!result.contains("Invoice 42"));
}

#[tokio::test]
async fn incomplete_or_malformed_tool_calls_never_run() {
    for response in [
        call("cat", "{bad"),
        stream(vec![event(
            json!({"tool_calls": [{"index": 0, "id": "c1", "function": {"name": "ls", "arguments": "{}"}}]}),
            Value::Null,
        )]),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(response).expect(1).mount(&server).await;
        let (_dir, drive) = drive();
        assert!(
            Asker::compatible(server.uri(), "")
                .ask(&drive, "Find it", &opts(), &|_| panic!("must not run"))
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn the_last_round_does_not_run_more_tools() {
    let server = MockServer::start().await;
    Mock::given(method("POST")).respond_with(stream(vec![event(json!({"content": "I need more time.", "tool_calls": [{"index": 0, "id": "c1", "function": {"name": "ls", "arguments": "{}"}}]}), json!("tool_calls"))])).expect(1).mount(&server).await;
    let (_dir, drive) = drive();
    let reply = Asker::compatible(server.uri(), "")
        .ask(&drive, "Find it", &AskOptions { max_steps: 0, ..opts() }, &|_| panic!("must not run"))
        .await
        .unwrap();
    assert!(reply.note.unwrap().contains("stopped searching"));
    let body: Value = server.received_requests().await.unwrap()[0].body_json().unwrap();
    assert_eq!(body["tool_choice"], "none");
}

#[tokio::test]
async fn remote_catalogs_use_the_same_shape_and_fall_back_on_bad_data() {
    let server = MockServer::start().await;
    let mut models = MockCatalog.models().await;
    models.truncate(1);
    Mock::given(path("/catalog")).respond_with(ResponseTemplate::new(200).set_body_json(&models)).mount(&server).await;
    assert_eq!(RemoteCatalog { url: format!("{}/catalog", server.uri()) }.models().await, models);
    for value in [json!([]), json!([{ "id": "broken" }]), json!([models[0].clone(), models[0].clone()])] {
        server.reset().await;
        Mock::given(path("/catalog"))
            .respond_with(ResponseTemplate::new(200).set_body_json(value))
            .mount(&server)
            .await;
        assert_eq!(
            RemoteCatalog { url: format!("{}/catalog", server.uri()) }.models().await,
            MockCatalog.models().await
        );
    }
    assert_eq!(RemoteCatalog { url: format!("{}/missing", server.uri()) }.models().await, MockCatalog.models().await);
}

#[tokio::test]
async fn local_readiness_requires_the_selected_model_to_be_installed() {
    let server = MockServer::start().await;
    Mock::given(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": [{"id": "qwen3:8b"}]})))
        .mount(&server)
        .await;
    assert_eq!(catalog::local_models(&format!("{}/v1", server.uri())).await, Some(vec!["qwen3:8b".into()]));
    assert!(catalog::local_models(&format!("{}/missing", server.uri())).await.is_none());
}
