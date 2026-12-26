//! A saved conversation as the model sees it. The conversation is kept provider-neutral
//! ([`savant_core::chats`]): questions, and answers as their parts in order (text, and each tool
//! the model ran with what it returned). Here it's trimmed to fit the model's window and turned into
//! each provider's format: Claude's `tool_use` / `tool_result` blocks, or the Responses API's
//! `function_call` / `function_call_output` items. Replaying the tool results is what lets a follow-up
//! build on what was found instead of searching again, and what lets the person switch models mid-chat.

use savant_core::chats::{Message, Part, Role};
use serde_json::{Value, json};

/// What the model is doing, as it happens.
#[derive(Debug, Clone, Copy)]
pub enum Event<'a> {
    /// A tool started: its call id, name, and what it does in plain words.
    Step { id: &'a str, name: &'a str, label: &'a str, path: Option<&'a str> },
    /// More of the answer's text.
    Delta(&'a str),
    /// An action waits for the person to allow it (see [`crate::actions`]).
    Approval { id: &'a str, label: &'a str, detail: &'a str },
}

/// An answer, ready to be saved as a message.
#[derive(Debug, Clone)]
pub struct Reply {
    /// Text and tool calls in the order they happened (the trailing `Sources:` list taken out).
    pub parts: Vec<Part>,
    /// The files the answer relied on.
    pub sources: Vec<String>,
    pub model: String,
    pub model_name: String,
    /// "anthropic", "chatgpt", "compatible" or "claudecode".
    pub provider: &'static str,
    /// Why it's incomplete, if it is ("Stopped.", "The answer was cut short.").
    pub note: Option<String>,
    /// The person pressed Stop.
    pub stopped: bool,
    /// The tokens the AI service counted for this reply, summed over its rounds.
    pub usage: Usage,
}

/// Tokens an answer used, as the AI service reports them: what was sent to it (`input`, including
/// cached parts) and what it wrote (`output`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
}

impl Reply {
    pub fn text(&self) -> String {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Text { text } => Some(text.as_str()),
                Part::Tool { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }
}

/// One turn, provider-neutral.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Turn {
    User(String),
    Assistant(Vec<Part>),
}

/// Roughly how many tokens a conversation can take, by model: its window less room for the
/// answer, the instructions and the tool list, with a margin.
pub(crate) fn budget_tokens(model: &str) -> usize {
    // Claude and current GPT models take about 200k tokens; anything else, assume less.
    let window: usize = if model.starts_with("claude-") || model.starts_with("gpt-") || model.starts_with('o') {
        200_000
    } else {
        128_000
    };
    (window * 95 / 100).saturating_sub(16_000 + 10_000)
}

/// A rough token count: about four characters each.
fn tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

fn turn_tokens(turn: &Turn) -> usize {
    match turn {
        Turn::User(text) => tokens(text),
        Turn::Assistant(parts) => parts
            .iter()
            .map(|p| match p {
                Part::Text { text } => tokens(text),
                Part::Tool { args, output, .. } => tokens(output) + tokens(&args.to_string()) + 20,
            })
            .sum(),
    }
}

/// Older tool results longer than this are shortened to their start and end.
const LONG_RESULT_CHARS: usize = 6_000;
const KEEP_CHARS: usize = 1_500;
/// The latest answers whose tool results always go back whole.
const RECENT_ANSWERS: usize = 3;

fn shorten(output: &str) -> String {
    if output.len() <= LONG_RESULT_CHARS {
        return output.to_owned();
    }
    let head: String = output.chars().take(KEEP_CHARS).collect();
    let tail: String = {
        let chars: Vec<char> = output.chars().collect();
        chars[chars.len().saturating_sub(KEEP_CHARS)..].iter().collect()
    };
    format!("{head}\n[… an older result, shortened: run the tool again for all of it …]\n{tail}")
}

/// The conversation to send for the branch ending at the new question (`branch`, oldest first):
/// failed answers left out, older long tool results shortened, and the oldest turns dropped until it
/// fits `budget` tokens. The new question always stays, with `question_note` (today's date, the
/// vaults) after it.
pub(crate) fn turns(branch: &[&Message], question_note: &str, budget: usize) -> Vec<Turn> {
    let mut out: Vec<Turn> = Vec::new();
    for message in branch {
        match message.role {
            Role::User => {
                let text = message.text();
                // Two questions in a row (an answer that failed in between): keep the later one.
                if matches!(out.last(), Some(Turn::User(_))) {
                    out.pop();
                }
                out.push(Turn::User(text));
            }
            Role::Assistant => {
                if message.failed || message.parts.is_empty() {
                    continue;
                }
                if matches!(out.last(), Some(Turn::User(_))) {
                    out.push(Turn::Assistant(message.parts.clone()));
                }
            }
        }
    }
    if let Some(Turn::User(text)) = out.last_mut() {
        text.push_str(question_note);
    }
    // Older answers: long tool results shortened.
    let answers = out.iter().filter(|t| matches!(t, Turn::Assistant(_))).count();
    let mut seen = 0;
    for turn in &mut out {
        if let Turn::Assistant(parts) = turn {
            seen += 1;
            if answers - seen >= RECENT_ANSWERS {
                for part in parts.iter_mut() {
                    if let Part::Tool { output, .. } = part {
                        *output = shorten(output);
                    }
                }
            }
        }
    }
    // Then the oldest question-and-answer pairs go until it fits.
    while out.len() > 1 && out.iter().map(turn_tokens).sum::<usize>() > budget {
        out.remove(0);
        if matches!(out.first(), Some(Turn::Assistant(_))) {
            out.remove(0);
        }
    }
    out
}

/// Claude's messages for these turns.
pub(crate) fn claude_messages(turns: &[Turn]) -> Vec<Value> {
    let mut messages = Vec::new();
    for turn in turns {
        match turn {
            Turn::User(text) => messages.push(json!({ "role": "user", "content": text })),
            Turn::Assistant(parts) => {
                // Only text: plain content, as Claude wrote it.
                if parts.iter().all(|p| matches!(p, Part::Text { .. })) {
                    let text: String = parts
                        .iter()
                        .filter_map(|p| match p {
                            Part::Text { text } => Some(text.as_str()),
                            Part::Tool { .. } => None,
                        })
                        .collect();
                    messages.push(json!({ "role": "assistant", "content": text }));
                    continue;
                }
                // Each round: what the model said and the tools it called, then their results.
                let mut blocks: Vec<Value> = Vec::new();
                let mut results: Vec<Value> = Vec::new();
                for part in parts {
                    match part {
                        Part::Text { text } => {
                            if !results.is_empty() {
                                messages.push(json!({ "role": "assistant", "content": std::mem::take(&mut blocks) }));
                                messages.push(json!({ "role": "user", "content": std::mem::take(&mut results) }));
                            }
                            if !text.is_empty() {
                                blocks.push(json!({ "type": "text", "text": text }));
                            }
                        }
                        Part::Tool { id, name, args, output, error, .. } => {
                            blocks.push(json!({ "type": "tool_use", "id": id, "name": name, "input": args }));
                            results.push(json!({ "type": "tool_result", "tool_use_id": id, "content": output, "is_error": error }));
                        }
                    }
                }
                if !results.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": std::mem::take(&mut blocks) }));
                    messages.push(json!({ "role": "user", "content": results }));
                    // It stopped before answering: say so, so the next question isn't glued to the results.
                    blocks.push(json!({ "type": "text", "text": "(Stopped before answering.)" }));
                }
                if !blocks.is_empty() {
                    messages.push(json!({ "role": "assistant", "content": blocks }));
                }
            }
        }
    }
    messages
}

/// The Responses API's input items for these turns (ChatGPT's tools sit in the `drive` namespace).
pub(crate) fn responses_input(turns: &[Turn], namespace: &str) -> Vec<Value> {
    let mut input = Vec::new();
    for turn in turns {
        match turn {
            Turn::User(text) => input.push(json!({ "role": "user", "content": text })),
            Turn::Assistant(parts) => {
                for part in parts {
                    match part {
                        Part::Text { text } if !text.is_empty() => input.push(json!({
                            "type": "message", "role": "assistant",
                            "content": [{ "type": "output_text", "text": text }]
                        })),
                        Part::Text { .. } => {}
                        Part::Tool { id, name, args, output, .. } => {
                            input.push(json!({
                                "type": "function_call", "call_id": id, "namespace": namespace,
                                "name": name, "arguments": args.to_string()
                            }));
                            input.push(json!({ "type": "function_call_output", "call_id": id, "output": output }));
                        }
                    }
                }
            }
        }
    }
    input
}

/// Chat Completions messages, replaying calls and their results in order. Models without
/// tools receive only the text conversation; earlier drive results are not sent to them.
pub(crate) fn chat_messages(turns: &[Turn], tools: bool) -> Vec<Value> {
    let system = if tools {
        crate::SYSTEM
    } else {
        "Answer the conversation using general knowledge. You cannot search or read the user's drive. Say so when a question needs their files."
    };
    let mut messages = vec![json!({ "role": "system", "content": system })];
    for turn in turns {
        match turn {
            Turn::User(text) => messages.push(json!({ "role": "user", "content": text })),
            Turn::Assistant(parts) => {
                for part in parts {
                    match part {
                        Part::Text { text } if !text.is_empty() => {
                            messages.push(json!({ "role": "assistant", "content": text }))
                        }
                        Part::Tool { id, name, args, output, error, .. } if tools => {
                            messages.push(json!({ "role": "assistant", "content": null, "tool_calls": [{
                            "id": id, "type": "function", "function": { "name": name, "arguments": args.to_string() }
                        }] }));
                            let content = if *error { format!("Error: {output}") } else { output.clone() };
                            messages.push(json!({ "role": "tool", "tool_call_id": id, "content": content }));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> Message {
        Message::new(Role::User, None, vec![Part::Text { text: text.into() }])
    }

    fn answer(parts: Vec<Part>) -> Message {
        Message::new(Role::Assistant, None, parts)
    }

    fn tool(id: &str, output: &str) -> Part {
        Part::Tool {
            id: id.into(),
            name: "grep".into(),
            args: json!({ "pattern": "invoice" }),
            output: output.into(),
            error: false,
            label: "Searched for “invoice”".into(),
        }
    }

    fn text(t: &str) -> Part {
        Part::Text { text: t.into() }
    }

    #[test]
    fn chat_completions_replays_tools_and_can_omit_drive_results() {
        let q = user("Find an invoice");
        let a = answer(vec![text("Looking."), tool("one", "Invoice 42"), tool("two", "Details"), text("Found it.")]);
        let q2 = user("Who sent it?");
        let turns = turns(&[&q, &a, &q2], "", 100_000);
        let messages = chat_messages(&turns, true);
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[3]["tool_calls"][0]["function"]["arguments"], r#"{"pattern":"invoice"}"#);
        assert_eq!(messages[4]["tool_call_id"], "one");
        assert_eq!(messages[6]["tool_call_id"], "two");
        assert_eq!(messages[8]["content"], "Who sent it?");
        let plain = chat_messages(&turns, false);
        assert!(!serde_json::to_string(&plain).unwrap_or_default().contains("Invoice 42"));
        assert!(plain.iter().all(|m| m["role"] != "tool" && m.get("tool_calls").is_none()));
    }

    #[test]
    fn tool_results_go_back_in_each_providers_format() {
        let q1 = user("Latest invoice?");
        let a1 = answer(vec![text("Let me look."), tool("t1", "/personal/a.pdf: Invoice 42"), text("Invoice 42.")]);
        let q2 = user("Who sent it?");
        let branch = [&q1, &a1, &q2];
        let turns = turns(&branch, " (today)", 100_000);
        assert_eq!(turns.len(), 3);

        let claude = claude_messages(&turns);
        let roles: Vec<&str> = claude.iter().filter_map(|m| m["role"].as_str()).collect();
        assert_eq!(roles, ["user", "assistant", "user", "assistant", "user"]);
        assert_eq!(claude[1]["content"][1]["type"], "tool_use");
        assert_eq!(claude[2]["content"][0]["tool_use_id"], "t1");
        assert_eq!(claude[3]["content"][0]["text"], "Invoice 42.");
        assert_eq!(claude[4]["content"], "Who sent it? (today)");

        let input = responses_input(&turns, "drive");
        let kinds: Vec<&str> =
            input.iter().map(|i| i["type"].as_str().or(i["role"].as_str()).unwrap_or_default()).collect();
        assert_eq!(kinds, ["user", "message", "function_call", "function_call_output", "message", "user"]);
        assert_eq!(input[2]["namespace"], "drive");
        assert_eq!(input[3]["call_id"], "t1");
    }

    #[test]
    fn a_stopped_answer_and_a_failed_one_still_make_a_valid_conversation() {
        let q1 = user("Find my lease");
        let stopped = answer(vec![tool("t1", "found")]);
        let q2 = user("Try again");
        let mut failed = answer(vec![]);
        failed.failed = true;
        let q3 = user("Once more");
        let branch = [&q1, &stopped, &q2, &failed, &q3];
        let claude = claude_messages(&turns(&branch, "", 100_000));
        let roles: Vec<&str> = claude.iter().filter_map(|m| m["role"].as_str()).collect();
        // Roles alternate, and the question that got no answer gives way to the later one.
        assert_eq!(roles, ["user", "assistant", "user", "assistant", "user"]);
        assert_eq!(claude.last().map(|m| m["content"].clone()), Some(json!("Once more")));
    }

    #[test]
    fn long_conversations_are_trimmed_oldest_first_and_old_results_shortened() {
        let big = "x".repeat(20_000);
        let mut owned = Vec::new();
        for i in 0..6 {
            owned.push(user(&format!("q{i}")));
            owned.push(answer(vec![tool(&format!("t{i}"), &big), text("a")]));
        }
        owned.push(user("last"));
        let branch: Vec<&Message> = owned.iter().collect();
        let all = turns(&branch, "", 1_000_000);
        let output_len = |t: &Turn| match t {
            Turn::Assistant(parts) => {
                parts.iter().map(|p| if let Part::Tool { output, .. } = p { output.len() } else { 0 }).sum()
            }
            Turn::User(_) => 0,
        };
        assert!(output_len(&all[1]) < 4_000, "an old result is shortened");
        assert_eq!(output_len(&all[11]), 20_000, "a recent one isn't");

        let trimmed = turns(&branch, "", 12_000);
        assert!(trimmed.len() < all.len());
        assert_eq!(trimmed.last(), Some(&Turn::User("last".into())));
        assert!(matches!(trimmed.first(), Some(Turn::User(_))), "it still starts with a question");
    }
}
