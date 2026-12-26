//! Streaming Chat Completions, shared by hosted services and local models. Only the drive's
//! read-only `run_step` can execute a function call; partial or malformed calls never run.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use savant_core::Drive;
use savant_core::chats::Part;
use serde_json::{Value, json};

use crate::{
    AskOptions, Asker, Error, Event, Reply, Result,
    conversation::{self, Turn},
    describe, event_data, finish, next_event, run_step, scoped_access, stopped_reply, tool_definitions,
};

const NO_TOOLS: &str = "This model cannot search your drive. It answered using the conversation and general knowledge.";

pub(crate) async fn reply(
    asker: &Asker,
    drive: &Drive,
    turns: &[Turn],
    opts: &AskOptions,
    on_event: &(dyn Fn(Event<'_>) + Send + Sync),
    stop: &AtomicBool,
) -> Result<Reply> {
    let tools = asker.model_info.as_ref().is_none_or(|m| m.tools);
    let access = if tools { Some(scoped_access(drive, &opts.vaults)?) } else { None };
    let mut messages = conversation::chat_messages(turns, tools);
    let mut parts = Vec::new();
    let mut cited = Vec::new();
    for round in 0..=opts.max_steps {
        let body = request(&opts.model, &messages, tools, round == opts.max_steps, opts.approvals.is_some());
        let response = send(asker, &body, &|text| on_event(Event::Delta(text)), stop).await?;
        if response.stopped {
            if !response.text.is_empty() {
                parts.push(Part::Text { text: response.text });
            }
            return Ok(stopped_reply(parts, opts.model.clone(), "compatible"));
        }
        let mut note = match response.reason.as_str() {
            "length" => Some("The answer was cut short.".to_owned()),
            "content_filter" => Some("The service declined part of the answer.".to_owned()),
            _ => None,
        };
        if !response.calls.is_empty() {
            if tools && round < opts.max_steps && response.reason == "tool_calls" {
                // Validate every call before running any: a truncated argument is never a default {}.
                let calls = response
                    .calls
                    .values()
                    .map(|call| {
                        let args: Value = serde_json::from_str(&call.arguments).map_err(|_| {
                            Error::Api("the service sent an incomplete tool call — please try again".into())
                        })?;
                        if call.id.is_empty() || call.name.is_empty() || !args.is_object() {
                            return Err(Error::Api("the service sent an invalid tool call — please try again".into()));
                        }
                        Ok((call, args))
                    })
                    .collect::<Result<Vec<_>>>()?;
                messages.push(json!({ "role": "assistant", "content": response.text,
                    "tool_calls": calls.iter().map(|(c, _)| c.json()).collect::<Vec<_>>() }));
                if !response.text.is_empty() {
                    parts.push(Part::Text { text: response.text });
                }
                if let Some(access) = &access {
                    for (call, args) in calls {
                        if stop.load(Ordering::Relaxed) {
                            return Ok(stopped_reply(parts, opts.model.clone(), "compatible"));
                        }
                        // Changes wait for the person's yes (actions.rs); reading runs straight away.
                        let (output, error) = if crate::actions::is_action(&call.name) {
                            let approvals = opts.approvals.as_ref();
                            crate::actions::run_step(
                                drive, access, &call.id, &call.name, &args, on_event, approvals, stop, &mut cited,
                            )
                            .await
                        } else {
                            run_step(drive, access, &call.id, &call.name, &args, on_event, &mut cited, stop).await
                        };
                        messages.push(json!({ "role": "tool", "tool_call_id": call.id,
                            "content": if error { format!("Error: {output}") } else { output.clone() } }));
                        parts.push(Part::Tool {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            label: describe(&call.name, &args),
                            args,
                            output,
                            error,
                        });
                    }
                }
                continue;
            }
            note = Some("It stopped searching before finishing.".into());
        }
        let model_name = opts.model_name.clone().unwrap_or_else(|| opts.model.clone());
        if let Some(access) = &access {
            return finish(
                drive,
                access,
                parts,
                &response.text,
                &cited,
                model_name,
                opts.model.clone(),
                "compatible",
                note,
            );
        }
        if response.text.is_empty() {
            return Err(Error::Api("the reply was empty — please ask again".into()));
        }
        parts.push(Part::Text { text: response.text });
        return Ok(Reply {
            parts,
            sources: Vec::new(),
            model: opts.model.clone(),
            model_name,
            provider: "compatible",
            note: Some(note.map_or_else(|| NO_TOOLS.to_owned(), |n| format!("{NO_TOOLS} {n}"))),
            stopped: false,
            usage: crate::Usage::default(),
        });
    }
    Err(Error::Api("no answer".into()))
}

pub(crate) async fn short_answer(asker: &Asker, model: &str, prompt: &str) -> Result<String> {
    let body = request(model, &[json!({ "role": "user", "content": prompt })], false, false, false);
    Ok(send(asker, &body, &|_| {}, &AtomicBool::new(false)).await?.text)
}

fn request(model: &str, messages: &[Value], tools: bool, last: bool, actions: bool) -> Value {
    // include_usage: the last event says how many tokens the round used.
    let mut body =
        json!({ "model": model, "messages": messages, "stream": true, "stream_options": { "include_usage": true } });
    if tools {
        body["tools"] = json!(tool_definitions(actions).as_array().into_iter().flatten().map(|t| json!({
            "type": "function", "function": { "name": t["name"], "description": t["description"], "parameters": t["input_schema"] }
        })).collect::<Vec<_>>());
        if last {
            body["tool_choice"] = json!("none");
        }
    }
    body
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
}
impl Call {
    fn json(&self) -> Value {
        json!({ "id": self.id, "type": "function", "function": { "name": self.name, "arguments": self.arguments } })
    }
}
#[derive(Default)]
struct Response {
    text: String,
    calls: BTreeMap<u64, Call>,
    reason: String,
    stopped: bool,
}

pub(crate) async fn cancelled(stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

async fn send(
    asker: &Asker,
    body: &Value,
    on_delta: &(dyn Fn(&str) + Send + Sync),
    stop: &AtomicBool,
) -> Result<Response> {
    let mut out = Response::default();
    if stop.load(Ordering::Relaxed) {
        out.stopped = true;
        return Ok(out);
    }
    let mut request = asker.http.post(&asker.url).header("accept", "text/event-stream").json(body);
    if !asker.credential.is_empty() {
        request = request.bearer_auth(&asker.credential);
    }
    let mut response = tokio::select! {
        _ = cancelled(stop) => { out.stopped = true; return Ok(out); }
        response = request.send() => response?,
    };
    if !response.status().is_success() {
        return Err(match response.status().as_u16() {
            401 | 403 => Error::Api("the service didn't accept your API key — check it in Settings".into()),
            429 | 500..=599 => Error::Busy,
            code => Error::Api(format!(
                "the service couldn't answer (HTTP {code}) — check the model and address in Settings"
            )),
        });
    }
    let mut pending = Vec::new();
    loop {
        if stop.load(Ordering::Relaxed) {
            out.stopped = true;
            return Ok(out);
        }
        let chunk = tokio::select! {
            _ = cancelled(stop) => { out.stopped = true; return Ok(out); }
            chunk = response.chunk() => chunk?,
        };
        let Some(chunk) = chunk else { break };
        pending.extend_from_slice(&chunk);
        if pending.len() > 8 * 1024 * 1024 {
            return Err(Error::Api("the service sent too much data in one event".into()));
        }
        while let Some((event, rest)) = next_event(&pending) {
            if stop.load(Ordering::Relaxed) {
                out.stopped = true;
                return Ok(out);
            }
            pending = rest;
            if out.consume(&event, on_delta)? {
                return Ok(out);
            }
        }
    }
    if out.reason.is_empty() {
        return Err(Error::Api("the answer stopped part-way — please try again".into()));
    }
    Ok(out)
}

impl Response {
    /// Consume one complete SSE event. Kept separate from HTTP so byte boundaries and
    /// interleaved function calls can be checked without a network connection.
    fn consume(&mut self, event: &str, on_delta: &(dyn Fn(&str) + Send + Sync)) -> Result<bool> {
        if event.lines().any(|line| line.strip_prefix("data:").is_some_and(|s| s.trim() == "[DONE]")) {
            if self.reason.is_empty() {
                return Err(Error::Api("the answer stopped part-way — please try again".into()));
            }
            return Ok(true);
        }
        let Some(data) = event_data(event) else { return Ok(false) };
        let value: Value =
            serde_json::from_str(&data).map_err(|_| Error::Api("the service sent an unreadable answer".into()))?;
        if value.get("error").is_some() {
            return Err(Error::Api("the service couldn't finish the answer — please try again".into()));
        }
        if let Some(usage) = value.get("usage").filter(|u| u.is_object()) {
            let count = |k: &str| usage.get(k).and_then(Value::as_u64).unwrap_or(0);
            crate::add_usage(count("prompt_tokens"), count("completion_tokens"));
        }
        let Some(choices) = value["choices"].as_array() else { return Ok(false) };
        for choice in choices {
            if choice["index"].as_u64().unwrap_or(0) != 0 {
                continue;
            }
            if let Some(text) = choice["delta"]["content"].as_str() {
                self.text.push_str(text);
                on_delta(text);
            }
            if let Some(calls) = choice["delta"]["tool_calls"].as_array() {
                for delta in calls {
                    let index = delta["index"]
                        .as_u64()
                        .ok_or_else(|| Error::Api("the service sent an invalid tool call".into()))?;
                    let call = self.calls.entry(index).or_default();
                    if let Some(id) = delta["id"].as_str() {
                        call.id.push_str(id);
                    }
                    if let Some(name) = delta["function"]["name"].as_str() {
                        call.name.push_str(name);
                    }
                    if let Some(args) = delta["function"]["arguments"].as_str() {
                        call.arguments.push_str(args);
                    }
                }
            }
            if let Some(reason) = choice["finish_reason"].as_str() {
                self.reason = reason.into();
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn byte_splits_preserve_unicode_and_interleaved_tool_arguments() {
        let events = [
            json!({"choices": [{"index": 0, "delta": {"content": "Café ", "tool_calls": [
                {"index": 1, "id": "second", "function": {"name": "cat", "arguments": "{\"path\":"}},
                {"index": 0, "id": "first", "function": {"name": "ls", "arguments": "{"}}
            ]}}]}),
            json!({"choices": [{"index": 0, "delta": {"content": "☕", "tool_calls": [
                {"index": 0, "function": {"arguments": "}"}},
                {"index": 1, "function": {"arguments": "\"/personal/a.md\"}"}}
            ]}, "finish_reason": "tool_calls"}]}),
        ];
        let wire = events.iter().map(|v| format!("data: {v}\r\n\r\n")).collect::<String>() + "data: [DONE]\r\n\r\n";
        for size in 1..=wire.len() {
            let mut response = Response::default();
            let mut pending = Vec::new();
            let text = Mutex::new(String::new());
            let mut done = false;
            for bytes in wire.as_bytes().chunks(size) {
                pending.extend_from_slice(bytes);
                while let Some((event, rest)) = next_event(&pending) {
                    pending = rest;
                    done = response.consume(&event, &|s| text.lock().expect("lock").push_str(s)).expect("event");
                }
            }
            assert!(done);
            assert_eq!(response.text, "Café ☕");
            assert_eq!(*text.lock().expect("lock"), response.text);
            assert_eq!(response.calls[&0].id, "first");
            assert_eq!(response.calls[&0].arguments, "{}");
            assert_eq!(response.calls[&1].arguments, r#"{"path":"/personal/a.md"}"#);
        }
    }

    #[test]
    fn unfinished_streams_and_service_errors_do_not_look_complete() {
        let mut response = Response::default();
        assert!(response.consume("data: [DONE]", &|_| {}).is_err());
        assert!(response.consume(r#"data: {"error":{"message":"secret"}}"#, &|_| {}).is_err());
        assert!(response.consume("data: broken", &|_| {}).is_err());
        assert!(!response.consume(": heartbeat", &|_| {}).expect("comment"));
        let body = request("model", &[], false, false, false);
        assert!(body.get("tools").is_none());
        assert!(body.get("tool_choice").is_none());
        assert_eq!(request("model", &[], true, true, false)["tool_choice"], "none");
    }
}
