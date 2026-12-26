//! Grok, from xAI's "Download account data": a .zip whose `prod-grok-backend.json` holds every
//! conversation. Each becomes one file, filed by the day it started:
//!
//! ```text
//! /personal/grok/alex@gmail.com/2026/05/16 Startup notes.md
//! ```
//!
//! Grok keeps edited prompts and regenerated answers as branches; the branch you added to last is
//! the one filed. A newer export updates conversations in place, even ones you renamed. Files you
//! attached are saved into the account's `files` folder and shown where they were in the chat
//! ("[image: …]", "[attached: …]"); the export keeps each as `prod-mc-asset-server/<id>/content`,
//! with no name, so it's named by its id and the kind its contents show.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Local, NaiveDateTime, Utc};
use serde_json::{Value, json};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, MARK, mark, one_line, put_doc, put_file, replace_marks};
use crate::ingest::{Report, date_parts, source_folder, unique_child};
use crate::state::{ItemState, SourceState};
use crate::{Drive, Error, Result, VPath, naming};

pub const INFO: Connector = Connector {
    id: "grok",
    name: "Grok",
    category: Category::Ai,
    service: "grok",
    brings: "Every conversation.",
    steps: &[
        "On grok.com open Settings → Data controls → Download account data (or go to accounts.x.ai/data).",
        "Download the .zip from the email xAI sends you, and import it.",
    ],
    url: Some("https://accounts.x.ai/data"),
    accepts: &["zip", "json"],
    live: None,
    default_vault: "personal",
    unit: ("conversation", "conversations"),
};

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut conversations = Vec::new();
    let mut unreadable = 0;
    let mut recognised = false;
    for name in export.matching(|n| archive::file_name(n) == "prod-grok-backend.json") {
        if let Some((found, skipped)) = parse_export(&export.read_json(name)?) {
            recognised = true;
            conversations.extend(found);
            unreadable += skipped;
        }
    }
    if !recognised {
        // A conversations file picked on its own may have been renamed.
        for name in export.matching(|n| n.ends_with(".json") && !archive::file_name(n).starts_with("prod-mc-")) {
            let parsed = export.read_json(name).ok().as_ref().and_then(parse_export);
            if let Some((found, skipped)) = parsed.filter(|(found, _)| !found.is_empty()) {
                recognised = true;
                conversations.extend(found);
                unreadable += skipped;
            }
        }
    }
    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a Grok export: pick the .zip xAI emails you (it has prod-grok-backend.json in it)"
                .into(),
        ));
    }

    let email = export
        .matching(|n| archive::file_name(n) == "prod-mc-auth-mgmt-api.json")
        .first()
        .and_then(|n| export.read_json(n).ok())
        .and_then(|account| find_email(&account, 0));
    let account = target.account(email);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("grok {} {account}", target.vault);
    let mut state = SourceState::load(drive, &key)?;
    let mut report = Report::default();
    if unreadable > 0 {
        report.warnings.push(format!("{unreadable} conversations couldn't be read and were skipped"));
    }
    save_attachments(drive, export, &base, &mut conversations, &mut report)?;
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

/// A conversation with an AI app, as it reads now. Shared with DeepSeek, whose conversations are
/// filed the same way.
pub(crate) struct Conversation {
    pub id: String,
    pub title: String,
    pub created: Option<DateTime<Utc>>,
    pub updated: Option<DateTime<Utc>>,
    /// (speaker, when, text)
    pub messages: Vec<(String, Option<DateTime<Utc>>, String)>,
}

impl Conversation {
    /// Changes whenever anything shown changes, and never with the time zone, so the same export
    /// imported again (on any computer) is skipped.
    fn version(&self) -> String {
        let mut text = self.title.clone();
        for (speaker, at, body) in &self.messages {
            text.push_str(&format!("\u{0}{speaker}\u{0}{}\u{0}{body}", at.map_or(0, |t| t.timestamp())));
        }
        format!("{:016x}", naming::stable_hash(text.as_bytes()))
    }
}

/// Files a conversation at `base/YYYY/MM/DD <title>.md` (the day it started) the first time, and
/// where it was filed before after that, so a newer export updates it in place even when its
/// title changed.
pub(crate) fn file_conversation(
    drive: &Drive,
    base: &VPath,
    service: &str,
    c: &Conversation,
    state: &mut SourceState,
    key: &str,
    report: &mut Report,
) -> Result<()> {
    let version = c.version();
    let previous = state.items.get(&c.id).cloned();
    let previous_path = previous.as_ref().and_then(|p| VPath::parse(&p.path).ok());
    if let (Some(p), Some(path)) = (&previous, &previous_path)
        && p.version.as_deref() == Some(version.as_str())
        && drive.os_path(path).exists()
    {
        report.unchanged += 1;
        return Ok(());
    }

    let path = match previous_path {
        Some(path) => path,
        None => {
            let (folder, name) = match c.created {
                Some(created) => {
                    let (year, month, day) = date_parts(created.with_timezone(&Local).date_naive());
                    (base.join(&year)?.join(&month)?, format!("{day} {}", c.title))
                }
                None => (base.join("undated")?, c.title.clone()),
            };
            unique_child(drive, &folder, &format!("{}.md", naming::sanitize(&name, 120)))?
        }
    };

    let time = |t: Option<DateTime<Utc>>| t.map(|t| t.with_timezone(&Local).to_rfc3339()).unwrap_or_default();
    let last = c.messages.iter().rev().find_map(|m| m.1);
    let mut body = String::new();
    for (speaker, at, text) in &c.messages {
        let at = at.map(|t| format!(" · {}", t.with_timezone(&Local).format("%Y-%m-%d %H:%M"))).unwrap_or_default();
        body.push_str(&format!("**{speaker}**{at}\n\n{}\n\n", text.trim()));
    }
    let doc = Doc {
        fields: vec![
            ("service", service.into()),
            ("title", c.title.clone().into()),
            ("created", time(c.created).into()),
            ("updated", time(c.updated.or(last)).into()),
            ("messages", json!(c.messages.len())),
            ("conversation_id", c.id.clone().into()),
        ],
        title: c.title.clone(),
        body,
    };
    let modified = c.updated.or(last).or(c.created).map(|t| t.timestamp());
    put_doc(drive, &path, &doc, modified, report)?;
    state.record(drive, key, c.id.clone(), ItemState { path: path.to_string(), version: Some(version) })?;
    Ok(())
}

/// The title on one line, or "Untitled conversation".
pub(crate) fn title_or_default(title: Option<&str>) -> String {
    title.map(one_line).filter(|t| !t.is_empty()).unwrap_or_else(|| "Untitled conversation".to_owned())
}

/// Every conversation in `prod-grok-backend.json` (`{"conversations": [{"conversation": {…},
/// "responses": […]}]}`), and how many couldn't be read. `None` when it has no conversation list.
fn parse_export(json: &Value) -> Option<(Vec<Conversation>, usize)> {
    let list = json.get("conversations").unwrap_or(json).as_array()?;
    let mut found = Vec::new();
    let mut unreadable = 0;
    for item in list {
        match parse_conversation(item) {
            Some(c) => found.push(c),
            None => unreadable += 1,
        }
    }
    Some((found, unreadable))
}

/// One response, before the conversation's current branch is picked.
struct Turn {
    id: Option<String>,
    parent: Option<String>,
    at: Option<DateTime<Utc>>,
    /// Where it was in the export, for ties.
    order: usize,
    you: bool,
    text: String,
}

fn parse_conversation(item: &Value) -> Option<Conversation> {
    let conversation = item.get("conversation").filter(|c| c.is_object()).unwrap_or(item);
    let responses = item.get("responses")?.as_array()?;
    let text = |v: &Value, k: &str| {
        v.get(k).and_then(|x| x.as_str().map(str::to_owned).or_else(|| x.as_i64().map(|n| n.to_string())))
    };
    let turns: Vec<Turn> = responses
        .iter()
        .enumerate()
        .filter_map(|(order, r)| {
            // Each response is wrapped (`{"response": {…}, "share_link": …}`) in current exports.
            let r = r.get("response").filter(|x| x.is_object()).unwrap_or(r);
            let sender = r.get("sender").and_then(Value::as_str)?.trim().to_lowercase();
            let mut body = r.get("message").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
            for attached in r.get("file_attachments").and_then(Value::as_array).into_iter().flatten() {
                // Ids, as text (or, in some exports, objects holding one).
                let id = attached.as_str().or_else(|| {
                    ["id", "assetId", "asset_id", "fileMetadataId"]
                        .iter()
                        .find_map(|key| attached.get(*key).and_then(Value::as_str))
                });
                let shown = id.and_then(mark).unwrap_or_else(|| "[attached file]".to_owned());
                body.push_str(&format!("\n\n{shown}"));
            }
            Some(Turn {
                id: text(r, "_id").or_else(|| text(r, "id")).or_else(|| text(r, "response_id")),
                parent: text(r, "parent_response_id"),
                at: r.get("create_time").and_then(time),
                order,
                you: matches!(sender.as_str(), "human" | "user"),
                text: body,
            })
        })
        .collect();
    let messages: Vec<(String, Option<DateTime<Utc>>, String)> = current_branch(turns)
        .into_iter()
        .filter(|t| !t.text.trim().is_empty())
        .map(|t| ((if t.you { "You" } else { "Grok" }).to_owned(), t.at, t.text))
        .collect();
    let created = conversation.get("create_time").and_then(time).or_else(|| messages.first().and_then(|m| m.1));
    let id = text(conversation, "id")
        .or_else(|| text(conversation, "conversation_id"))
        .or_else(|| text(item, "conversation_id"))
        .filter(|id| !id.trim().is_empty())
        // No id: one made from when it started and how it began, so it's the same every time.
        .unwrap_or_else(|| {
            let first = messages.first().map(|m| m.2.as_str()).unwrap_or_default();
            let seed = format!("{}|{first}", created.map_or(0, |t| t.timestamp()));
            format!("{:016x}", naming::stable_hash(seed.as_bytes()))
        });
    Some(Conversation {
        id,
        title: title_or_default(conversation.get("title").and_then(Value::as_str)),
        created,
        updated: conversation.get("modify_time").and_then(time),
        messages,
    })
}

/// The conversation as you last left it. Each response names the one it follows
/// (`parent_response_id`), so edits and regenerations make branches: follow the newest leaf back
/// to the start. Without those links the responses are simply in time order.
fn current_branch(mut turns: Vec<Turn>) -> Vec<Turn> {
    let index: HashMap<String, usize> =
        turns.iter().enumerate().filter_map(|(i, t)| t.id.clone().map(|id| (id, i))).collect();
    let parents: HashSet<&str> =
        turns.iter().filter_map(|t| t.parent.as_deref()).filter(|p| index.contains_key(*p)).collect();
    if parents.is_empty() {
        turns.sort_by_key(|t| (t.at, t.order));
        return turns;
    }
    let leaf = turns
        .iter()
        .enumerate()
        .filter(|(_, t)| t.id.as_deref().is_none_or(|id| !parents.contains(id)))
        .max_by_key(|(_, t)| (t.at, t.order))
        .map(|(i, _)| i);
    let mut chain = Vec::new();
    let mut next = leaf;
    while let Some(i) = next {
        if chain.contains(&i) {
            break; // a malformed export with a cycle
        }
        chain.push(i);
        next = turns[i].parent.as_ref().and_then(|p| index.get(p)).copied();
    }
    chain.reverse();
    let mut slots: Vec<Option<Turn>> = turns.into_iter().map(Some).collect();
    chain.into_iter().filter_map(|i| slots[i].take()).collect()
}

/// Grok's times: `{"$date": {"$numberLong": "1747000000000"}}` (milliseconds, on responses), ISO
/// 8601 (on conversations), or plain numbers. Times without a zone are UTC.
fn time(v: &Value) -> Option<DateTime<Utc>> {
    match v {
        Value::Object(map) => match map.get("$date").or_else(|| map.get("$numberLong"))? {
            Value::Object(inner) => inner.get("$numberLong").and_then(time),
            other => time(other),
        },
        Value::String(s) => {
            let s = s.trim();
            DateTime::parse_from_rfc3339(s)
                .map(|t| t.with_timezone(&Utc))
                .ok()
                .or_else(|| {
                    ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f"]
                        .iter()
                        .find_map(|f| NaiveDateTime::parse_from_str(s, f).ok())
                        .map(|t| t.and_utc())
                })
                .or_else(|| s.parse::<f64>().ok().and_then(from_number))
        }
        Value::Number(n) => n.as_f64().and_then(from_number),
        _ => None,
    }
}

/// Seconds or milliseconds since 1970 (anything past the year 5000 in seconds is milliseconds).
fn from_number(n: f64) -> Option<DateTime<Utc>> {
    let seconds = if n.abs() > 1e11 { n / 1000.0 } else { n };
    DateTime::from_timestamp(seconds.trunc() as i64, 0)
}

/// Files attached bigger than this are left out.
const MAX_ATTACHMENT_BYTES: usize = 100 << 20;

/// Saves the files conversations attach that the export has into the account's `files` folder,
/// where they're searchable like any file, and writes each as "[image: <its path>]" or
/// "[attached: <its path>]"; one the export doesn't have stays "[attached file]".
fn save_attachments(
    drive: &Drive,
    export: &Archive,
    base: &VPath,
    conversations: &mut [Conversation],
    report: &mut Report,
) -> Result<()> {
    if !conversations.iter().any(|c| c.messages.iter().any(|(_, _, text)| text.contains(MARK))) {
        return Ok(());
    }
    // Each file the export keeps: `…/prod-mc-asset-server/<id>/content`.
    let assets: HashMap<&str, &str> = export
        .names()
        .filter_map(|name| {
            let (folder, file) = name.rsplit_once('/')?;
            let (parent, id) = folder.rsplit_once('/')?;
            (file == "content" && archive::file_name(parent) == "prod-mc-asset-server").then_some((id, name))
        })
        .collect();
    let folder = base.join("files")?;
    let mut saved = Report::default();
    // Each id once, however many messages show it: what it's shown as.
    let mut shown: HashMap<String, String> = HashMap::new();
    for conversation in conversations.iter_mut() {
        let at = conversation.created.map(|t| t.timestamp());
        for (_, _, text) in &mut conversation.messages {
            *text = replace_marks(text, |id| {
                if let Some(known) = shown.get(id) {
                    return Ok(known.clone());
                }
                let as_shown = match assets.get(id) {
                    Some(entry) => save_attachment(drive, export, entry, &folder, id, at, &mut saved)?,
                    None => "[attached file]".to_owned(),
                };
                shown.insert(id.to_owned(), as_shown.clone());
                Ok(as_shown)
            })?;
        }
    }
    let new = saved.added + saved.updated;
    if new > 0 {
        report
            .info
            .push(format!("Saved {new} attached file{} from the conversations.", if new == 1 { "" } else { "s" }));
    }
    report.warnings.extend(saved.warnings);
    report.texts_extracted += saved.texts_extracted;
    report.photos_indexed += saved.photos_indexed;
    report.bytes_written += saved.bytes_written;
    Ok(())
}

/// One attached file saved as `<id>.<the kind its contents show>`; how the message shows it.
fn save_attachment(
    drive: &Drive,
    export: &Archive,
    entry: &str,
    folder: &VPath,
    id: &str,
    at: Option<i64>,
    report: &mut Report,
) -> Result<String> {
    let bytes = match export.read(entry) {
        Ok(bytes) => bytes,
        Err(e) => {
            report.warnings.push(format!("attached file {id}: {e}"));
            return Ok("[attached file]".to_owned());
        }
    };
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        report.warnings.push(format!("attached file {id} is over 100 MB, so it was left out"));
        return Ok("[attached file]".to_owned());
    }
    let kind = crate::extract::guess_extension(&bytes);
    let path = folder.join(&naming::sanitize(&format!("{id}.{kind}"), 150))?;
    put_file(drive, &path, &bytes, at, report)?;
    let picture = matches!(kind, "png" | "jpg" | "gif" | "webp" | "heic" | "avif");
    Ok(if picture { format!("[image: {path}]") } else { format!("[attached: {path}]") })
}

/// The first `email` in the account file, wherever it's nested.
fn find_email(v: &Value, depth: usize) -> Option<String> {
    if depth > 8 {
        return None;
    }
    match v {
        Value::Object(map) => map
            .get("email")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|e| e.contains('@'))
            .map(str::to_owned)
            .or_else(|| map.values().find_map(|v| find_email(v, depth + 1))),
        Value::Array(list) => list.iter().find_map(|v| find_email(v, depth + 1)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grok_times_come_in_three_shapes() {
        let expected = DateTime::from_timestamp(1_778_587_200, 0);
        assert_eq!(time(&json!({ "$date": { "$numberLong": "1778587200000" } })), expected);
        assert_eq!(time(&json!("2026-05-12T12:00:00Z")), expected);
        assert_eq!(time(&json!("2026-05-12T12:00:00.000000")), expected);
        assert_eq!(time(&json!(1_778_587_200_000_i64)), expected);
        assert_eq!(time(&json!({ "$date": "2026-05-12T12:00:00Z" })), expected);
        assert_eq!(time(&json!("soon")), None);
    }

    #[test]
    fn a_regenerated_answer_replaces_the_one_before() {
        let item = json!({
            "conversation": { "id": "c1", "title": "Seed round", "create_time": "2026-05-12T12:00:00Z" },
            "responses": [
                { "response": { "_id": "r1", "sender": "human", "message": "How much should we raise?",
                    "create_time": { "$date": { "$numberLong": "1778587200000" } } } },
                { "response": { "_id": "r2", "parent_response_id": "r1", "sender": "assistant", "message": "(first try)",
                    "create_time": { "$date": { "$numberLong": "1778587210000" } } } },
                { "response": { "_id": "r3", "parent_response_id": "r1", "sender": "ASSISTANT", "message": "About $2.5M.",
                    "create_time": { "$date": { "$numberLong": "1778587260000" } } } }
            ]
        });
        let c = parse_conversation(&item).expect("parses");
        let texts: Vec<_> = c.messages.iter().map(|m| (m.0.as_str(), m.2.as_str())).collect();
        assert_eq!(texts, [("You", "How much should we raise?"), ("Grok", "About $2.5M.")]);
    }

    #[test]
    fn responses_without_links_are_read_in_time_order_and_flat_ones_work_too() {
        let item = json!({
            "conversation": { "title": "" },
            "responses": [
                { "sender": "grok-3", "message": "Hi!", "create_time": 1_778_587_210 },
                { "sender": "user", "message": "Hello", "create_time": 1_778_587_200 },
                { "sender": "assistant", "message": "" }
            ]
        });
        let c = parse_conversation(&item).expect("parses");
        assert_eq!(c.title, "Untitled conversation");
        let texts: Vec<_> = c.messages.iter().map(|m| m.2.as_str()).collect();
        assert_eq!(texts, ["Hello", "Hi!"]);
        assert_eq!(c.id, parse_conversation(&item).expect("parses").id, "a made-up id is stable");
    }

    #[test]
    fn the_email_is_found_wherever_it_is() {
        let account = json!({ "users": [{ "userId": "u1", "profile": { "email": "alex@gmail.com" } }] });
        assert_eq!(find_email(&account, 0).as_deref(), Some("alex@gmail.com"));
        assert_eq!(find_email(&json!({ "email": "not an address" }), 0), None);
    }
}
