//! Answers with the person's ChatGPT plan: OpenAI's Responses API with the access token from Sign
//! in with ChatGPT. What plan usage allows (and what this follows):
//!
//! - every request streams (`stream: true`) and stores nothing (`store: false`), so each one carries
//!   the whole conversation so far — the model's earlier items (reasoning in its encrypted form, tool
//!   calls) are sent back without their ids;
//! - function tools must be grouped in a namespace: here `drive`, holding the same read-only tools
//!   Claude gets;
//! - a request option the account can't use comes back as `subscription_sharing_unsupported_capability`
//!   naming it (`error.param`), and the request is sent again without it.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use savant_core::Drive;
use savant_core::chats::Part;
use serde_json::{Value, json};

use crate::compatible::cancelled;
use crate::{
    AskOptions, Asker, Error, Event, Reply, Result, SYSTEM, describe, event_data, finish, next_event, run_step,
    scoped_access, stopped_reply, tool_definitions,
};

pub(crate) const NAMESPACE: &str = "drive";
const MAX_ATTEMPTS: u32 = 4;
/// A stream that sends nothing for this long has stalled. Long enough for a model thinking
/// silently (as Codex allows); a stall ends the answer rather than asking again, which would pay
/// for the whole conversation a second time.
const STALL: Duration = Duration::from_secs(300);
const STALLED: &str = "the AI stopped responding";

/// Answers the conversation in `input` (Responses API items, the newest question last).
pub(crate) async fn reply(
    asker: &Asker,
    drive: &Drive,
    mut input: Vec<Value>,
    opts: &AskOptions,
    on_event: &(dyn Fn(Event<'_>) + Send + Sync),
    stop: &AtomicBool,
) -> Result<Reply> {
    if asker.credential.trim().is_empty() {
        return Err(Error::ChatGptSignIn);
    }
    let access = scoped_access(drive, &opts.vaults)?;
    let mut parts: Vec<Part> = Vec::new();
    let mut cited_by_tools: Vec<String> = Vec::new();
    let mut dropped: HashSet<&'static str> = HashSet::new();
    let on_delta = |text: &str| on_event(Event::Delta(text));
    let name = |model: &str| opts.model_name.clone().unwrap_or_else(|| model.to_owned());

    for round in 0..=opts.max_steps {
        let last_round = round == opts.max_steps;
        if stop.load(Ordering::Relaxed) {
            let mut reply = stopped_reply(parts, opts.model.clone(), "chatgpt");
            reply.model_name = name(&opts.model);
            return Ok(reply);
        }
        let actions = opts.approvals.is_some();
        let body = |dropped: &HashSet<&str>| request_body(&opts.model, &input, last_round, dropped, true, actions);
        let (response, streamed) = send(asker, &body, &mut dropped, &on_delta, stop).await?;
        let Some(response) = response else {
            // Stopped part-way: keep what was written.
            if !streamed.is_empty() {
                parts.push(Part::Text { text: streamed });
            }
            let mut reply = stopped_reply(parts, opts.model.clone(), "chatgpt");
            reply.model_name = name(&opts.model);
            return Ok(reply);
        };
        let model = response.get("model").and_then(Value::as_str).unwrap_or(&opts.model).to_owned();
        let output = response.get("output").and_then(Value::as_array).cloned().unwrap_or_default();
        let calls: Vec<&Value> =
            output.iter().filter(|item| item.get("type").and_then(Value::as_str) == Some("function_call")).collect();
        // A response cut short (out of room) may hold half-written tool calls: never run those.
        let incomplete = response.get("status").and_then(Value::as_str) == Some("incomplete");
        let round_text: String = output
            .iter()
            .filter(|item| item.get("type").and_then(Value::as_str) == Some("message"))
            .flat_map(|item| item.get("content").and_then(Value::as_array).cloned().unwrap_or_default())
            .filter(|part| part.get("type").and_then(Value::as_str) == Some("output_text"))
            .filter_map(|part| part.get("text").and_then(Value::as_str).map(str::to_owned))
            .collect::<Vec<_>>()
            .join("");

        if !calls.is_empty() && !last_round && !incomplete {
            if !round_text.is_empty() {
                parts.push(Part::Text { text: round_text });
            }
            input.extend(output.iter().filter_map(echoable));
            for call in calls {
                let tool = call.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
                let call_id = call.get("call_id").and_then(Value::as_str).unwrap_or_default().to_owned();
                let args: Value = call
                    .get("arguments")
                    .and_then(Value::as_str)
                    .and_then(|a| serde_json::from_str(a).ok())
                    .unwrap_or_else(|| json!({}));
                let (output, error) = if crate::actions::is_action(&tool) {
                    let approvals = opts.approvals.as_ref();
                    crate::actions::run_step(
                        drive,
                        &access,
                        &call_id,
                        &tool,
                        &args,
                        on_event,
                        approvals,
                        stop,
                        &mut cited_by_tools,
                    )
                    .await
                } else {
                    run_step(drive, &access, &call_id, &tool, &args, on_event, &mut cited_by_tools, stop).await
                };
                let sent = if error { format!("Error: {output}") } else { output.clone() };
                input.push(json!({ "type": "function_call_output", "call_id": call_id, "output": sent }));
                parts.push(Part::Tool { label: describe(&tool, &args), id: call_id, name: tool, args, output, error });
            }
            continue;
        }

        let note = if incomplete {
            Some("The answer was cut short.".to_owned())
        } else if last_round && !calls.is_empty() {
            Some("It stopped searching before finishing.".to_owned())
        } else {
            None
        };
        return finish(drive, &access, parts, &round_text, &cited_by_tools, name(&model), model, "chatgpt", note);
    }
    Err(Error::Api("no answer".into()))
}

/// A short answer with no tools (a conversation's title).
pub(crate) async fn short_answer(asker: &Asker, model: &str, prompt: &str) -> Result<String> {
    let input = vec![json!({ "role": "user", "content": prompt })];
    let mut dropped: HashSet<&'static str> = HashSet::from(["reasoning", "include"]);
    let stop = AtomicBool::new(false);
    let body = |dropped: &HashSet<&str>| request_body(model, &input, false, dropped, false, false);
    let (response, streamed) = send(asker, &body, &mut dropped, &|_| {}, &stop).await?;
    let text: String = response
        .and_then(|r| r.get("output").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("message"))
        .flat_map(|item| item.get("content").and_then(Value::as_array).cloned().unwrap_or_default())
        .filter_map(|part| part.get("text").and_then(Value::as_str).map(str::to_owned))
        .collect();
    Ok(if text.is_empty() { streamed } else { text })
}

/// The request for one round. On the last round the tools stay listed but none may be called.
pub(crate) fn request_body(
    model: &str,
    input: &[Value],
    last_round: bool,
    dropped: &HashSet<&str>,
    tools: bool,
    actions: bool,
) -> Value {
    let functions: Vec<Value> = tool_definitions(actions)
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| {
            json!({
                "type": "function",
                "name": t["name"],
                "description": t["description"],
                "parameters": t["input_schema"],
            })
        })
        .collect();
    let mut body = json!({
        "model": model,
        "instructions": SYSTEM,
        "input": input,
        "tools": [{
            "type": "namespace",
            "name": NAMESPACE,
            "description": "Read-only tools over the user's private Savant drive (only the vaults chosen for this question).",
            "tools": functions,
        }],
        "store": false,
        "stream": true,
        "reasoning": { "effort": "medium" },
        "include": ["reasoning.encrypted_content"],
        "parallel_tool_calls": true,
    });
    if !tools && let Some(map) = body.as_object_mut() {
        map.remove("tools");
        map.remove("parallel_tool_calls");
    }
    if last_round {
        body["tool_choice"] = json!("none");
    }
    if let Some(map) = body.as_object_mut() {
        for key in dropped {
            map.remove(*key);
        }
    }
    body
}

/// An output item as it goes back in the next request: without its id (nothing is stored), and
/// reasoning only when it carries its encrypted content.
fn echoable(item: &Value) -> Option<Value> {
    let kind = item.get("type").and_then(Value::as_str)?;
    match kind {
        "function_call" | "message" => {}
        "reasoning" if item.get("encrypted_content").is_some_and(|c| !c.is_null()) => {}
        _ => return None,
    }
    let mut item = item.clone();
    if let Some(map) = item.as_object_mut() {
        map.remove("id");
        map.remove("status");
    }
    Some(item)
}

/// Sends one request and reads its stream as it arrives: text goes to `on_delta`, and the finished
/// response comes back with the streamed text. `None` when `stop` was set part-way.
async fn send(
    asker: &Asker,
    body: &(dyn Fn(&HashSet<&str>) -> Value + Send + Sync),
    dropped: &mut HashSet<&'static str>,
    on_delta: &(dyn Fn(&str) + Send + Sync),
    stop: &AtomicBool,
) -> Result<(Option<Value>, String)> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let request = asker
            .http
            .post(&asker.url)
            .bearer_auth(&asker.credential)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .json(&body(dropped))
            .send();
        // Stop works while waiting for the reply to start, too.
        let response = tokio::select! {
            () = cancelled(stop) => return Ok((None, String::new())),
            response = request => response?,
        };
        let status = response.status().as_u16();
        let (text, streamed, stopped) = match read_stream(response, (200..300).contains(&status), on_delta, stop).await
        {
            Ok(read) => read,
            // The connection can drop part-way through the stream: ask again, a few times.
            Err(Error::Api(e)) if e == STALLED => return Err(Error::Api(e)),
            // The whole request's time ran out mid-answer: asking again would pay for it twice.
            Err(Error::Network(e)) if e.is_timeout() => return Err(Error::Network(e)),
            Err(_) if attempt < MAX_ATTEMPTS => {
                tokio::time::sleep(Duration::from_secs(2u64.pow(attempt).min(20))).await;
                continue;
            }
            Err(e) => return Err(e),
        };
        if stopped {
            return Ok((None, streamed));
        }
        let failure = if (200..300).contains(&status) {
            match final_response(&text) {
                Ok(done) => return Ok((Some(done), streamed)),
                Err(failure) => failure,
            }
        } else {
            Failure::from_body(status, &text)
        };
        // An option this account can't use: drop it and ask again.
        if failure.code == "subscription_sharing_unsupported_capability"
            && let Some(option) = option_for(&failure.param).filter(|o| !dropped.contains(o))
        {
            dropped.insert(option);
            continue;
        }
        let temporary = matches!(failure.status, 500..=599)
            || matches!(
                failure.code.as_str(),
                "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable" | "server_error"
            );
        if temporary && attempt < MAX_ATTEMPTS {
            tokio::time::sleep(Duration::from_secs(2u64.pow(attempt).min(20))).await;
            continue;
        }
        return Err(failure.into_error(temporary));
    }
}

/// Reads a response body chunk by chunk: the whole body, the text streamed so far (passed on to
/// `on_delta` as it comes, for a successful response), and whether `stop` cut it short.
async fn read_stream(
    mut response: reqwest::Response,
    ok: bool,
    on_delta: &(dyn Fn(&str) + Send + Sync),
    stop: &AtomicBool,
) -> Result<(String, String, bool)> {
    let mut body: Vec<u8> = Vec::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut streamed = String::new();
    loop {
        if ok && stop.load(Ordering::Relaxed) {
            return Ok((String::from_utf8_lossy(&body).into_owned(), streamed, true));
        }
        let chunk = tokio::select! {
            () = cancelled(stop), if ok => return Ok((String::from_utf8_lossy(&body).into_owned(), streamed, true)),
            chunk = tokio::time::timeout(STALL, response.chunk()) => chunk,
        };
        let Some(chunk) = chunk.map_err(|_| Error::Api(STALLED.into()))?? else { break };
        body.extend_from_slice(&chunk);
        if !ok {
            continue;
        }
        pending.extend_from_slice(&chunk);
        while let Some((event, rest)) = next_event(&pending) {
            pending = rest;
            let Some(data) = event_data(&event) else { continue };
            let Ok(json) = serde_json::from_str::<Value>(&data) else { continue };
            if json.get("type").and_then(Value::as_str) == Some("response.output_text.delta") {
                let piece = json.get("delta").and_then(Value::as_str).unwrap_or_default();
                streamed.push_str(piece);
                on_delta(piece);
            }
        }
    }
    Ok((String::from_utf8_lossy(&body).into_owned(), streamed, false))
}

/// Which optional setting an unsupported-capability error names (`error.param`).
fn option_for(param: &str) -> Option<&'static str> {
    if param.starts_with("include") || param.starts_with("reasoning.encrypted_content") {
        Some("include")
    } else if param.starts_with("reasoning") {
        Some("reasoning")
    } else if param.starts_with("tool_choice") {
        Some("tool_choice")
    } else if param.starts_with("parallel_tool_calls") {
        Some("parallel_tool_calls")
    } else {
        None
    }
}

/// Why a request didn't produce an answer.
struct Failure {
    status: u16,
    code: String,
    param: String,
    message: String,
}

impl Failure {
    fn from_body(status: u16, body: &str) -> Self {
        let json: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let error = json.get("error").or_else(|| json.pointer("/response/error")).cloned().unwrap_or(Value::Null);
        Self::from_error(status, &error, body)
    }

    fn from_error(status: u16, error: &Value, fallback: &str) -> Self {
        let text = |k: &str| error.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
        let message = if text("message").is_empty() { fallback.chars().take(300).collect() } else { text("message") };
        Self { status, code: text("code"), param: text("param"), message }
    }

    fn into_error(self, temporary: bool) -> Error {
        match (self.status, self.code.as_str()) {
            (_, "subscription_sharing_usage_limit_exceeded") => Error::PlanLimit,
            (_, "subscription_sharing_user_not_eligible") => Error::NotEligible,
            (401, _) | (_, "subscription_sharing_invalid_user") => Error::ChatGptSignIn,
            (429, _) => Error::Busy,
            (_, "stream_cut") => Error::Api("the answer stopped part-way — please ask again".into()),
            _ if temporary => Error::Busy,
            _ => Error::Api(if self.code.is_empty() {
                self.message
            } else {
                format!("{} ({})", self.message, self.code)
            }),
        }
    }
}

/// The finished response from a streamed body (server-sent events): the `response` of
/// `response.completed` (or `response.incomplete`). A `response.failed` or `error` event is a failure.
///
/// With nothing stored, the plan's endpoint can finish with an empty `output`: the items (tool
/// calls, the message) came only as `response.output_item.done` events, so those fill it in — and
/// failing those, the streamed text.
fn final_response(body: &str) -> std::result::Result<Value, Failure> {
    let body = body.replace("\r\n", "\n");
    let mut items: Vec<Value> = Vec::new();
    let mut streamed_text = String::new();
    for event in body.split("\n\n") {
        let data: String = event
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(str::trim_start)
            .collect::<Vec<_>>()
            .join("\n");
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(json) = serde_json::from_str::<Value>(&data) else { continue };
        match json.get("type").and_then(Value::as_str) {
            Some("response.output_item.done") => items.extend(json.get("item").cloned()),
            Some("response.output_text.delta") => {
                streamed_text.push_str(json.get("delta").and_then(Value::as_str).unwrap_or_default());
            }
            Some("response.completed" | "response.incomplete") => {
                let mut response = json.get("response").cloned().unwrap_or_else(|| json!({}));
                let count = |k: &str| response.pointer(&format!("/usage/{k}")).and_then(Value::as_u64).unwrap_or(0);
                crate::add_usage(count("input_tokens"), count("output_tokens"));
                let has_output = response.get("output").and_then(Value::as_array).is_some_and(|o| !o.is_empty());
                if !has_output && response.is_object() {
                    if items.is_empty() && !streamed_text.is_empty() {
                        items.push(json!({ "type": "message", "role": "assistant", "content": [
                            { "type": "output_text", "text": streamed_text }
                        ] }));
                    }
                    response["output"] = Value::Array(items);
                }
                return Ok(response);
            }
            Some("response.failed") => {
                let error = json.pointer("/response/error").cloned().unwrap_or(Value::Null);
                return Err(Failure::from_error(200, &error, "the answer failed"));
            }
            Some("error") => {
                let error = json.get("error").cloned().unwrap_or_else(|| json.clone());
                return Err(Failure::from_error(200, &error, "the answer failed"));
            }
            _ => {}
        }
    }
    Err(Failure {
        status: 502,
        code: "stream_cut".into(),
        param: String::new(),
        message: "the answer stopped part-way".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_drive_tools_go_in_one_namespace_and_nothing_is_stored() {
        let body = request_body("gpt-6.1-sol", &[], false, &HashSet::new(), true, false);
        assert_eq!((body["store"].clone(), body["stream"].clone()), (json!(false), json!(true)));
        assert_eq!(body["tools"][0]["type"], "namespace");
        let names: Vec<&str> =
            body["tools"][0]["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names, ["find_person", "recall", "grep", "tally", "find", "cat", "ls", "stat"]);
        for forbidden in ["temperature", "max_output_tokens", "previous_response_id", "metadata", "user", "truncation"]
        {
            assert!(body.get(forbidden).is_none(), "{forbidden}");
        }
        let last = request_body("m", &[], true, &HashSet::from(["reasoning"]), true, false);
        assert_eq!(last["tool_choice"], "none");
        assert!(last.get("reasoning").is_none());
    }

    #[test]
    fn earlier_items_go_back_without_ids() {
        let call = json!({ "type": "function_call", "id": "fc_1", "status": "completed", "call_id": "c1", "namespace": "drive", "name": "grep", "arguments": "{}" });
        assert_eq!(
            echoable(&call),
            Some(
                json!({ "type": "function_call", "call_id": "c1", "namespace": "drive", "name": "grep", "arguments": "{}" })
            )
        );
        assert!(
            echoable(&json!({ "type": "reasoning", "id": "rs_1", "summary": [] })).is_none(),
            "no encrypted content"
        );
        assert!(echoable(&json!({ "type": "reasoning", "id": "rs_1", "encrypted_content": "x" })).is_some());
    }

    #[test]
    fn the_stream_gives_the_finished_response_or_why_not() {
        let done = "event: response.created\ndata: {\"type\":\"response.created\"}\n\n\
                    event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi\"}\n\n\
                    event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n";
        assert_eq!(
            final_response(done).ok().and_then(|r| r["status"].as_str().map(str::to_owned)).as_deref(),
            Some("completed")
        );
        let failed = "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\",\"message\":\"limit\"}}}\n\n";
        assert!(matches!(final_response(failed).err().map(|f| f.into_error(false)), Some(Error::PlanLimit)));
        assert!(final_response("data: {\"type\":\"response.created\"}\n\n").is_err(), "cut off");
    }

    #[test]
    fn streamed_text_stands_in_when_no_items_came() {
        let body = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hi \"}\n\n\
                    data: {\"type\":\"response.output_text.delta\",\"delta\":\"there\"}\n\n\
                    data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n";
        let response = final_response(body).ok().unwrap_or_default();
        assert_eq!(response.pointer("/output/0/content/0/text").and_then(Value::as_str), Some("Hi there"));
    }

    #[test]
    fn the_right_option_is_dropped_and_crlf_streams_read() {
        assert_eq!(option_for("reasoning.encrypted_content"), Some("include"));
        assert_eq!(option_for("include[0]"), Some("include"));
        assert_eq!(option_for("reasoning.effort"), Some("reasoning"));
        assert_eq!(option_for("temperature"), None);
        let crlf = "event: response.completed\r\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\r\n\r\n";
        assert!(final_response(crlf).is_ok());
        let cut = final_response("data: {\"type\":\"response.created\"}\n\n").err().map(|f| f.into_error(true));
        assert!(matches!(cut, Some(Error::Api(m)) if m.contains("part-way")));
    }
}
