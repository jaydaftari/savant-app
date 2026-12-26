//! Facebook and Messenger, from "Download your information" in JSON:
//!
//! ```text
//! /personal/facebook/alex@gmail.com/messages/Sarah Chen.md          one per chat, by day
//! /personal/facebook/alex@gmail.com/messages/Sarah Chen/photo.jpg   its photos and files
//! /personal/facebook/alex@gmail.com/messages/Family/2025.md         a long chat, one per year
//! /personal/facebook/alex@gmail.com/posts/2026-05.md
//! /personal/facebook/alex@gmail.com/comments/2026-05.md
//! ```
//!
//! Reads today's layout (`your_facebook_activity/messages/inbox/…`), the older one
//! (`messages/inbox/…`) and Messenger's separate download of end-to-end encrypted chats. Meta writes
//! every accented letter and emoji as mangled bytes ("cafÃ©"), so text is repaired as it's read.
//!
//! Instagram's export has the same shape, so the chat and photo handling here is shared with it,
//! and the way conversations are filed (`Chats`) with the other chat connectors.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;

use chrono::{DateTime, Datelike, Local, TimeZone};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, link, one_line, put_doc, put_file};
use crate::ingest::ledger::Ledger;
use crate::ingest::{Report, source_folder};
use crate::state::{ItemState, SourceState};
use crate::vpath::fold;
use crate::{Drive, Error, Result, VPath, naming};

pub const INFO: Connector = Connector {
    id: "facebook",
    name: "Facebook & Messenger",
    category: Category::Social,
    service: "facebook",
    brings: "Messenger chats, posts and comments.",
    steps: &[
        "In Facebook open Meta Account (called Accounts Center until recently) → Your information and permissions → Export your information (once Download your information), choose JSON and create the export.",
        "Download the .zip when it's ready and import it.",
    ],
    url: Some("https://accountscenter.facebook.com/info_and_permissions/"),
    accepts: &["zip"],
    live: None,
    default_vault: "personal",
    unit: ("item", "items"),
};

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let account = target.account(profile_name(export));
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("facebook {} {account}", target.vault);
    let mut report = Report::default();
    let mut media = Media::new(export);

    let mut chats = Chats::load(drive, format!("{key} chats"), "Messenger", Split::YearlyWhenLong)?;
    let mut recognised =
        import_meta_chats(drive, export, &mut media, &mut chats, &base.join("messages")?, &mut report)?;
    chats.save()?;

    let (Ok(posts_file), Ok(comments_file)) =
        (Regex::new(r"^your_posts[a-z0-9_]*\.json$"), Regex::new(r"^comments(_\d+)?\.json$"))
    else {
        return Err(Error::Import("bad pattern".into()));
    };
    let folder_is = |n: &str, folders: &[&str]| folders.contains(&archive::file_name(archive::parent(n)));

    let posts_folder = base.join("posts")?;
    let mut posts = Ledger::new(format!("{key} posts"));
    for name in export.matching(|n| folder_is(n, &["posts"]) && posts_file.is_match(archive::file_name(n))) {
        recognised = true;
        let file = read_meta_json(export, name)?;
        for post in records(&file, &["status_updates"]) {
            if let Some((at, id, line)) = post_line(drive, &mut media, post, &posts_folder, &mut report)? {
                posts.add(at, id, line);
            }
        }
    }
    posts.write(drive, &posts_folder, "Posts", INFO.name, &mut report)?;

    let comments_folder = base.join("comments")?;
    let mut comments = Ledger::new(format!("{key} comments"));
    for name in export.matching(|n| {
        folder_is(n, &["comments", "comments_and_reactions"]) && comments_file.is_match(archive::file_name(n))
    }) {
        recognised = true;
        let file = read_meta_json(export, name)?;
        for comment in records(&file, &["comments_v2", "comments"]) {
            if let Some((at, id, line)) = comment_line(drive, &mut media, comment, &comments_folder, &mut report)? {
                comments.add(at, id, line);
            }
        }
    }
    comments.write(drive, &comments_folder, "Comments", INFO.name, &mut report)?;

    if !recognised {
        let html = export.names().any(|n| n.to_lowercase().ends_with("message_1.html"));
        return Err(Error::Import(if html {
            "this Facebook export is in HTML: download it again and pick JSON as the format".into()
        } else {
            "this doesn't look like a Facebook export: in Export your information (once Download your information) pick JSON, then import the .zip"
                .into()
        }));
    }
    Ok(report)
}

/// The email (or else the name) in `profile_information.json`.
fn profile_name(export: &Archive) -> Option<String> {
    let name = export.matching(|n| archive::file_name(n) == "profile_information.json").into_iter().next()?;
    let file = read_meta_json(export, name).ok()?;
    let profile = file.get("profile_v2").or_else(|| file.get("profile"))?;
    let email = profile.pointer("/emails/emails/0").and_then(Value::as_str);
    let full_name = profile.pointer("/name/full_name").and_then(Value::as_str);
    email.or(full_name).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// The records in a file: the file itself when it's a list, or the list under one of `keys`.
pub(crate) fn records<'v>(file: &'v Value, keys: &[&str]) -> Vec<&'v Value> {
    let list = file
        .as_array()
        .or_else(|| keys.iter().find_map(|k| file.get(*k).and_then(Value::as_array)))
        .or_else(|| file.as_object().and_then(|o| o.values().find_map(Value::as_array)));
    list.map(|l| l.iter().collect()).unwrap_or_default()
}

/// A post as one history line: its text (or Facebook's sentence about it), who was tagged, and its
/// photos, links and places underneath. Photos are saved in `posts/media/`.
fn post_line(
    drive: &Drive,
    media: &mut Media<'_>,
    post: &Value,
    folder: &VPath,
    report: &mut Report,
) -> Result<Option<(DateTime<Local>, String, String)>> {
    let Some(at) = post.get("timestamp").and_then(Value::as_i64).and_then(local_time) else { return Ok(None) };
    let text = post
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find_map(|d| d.get("post").and_then(Value::as_str))
        .unwrap_or_default()
        .trim()
        .to_owned();
    let title = one_line(post.get("title").and_then(Value::as_str).unwrap_or_default());
    let mut extras = Vec::new();
    // Facebook lists a place twice, with and without its page.
    let mut places = HashSet::new();
    for item in post.get("attachments").and_then(Value::as_array).into_iter().flatten() {
        for data in item.get("data").and_then(Value::as_array).into_iter().flatten() {
            if let Some(m) = data.get("media") {
                extras.push(media_line(drive, media, m, &folder.join("media")?, "media/", true, report)?);
            }
            if let Some(url) = data.pointer("/external_context/url").and_then(Value::as_str) {
                let name = data.pointer("/external_context/name").and_then(Value::as_str).unwrap_or(url);
                extras.push(format!("🔗 {}", link(name, url)));
            }
            if let Some(place) = data.pointer("/place/name").and_then(Value::as_str)
                && places.insert(place.to_owned())
            {
                extras.push(format!("📍 {}", one_line(place)));
            }
            if let Some(event) = data.pointer("/life_event/title").and_then(Value::as_str) {
                extras.push(format!("🎉 {}", one_line(event)));
            }
        }
    }
    let tags: Vec<String> = post
        .get("tags")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(one_line))
        .collect();
    if text.is_empty() && extras.is_empty() && title.is_empty() {
        return Ok(None);
    }
    let mut line = if text.is_empty() { format!("_{title}_") } else { block(&text) };
    if !tags.is_empty() {
        line.push_str(&format!(" — with {}", tags.join(", ")));
    }
    for extra in extras {
        line.push_str(&format!("\n  {extra}"));
    }
    let id = format!("{}|{:016x}", at.timestamp(), naming::stable_hash(format!("{title}\n{text}").as_bytes()));
    Ok(Some((at, id, line)))
}

/// A comment as one history line, with Facebook's sentence about where it was left.
fn comment_line(
    drive: &Drive,
    media: &mut Media<'_>,
    record: &Value,
    folder: &VPath,
    report: &mut Report,
) -> Result<Option<(DateTime<Local>, String, String)>> {
    let comment = record
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find_map(|d| d.get("comment"))
        .cloned()
        .unwrap_or(Value::Null);
    let text = comment.get("comment").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    let time = record.get("timestamp").or_else(|| comment.get("timestamp")).and_then(Value::as_i64);
    let Some(at) = time.and_then(local_time) else { return Ok(None) };
    let mut extras = Vec::new();
    for item in record.get("attachments").and_then(Value::as_array).into_iter().flatten() {
        for data in item.get("data").and_then(Value::as_array).into_iter().flatten() {
            if let Some(m) = data.get("media") {
                extras.push(media_line(drive, media, m, &folder.join("media")?, "media/", true, report)?);
            }
        }
    }
    if text.is_empty() && extras.is_empty() {
        return Ok(None);
    }
    let title = one_line(record.get("title").and_then(Value::as_str).unwrap_or_default());
    let mut line = if text.is_empty() { "_A photo_".to_owned() } else { block(&text) };
    if !title.is_empty() {
        line.push_str(&format!(" — _{title}_"));
    }
    if let Some(group) = comment.get("group").and_then(Value::as_str) {
        line.push_str(&format!(" · in {}", one_line(group)));
    }
    for extra in extras {
        line.push_str(&format!("\n  {extra}"));
    }
    Ok(Some((at, format!("{}|{:016x}", at.timestamp(), naming::stable_hash(text.as_bytes())), line)))
}

/// "📷 [caption](media/123.jpg)" for a photo or video, saving its file into `folder` (linked as
/// `prefix` + its name) when the export has it. Instagram repeats the post's caption on every
/// photo, so it passes `captioned: false`.
pub(crate) fn media_line(
    drive: &Drive,
    media: &mut Media<'_>,
    item: &Value,
    folder: &VPath,
    prefix: &str,
    captioned: bool,
    report: &mut Report,
) -> Result<String> {
    let uri = item.get("uri").and_then(Value::as_str).unwrap_or_default();
    let when = item.get("creation_timestamp").and_then(Value::as_i64);
    let caption = ["description", "title"]
        .iter()
        .filter(|_| captioned)
        .find_map(|k| item.get(*k).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty()));
    let icon = if is_video(uri) { "🎬" } else { "📷" };
    Ok(match media.save(drive, uri, folder, when, report)? {
        Some(saved) => format!("{icon} {}", link(caption.as_deref().unwrap_or(&saved), &format!("{prefix}{saved}"))),
        None if uri.starts_with("http") => format!("{icon} {}", link(caption.as_deref().unwrap_or("a photo"), uri)),
        None => format!("{icon} {} (not in the export)", caption.unwrap_or_else(|| archive::file_name(uri).to_owned())),
    })
}

fn is_video(uri: &str) -> bool {
    let lower = uri.to_lowercase();
    [".mp4", ".mov", ".webm", ".avi", ".m4v"].iter().any(|e| lower.ends_with(e))
}

fn local_time(seconds: i64) -> Option<DateTime<Local>> {
    Local.timestamp_opt(seconds, 0).single()
}

/// Text for a history line: later lines indented so they stay part of the same entry.
pub(crate) fn block(text: &str) -> String {
    text.trim().lines().map(str::trim_end).collect::<Vec<_>>().join("\n  ")
}

// ---------------------------------------------------------------------------------------------
// Meta's mangled text, shared with Instagram.

/// Meta's exports write each byte of UTF-8 text as a character of its own, so `é` arrives as `Ã©`
/// and 😂 as four Latin-1 letters. Puts it back; text that wasn't mangled is returned unchanged.
pub(crate) fn fix_text(text: &str) -> String {
    if text.is_ascii() || text.chars().any(|c| u32::from(c) > 0xFF) {
        return text.to_owned();
    }
    let bytes: Vec<u8> = text.chars().map(|c| c as u8).collect();
    String::from_utf8(bytes).unwrap_or_else(|_| text.to_owned())
}

/// Repairs every string in a Meta file, names of fields included (they're in your language).
pub(crate) fn fix_json(value: &mut Value) {
    match value {
        Value::String(s) => *s = fix_text(s),
        Value::Array(items) => items.iter_mut().for_each(fix_json),
        Value::Object(map) => {
            *map = std::mem::take(map)
                .into_iter()
                .map(|(k, mut v)| {
                    fix_json(&mut v);
                    (fix_text(&k), v)
                })
                .collect();
        }
        _ => {}
    }
}

/// A JSON file from a Meta export, its text repaired.
pub(crate) fn read_meta_json(export: &Archive, name: &str) -> Result<Value> {
    let mut value = export.read_json(name)?;
    fix_json(&mut value);
    Ok(value)
}

// ---------------------------------------------------------------------------------------------
// Messenger and Instagram chats.

/// Every Messenger or Instagram chat in the export (`messages/inbox/<chat>/message_1.json`, its
/// archived, filtered and request folders, and the separate download of end-to-end encrypted
/// chats), filed under `folder` with their photos and files. Returns whether any were found.
pub(crate) fn import_meta_chats(
    drive: &Drive,
    export: &Archive,
    media: &mut Media<'_>,
    chats: &mut Chats<'_>,
    folder: &VPath,
    report: &mut Report,
) -> Result<bool> {
    let Ok(thread_file) = Regex::new(
        r"(?:^|/)messages/(?:inbox|archived_threads|filtered_threads|message_requests|e2ee_cutover)/[^/]+/message_\d+\.json$",
    ) else {
        return Ok(false);
    };
    // A chat can be split over message_1.json, message_2.json… and be in more than one folder.
    let mut threads: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for name in export.matching(|n| thread_file.is_match(n)) {
        threads.entry(archive::file_name(archive::parent(name)).to_owned()).or_default().push(name);
    }
    // The encrypted chats download: `messages/<Name>_<n>.json`, each a whole chat.
    let secure: Vec<&str> = export.matching(|n| {
        archive::file_name(archive::parent(n)) == "messages" && n.ends_with(".json") && !thread_file.is_match(n)
    });
    let mut found = !threads.is_empty();

    for (thread, files) in &threads {
        let mut parts = Vec::new();
        for name in files {
            match read_meta_json(export, name) {
                Ok(part) => parts.push(part),
                Err(e) => report.warnings.push(e.to_string()),
            }
        }
        write_meta_chat(drive, media, chats, folder, &format!("chat {thread}"), &parts, report)?;
    }
    for name in secure {
        let Ok(part) = read_meta_json(export, name) else { continue };
        if part.get("messages").and_then(Value::as_array).is_none()
            || (part.get("threadName").is_none() && part.get("participants").is_none())
        {
            continue;
        }
        found = true;
        let stem = archive::file_name(name).trim_end_matches(".json");
        write_meta_chat(drive, media, chats, folder, &format!("secure chat {stem}"), &[part], report)?;
    }
    Ok(found)
}

fn write_meta_chat(
    drive: &Drive,
    media: &mut Media<'_>,
    chats: &mut Chats<'_>,
    folder: &VPath,
    id: &str,
    parts: &[Value],
    report: &mut Report,
) -> Result<()> {
    let text = |v: &Value, keys: &[&str]| {
        keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str)).map(one_line).filter(|s| !s.is_empty())
    };
    let participants: Vec<String> = parts
        .first()
        .and_then(|p| p.get("participants"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().map(one_line).or_else(|| text(p, &["name"])))
        .collect();
    let title = parts
        .iter()
        .find_map(|p| text(p, &["title", "threadName"]))
        .unwrap_or_else(|| if participants.is_empty() { "Chat".to_owned() } else { participants.join(", ") });
    let raw: Vec<&Value> = parts.iter().flat_map(|p| records(p, &["messages"])).collect();
    if raw.is_empty() {
        return Ok(());
    }
    let chat_folder = chats.folder(id, folder, &title)?;
    let mut messages = BTreeMap::new();
    for m in raw {
        let time = m.get("timestamp_ms").or_else(|| m.get("timestamp")).and_then(Value::as_i64);
        let Some(ms) = time.filter(|t| *t > 0) else { continue };
        // Milliseconds in almost every file; seconds in a few.
        let at = if ms < 100_000_000_000 { ms } else { ms / 1000 };
        let who = text(m, &["sender_name", "senderName"]).unwrap_or_else(|| "Someone".to_owned());
        let body = m.get("content").or_else(|| m.get("text")).and_then(Value::as_str).unwrap_or_default().trim();
        let mut said = Said { at, who, text: String::new(), files: Vec::new(), reply_to: None };
        let mut uris = Vec::new();
        for list in ["photos", "videos", "audio_files", "files", "gifs", "media"] {
            for item in m.get(list).and_then(Value::as_array).into_iter().flatten() {
                uris.extend(item.get("uri").and_then(Value::as_str).map(|u| (u, item.get("creation_timestamp"))));
            }
        }
        if let Some(sticker) = m.pointer("/sticker/uri").and_then(Value::as_str) {
            uris.push((sticker, None));
        }
        for (uri, when) in &uris {
            match media.save(drive, uri, &chat_folder, when.and_then(Value::as_i64), report)? {
                Some(saved) => said.files.push(saved),
                None => said.text.push_str(&format!("\n📎 {} (not in the export)", archive::file_name(uri))),
            }
        }
        let share = m.pointer("/share/link").and_then(Value::as_str);
        if let Some(url) = share {
            let label = m.pointer("/share/share_text").and_then(Value::as_str).map(one_line);
            said.text
                .push_str(&format!("\n🔗 {}", link(label.as_deref().filter(|l| !l.is_empty()).unwrap_or(url), url)));
            if let Some(owner) = m.pointer("/share/original_content_owner").and_then(Value::as_str) {
                said.text.push_str(&format!(" — from @{}", one_line(owner)));
            }
        }
        // "Sarah sent an attachment." says nothing the file or link below it doesn't.
        if !(body.ends_with("sent an attachment.") && (share.is_some() || !uris.is_empty())) {
            said.text.insert_str(0, body);
        }
        said.text = said.text.trim().to_owned();
        if said.text.is_empty() && said.files.is_empty() {
            continue;
        }
        // Messages have no id of their own: the time, who sent it and what it says make one.
        let uri_list: Vec<&str> = uris.iter().map(|(u, _)| *u).collect();
        let fingerprint = format!("{}\n{body}\n{}", said.who, uri_list.join("\n"));
        messages.insert(format!("{ms}|{:016x}", naming::stable_hash(fingerprint.as_bytes())), said);
    }
    let chat =
        Chat { id: id.to_owned(), title, fields: vec![("participants", json!(participants))], note: None, messages };
    chats.write(&chat_folder, chat, report)
}

// ---------------------------------------------------------------------------------------------
// Files an export points to, shared with Instagram and X.

/// The largest photo, video or attachment saved; bigger ones are skipped with a warning.
const MAX_FILE_BYTES: usize = 100 << 20;

/// Finds the files an export's JSON points to (`"uri": "your_instagram_activity/media/1.jpg"`) and
/// saves them into the drive. Those names come from the export: they're only matched against the
/// archive, and made safe before they name anything in the drive.
pub(crate) struct Media<'a> {
    export: &'a Archive,
    by_name: HashMap<String, Vec<&'a str>>,
    /// Where each file went in this import (as the disk compares names), so two files with the
    /// same name don't overwrite each other.
    saved: HashMap<String, &'a str>,
}

impl<'a> Media<'a> {
    pub(crate) fn new(export: &'a Archive) -> Self {
        let mut by_name: HashMap<String, Vec<&'a str>> = HashMap::new();
        for name in export.names() {
            by_name.entry(archive::file_name(name).to_lowercase()).or_default().push(name);
        }
        Self { export, by_name, saved: HashMap::new() }
    }

    /// The file `uri` names: the one whose path ends with it (ignoring case), or else the only file
    /// with its name.
    pub(crate) fn find(&self, uri: &str) -> Option<&'a str> {
        let uri = uri.trim().trim_start_matches('/').to_lowercase();
        if uri.is_empty() || uri.contains("://") {
            return None;
        }
        let candidates = self.by_name.get(archive::file_name(&uri))?;
        let want: Vec<&str> = uri.split('/').collect();
        candidates
            .iter()
            .copied()
            .find(|name| {
                let lower = name.to_lowercase();
                let parts: Vec<&str> = lower.split('/').collect();
                parts.len() >= want.len() && parts[parts.len() - want.len()..] == want[..]
            })
            .or_else(|| (candidates.len() == 1).then(|| candidates[0]))
    }

    /// Saves the file `uri` names into `folder` and returns its name there, or `None` when the
    /// export doesn't have it or it's too large (with a warning).
    pub(crate) fn save(
        &mut self,
        drive: &Drive,
        uri: &str,
        folder: &VPath,
        modified: Option<i64>,
        report: &mut Report,
    ) -> Result<Option<String>> {
        let Some(entry) = self.find(uri) else { return Ok(None) };
        let mut name = naming::sanitize(archive::file_name(entry), 150);
        // A file called "2025.md" (or "2025.MD", or "2026-05.md") would take the place of a year or
        // a month of a chat.
        if is_period_doc(&name) {
            name = format!("file {name}");
        }
        let mut path = folder.join(&name)?;
        // Disks that ignore case see "Photo.JPG" and "photo.jpg" as one file.
        match self.saved.get(&fold(&path.to_string())) {
            Some(from) if *from == entry => return Ok(Some(name)),
            Some(_) => {
                name = format!("{:08x} {name}", naming::stable_hash(entry.as_bytes()) & 0xffff_ffff);
                path = folder.join(&name)?;
            }
            None => {}
        }
        let bytes = self.export.read(entry)?;
        if bytes.len() > MAX_FILE_BYTES {
            report.warnings.push(format!("{}: larger than 100 MB, not saved", archive::file_name(entry)));
            return Ok(None);
        }
        self.saved.insert(fold(&path.to_string()), entry);
        put_file(drive, &path, &bytes, modified, report)?;
        Ok(Some(name))
    }
}

/// A name a chat's own documents use, in any case: "2025.md" (a year) or "2026-05.md" (a month).
fn is_period_doc(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some(stem) = lower.strip_suffix(".md") else { return false };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    match stem.split_once('-') {
        None => stem.len() == 4 && digits(stem),
        Some((year, month)) => year.len() == 4 && month.len() == 2 && digits(year) && digits(month),
    }
}

// ---------------------------------------------------------------------------------------------
// Conversations, shared with Instagram, Slack, Discord and X.

/// A conversation with more messages than this is filed one document per year.
const LONG_CHAT: usize = 1000;

/// One message in a conversation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Said {
    /// Unix seconds.
    pub at: i64,
    pub who: String,
    /// Markdown, possibly several lines.
    pub text: String,
    /// Files saved in the conversation's folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// The message it answers in a thread, when it's a reply (Slack).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
}

/// How a conversation's documents are split.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Split {
    /// One per month in the conversation's folder: `general/2026-05.md`.
    Monthly,
    /// One document (`Sarah Chen.md`), or one per year once it's long (`Family/2025.md`).
    YearlyWhenLong,
}

/// A conversation as read from an export.
pub(crate) struct Chat {
    /// The service's id for it, which doesn't change when it's renamed.
    pub id: String,
    pub title: String,
    /// More header fields (server, participants…).
    pub fields: Vec<(&'static str, Value)>,
    /// A line shown above the messages.
    pub note: Option<String>,
    /// By the service's id for each message.
    pub messages: BTreeMap<String, Said>,
}

/// Files conversations as Markdown, by day. Each keeps its path when it's renamed upstream, and
/// its messages are kept in `.savant/state/` and merged on every import (like the ledger), so an
/// older or partial export never loses what an earlier one brought in.
pub(crate) struct Chats<'a> {
    drive: &'a Drive,
    key: String,
    service: &'static str,
    split: Split,
    state: SourceState,
}

impl<'a> Chats<'a> {
    pub(crate) fn load(drive: &'a Drive, key: String, service: &'static str, split: Split) -> Result<Self> {
        let state = SourceState::load(drive, &key)?;
        Ok(Self { drive, key, service, split, state })
    }

    /// The folder a conversation's files (and its yearly or monthly documents) go in: the one it was
    /// given before, or a new one inside `parent` named `name`.
    pub(crate) fn folder(&mut self, id: &str, parent: &VPath, name: &str) -> Result<VPath> {
        if let Some(path) = self.state.items.get(id).and_then(|item| VPath::parse(&item.path).ok()) {
            return Ok(path);
        }
        let stem = naming::sanitize(name, 120);
        let claimed: HashSet<String> = self
            .state
            .items
            .values()
            .filter_map(|item| VPath::parse(&item.path).ok())
            .filter(|path| path.parent().as_ref() == Some(parent))
            .filter_map(|path| path.name().map(str::to_lowercase))
            .collect();
        let os = self.drive.os_path(parent);
        let mut n = 1;
        let chosen = loop {
            let candidate = if n == 1 { stem.clone() } else { format!("{stem} ({n})") };
            if !claimed.contains(&candidate.to_lowercase())
                && !os.join(&candidate).exists()
                && !os.join(format!("{candidate}.md")).exists()
            {
                break candidate;
            }
            n += 1;
        };
        let path = parent.join(&chosen)?;
        let item = ItemState { path: path.to_string(), version: None };
        self.state.record(self.drive, &self.key, id.to_owned(), item)?;
        Ok(path)
    }

    /// Merges a conversation with what earlier imports brought in and writes its documents.
    /// `folder` is the one `folder` gave it.
    pub(crate) fn write(&mut self, folder: &VPath, chat: Chat, report: &mut Report) -> Result<()> {
        let hash = naming::stable_hash(format!("{}\n{}", self.key, chat.id).as_bytes());
        let store = self.drive.state_dir().join(format!("chat {hash:016x}.json"));
        let saved = fs::read_to_string(&store).ok();
        let mut all: BTreeMap<String, Said> =
            saved.as_deref().and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
        all.extend(chat.messages);
        if all.is_empty() {
            return Ok(());
        }
        let json = serde_json::to_string(&all).map_err(|e| Error::Import(e.to_string()))?;
        if saved.as_deref() != Some(json.as_str()) {
            self.drive.ensure_open()?;
            crate::drive::write_atomic(&store, json.as_bytes())?;
        }

        // How it's split is decided the first time and kept, so its documents never move.
        let decided = self.state.items.get(&chat.id).and_then(|i| i.version.clone());
        let layout = match decided {
            Some(layout) => layout,
            None => {
                let layout = match self.split {
                    Split::Monthly => "monthly",
                    Split::YearlyWhenLong if all.len() > LONG_CHAT => "yearly",
                    Split::YearlyWhenLong => "single",
                };
                let item = ItemState { path: folder.to_string(), version: Some(layout.to_owned()) };
                self.state.record(self.drive, &self.key, chat.id.clone(), item)?;
                layout.to_owned()
            }
        };

        // Replies sit under the message that started their thread when it's here.
        let starts_thread = |id: &str| all.get(id).is_some_and(|s| s.reply_to.as_deref().is_none_or(|p| p == id));
        let mut replies: HashMap<&str, Vec<(&String, &Said)>> = HashMap::new();
        let mut top = Vec::new();
        for (id, said) in &all {
            match said.reply_to.as_deref().filter(|p| *p != id.as_str() && starts_thread(p)) {
                Some(parent) => replies.entry(parent).or_default().push((id, said)),
                None => top.push((id, said)),
            }
        }
        top.sort_by(|a, b| a.1.at.cmp(&b.1.at).then_with(|| a.0.cmp(b.0)));
        for list in replies.values_mut() {
            list.sort_by(|a, b| a.1.at.cmp(&b.1.at).then_with(|| a.0.cmp(b.0)));
        }
        let mut periods: BTreeMap<String, Vec<(&String, &Said)>> = BTreeMap::new();
        for (id, said) in top {
            let Some(at) = Local.timestamp_opt(said.at, 0).single() else { continue };
            let period = match layout.as_str() {
                "monthly" => format!("{:04}-{:02}", at.year(), at.month()),
                "yearly" => format!("{:04}", at.year()),
                _ => String::new(),
            };
            periods.entry(period).or_default().push((id, said));
        }

        let name = folder.name().unwrap_or("chat");
        // A single document links to its files in the folder beside it.
        let files_prefix = if layout == "single" { format!("{name}/") } else { String::new() };
        let day_format = if layout == "monthly" { "%A %-d %B" } else { "%A %-d %B %Y" };
        for (period, messages) in periods {
            let mut body = String::new();
            if let Some(note) = &chat.note {
                body.push_str(&format!("_{note}_\n\n"));
            }
            let (mut day, mut count, mut last) = (String::new(), 0, i64::MIN);
            for (id, said) in messages {
                let Some(at) = Local.timestamp_opt(said.at, 0).single() else { continue };
                let this_day = at.format(day_format).to_string();
                if this_day != day {
                    body.push_str(&format!("{}## {this_day}\n\n", if day.is_empty() { "" } else { "\n" }));
                    day = this_day;
                }
                let orphan = said.reply_to.as_deref().is_some_and(|p| p != id.as_str());
                body.push_str(&said_line(said, &at.format("%H:%M").to_string(), "", &files_prefix, orphan));
                (count, last) = (count + 1, last.max(said.at));
                for (_, reply) in replies.get(id.as_str()).into_iter().flatten() {
                    let Some(when) = Local.timestamp_opt(reply.at, 0).single() else { continue };
                    let shown = if when.date_naive() == at.date_naive() { "%H:%M" } else { "%-d %b %H:%M" };
                    body.push_str(&said_line(reply, &when.format(shown).to_string(), "  ", &files_prefix, false));
                    (count, last) = (count + 1, last.max(reply.at));
                }
            }
            let mut fields = vec![("service", Value::from(self.service)), ("conversation", chat.title.clone().into())];
            let (path, title) = match layout.as_str() {
                "monthly" => {
                    fields.push(("month", period.clone().into()));
                    (folder.join(&format!("{period}.md"))?, format!("{} — {}", chat.title, month_name(&period)))
                }
                "yearly" => {
                    fields.push(("year", period.clone().into()));
                    (folder.join(&format!("{period}.md"))?, format!("{} — {period}", chat.title))
                }
                _ => {
                    let parent = folder.parent().unwrap_or_else(VPath::root);
                    (parent.join(&format!("{name}.md"))?, chat.title.clone())
                }
            };
            fields.push(("messages", json!(count)));
            fields.extend(chat.fields.iter().cloned());
            let doc = Doc { fields, title, body };
            put_doc(self.drive, &path, &doc, (last != i64::MIN).then_some(last), report)?;
        }
        Ok(())
    }

    pub(crate) fn save(self) -> Result<()> {
        if self.state.items.is_empty() {
            return Ok(());
        }
        self.state.save(self.drive, &self.key)
    }
}

/// "- 09:14 · **Sarah**: text", with later lines and files indented under it.
fn said_line(said: &Said, when: &str, indent: &str, files_prefix: &str, orphan: bool) -> String {
    let mut out = format!("{indent}- {when} · **{}**", one_line(&said.who));
    if orphan {
        out.push_str(" (in a thread)");
    }
    let mut lines = said.text.trim().lines();
    if let Some(first) = lines.next().filter(|l| !l.trim().is_empty()) {
        out.push_str(&format!(": {}", first.trim_end()));
    }
    for line in lines {
        if line.trim().is_empty() {
            out.push('\n');
        } else {
            out.push_str(&format!("\n{indent}  {}", line.trim_end()));
        }
    }
    for file in &said.files {
        out.push_str(&format!("\n{indent}  📎 {}", link(file, &format!("{files_prefix}{file}"))));
    }
    out.push('\n');
    out
}

/// "2026-05" → "May 2026".
fn month_name(month: &str) -> String {
    let (year, number) = month.split_once('-').unwrap_or((month, "01"));
    chrono::NaiveDate::from_ymd_opt(year.parse().unwrap_or(1970), number.parse().unwrap_or(1), 1)
        .map(|d| d.format("%B %Y").to_string())
        .unwrap_or_else(|| month.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mangled_accents_and_emoji_are_repaired() {
        // What the export holds for "Café crème 😂" and "Привет".
        assert_eq!(fix_text("Caf\u{c3}\u{a9} cr\u{c3}\u{a8}me \u{f0}\u{9f}\u{98}\u{82}"), "Café crème 😂");
        assert_eq!(fix_text("\u{d0}\u{9f}\u{d1}\u{80}\u{d0}\u{b8}\u{d0}\u{b2}\u{d0}\u{b5}\u{d1}\u{82}"), "Привет");
        // Text that's already right, and Latin-1 that isn't UTF-8 bytes, stay as they are.
        assert_eq!(fix_text("plain"), "plain");
        assert_eq!(fix_text("déjà 😂"), "déjà 😂");
        assert_eq!(fix_text("caf\u{e9}"), "café");

        let mut file = json!({ "title": "Caf\u{c3}\u{a9}", "Commentaire \u{c3}\u{a9}crit": [{ "content": "\u{e2}\u{9c}\u{8a}" }] });
        fix_json(&mut file);
        assert_eq!(file, json!({ "title": "Café", "Commentaire écrit": [{ "content": "✊" }] }));
    }

    #[test]
    fn a_file_is_found_by_the_end_of_its_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("facebook-alex");
        for rel in ["your_facebook_activity/posts/media/a/1.jpg", "your_facebook_activity/posts/media/b/1.jpg"] {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(path, rel).expect("write");
        }
        let export = Archive::open(&root).expect("open");
        let media = Media::new(&export);
        let wanted = "your_facebook_activity/posts/media/b/1.jpg";
        assert_eq!(media.find(wanted), Some(wanted));
        assert_eq!(media.find("posts/media/c/1.jpg"), None, "two files share the name: no guessing");
        assert_eq!(media.find("https://example.com/1.jpg"), None);
    }

    #[test]
    fn thread_replies_sit_under_their_message_and_strays_are_marked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        let parent = VPath::parse("/work/slack/acme").expect("path");
        let mut chats = Chats::load(&drive, "test".into(), "Slack", Split::Monthly).expect("load");
        let folder = chats.folder("C1", &parent, "general").expect("folder");
        let noon = Local.with_ymd_and_hms(2026, 5, 12, 12, 0, 0).single().expect("time").timestamp();
        let said = |at: i64, who: &str, text: &str, reply_to: Option<&str>| Said {
            at,
            who: who.into(),
            text: text.into(),
            files: Vec::new(),
            reply_to: reply_to.map(str::to_owned),
        };
        let messages = BTreeMap::from([
            ("1".to_owned(), said(noon, "Sarah", "Ship it?", Some("1"))),
            ("2".to_owned(), said(noon + 60, "Alex", "Lunch", None)),
            ("3".to_owned(), said(noon + 120, "Alex", "Yes!\nTonight.", Some("1"))),
            ("4".to_owned(), said(noon + 180, "Bo", "Agreed", Some("0"))),
        ]);
        let chat = Chat { id: "C1".into(), title: "#general".into(), fields: Vec::new(), note: None, messages };
        let mut report = Report::default();
        chats.write(&folder, chat, &mut report).expect("write");
        let text = fs::read_to_string(drive.os_path(&folder.join("2026-05.md").expect("p"))).expect("read");
        assert!(text.contains("# #general — May 2026"), "{text}");
        assert!(
            text.contains(
                "- 12:00 · **Sarah**: Ship it?\n  - 12:02 · **Alex**: Yes!\n    Tonight.\n- 12:01 · **Alex**: Lunch\n"
            ),
            "{text}"
        );
        assert!(text.contains("- 12:03 · **Bo** (in a thread): Agreed"), "{text}");
    }
}
