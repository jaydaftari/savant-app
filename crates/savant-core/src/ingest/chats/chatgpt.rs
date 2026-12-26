//! ChatGPT, from Settings → Data controls → Export data: a .zip with every conversation in
//! `conversations.json` and the account in `user.json`. Since 2026, longer histories are split
//! into `conversations-000.json`, `conversations-001.json`… (100 conversations each), listed in
//! `export_manifest.json`; every part is read, and a part picked on its own says the others should
//! be imported too.
//!
//! Conversations are trees (edits and regenerations make branches); the branch you were on
//! (`current_node`) is filed. What's kept: what you wrote or said (voice chats are transcribed),
//! ChatGPT's replies with the pages they cited listed as sources, pictures (what you uploaded and
//! what ChatGPT made) saved into the account's `images` folder and shown as "[image: <its path>]"
//! (or "[image]" when the export doesn't have it), and what ChatGPT did along the way as short lines in italics (searched the web, saved a memory, ran
//! code, wrote a canvas). Its reasoning ("Thought for 5 seconds") is left out: it's ChatGPT
//! working, not what it told you, and the reply that follows carries the substance.

use std::collections::HashSet;
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::Value;

use super::{
    AccountFiles, Node, Places, Sources, attached_line, fenced, file_all, first_names, join_pieces, language_of,
    name_list, newest_branch, newest_copies, numbered_part,
};
use crate::connectors::{CHATGPT, Target};
use crate::ingest::Report;
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{MARK, link, mark, one_line, replace_marks};
use crate::ingest::grok::{Conversation, title_or_default};
use crate::ingest::whatsapp::Attachments;
use crate::{Drive, Error, Result};

/// Split exports number their parts from 000; a bigger number is a file named another way
/// (`conversations-20260915.json`), not a part.
const MOST_PARTS: u32 = 9999;

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut report = Report::default();
    let mut files = export.matching(is_conversations_file);
    files.sort_unstable();
    let accounts = AccountFiles::read(export, "user.json", user);
    let mut conversations = Vec::new();
    let mut unreadable = 0;
    let mut recognised = false;
    let mut looks_like = None;
    let mut first_error = None;
    for name in &files {
        let json = match export.read_json(name) {
            Ok(json) => json,
            Err(e) => {
                report.warnings.push(e.to_string());
                first_error.get_or_insert(e);
                continue;
            }
        };
        let Some(list) = json.as_array() else { continue };
        if !list.is_empty() && !list.iter().any(is_chatgpt) {
            looks_like = looks_like.or_else(|| other_service(list));
            continue;
        }
        recognised = true;
        // Filed under the account of the export it's in (two accounts' exports can be in one folder).
        let email = accounts.email(name, None);
        for raw in list {
            match parse_conversation(raw) {
                Some(c) => conversations.push((c, email.clone())),
                None => unreadable += 1,
            }
        }
    }
    if !recognised {
        return Err(match (first_error, looks_like) {
            (Some(e), None) => e,
            (_, looks_like) => not_chatgpt(export, looks_like),
        });
    }
    if let Some(warning) = missing_parts(export, &files) {
        report.warnings.insert(0, warning);
    }
    if unreadable > 0 {
        report.warnings.push(format!("{unreadable} conversations couldn't be read and were skipped"));
    }

    let mut conversations = newest_copies(conversations);
    let items = conversations.iter().map(|(c, email)| (Some(c.id.as_str()), email.as_deref()));
    let places = Places::new(drive, target, &CHATGPT, items)?;
    save_images(drive, export, &places, &mut conversations, &mut report)?;
    file_all(drive, &places, &CHATGPT, conversations, &mut report)?;
    Ok(report)
}

/// A picture in a message: a mark naming its file in the export (`file-service://file-5CKE…` or
/// `sediment://file_0000…`), or "[image]" when it names none.
fn image_mark(part: &Value) -> String {
    part.get("asset_pointer")
        .and_then(Value::as_str)
        .and_then(|pointer| pointer.split_once("://"))
        .filter(|(_, id)| !id.contains('/'))
        .and_then(|(_, id)| mark(id))
        .unwrap_or_else(|| "[image]".to_owned())
}

/// The export's file for a picture: named by its id, then "-" and more, or an extension.
fn exported_file<'a>(names: &[&'a str], id: &str) -> Option<&'a str> {
    names.iter().copied().find(|name| {
        archive::file_name(name).strip_prefix(id).is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '.']))
    })
}

/// Saves the pictures conversations show (what you uploaded, what ChatGPT made) that the export
/// has into the account's `images` folder, where they're searchable like any file (text in them
/// read, photo search when it's on), and writes each as "[image: <its path>]"; one the export
/// doesn't have stays "[image]".
fn save_images(
    drive: &Drive,
    export: &Archive,
    places: &Places,
    conversations: &mut [(Conversation, Option<String>)],
    report: &mut Report,
) -> Result<()> {
    let names: Vec<&str> = export.names().collect();
    let mut files = Attachments::new(export);
    let mut saved = Report::default();
    for (conversation, email) in conversations.iter_mut() {
        if !conversation.messages.iter().any(|(_, _, text)| text.contains(MARK)) {
            continue;
        }
        let (base, _) = places.of(Some(&conversation.id), email.as_deref(), CHATGPT.id);
        let folder = base.join("images")?;
        let at = conversation.created.map(|t| t.timestamp());
        for (_, _, text) in &mut conversation.messages {
            *text = replace_marks(text, |id| {
                let name = match exported_file(&names, id) {
                    Some(entry) => files.save(drive, entry, &folder, at, &mut saved)?,
                    None => None,
                };
                Ok(match name.and_then(|name| folder.join(&name).ok()) {
                    Some(path) => format!("[image: {path}]"),
                    None => "[image]".to_owned(),
                })
            })?;
        }
    }
    let new = saved.added + saved.updated;
    if new > 0 {
        report.info.push(format!("Saved {new} picture{} from the conversations.", if new == 1 { "" } else { "s" }));
    }
    report.warnings.extend(saved.warnings);
    report.texts_extracted += saved.texts_extracted;
    report.photos_indexed += saved.photos_indexed;
    report.bytes_written += saved.bytes_written;
    Ok(())
}

/// The account in `user.json`, as (id, email).
fn user(json: &Value) -> Vec<(Option<String>, String)> {
    let email = json.get("email").and_then(Value::as_str).map(str::trim).filter(|e| !e.is_empty());
    let id = json.get("id").and_then(Value::as_str).map(str::to_owned);
    email.map(|e| (id, e.to_owned())).into_iter().collect()
}

/// `conversations.json`, or one of its parts (`conversations-003.json`). Given the lowercased path.
fn is_conversations_file(name: &str) -> bool {
    archive::file_name(name) == "conversations.json" || numbered_part(name, "conversations-", ".json").is_some()
}

/// A ChatGPT conversation is a `mapping` of message nodes. DeepSeek's look alike but are made of
/// `fragments`.
fn is_chatgpt(raw: &Value) -> bool {
    raw.get("mapping").and_then(Value::as_object).is_some_and(|mapping| {
        raw.get("inserted_at").is_none() && !mapping.values().any(|n| n.pointer("/message/fragments").is_some())
    })
}

fn other_service(list: &[Value]) -> Option<&'static str> {
    if list.iter().any(|c| c.get("chat_messages").is_some()) {
        Some("Claude")
    } else if list.iter().any(|c| c.get("mapping").is_some()) {
        Some("DeepSeek")
    } else {
        None
    }
}

fn not_chatgpt(export: &Archive, looks_like: Option<&str>) -> Error {
    if let Some(service) = looks_like {
        return Error::Import(format!("this looks like a {service} export, not ChatGPT's: import it with {service}"));
    }
    if !export.matching(|n| archive::file_name(n) == "export_manifest.json").is_empty() {
        return Error::Import(
            "export_manifest.json only lists the files in your ChatGPT export: pick the folder it's in, or the .zip, \
             so every conversations file comes in"
                .into(),
        );
    }
    Error::Import(
        "this doesn't look like a ChatGPT export: pick the .zip ChatGPT emails you, or the folder it unzips to \
         (it has conversations.json, or conversations-000.json and more, in it)"
            .into(),
    )
}

/// A warning when some parts of a split export weren't picked. The manifest lists every part;
/// without it, a part picked on its own or gaps in the numbering give it away.
fn missing_parts(export: &Archive, files: &[&str]) -> Option<String> {
    let present: HashSet<String> = files.iter().map(|n| archive::file_name(n).to_lowercase()).collect();
    let listed: Option<Vec<String>> = export
        .matching(|n| archive::file_name(n) == "export_manifest.json")
        .first()
        .and_then(|n| export.read_json(n).ok())
        .and_then(|m| {
            let files = m.get("logical_files")?.get("conversations.json")?.get("files")?.as_array()?.clone();
            Some(files.iter().filter_map(Value::as_str).map(|f| archive::file_name(f).to_owned()).collect())
        });
    if let Some(listed) = listed {
        let missing: Vec<String> = listed.iter().filter(|f| !present.contains(&f.to_lowercase())).cloned().collect();
        return (!missing.is_empty()).then(|| {
            format!(
                "Your ChatGPT export has {} conversation files and {} of them weren't found ({}). Pick the folder or \
                 the .zip with all of them so every conversation comes in.",
                listed.len(),
                missing.len(),
                name_list(&missing)
            )
        });
    }
    let numbers: HashSet<u32> =
        files.iter().filter_map(|n| numbered_part(n, "conversations-", ".json")).filter(|n| *n <= MOST_PARTS).collect();
    let max = numbers.iter().copied().max()?;
    if export.names().count() == 1 {
        return Some(format!(
            "{} is one part of a ChatGPT export that comes in several (conversations-000.json, conversations-001.json…). \
             Import the other parts too: pick the folder or the .zip it came in.",
            archive::file_name(files[0])
        ));
    }
    let missing = max as usize + 1 - numbers.len();
    let first: Vec<String> =
        (0..=max).filter(|i| !numbers.contains(i)).take(4).map(|i| format!("conversations-{i:03}.json")).collect();
    (missing > 0).then(|| {
        format!(
            "Some parts of your ChatGPT export weren't found ({}). Pick the folder or the .zip with all of them so \
             every conversation comes in.",
            first_names(&first, missing)
        )
    })
}

fn from_epoch(v: &Value) -> Option<DateTime<Utc>> {
    v.as_f64().and_then(|secs| DateTime::from_timestamp(secs.trunc() as i64, 0))
}

fn parse_conversation(raw: &Value) -> Option<Conversation> {
    let mapping = raw.get("mapping")?.as_object()?;
    let id = ["conversation_id", "id"]
        .iter()
        .find_map(|k| raw.get(*k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()))?
        .to_owned();
    let mut turns: Vec<Turn> = Vec::new();
    for node in branch(raw, mapping) {
        let Some(message) = node.get("message").filter(|m| m.is_object()) else { continue };
        let Some(piece) = read_message(message) else { continue };
        let at = message.get("create_time").and_then(from_epoch);
        match turns.last_mut() {
            Some(turn) if turn.you == piece.you => {
                turn.at = turn.at.or(at);
                turn.pieces.push(piece.text);
                turn.sources.extend(piece.sources);
            }
            _ => turns.push(Turn { you: piece.you, at, pieces: vec![piece.text], sources: piece.sources }),
        }
    }
    Some(Conversation {
        id,
        title: title_or_default(raw.get("title").and_then(Value::as_str)),
        created: raw.get("create_time").and_then(from_epoch),
        updated: raw.get("update_time").and_then(from_epoch),
        messages: turns.into_iter().filter_map(Turn::finish).collect(),
    })
}

/// The nodes of the conversation as last seen: the path from `current_node` back to the root.
/// Without a `current_node`, the branch added to last.
fn branch<'a>(raw: &Value, mapping: &'a serde_json::Map<String, Value>) -> Vec<&'a Value> {
    let current = raw.get("current_node").and_then(Value::as_str).filter(|id| mapping.contains_key(*id));
    let Some(current) = current else {
        let nodes: Vec<(&String, &Value)> = mapping.iter().collect();
        let tree: Vec<Node<'_>> = nodes
            .iter()
            .map(|(key, node)| Node {
                id: Some(key.as_str()),
                parent: node.get("parent").and_then(Value::as_str),
                at: node.pointer("/message/create_time").and_then(from_epoch),
            })
            .collect();
        return newest_branch(&tree, false).into_iter().map(|i| nodes[i].1).collect();
    };
    let mut seen = HashSet::new();
    let mut chain = Vec::new();
    let mut next = Some(current);
    while let Some(id) = next {
        if !seen.insert(id) {
            break; // a malformed export with a cycle
        }
        let Some(node) = mapping.get(id) else { break };
        chain.push(node);
        next = node.get("parent").and_then(Value::as_str);
    }
    chain.reverse();
    chain
}

/// One person's turn: what you said, or everything ChatGPT did and said until you spoke again.
struct Turn {
    you: bool,
    at: Option<DateTime<Utc>>,
    pieces: Vec<String>,
    sources: Sources,
}

impl Turn {
    fn finish(self) -> Option<(String, Option<DateTime<Utc>>, String)> {
        let mut text = join_pieces(&self.pieces);
        if text.is_empty() {
            return None;
        }
        if !self.you
            && let Some(sources) = self.sources.render()
        {
            text.push_str("\n\n");
            text.push_str(&sources);
        }
        Some(((if self.you { "You" } else { "ChatGPT" }).to_owned(), self.at, text))
    }
}

/// What one message adds to the conversation.
struct Piece {
    you: bool,
    text: String,
    sources: Sources,
}

impl Piece {
    fn chatgpt(text: String) -> Self {
        Self { you: false, text, sources: Sources::default() }
    }
}

fn read_message(message: &Value) -> Option<Piece> {
    if message.pointer("/metadata/is_visually_hidden_from_conversation").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let content = message.get("content")?;
    let kind = content.get("content_type").and_then(Value::as_str).unwrap_or("text");
    let recipient = message.get("recipient").and_then(Value::as_str).unwrap_or("all");
    match message.pointer("/author/role").and_then(Value::as_str)? {
        // Your custom instructions (`user_editable_context`) aren't part of the conversation.
        "user" if matches!(kind, "text" | "multimodal_text") => {
            let names: Vec<String> = message
                .pointer("/metadata/attachments")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|a| !a.get("mime_type").and_then(Value::as_str).is_some_and(|m| m.starts_with("image/")))
                .filter_map(|a| a.get("name").and_then(Value::as_str).map(str::to_owned))
                .collect();
            let pieces = [parts_text(content, true), attached_line(&names).unwrap_or_default()];
            Some(Piece { you: true, text: join_pieces(&pieces), sources: Sources::default() })
        }
        "assistant" if recipient == "all" => {
            let text = match kind {
                "text" | "multimodal_text" => parts_text(content, false),
                "code" => {
                    let language = content.get("language").and_then(Value::as_str).unwrap_or_default();
                    let code = content.get("text").and_then(Value::as_str).unwrap_or_default();
                    if code.trim().is_empty() { String::new() } else { fenced(language_of(language), code) }
                }
                // `thoughts`, `reasoning_recap` and memory context: ChatGPT working, not talking.
                _ => return None,
            };
            Some(Piece { you: false, text, sources: cited(message) })
        }
        "assistant" => tool_call(recipient, content).map(Piece::chatgpt),
        "tool" => tool_output(kind, content),
        _ => None,
    }
}

/// The text of a message's `parts` (`yours`, or ChatGPT's): text, voice transcribed, pictures as
/// "[image]". The audio itself and the video of a voice chat aren't in the export.
fn parts_text(content: &Value, yours: bool) -> String {
    let mut out = Vec::new();
    for part in content.get("parts").and_then(Value::as_array).into_iter().flatten() {
        match part {
            Value::String(text) => out.push(clean_citations(text, yours)),
            Value::Object(_) => match part.get("content_type").and_then(Value::as_str) {
                Some("audio_transcription") => {
                    out.push(clean_citations(part.get("text").and_then(Value::as_str).unwrap_or_default(), yours));
                }
                Some("image_asset_pointer") => out.push(image_mark(part)),
                _ => {}
            },
            _ => {}
        }
    }
    let text = join_pieces(&out);
    if text.is_empty() {
        return content.get("text").and_then(Value::as_str).map(|t| clean_citations(t, yours)).unwrap_or_default();
    }
    text
}

/// The web pages a reply cited (`content_references` now, `citations` in older exports).
fn cited(message: &Value) -> Sources {
    let mut sources = Sources::default();
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    for reference in message.pointer("/metadata/content_references").and_then(Value::as_array).into_iter().flatten() {
        let list = match reference.get("type").and_then(Value::as_str) {
            Some("grouped_webpages" | "grouped_webpages_model_predicted_fallback") => reference.get("items"),
            Some("sources_footnote") => reference.get("sources"),
            _ => None,
        };
        for page in list.and_then(Value::as_array).into_iter().flatten() {
            sources.add(&text(page, "title"), &text(page, "url"));
        }
    }
    for citation in message.pointer("/metadata/citations").and_then(Value::as_array).into_iter().flatten() {
        if let Some(page) = citation.get("metadata") {
            sources.add(&text(page, "title"), &text(page, "url"));
        }
    }
    sources
}

/// A message ChatGPT sent to one of its tools, as a short line in italics (or the code or canvas
/// it wrote), never as if it were its reply. Tools it uses to find its way around (opening
/// pages, searching your files) are left out.
fn tool_call(recipient: &str, content: &Value) -> Option<String> {
    let raw = content
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            let parts = content.get("parts")?.as_array()?;
            Some(parts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"))
        })
        .unwrap_or_default();
    let raw = raw.trim();
    let json: Option<Value> = serde_json::from_str(raw).ok();
    let field =
        |k: &str| json.as_ref().and_then(|j| j.get(k)).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let name = recipient.trim().to_ascii_lowercase();
    let is = |tool: &str| name == tool || name.starts_with(&format!("{tool}."));
    if is("bio") || is("memory") {
        let memo = field("content").unwrap_or(raw);
        return (!memo.is_empty()).then(|| format!("*Saved to memory: {}*", shorten(&one_line(memo), 300)));
    }
    if is("web") || is("browser") || is("search") {
        let queries = search_queries(json.as_ref(), raw);
        return (!queries.is_empty()).then(|| format!("*Searched the web: {}*", queries.join("; ")));
    }
    if is("python") {
        return (!raw.is_empty()).then(|| format!("*Ran code:*\n\n{}", fenced("python", raw)));
    }
    if is("dalle") || name.contains("text2im") || name.starts_with("image_gen") || name == "t2uay3k.sj1i4kz" {
        return Some(match field("prompt") {
            Some(prompt) => format!("*Made an image: {}*", shorten(&one_line(prompt), 500)),
            None => "*Made an image*".to_owned(),
        });
    }
    if name == "canmore.create_textdoc" {
        let body = field("content")?;
        let title = field("name").unwrap_or("Untitled");
        let language = language_of(field("type").unwrap_or("document"));
        return Some(format!("**Canvas: {}**\n\n{}", one_line(title), fenced(language, body)));
    }
    if name == "canmore.update_textdoc" {
        let updates = json.as_ref().and_then(|j| j.get("updates")).and_then(Value::as_array);
        let rewrite = updates.into_iter().flatten().find_map(|u| {
            let whole = u.get("pattern").and_then(Value::as_str).is_some_and(|p| p.trim() == ".*");
            u.get("replacement").and_then(Value::as_str).filter(|_| whole)
        });
        return Some(match rewrite {
            Some(text) => format!("**Canvas, rewritten**\n\n{}", fenced("", text)),
            None => "*Edited the canvas*".to_owned(),
        });
    }
    None
}

static SEARCH_CALL: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r#"\bsearch\(\s*"((?:[^"\\]|\\.)*)""#).ok());

/// What ChatGPT searched for: `{"search_query": [{"q": …}]}` now, `search("…")` before.
fn search_queries(json: Option<&Value>, raw: &str) -> Vec<String> {
    let mut queries = Vec::new();
    if let Some(json) = json {
        for key in ["search_query", "queries"] {
            for q in json.get(key).and_then(Value::as_array).into_iter().flatten() {
                if let Some(q) = q.as_str().or_else(|| q.get("q").and_then(Value::as_str)) {
                    queries.push(one_line(q));
                }
            }
        }
        for key in ["query", "q"] {
            if let Some(q) = json.get(key).and_then(Value::as_str) {
                queries.push(one_line(q));
            }
        }
    } else if let Some(re) = SEARCH_CALL.as_ref() {
        queries.extend(re.captures_iter(raw).map(|c| one_line(&c[1].replace("\\\"", "\""))));
    }
    queries.retain(|q| !q.is_empty());
    queries
}

/// What one of ChatGPT's tools sent back: the output of code it ran (shortened), pictures it
/// made, and the pages it quoted (kept as the reply's sources).
fn tool_output(kind: &str, content: &Value) -> Option<Piece> {
    match kind {
        "execution_output" => {
            let output = content.get("text").and_then(Value::as_str).unwrap_or_default().trim();
            (!output.is_empty()).then(|| Piece::chatgpt(format!("Output:\n\n{}", fenced("", &shorten(output, 2000)))))
        }
        "multimodal_text" => {
            let images: Vec<String> = content
                .get("parts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|p| p.get("content_type").and_then(Value::as_str) == Some("image_asset_pointer"))
                .map(image_mark)
                .collect();
            (!images.is_empty()).then(|| Piece::chatgpt(images.join("\n\n")))
        }
        "tether_quote" => {
            let text = |k: &str| content.get(k).and_then(Value::as_str).unwrap_or_default();
            let mut piece = Piece::chatgpt(String::new());
            let title = if text("title").trim().is_empty() { text("domain") } else { text("title") };
            piece.sources.add(title, text("url"));
            Some(piece)
        }
        _ => None,
    }
}

fn shorten(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((cut, _)) => format!("{}…", text[..cut].trim_end()),
        None => text.to_owned(),
    }
}

/// ChatGPT's private-use marks: `\u{e200}kind\u{e202}…\u{e201}` wraps a reference, and
/// `\u{e203}…\u{e204}` the words a citation is about.
fn is_mark(c: char) -> bool {
    ('\u{e200}'..='\u{e2ff}').contains(&c)
}

static OLD_CITATION: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"【\d+(?::\d+)?†[^】\n]{0,200}】").ok());
/// `[Title](turn0search0)`: a link to a search result, which only works inside ChatGPT.
static RESULT_LINK: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\[([^\]\n]*)\]\(turn\d+[a-z]+\d+\)").ok());
static BARE_MARKER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?:(?:file)?cite|navlist|i)?(?:turn\d+(?:search|news|file|image|view|fetch|product|video|forecast|finance|sports|businesses|calc)\d+(?:L\d+(?:-L\d+)?)?)+",
    )
    .ok()
});

/// Text without ChatGPT's citation markers (`citeturn0search0` and the like, wrapped in
/// private-use characters you don't see in ChatGPT): citations are dropped (the pages are listed
/// as sources), and names, links and titles it marked up are kept as plain text. Only whole
/// markers are taken out of what you wrote (`yours`), so a private-use character you typed (an
/// icon font's) stays; ChatGPT's replies also lose its older citation styles and, once they have
/// markers, its other marks.
fn clean_citations(text: &str, yours: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut marked = false;
    let mut rest = text;
    while let Some(start) = rest.find('\u{e200}') {
        out.push_str(&rest[..start]);
        let after = &rest[start + '\u{e200}'.len_utf8()..];
        match marker_end(after) {
            Some(end) => {
                marked = true;
                out.push_str(&marker_text(&after[..end]));
                rest = after[end..].strip_prefix('\u{e201}').unwrap_or(&after[end..]);
            }
            None => {
                out.push('\u{e200}');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    if yours {
        return out;
    }
    if marked {
        out.retain(|c| !is_mark(c));
    }
    if let Some(re) = OLD_CITATION.as_ref()
        && out.contains('【')
    {
        out = re.replace_all(&out, "").into_owned();
    }
    if let Some(re) = RESULT_LINK.as_ref()
        && out.contains("](turn")
    {
        out = re.replace_all(&out, "$1").into_owned();
    }
    if !marked
        && out.contains("turn")
        && let Some(re) = BARE_MARKER.as_ref()
    {
        out = re.replace_all(&out, "").into_owned();
    }
    out
}

/// The kinds of markers ChatGPT writes.
const MARKER_KINDS: &[&str] = &[
    "cite", "filecite", "navlist", "i", "image", "image_group", "entity", "product", "product_entity", "products",
    "url", "link_title", "video", "businesses_map", "forecast", "finance", "sports",
];

/// Where a marker that starts just before `after` (at `\u{e200}`) ends: it has a kind (`cite`,
/// `entity`…), then its fields after separators, and a closing mark on the same line (or, when
/// it's malformed, any other mark but the separator). One of the known kinds cut off before its
/// closing mark ends with the line. None when it isn't a marker.
fn marker_end(after: &str) -> Option<usize> {
    let kind = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(after.len());
    let rest = &after[kind..];
    if kind == 0 || !rest.starts_with(is_mark) {
        return None;
    }
    match rest.char_indices().find(|&(_, c)| c == '\n' || (is_mark(c) && c != '\u{e202}')) {
        Some((end, c)) if c != '\n' => Some(kind + end),
        line_end if MARKER_KINDS.contains(&&after[..kind]) && rest.starts_with('\u{e202}') => {
            Some(kind + line_end.map_or(rest.len(), |(end, _)| end))
        }
        _ => None,
    }
}

/// What a marker shows in ChatGPT: an entity or product's name, a link, a video's title. Citations,
/// image carousels and the like show nothing here.
fn marker_text(body: &str) -> String {
    let mut fields = body.split('\u{e202}');
    let kind = fields.next().unwrap_or_default().trim();
    let rest: Vec<&str> = fields.map(str::trim).collect();
    match kind {
        // `["software", "Notion", 0]`, `["turn0product1", "Handler Punching Bag"]`
        "entity" | "product" | "product_entity" => rest
            .first()
            .and_then(|list| serde_json::from_str::<Value>(list).ok())
            .and_then(|v| v.get(1).and_then(Value::as_str).map(one_line))
            .unwrap_or_default(),
        "url" => match rest.as_slice() {
            [name, url, ..] => link(name, url),
            [name] => one_line(name),
            [] => String::new(),
        },
        "link_title" | "video" => rest.first().map(|t| one_line(t)).unwrap_or_default(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn chatgpt_follows_the_last_seen_branch() {
        let raw = json!({
            "id": "c1", "title": "Startup notes", "create_time": 1_778_932_800.0, "update_time": 1_778_936_400.0,
            "current_node": "n3",
            "mapping": {
                "root": { "id": "root", "message": null, "parent": null },
                "n1": { "id": "n1", "parent": "root", "message": { "author": { "role": "user" }, "content": { "parts": ["How much should we raise?"] } } },
                "old": { "id": "old", "parent": "n1", "message": { "author": { "role": "assistant" }, "content": { "parts": ["(edited away)"] } } },
                "n3": { "id": "n3", "parent": "n1", "message": { "author": { "role": "assistant" }, "content": { "parts": ["About $2.5M."] } } }
            }
        });
        let c = parse_conversation(&raw).expect("parses");
        let texts: Vec<_> = c.messages.iter().map(|m| (m.0.as_str(), m.2.as_str())).collect();
        assert_eq!(texts, [("You", "How much should we raise?"), ("ChatGPT", "About $2.5M.")]);
    }

    #[test]
    fn without_a_current_node_the_newest_branch_is_followed() {
        let raw = json!({
            "id": "c1", "title": "Seed",
            "mapping": {
                "root": { "parent": null, "message": null },
                "q": { "parent": "root", "message": { "author": { "role": "user" }, "create_time": 10.0, "content": { "parts": ["Q"] } } },
                "a1": { "parent": "q", "message": { "author": { "role": "assistant" }, "create_time": 20.0, "content": { "parts": ["old"] } } },
                "a2": { "parent": "q", "message": { "author": { "role": "assistant" }, "create_time": 30.0, "content": { "parts": ["new"] } } }
            }
        });
        let c = parse_conversation(&raw).expect("parses");
        let texts: Vec<_> = c.messages.iter().map(|m| m.2.as_str()).collect();
        assert_eq!(texts, ["Q", "new"]);
    }

    #[test]
    fn citation_markers_go_and_what_they_name_stays() {
        let text = "Practice daily.\u{e204} \u{e200}cite\u{e202}turn0search0\u{e201}\u{e206} Try \
                    \u{e200}entity\u{e202}[\"software\", \"AppFlowy\", 0]\u{e201} or \
                    \u{e200}url\u{e202}n8n\u{e202}https://n8n.io\u{e201}.\n\
                    \u{e200}image_group\u{e202}{\"query\":[\"x\"]}\u{e201}See \
                    \u{e200}video\u{e202}Apify guide\u{e202}turn1search4\u{e201}, \
                    \u{e200}entity\u{e202}[\"company\",\"Seek\",\"jobs\"]\u{e208}\n- next";
        assert_eq!(
            clean_citations(text, false),
            "Practice daily.  Try AppFlowy or [n8n](https://n8n.io).\nSee Apify guide, Seek\n- next"
        );
        assert_eq!(clean_citations("Docker for deployment【9†source】【10†source】.", false), "Docker for deployment.");
        assert_eq!(clean_citations("Nova Micro is fast. citeturn0search3\n", false), "Nova Micro is fast. \n");
        // Cut off before its closing mark: to the end of the line, or of the reply.
        assert_eq!(
            clean_citations("Nova Micro is fast. \u{e200}cite\u{e202}turn0search3\nNext line.", false),
            "Nova Micro is fast. \nNext line."
        );
        assert_eq!(clean_citations("It's fast. \u{e200}cite\u{e202}turn0search3", false), "It's fast. ");
        assert_eq!(
            clean_citations("Try \u{e200}url\u{e202}n8n\u{e202}https://n8n.io\nNext", false),
            "Try [n8n](https://n8n.io)\nNext"
        );
        assert_eq!(clean_citations("We return 3 items in turn.", false), "We return 3 items in turn.");
        assert_eq!(clean_citations("Open [the portal](turn0search0) first.", false), "Open the portal first.");
    }

    #[test]
    fn only_whole_markers_come_out_of_what_you_wrote() {
        // A private-use character (an icon font's) isn't a marker: nothing after it is lost.
        let typed = "My prompt shows \u{e200} python 3.12\nand \u{e235} then 【1†x】";
        assert_eq!(clean_citations(typed, true), typed);
        assert_eq!(clean_citations("\u{e200}python 3.12 \u{e201}", false), "\u{e200}python 3.12 \u{e201}");
        assert_eq!(clean_citations("\u{e200}python\u{e202}3.12\nok", false), "\u{e200}python\u{e202}3.12\nok");
        assert_eq!(
            clean_citations("See \u{e200}url\u{e202}n8n\u{e202}https://n8n.io\u{e201} \u{e235}", true),
            "See [n8n](https://n8n.io) \u{e235}"
        );
    }

    #[test]
    fn tool_calls_are_short_lines_not_replies() {
        let code = |text: &str| json!({ "content_type": "code", "text": text });
        assert_eq!(
            tool_call("web", &code("search(\"seed round size 2026\")")).as_deref(),
            Some("*Searched the web: seed round size 2026*")
        );
        assert_eq!(
            tool_call("web.run", &code(r#"{"search_query": [{"q": "a"}, {"q": "b"}]}"#)).as_deref(),
            Some("*Searched the web: a; b*")
        );
        assert_eq!(tool_call("browser", &code("mclick([0, 3])")), None);
        assert_eq!(
            tool_call("bio", &json!({ "content_type": "text", "parts": ["Is raising a seed round."] })).as_deref(),
            Some("*Saved to memory: Is raising a seed round.*")
        );
        assert_eq!(tool_call("file_search.msearch", &code(r#"{"queries": ["x"]}"#)), None);
        let canvas = json!({ "content_type": "code",
            "text": r#"{"name": "Pitch", "type": "document", "content": "We make AI drives."}"# });
        assert_eq!(
            tool_call("canmore.create_textdoc", &canvas).as_deref(),
            Some("**Canvas: Pitch**\n\n```markdown\nWe make AI drives.\n```")
        );
    }
}
