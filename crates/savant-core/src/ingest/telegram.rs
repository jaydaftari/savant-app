//! Telegram, from Telegram Desktop's "Export Telegram data" (or a single chat's "Export chat
//! history"), in JSON:
//!
//! ```text
//! /personal/telegram/alexm/Sarah Chen/2026.md          a chat, one document per year
//! /personal/telegram/alexm/Sarah Chen/media/photo_12@12-05-2026_09-14-00.jpg
//! ```
//!
//! The account is your username from the export. Photos and files the export includes are saved
//! next to the chat and linked, and replies quote what they answer. Exporting again later updates
//! the same documents; a renamed group keeps its folder.
//!
//! Live sync (`savant_sync::telegram`) files into the same documents through [`file_live`]: chats
//! and messages have the same ids there, so a live account and an export of it share every chat.

use std::collections::HashMap;

use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{link, one_line};
use crate::ingest::whatsapp::{Attachments, ChatLog};
use crate::ingest::{Report, source_folder, unique_child};
use crate::state::{ItemState, SourceState};
use crate::{Drive, Error, Result, VPath};

pub const INFO: Connector = Connector {
    id: "telegram",
    name: "Telegram",
    category: Category::Messages,
    service: "telegram",
    brings: "Chats and groups, with their photos and files.",
    steps: &[
        "In Telegram Desktop open Settings → Advanced → Export Telegram data, choose what to include, and pick “Machine-readable JSON” as the format.",
        "Open the folder it saves (the one with result.json in it) and import it.",
    ],
    url: Some("https://desktop.telegram.org/"),
    accepts: &["json", "zip"],
    live: None,
    default_vault: "personal",
    unit: ("chat", "chats"),
};

/// What every chat in one import shares.
struct Run<'a> {
    drive: &'a Drive,
    base: VPath,
    key: String,
    files: Attachments<'a>,
    state: SourceState,
    report: Report,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let results = export.matching(|n| archive::file_name(n) == "result.json");
    if results.is_empty() {
        let html =
            !export.matching(|n| matches!(archive::file_name(n), "export_results.html" | "messages.html")).is_empty();
        return Err(Error::Import(if html {
            "this is Telegram's HTML export: export again and choose “Machine-readable JSON” as the format".into()
        } else {
            NOT_TELEGRAM.into()
        }));
    }
    let mut exports = Vec::new();
    for name in results {
        exports.push((archive::parent(name), export.read_json(name)?));
    }
    let user = exports.iter().find_map(|(_, json)| json.get("personal_information").and_then(account_name));
    let account = target.account(user);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("telegram {} {account}", target.vault);
    let state = SourceState::load(drive, &key)?;
    let mut run = Run { drive, base, key, files: Attachments::new(export), state, report: Report::default() };
    let mut recognised = false;
    for (root, json) in &exports {
        for chat in chats_in(json) {
            recognised = true;
            let name = chat_name(chat);
            match file_chat(&mut run, root, chat, &name) {
                Err(Error::Closed) => return Err(Error::Closed),
                Err(e) => run.report.warnings.push(format!("{name}: {e}")),
                Ok(()) => {}
            }
        }
    }
    run.state.save(drive, &run.key)?;
    if !recognised {
        return Err(Error::Import(NOT_TELEGRAM.into()));
    }
    Ok(run.report)
}

const NOT_TELEGRAM: &str = "this doesn't look like a Telegram export: in Telegram Desktop open Settings → Advanced → Export Telegram data, with “Machine-readable JSON”";

/// The chats in a result.json: a full export lists them under `chats` (and `left_chats`); a single
/// chat's export is the chat itself.
fn chats_in(json: &Value) -> Vec<&Value> {
    if json.get("messages").is_some_and(Value::is_array) {
        return vec![json];
    }
    ["/chats/list", "/left_chats/list"]
        .iter()
        .filter_map(|pointer| json.pointer(pointer).and_then(Value::as_array))
        .flatten()
        .filter(|chat| chat.get("messages").is_some_and(Value::is_array))
        .collect()
}

fn chat_name(chat: &Value) -> String {
    if let Some(name) = chat.get("name").and_then(Value::as_str).map(one_line).filter(|n| !n.is_empty()) {
        return name;
    }
    match chat.get("type").and_then(Value::as_str).unwrap_or_default() {
        "saved_messages" => "Saved Messages",
        "replies" => "Replies",
        "verification_codes" => "Verification Codes",
        _ => "Deleted Account",
    }
    .to_owned()
}

fn file_chat(run: &mut Run<'_>, root: &str, chat: &Value, name: &str) -> Result<()> {
    let id = chat
        .get("id")
        .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_str().map(str::to_owned)))
        .unwrap_or_else(|| format!("named {}", name.to_lowercase()));
    let messages = chat.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    if messages.is_empty() {
        return Ok(());
    }
    let folder = chat_folder(run.drive, &run.base, &run.key, &mut run.state, &id, name)?;
    let media = folder.join("media")?;
    let mut log = ChatLog::new(format!("{} {id}", run.key));
    // What each message said, for the replies that quote it.
    let mut said: HashMap<i64, String> = HashMap::new();
    let mut undated = 0;
    for (i, m) in messages.iter().enumerate() {
        let Some(at) = time_of(m) else {
            undated += 1;
            continue;
        };
        let message_id = m.get("id").and_then(Value::as_i64);
        let (who, (text, complete)) = match m.get("type").and_then(Value::as_str) {
            Some("service") => (String::new(), (service_text(m), true)),
            Some("message") | None => {
                let who = text_of(m, "from").map(one_line).unwrap_or_else(|| "Deleted Account".to_owned());
                (who, message_text(run, root, m, &media, at.timestamp(), &said)?)
            }
            _ => continue,
        };
        if text.trim().is_empty() {
            continue;
        }
        if let Some(n) = message_id {
            let quote = format!("“{}”", snippet(&text));
            said.insert(n, if who.is_empty() { quote } else { format!("{who}: {quote}") });
        }
        let seq = message_id.and_then(|n| u64::try_from(n).ok()).unwrap_or(i as u64);
        let id = message_id.map_or_else(|| format!("#{i}"), |n| n.to_string());
        if complete {
            log.add(at, seq, id, &who, text);
        } else {
            // A later export without media mustn't replace the message that has its photo.
            log.add_unless_known(at, seq, id, &who, text);
        }
    }
    if undated > 0 {
        run.report.warnings.push(format!("{name}: {undated} messages without a date were skipped"));
    }
    let kind = chat.get("type").and_then(Value::as_str).map(|k| k.replace('_', " ")).filter(|k| !k.is_empty());
    log.write(run.drive, &folder, name, INFO.name, kind.as_deref(), &mut run.report)
}

/// A chat's folder: the one it was filed in before (it keeps it when renamed), else a fresh, unique
/// name, claimed right away so another chat with the same name can't get it too.
fn chat_folder(drive: &Drive, base: &VPath, key: &str, state: &mut SourceState, id: &str, name: &str) -> Result<VPath> {
    if let Some(folder) = state.items.get(id).and_then(|item| VPath::parse(&item.path).ok()) {
        return Ok(folder);
    }
    let folder = unique_child(drive, base, name)?;
    drive.ensure_open()?;
    std::fs::create_dir_all(drive.os_path(&folder))?;
    state.record(drive, key, id.to_owned(), ItemState { path: folder.to_string(), version: None })?;
    Ok(folder)
}

/// A chat as Telegram reports it to live sync.
pub struct LiveChat<'a> {
    /// Telegram's id for the chat: the one its export uses too.
    pub id: i64,
    pub name: &'a str,
    /// As the export names it: "personal_chat", "private_group", "public_channel"…
    pub kind: &'a str,
}

/// A message from Telegram live, already written as Markdown.
pub struct LiveMessage {
    /// Telegram's id for the message (unique in its chat, and the same in an export).
    pub id: i64,
    pub at: DateTime<Local>,
    /// Who sent it; empty for Telegram's own notices ("Sarah created the group").
    pub who: String,
    pub text: String,
    /// Stands in for a photo or file that wasn't downloaded: it never replaces the message an
    /// export brought in whole, and an export that has the file replaces it.
    pub partial: bool,
}

/// Files messages from Telegram live into the documents an export of the same account makes
/// (`/<vault>/telegram/<account>/<chat>/<year>.md`), merged with whatever is there.
pub fn file_live(
    drive: &Drive,
    vault: &str,
    account: &str,
    chat: &LiveChat<'_>,
    messages: &[LiveMessage],
    report: &mut Report,
) -> Result<()> {
    if messages.is_empty() {
        return Ok(());
    }
    let base = source_folder(drive, vault, INFO.service, account)?;
    let key = format!("telegram {vault} {account}");
    let mut state = SourceState::load(drive, &key)?;
    let id = chat.id.to_string();
    let name = Some(one_line(chat.name)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Deleted Account".to_owned());
    let folder = chat_folder(drive, &base, &key, &mut state, &id, &name)?;
    state.save(drive, &key)?;
    let mut log = ChatLog::new(format!("{key} {id}"));
    for m in messages.iter().filter(|m| !m.text.trim().is_empty()) {
        let seq = u64::try_from(m.id).unwrap_or_default();
        if m.partial {
            log.add_unless_known(m.at, seq, m.id.to_string(), &m.who, m.text.clone());
        } else {
            log.add(m.at, seq, m.id.to_string(), &m.who, m.text.clone());
        }
    }
    let kind = Some(chat.kind.replace('_', " ")).filter(|k| !k.is_empty());
    log.write(drive, &folder, &name, INFO.name, kind.as_deref(), report)
}

/// The account name live sync files under, by the same rule as an export's: the username (without
/// "@"), else the name, else the number.
pub fn live_account(
    username: Option<&str>,
    first: Option<&str>,
    last: Option<&str>,
    phone: Option<&str>,
) -> Option<String> {
    account_name(&serde_json::json!({
        "username": username.unwrap_or_default(),
        "first_name": first.unwrap_or_default(),
        "last_name": last.unwrap_or_default(),
        "phone_number": phone.unwrap_or_default(),
    }))
}

fn text_of<'a>(m: &'a Value, key: &str) -> Option<&'a str> {
    m.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

/// When a message was sent: `date_unixtime` in exports since 2021, else `date`, which is the
/// exporting computer's local time without a zone.
fn time_of(m: &Value) -> Option<DateTime<Local>> {
    let unix = m
        .get("date_unixtime")
        .and_then(|v| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()).or_else(|| v.as_i64()));
    if let Some(seconds) = unix {
        return Local.timestamp_opt(seconds, 0).single();
    }
    let naive = NaiveDateTime::parse_from_str(m.get("date")?.as_str()?.trim(), "%Y-%m-%dT%H:%M:%S").ok()?;
    Local.from_local_datetime(&naive).earliest()
}

/// The message as Markdown: who it was forwarded from, what it replies to, its text, and any
/// photo or file (saved next to the chat and linked), poll, place or contact. Also says whether
/// it's complete: not when its photo or file was left out of this export.
fn message_text(
    run: &mut Run<'_>,
    root: &str,
    m: &Value,
    media: &VPath,
    at: i64,
    said: &HashMap<i64, String>,
) -> Result<(String, bool)> {
    let mut parts = Vec::new();
    if let Some(from) = text_of(m, "forwarded_from") {
        parts.push(format!("(forwarded from {})", one_line(from)));
    }
    if let Some(reply) = m.get("reply_to_message_id").and_then(Value::as_i64) {
        parts.push(match said.get(&reply) {
            Some(quote) if m.get("reply_to_peer_id").is_none() => format!("(replying to {quote})"),
            _ => "(replying to an earlier message)".to_owned(),
        });
    }
    let mut text = rich_text(m.get("text").or_else(|| m.get("text_entities")));
    if text.trim().is_empty()
        && let Some(rich) = m.get("rich_message")
    {
        text = all_text(rich, 0).join(" ");
    }
    if !text.trim().is_empty() {
        parts.push(text.trim().to_owned());
    }
    let mut complete = true;
    if let Some((attachment, found)) = attachment(run, root, m, media, at)? {
        parts.push(attachment);
        complete = found;
    }
    parts.extend(extras(m));
    Ok((parts.join(" "), complete))
}

/// Message text: a plain string, or a list of plain strings and styled pieces
/// (`{"type": "bold", "text": "…"}`), written as Markdown.
fn rich_text(text: Option<&Value>) -> String {
    match text {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .map(|p| match p {
                Value::String(s) => s.clone(),
                Value::Object(_) => piece(p),
                _ => String::new(),
            })
            .collect(),
        _ => String::new(),
    }
}

fn piece(p: &Value) -> String {
    let text = p.get("text").and_then(Value::as_str).unwrap_or_default();
    let core = text.trim();
    if core.is_empty() {
        return text.to_owned();
    }
    // Markdown's marks have to touch the words, so spaces around them stay outside.
    let lead = &text[..text.len() - text.trim_start().len()];
    let trail = &text[text.trim_end().len()..];
    let styled = match p.get("type").and_then(Value::as_str).unwrap_or("plain") {
        "bold" => format!("**{core}**"),
        "italic" => format!("_{core}_"),
        "strikethrough" => format!("~~{core}~~"),
        "code" => format!("`{core}`"),
        "text_link" => link(core, p.get("href").and_then(Value::as_str).unwrap_or_default()),
        "pre" => {
            let language = p.get("language").and_then(Value::as_str).unwrap_or_default();
            return format!("\n```{language}\n{}\n```\n", text.trim_end());
        }
        "blockquote" => {
            let quoted: Vec<String> = text.trim().lines().map(|l| format!("> {l}")).collect();
            return format!("\n{}\n", quoted.join("\n"));
        }
        _ => return text.to_owned(),
    };
    format!("{lead}{styled}{trail}")
}

/// Every piece of text in a newer export's `rich_message`, in order.
fn all_text(v: &Value, depth: usize) -> Vec<String> {
    if depth > 16 {
        return Vec::new();
    }
    match v {
        Value::Object(map) => match map.get("text") {
            Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_owned()],
            _ => map.values().flat_map(|v| all_text(v, depth + 1)).collect(),
        },
        Value::Array(list) => list.iter().flat_map(|v| all_text(v, depth + 1)).collect(),
        _ => Vec::new(),
    }
}

/// The message's photo or file, saved into the chat's `media` folder and linked, and whether it's
/// there. Paths are relative to the folder result.json is in; files the export left out say why
/// in brackets.
fn attachment(run: &mut Run<'_>, root: &str, m: &Value, media: &VPath, at: i64) -> Result<Option<(String, bool)>> {
    let duration = m
        .get("duration_seconds")
        .and_then(Value::as_u64)
        .map(|s| format!(" ({}:{:02})", s / 60, s % 60))
        .unwrap_or_default();
    let (path, what) = if let Some(path) = text_of(m, "photo") {
        (path, "photo".to_owned())
    } else if let Some(path) = text_of(m, "file") {
        let what = match text_of(m, "media_type") {
            Some("sticker") => format!("sticker {}", text_of(m, "sticker_emoji").unwrap_or_default()).trim().to_owned(),
            Some("voice_message") => format!("voice message{duration}"),
            Some("video_message") => format!("video message{duration}"),
            Some("animation") => "GIF".to_owned(),
            Some("video_file") => format!("{}{duration}", text_of(m, "file_name").unwrap_or("video")),
            Some("audio_file") => {
                let title: Vec<&str> = [text_of(m, "performer"), text_of(m, "title")].into_iter().flatten().collect();
                format!("{}{duration}", if title.is_empty() { "audio".to_owned() } else { title.join(" — ") })
            }
            _ => text_of(m, "file_name").unwrap_or("file").to_owned(),
        };
        (path, what)
    } else {
        return Ok(None);
    };
    // "(File not included. Change data exporting settings to download.)"
    if path.starts_with('(') {
        return Ok(Some((format!("[{what}: not included in the export]"), false)));
    }
    let Some(entry) = relative_entry(root, path).and_then(|e| run.files.find("", &e)) else {
        return Ok(Some((format!("[{what}: not in the export]"), false)));
    };
    Ok(Some(match run.files.save(run.drive, entry, media, Some(at), &mut run.report)? {
        Some(saved) => (link(&what, &format!("media/{saved}")), true),
        None => (format!("[{what}: left out]"), false),
    }))
}

/// The export file a path in result.json points at ("photos/photo_1@12-05-2026_09-14-00.jpg",
/// relative to `root`, the folder result.json is in). `None` for one that would climb out of it.
fn relative_entry(root: &str, path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.is_empty() || parts.contains(&"..") {
        return None;
    }
    let relative = parts.join("/");
    Some(if root.is_empty() { relative } else { format!("{root}/{relative}") })
}

/// Polls, places and contacts shared in the chat.
fn extras(m: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(poll) = m.get("poll") {
        let answers: Vec<String> = poll
            .get("answers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|a| {
                let votes = a.get("voters").and_then(Value::as_u64).unwrap_or(0);
                format!("{} ({votes})", one_line(&rich_text(a.get("text"))))
            })
            .collect();
        out.push(format!("Poll: {} — {}", one_line(&rich_text(poll.get("question"))), answers.join(", ")));
    }
    if let Some(place) = m.get("location_information") {
        let coordinate = |k: &str| place.get(k).and_then(Value::as_f64);
        if let (Some(lat), Some(lon)) = (coordinate("latitude"), coordinate("longitude")) {
            out.push(format!("Location: {lat}, {lon}"));
        }
    }
    if let Some(contact) = m.get("contact_information") {
        let parts: Vec<&str> =
            ["first_name", "last_name", "phone_number"].iter().filter_map(|k| text_of(contact, k)).collect();
        if !parts.is_empty() {
            out.push(format!("Contact: {}", parts.join(" ")));
        }
    }
    out
}

/// A notice from a service message's `actor` and `action`: "Sarah created the group “Founders”".
fn service_text(m: &Value) -> String {
    let actor = text_of(m, "actor").map(one_line).unwrap_or_else(|| "Someone".to_owned());
    let title = text_of(m, "title").map(|t| format!(" “{}”", one_line(t))).unwrap_or_default();
    let members = m
        .get("members")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "people".to_owned());
    let what = match text_of(m, "action").unwrap_or_default() {
        "create_group" => format!("created the group{title}"),
        "create_channel" => format!("created the channel{title}"),
        "edit_group_title" => format!("renamed the group to{title}"),
        "edit_group_photo" => "changed the group photo".to_owned(),
        "delete_group_photo" => "removed the group photo".to_owned(),
        "invite_members" => format!("added {members}"),
        "remove_members" => format!("removed {members}"),
        "join_group_by_link" => "joined by invite link".to_owned(),
        "migrate_to_supergroup" | "migrate_from_group" => "upgraded the group".to_owned(),
        "pin_message" => "pinned a message".to_owned(),
        "clear_history" => "cleared the history".to_owned(),
        "joined_telegram" => "joined Telegram".to_owned(),
        "take_screenshot" => "took a screenshot".to_owned(),
        "phone_call" | "group_call" => {
            let seconds = m.get("duration_seconds").and_then(Value::as_u64);
            match (text_of(m, "discard_reason"), seconds) {
                (Some("missed"), _) => "called (missed)".to_owned(),
                (_, Some(s)) => format!("called ({}:{:02})", s / 60, s % 60),
                _ => "called".to_owned(),
            }
        }
        "" => "did something".to_owned(),
        other => other.replace('_', " "),
    };
    format!("{actor} {what}")
}

/// Your account from `personal_information`: the username (without "@"), else your name, else
/// your number.
fn account_name(info: &Value) -> Option<String> {
    text_of(info, "username")
        .map(|u| u.trim_start_matches('@').to_owned())
        .filter(|u| !u.is_empty())
        .or_else(|| {
            let name = one_line(&format!(
                "{} {}",
                text_of(info, "first_name").unwrap_or_default(),
                text_of(info, "last_name").unwrap_or_default()
            ));
            (!name.is_empty()).then_some(name)
        })
        .or_else(|| text_of(info, "phone_number").map(str::to_owned))
}

/// The start of a message, for the replies that quote it.
fn snippet(text: &str) -> String {
    let line = one_line(text);
    if line.chars().count() <= 60 {
        return line;
    }
    format!("{}…", line.chars().take(60).collect::<String>().trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn styled_text_becomes_markdown() {
        let text = json!([
            "See ",
            { "type": "bold", "text": "the deck " },
            { "type": "text_link", "text": "here", "href": "https://example.com/deck" },
            ", ",
            { "type": "mention", "text": "@sarah" },
            { "type": "pre", "text": "x = 1", "language": "python" }
        ]);
        assert_eq!(
            rich_text(Some(&text)),
            "See **the deck** [here](https://example.com/deck), @sarah\n```python\nx = 1\n```\n"
        );
        assert_eq!(rich_text(Some(&json!("plain"))), "plain");
        assert_eq!(rich_text(None), "");
    }

    #[test]
    fn service_messages_read_as_sentences() {
        let created = json!({ "type": "service", "actor": "Sarah", "action": "create_group", "title": "Founders", "members": ["Alex"] });
        assert_eq!(service_text(&created), "Sarah created the group “Founders”");
        let added =
            json!({ "type": "service", "actor": "Sarah", "action": "invite_members", "members": ["Alex", "Bob"] });
        assert_eq!(service_text(&added), "Sarah added Alex, Bob");
        let call = json!({ "type": "service", "actor": "Bob", "action": "phone_call", "duration_seconds": 185 });
        assert_eq!(service_text(&call), "Bob called (3:05)");
        let new_kind = json!({ "type": "service", "actor": "Bob", "action": "suggest_birthday" });
        assert_eq!(service_text(&new_kind), "Bob suggest birthday");
    }

    #[test]
    fn times_prefer_the_exact_one_and_paths_cannot_climb_out() {
        let exact = json!({ "date": "2026-05-12T09:14:00", "date_unixtime": "1778577240" });
        assert_eq!(time_of(&exact).map(|t| t.timestamp()), Some(1_778_577_240));
        let local = json!({ "date": "2026-05-12T09:14:00" });
        assert_eq!(
            time_of(&local).map(|t| t.format("%Y-%m-%d %H:%M").to_string()).as_deref(),
            Some("2026-05-12 09:14")
        );
        assert_eq!(
            relative_entry("DataExport", "chats/chat_01/photos/p.jpg").as_deref(),
            Some("DataExport/chats/chat_01/photos/p.jpg")
        );
        assert_eq!(relative_entry("", "files\\deck.pdf").as_deref(), Some("files/deck.pdf"));
        assert_eq!(relative_entry("DataExport", "../../secrets.txt"), None);
    }

    #[test]
    fn the_account_is_the_username_then_the_name() {
        assert_eq!(account_name(&json!({ "username": "@alexm", "first_name": "Alex" })).as_deref(), Some("alexm"));
        assert_eq!(
            account_name(&json!({ "first_name": "Alex", "last_name": "Morgan" })).as_deref(),
            Some("Alex Morgan")
        );
        assert_eq!(account_name(&json!({ "phone_number": "+1 555 0100" })).as_deref(), Some("+1 555 0100"));
    }
}
