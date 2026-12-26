#![allow(clippy::unwrap_used)]

//! Answers with a ChatGPT plan against a fake Responses API (wiremock). Nothing here calls OpenAI.

use savant_ask::{AskOptions, Asker, Error};
use savant_core::ingest::folder::import_folder;
use savant_core::{Drive, VPath};
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn drive() -> (tempfile::TempDir, Drive) {
    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::init(&dir.path().join("Savant")).unwrap();
    drive.add_vault("Work").unwrap();
    drive.add_vault("Startup").unwrap();
    let src = dir.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("sarah.md"), "Sarah: start talking to seed investors once the prototype works.\n").unwrap();
    import_folder(&drive, &src, &VPath::parse("/startup/local").unwrap()).unwrap();
    (dir, drive)
}

fn opts() -> AskOptions {
    AskOptions {
        model: "gpt-6.1-sol".into(),
        model_name: Some("GPT-6.1 Sol".into()),
        vaults: vec!["startup".into()],
        ..Default::default()
    }
}

/// A streamed Responses API answer: a few events, then `response.completed` with `output`.
fn stream(output: Value) -> ResponseTemplate {
    let completed = json!({ "type": "response.completed", "response": { "status": "completed", "model": "gpt-6.1-sol", "output": output } });
    let body = format!(
        "event: response.created\ndata: {}\n\nevent: response.completed\ndata: {completed}\n\n",
        json!({ "type": "response.created", "response": { "status": "in_progress" } })
    );
    ResponseTemplate::new(200).insert_header("content-type", "text/event-stream").set_body_string(body)
}

#[tokio::test]
async fn chatgpt_searches_the_drive_and_answers_with_sources_on_the_plan() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(body_string_contains("function_call_output"))
        .respond_with(stream(json!([{ "type": "message", "role": "assistant", "content": [
            { "type": "output_text", "text": "Sarah said to talk to seed investors once the prototype works.\n\nSources:\n- /startup/local/sarah.md" }
        ] }])))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(header("authorization", "Bearer plan-token"))
        .respond_with(stream(json!([
            { "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "opaque" },
            { "type": "function_call", "id": "fc_1", "status": "completed", "call_id": "call_1", "namespace": "drive", "name": "grep", "arguments": "{\"pattern\":\"seed investors\"}" }
        ])))
        .mount(&server)
        .await;

    let (_dir, drive) = drive();
    let asker = Asker::chatgpt("plan-token", format!("{}/v1/responses", server.uri()));
    let answer = asker.ask(&drive, "What did Sarah say about fundraising?", &opts(), &|_| {}).await.unwrap();
    assert_eq!(answer.text, "Sarah said to talk to seed investors once the prototype works.");
    assert_eq!(answer.sources, ["/startup/local/sarah.md"]);
    assert_eq!((answer.provider, answer.model_name.as_str()), ("chatgpt", "GPT-6.1 Sol"));
    assert_eq!(answer.steps, ["Searched for “seed investors”"]);

    // The second request carried everything again: no stored state, ids dropped, the tool's result.
    let requests = server.received_requests().await.unwrap();
    let second: Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!((second["store"].clone(), second["stream"].clone()), (json!(false), json!(true)));
    let input = second["input"].as_array().unwrap();
    assert_eq!(input[1]["type"], "reasoning");
    assert_eq!(input[2]["type"], "function_call");
    assert!(input[2].get("id").is_none());
    assert_eq!(input[3]["type"], "function_call_output");
    assert!(input[3]["output"].as_str().unwrap().contains("seed investors"));
}

/// As the plan's endpoint streams with nothing stored: each item only as `response.output_item.done`,
/// and `response.completed` with an empty `output`.
fn stream_items(items: Value) -> ResponseTemplate {
    let mut body = String::new();
    for item in items.as_array().unwrap() {
        body += &format!(
            "event: response.output_item.done\ndata: {}\n\n",
            json!({ "type": "response.output_item.done", "item": item })
        );
    }
    let completed = json!({ "type": "response.completed", "response": { "status": "completed", "model": "gpt-5.5", "output": [] } });
    body += &format!("event: response.completed\ndata: {completed}\n\n");
    ResponseTemplate::new(200).insert_header("content-type", "text/event-stream").set_body_string(body)
}

#[tokio::test]
async fn items_streamed_one_by_one_are_searched_and_answered_when_the_end_carries_none() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(body_string_contains("function_call_output"))
        .respond_with(stream_items(json!([{ "type": "message", "role": "assistant", "content": [
            { "type": "output_text", "text": "Sarah said to wait for the prototype.\n\nSources:\n- /startup/local/sarah.md" }
        ] }])))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(stream_items(json!([
            { "type": "function_call", "id": "fc_1", "status": "completed", "call_id": "call_1", "namespace": "drive", "name": "grep", "arguments": "{\"pattern\":\"Sarah\"}" }
        ])))
        .mount(&server)
        .await;
    let (_dir, drive) = drive();
    let asker = Asker::chatgpt("t", format!("{}/v1/responses", server.uri()));
    let answer = asker.ask(&drive, "What did Sarah say?", &opts(), &|_| {}).await.unwrap();
    assert_eq!(answer.text, "Sarah said to wait for the prototype.");
    assert_eq!(answer.steps, ["Searched for “Sarah”"]);
    assert_eq!(answer.sources, ["/startup/local/sarah.md"]);
}

#[tokio::test]
async fn small_talk_gets_an_answer_and_an_empty_reply_is_an_error_not_a_blank() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(stream_items(json!([{ "type": "message", "role": "assistant", "content": [
            { "type": "output_text", "text": "Hi! What can I help with?" }
        ] }])))
        .mount(&server)
        .await;
    let (_dir, drive) = drive();
    let asker = Asker::chatgpt("t", format!("{}/v1/responses", server.uri()));
    let answer = asker.ask(&drive, "hi", &opts(), &|_| {}).await.unwrap();
    assert_eq!(answer.text, "Hi! What can I help with?");
    assert!(answer.sources.is_empty() && answer.steps.is_empty());

    let empty = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v1/responses")).respond_with(stream_items(json!([]))).mount(&empty).await;
    let asker = Asker::chatgpt("t", format!("{}/v1/responses", empty.uri()));
    let err = asker.ask(&drive, "hi", &opts(), &|_| {}).await.unwrap_err();
    assert!(matches!(err, Error::Api(m) if m.contains("empty")));
}

#[tokio::test]
async fn an_option_the_plan_cant_use_is_dropped_and_the_question_asked_again() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .and(body_string_contains("\"reasoning\""))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({ "error": {
            "code": "subscription_sharing_unsupported_capability", "param": "reasoning.effort", "message": "not supported" } })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(stream(json!([{ "type": "message", "content": [{ "type": "output_text", "text": "Nothing about that in your drive." }] }])))
        .mount(&server)
        .await;
    let (_dir, drive) = drive();
    let asker = Asker::chatgpt("t", format!("{}/v1/responses", server.uri()));
    let answer = asker.ask(&drive, "Anything about Mars?", &opts(), &|_| {}).await.unwrap();
    assert_eq!(answer.text, "Nothing about that in your drive.");
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn plan_limits_and_an_expired_sign_in_read_plainly() {
    let (_dir, drive) = drive();
    for (status, code, expect) in [
        (429, "subscription_sharing_usage_limit_exceeded", "limit"),
        (403, "subscription_sharing_user_not_eligible", "eligible"),
        (401, "", "sign in"),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(json!({ "error": { "code": code, "message": "no" } })),
            )
            .mount(&server)
            .await;
        let asker = Asker::chatgpt("t", format!("{}/v1/responses", server.uri()));
        let err = asker.ask(&drive, "q", &opts(), &|_| {}).await.unwrap_err();
        let ok = match expect {
            "limit" => matches!(err, Error::PlanLimit),
            "eligible" => matches!(err, Error::NotEligible),
            _ => matches!(err, Error::ChatGptSignIn),
        };
        assert!(ok, "{status} {code}: {err}");
        assert_eq!(server.received_requests().await.unwrap().len(), 1, "not retried: {code}");
    }
    // Failing mid-stream counts too.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\",\"message\":\"limit\"}}}\n\n",
        ))
        .mount(&server)
        .await;
    let asker = Asker::chatgpt("t", format!("{}/v1/responses", server.uri()));
    assert!(matches!(asker.ask(&drive, "q", &opts(), &|_| {}).await, Err(Error::PlanLimit)));
}
