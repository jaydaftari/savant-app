//! DeepSeek, from Settings → Data → Export data: a `deepseek_data-<date>.zip` with
//! `conversations.json` (every chat) and `user.json` (the account). Each conversation becomes one
//! file, filed by the day it started:
//!
//! ```text
//! /personal/deepseek/alex@gmail.com/2026/05/16 Startup notes.md
//! ```
//!
//! Conversations are trees like ChatGPT's (edits and regenerations make branches) but don't say
//! which branch you were on: the one you added to last is filed. DeepSeek's reasoning ("thinking")
//! is left out; web search results are kept as the answer's sources. A newer export updates
//! conversations in place. DeepSeek's export doesn't include the files you attached (pictures or
//! documents), only their names, which are kept: "[attached: report.pdf]".

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{link, one_line};
use crate::ingest::grok::{Conversation, file_conversation, title_or_default};
use crate::ingest::{Report, source_folder};
use crate::state::SourceState;
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "deepseek",
    name: "DeepSeek",
    category: Category::Ai,
    service: "deepseek",
    brings: "Every conversation.",
    steps: &[
        "On chat.deepseek.com open Settings → Data → Export data.",
        "Download the .zip (deepseek_data-…) when it's ready, and import it.",
    ],
    url: Some("https://chat.deepseek.com/"),
    accepts: &["zip", "json"],
    live: None,
    default_vault: "personal",
    unit: ("conversation", "conversations"),
};

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut conversations = Vec::new();
    let mut unreadable = 0;
    let mut recognised = false;
    for name in export.matching(|n| archive::file_name(n).ends_with("conversations.json")) {
        let json = export.read_json(name)?;
        let Some(list) = json.as_array() else { continue };
        // ChatGPT's and Claude's exports have a conversations.json too: DeepSeek's messages are
        // made of `fragments`.
        if !list.is_empty() && !list.iter().any(is_deepseek) {
            continue;
        }
        recognised = true;
        for raw in list {
            match parse_conversation(raw) {
                Some(c) => conversations.push(c),
                None => unreadable += 1,
            }
        }
    }
    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a DeepSeek export: pick the deepseek_data .zip (it has conversations.json in it)"
                .into(),
        ));
    }

    let user = export
        .matching(|n| archive::file_name(n) == "user.json")
        .first()
        .and_then(|n| export.read_json(n).ok())
        .and_then(|u| {
            let get =
                |k: &str| u.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            get("email").or_else(|| get("mobile"))
        });
    let account = target.account(user);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("deepseek {} {account}", target.vault);
    let mut state = SourceState::load(drive, &key)?;
    let mut report = Report::default();
    if unreadable > 0 {
        report.warnings.push(format!("{unreadable} conversations couldn't be read and were skipped"));
    }
    for conversation in conversations.iter().filter(|c| !c.messages.is_empty()) {
        match file_conversation(drive, &base, INFO.name, conversation, &mut state, &key, &mut report) {
            Err(Error::Closed) => return Err(Error::Closed),
            Err(e) => report.warnings.push(format!("{:?}: {e}", conversation.title)),
            Ok(()) => {}
        }
    }
    state.save(drive, &key)?;
    Ok(report)
}

fn is_deepseek(raw: &Value) -> bool {
    raw.get("inserted_at").is_some()
        || raw
            .get("mapping")
            .and_then(Value::as_object)
            .is_some_and(|m| m.values().any(|n| n.pointer("/message/fragments").is_some()))
}

/// One node of the conversation tree.
struct Node<'a> {
    parent: Option<String>,
    message: Option<&'a Value>,
    at: Option<DateTime<Utc>>,
}

fn parse_conversation(raw: &Value) -> Option<Conversation> {
    let id = id_text(raw.get("id")?)?;
    let mapping = raw.get("mapping")?.as_object()?;
    let nodes: HashMap<&str, Node<'_>> = mapping
        .iter()
        .map(|(key, node)| {
            let message = node.get("message").filter(|m| m.is_object());
            let parent = node.get("parent").and_then(id_text).filter(|p| mapping.contains_key(p));
            (key.as_str(), Node { parent, message, at: message.and_then(|m| m.get("inserted_at")).and_then(time) })
        })
        .collect();

    let mut messages = Vec::new();
    for key in current_branch(&nodes) {
        let Some(message) = nodes.get(key.as_str()).and_then(|n| n.message) else { continue };
        let at = nodes.get(key.as_str()).and_then(|n| n.at);
        let (asked, answered) = message_texts(message);
        if !asked.trim().is_empty() {
            messages.push(("You".to_owned(), at, asked));
        }
        if !answered.trim().is_empty() {
            messages.push(("DeepSeek".to_owned(), at, answered));
        }
    }
    Some(Conversation {
        id,
        title: title_or_default(raw.get("title").and_then(Value::as_str)),
        created: raw.get("inserted_at").and_then(time).or_else(|| messages.first().and_then(|m| m.1)),
        updated: raw.get("updated_at").and_then(time),
        messages,
    })
}

/// The node keys from the start of the conversation to the newest leaf (the branch you added to
/// last), following each node's `parent`.
fn current_branch(nodes: &HashMap<&str, Node<'_>>) -> Vec<String> {
    let parents: HashSet<&str> = nodes.values().filter_map(|n| n.parent.as_deref()).collect();
    let depth = |key: &str| {
        let mut depth = 0;
        let mut next = nodes.get(key).and_then(|n| n.parent.as_deref());
        while let Some(parent) = next {
            depth += 1;
            if depth > nodes.len() {
                break; // a malformed export with a cycle
            }
            next = nodes.get(parent).and_then(|n| n.parent.as_deref());
        }
        depth
    };
    // Newest first; then the deepest; then the highest node number (they count up).
    let leaf = nodes
        .iter()
        .filter(|(key, _)| !parents.contains(*key))
        .max_by_key(|(key, node)| (node.at, depth(key), key.parse::<u64>().unwrap_or(0), key.to_string()))
        .map(|(key, _)| *key);
    let mut chain = Vec::new();
    let mut next = leaf;
    while let Some(key) = next {
        if chain.iter().any(|k: &String| k == key) {
            break;
        }
        chain.push(key.to_owned());
        next = nodes.get(key).and_then(|n| n.parent.as_deref());
    }
    chain.reverse();
    chain
}

/// What you asked and what DeepSeek answered in one message. Its `fragments` say which is which:
/// `REQUEST` is you, `RESPONSE` the answer, `THINK` its reasoning (left out), `SEARCH` the web
/// pages it read (kept as numbered sources, which its `[citation:N]` marks point at). Older and
/// shared conversations have a `role` and `content` instead.
fn message_texts(message: &Value) -> (String, String) {
    let mut asked = Vec::new();
    let mut answered = Vec::new();
    let mut sources = Vec::new();
    let content = |f: &Value| f.get("content").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
    match message.get("fragments").and_then(Value::as_array) {
        Some(fragments) => {
            for fragment in fragments {
                match fragment.get("type").and_then(Value::as_str).unwrap_or_default().to_uppercase().as_str() {
                    "REQUEST" => asked.push(content(fragment)),
                    "RESPONSE" => answered.push(content(fragment)),
                    "SEARCH" => {
                        for result in fragment.get("results").and_then(Value::as_array).into_iter().flatten() {
                            let text =
                                |k: &str| result.get(k).and_then(Value::as_str).map(one_line).unwrap_or_default();
                            let (title, url) = (text("title"), text("url"));
                            if !url.is_empty() {
                                sources.push(link(if title.is_empty() { &url } else { &title }, &url));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        None => {
            let text = content(message);
            match message.get("role").and_then(Value::as_str).map(str::to_uppercase).as_deref() {
                Some("USER") => asked.push(text),
                Some("ASSISTANT") => answered.push(text),
                _ => {}
            }
        }
    }
    let files: Vec<String> = message
        .get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|f| f.get("file_name").and_then(Value::as_str).map(one_line))
        .filter(|f| !f.is_empty())
        .collect();
    let mut asked = join(asked);
    if !files.is_empty() {
        asked.push_str(&format!("\n\n[attached: {}]", files.join(", ")));
    }
    let mut answered = join(answered);
    if !answered.is_empty() && !sources.is_empty() {
        let list: Vec<String> = sources.iter().enumerate().map(|(i, s)| format!("{}. {s}", i + 1)).collect();
        answered.push_str(&format!("\n\nSources:\n\n{}", list.join("\n")));
    }
    (asked, answered)
}

fn join(parts: Vec<String>) -> String {
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// Ids are strings ("root", "12") or numbers.
fn id_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// "2026-05-12T20:00:00.418000+08:00" in exports, seconds since 1970 in shared conversations.
/// Times without a zone are UTC.
fn time(v: &Value) -> Option<DateTime<Utc>> {
    match v {
        Value::String(s) => DateTime::parse_from_rfc3339(s.trim())
            .map(|t| t.with_timezone(&Utc))
            .ok()
            .or_else(|| NaiveDateTime::parse_from_str(s.trim(), "%Y-%m-%dT%H:%M:%S%.f").ok().map(|t| t.and_utc())),
        Value::Number(n) => n.as_f64().and_then(|s| DateTime::from_timestamp(s.trunc() as i64, 0)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_newest_branch_is_filed_and_thinking_is_left_out() {
        let raw = json!({
            "id": "d1", "title": "Seed round", "inserted_at": "2026-05-12T20:00:00.000000+08:00",
            "updated_at": "2026-05-12T20:05:00.000000+08:00",
            "mapping": {
                "root": { "id": "root", "parent": null, "children": ["1"], "message": null },
                "1": { "id": "1", "parent": "root", "children": ["2", "3"], "message": {
                    "inserted_at": "2026-05-12T20:00:00.004000+08:00", "model": "deepseek-chat",
                    "files": [{ "id": "f1", "file_name": "Term_Sheet.pdf" }],
                    "fragments": [{ "type": "REQUEST", "content": "How much should we raise?" }] } },
                "2": { "id": "2", "parent": "1", "children": [], "message": {
                    "inserted_at": "2026-05-12T20:00:00.000000+08:00",
                    "fragments": [{ "type": "RESPONSE", "content": "(first try)" }] } },
                "3": { "id": "3", "parent": "1", "children": [], "message": {
                    "inserted_at": "2026-05-12T20:03:00.000000+08:00", "model": "deepseek-reasoner",
                    "fragments": [
                        { "type": "THINK", "content": "The user wants a number." },
                        { "type": "SEARCH", "results": [{ "url": "https://example.com/seed", "title": "Seed sizes [2026]" }] },
                        { "type": "RESPONSE", "content": "About $2.5M.[citation:1]" }
                    ] } }
            }
        });
        let c = parse_conversation(&raw).expect("parses");
        let texts: Vec<_> = c.messages.iter().map(|m| (m.0.as_str(), m.2.as_str())).collect();
        assert_eq!(texts.len(), 2, "{texts:?}");
        assert_eq!(texts[0], ("You", "How much should we raise?\n\n[attached: Term_Sheet.pdf]"));
        assert!(
            texts[1].1.starts_with("About $2.5M.[citation:1]\n\nSources:\n\n1. [Seed sizes \\[2026\\]]"),
            "{}",
            texts[1].1
        );
        assert!(!texts[1].1.contains("The user wants"), "thinking is left out");
        assert_eq!(c.created, DateTime::from_timestamp(1_778_587_200, 0));
    }

    #[test]
    fn shared_conversations_have_roles_instead_of_fragments() {
        let (asked, answered) = message_texts(&json!({ "role": "USER", "content": "Hi" }));
        assert_eq!((asked.as_str(), answered.as_str()), ("Hi", ""));
        let (_, answered) = message_texts(&json!({ "role": "ASSISTANT", "content": "Hello!" }));
        assert_eq!(answered, "Hello!");
        assert_eq!(time(&json!(1_778_587_200.5)), DateTime::from_timestamp(1_778_587_200, 0));
    }
}
