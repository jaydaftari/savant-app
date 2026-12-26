//! Claude, from Settings → Privacy → Export data. Older exports are one .zip holding
//! `conversations.json`, `projects.json`, `memories.json` and `users.json`. Since 2026 the email
//! links to a manifest (`manifest-….json`) naming several zips, each downloadable once:
//! `conversations-000.zip` (with `conversations.json`), `projects-000.zip` (`projects/<id>.json`),
//! `memories-000.zip` and `light_metadata-000.zip` (`users.json`). With all of them in one folder,
//! the folder is picked; the manifest picked on its own says which files to add.
//!
//! ```text
//! /personal/claude/alex@gmail.com/2026/05/16 Pricing ideas.md               a conversation
//! /personal/claude/alex@gmail.com/projects/Launch/About this project.md     its description and instructions
//! /personal/claude/alex@gmail.com/projects/Launch/Pitch notes.md            a file in the project
//! /personal/claude/alex@gmail.com/memories/Memory.md                        what Claude remembers
//! ```
//!
//! A conversation is built from each message's content blocks: what was said, the artifacts Claude
//! made (title and whole content), the text of files you attached or pasted, and what Claude did
//! along the way (searched the web, ran code) as short lines in italics. The flat `text` of a
//! message only fills in for old exports without blocks: it has placeholders where artifacts were.
//! Retried answers and edited messages make branches; the one added to last is filed. Claude's
//! reasoning ("thinking") is left out, like ChatGPT's.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Local, Utc};
use regex::Regex;
use serde_json::Value;

use super::{
    AccountFiles, Node, Places, Sources, attached_line, clean_url, fenced, file_all, folded, has_part, join_pieces,
    language_of, name_list, newest_branch, newest_copies, numbered_part,
};
use crate::connectors::{CLAUDE, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, md_path, one_line, put_doc};
use crate::ingest::grok::{Conversation, title_or_default};
use crate::ingest::{Report, unique_child};
use crate::state::{ItemState, SourceState};
use crate::{Drive, Error, Result, VPath, naming, vpath};

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut report = Report::default();
    let mut files = export.matching(|n| {
        archive::file_name(n) == "conversations.json" || numbered_part(n, "conversations-", ".json").is_some()
    });
    files.sort_unstable();
    let accounts = AccountFiles::read(export, "users.json", users);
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
        if !list.is_empty() && !list.iter().any(|c| c.get("chat_messages").is_some()) {
            looks_like = looks_like.or_else(|| other_service(list));
            continue;
        }
        recognised = true;
        for raw in list {
            // Filed under the account it belongs to (two accounts' exports can be in one folder).
            let account = raw.pointer("/account/uuid").and_then(Value::as_str);
            match parse_conversation(raw) {
                Some(c) => conversations.push((c, accounts.email(name, account))),
                None => unreadable += 1,
            }
        }
    }
    let projects = read_projects(export, &accounts, &mut report);
    let memories = read_memories(export, &accounts, &mut report);
    let manifest = read_manifest(export);
    if !recognised && projects.is_empty() && memories.is_empty() {
        return Err(match (first_error, looks_like, manifest) {
            (_, _, Some(listed)) => {
                let missing: Vec<String> = listed.iter().filter(|f| !has_part(export, f)).cloned().collect();
                Error::Import(format!(
                    "this is the list of files in your Claude export, not the export itself: download each file the \
                     email links to ({}), put them in one folder with this file, and pick that folder",
                    name_list(if missing.is_empty() { &listed } else { &missing })
                ))
            }
            (_, Some(service), None) => {
                Error::Import(format!("this looks like a {service} export, not Claude's: import it with {service}"))
            }
            (Some(e), None, None) => e,
            (None, None, None) => Error::Import(
                "this doesn't look like a Claude export: pick the .zip Claude emails you, or the folder with all the \
                 files it links to (conversations-000.zip and the others)"
                    .into(),
            ),
        });
    }
    if let Some(listed) = &manifest {
        let missing: Vec<String> = listed.iter().filter(|f| !has_part(export, f)).cloned().collect();
        if !missing.is_empty() {
            report.warnings.insert(
                0,
                format!(
                    "Some files of your Claude export weren't found ({}). Download them from the email, put them in \
                     the folder with the others, and import that folder again.",
                    name_list(&missing)
                ),
            );
        }
    }
    if unreadable > 0 {
        report.warnings.push(format!("{unreadable} conversations couldn't be read and were skipped"));
    }

    let conversations = newest_copies(conversations);
    let items = conversations
        .iter()
        .map(|(c, email)| (Some(c.id.as_str()), email.as_deref()))
        .chain(projects.iter().map(|p| (None, p.email.as_deref())))
        .chain(memories.iter().map(|m| (None, m.email.as_deref())));
    let places = Places::new(drive, target, &CLAUDE, items)?;
    file_all(drive, &places, &CLAUDE, conversations, &mut report)?;
    let files_in_projects = file_projects(drive, &places, &projects, &memories, &mut report)?;
    let remembered = file_memories(drive, &places, &projects, &memories, &mut report)?;
    let mut extras = Vec::new();
    if !projects.is_empty() {
        let plural = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        extras.push(format!(
            "{} ({})",
            plural(projects.len(), "project", "projects"),
            plural(files_in_projects, "file", "files")
        ));
    }
    if remembered {
        extras.push("Claude's memory".to_owned());
    }
    if !extras.is_empty() {
        report.info.push(format!("Includes {}.", extras.join(" and ")));
    }
    Ok(report)
}

fn other_service(list: &[Value]) -> Option<&'static str> {
    let deepseek = list
        .iter()
        .filter_map(|c| c.get("mapping").and_then(Value::as_object))
        .any(|m| m.values().any(|n| n.pointer("/message/fragments").is_some()));
    if deepseek {
        Some("DeepSeek")
    } else if list.iter().any(|c| c.get("mapping").is_some()) {
        Some("ChatGPT")
    } else {
        None
    }
}

/// The files the 2026 manifest (`manifest-….json`) says make up the export.
fn read_manifest(export: &Archive) -> Option<Vec<String>> {
    let names = export.matching(|n| {
        let file = archive::file_name(n);
        file.starts_with("manifest") && file.ends_with(".json")
    });
    names.into_iter().find_map(|name| {
        let json = export.read_json(name).ok()?;
        let files: Vec<String> = json
            .get("data_files")?
            .as_array()?
            .iter()
            .filter_map(|f| f.get("filename").and_then(Value::as_str))
            .map(|f| archive::file_name(f.trim()).to_owned())
            .filter(|f| !f.is_empty())
            .collect();
        (!files.is_empty()).then_some(files)
    })
}

/// The accounts in `users.json`, as (id, email).
fn users(json: &Value) -> Vec<(Option<String>, String)> {
    let list: Vec<&Value> = match json {
        Value::Array(list) => list.iter().collect(),
        one => vec![one],
    };
    list.into_iter()
        .filter_map(|u| {
            let email = ["email_address", "email"].iter().find_map(|k| u.get(*k).and_then(Value::as_str))?.trim();
            (!email.is_empty()).then(|| (u.get("uuid").and_then(Value::as_str).map(str::to_owned), email.to_owned()))
        })
        .collect()
}

fn from_iso(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v.as_str()?.trim()).ok().map(|t| t.with_timezone(&Utc))
}

fn text_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn parse_conversation(raw: &Value) -> Option<Conversation> {
    let list = raw.get("chat_messages")?.as_array()?;
    let id = text_of(raw, "uuid")?.to_owned();
    let nodes: Vec<Node<'_>> = list
        .iter()
        .map(|m| Node {
            id: text_of(m, "uuid"),
            parent: text_of(m, "parent_message_uuid"),
            at: m.get("created_at").and_then(from_iso),
        })
        .collect();
    let mut artifacts = HashMap::new();
    let mut messages = Vec::new();
    for i in newest_branch(&nodes, true) {
        let message = &list[i];
        let you = match message.get("sender").and_then(Value::as_str) {
            Some("human") => true,
            Some("assistant") => false,
            _ => continue,
        };
        let text = message_text(message, you, &mut artifacts);
        if text.is_empty() {
            continue;
        }
        messages.push(((if you { "You" } else { "Claude" }).to_owned(), nodes[i].at, text));
    }
    Some(Conversation {
        id,
        title: title_or_default(raw.get("name").and_then(Value::as_str)),
        created: raw.get("created_at").and_then(from_iso),
        updated: raw.get("updated_at").and_then(from_iso),
        messages,
    })
}

/// An artifact's title and code language, by its id, so later edits to it can name it.
type Artifacts = HashMap<String, (String, String)>;

fn message_text(message: &Value, you: bool, artifacts: &mut Artifacts) -> String {
    let mut pieces = Vec::new();
    let mut sources = Sources::default();
    let mut titles = HashMap::new();
    match message.get("content").and_then(Value::as_array).filter(|b| !b.is_empty()) {
        Some(blocks) => {
            for block in blocks {
                match block.get("type").and_then(Value::as_str).unwrap_or_default() {
                    "text" => {
                        pieces.push(block.get("text").and_then(Value::as_str).unwrap_or_default().to_owned());
                        for citation in block.get("citations").and_then(Value::as_array).into_iter().flatten() {
                            let field = |k: &str| {
                                citation
                                    .pointer(&format!("/details/{k}"))
                                    .or_else(|| citation.get(k))
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                            };
                            sources.add(field("title"), field("url"));
                        }
                    }
                    "voice_note" => {
                        pieces.push(block.get("text").and_then(Value::as_str).unwrap_or_default().to_owned());
                    }
                    "tool_use" => pieces.extend(tool_use(block, artifacts)),
                    "tool_result" => {
                        for item in block.get("content").and_then(Value::as_array).into_iter().flatten() {
                            if let (Some(title), Some(url)) = (text_of(item, "title"), text_of(item, "url")) {
                                titles.insert(clean_url(url), title.to_owned());
                            }
                        }
                    }
                    // `thinking`, `token_budget`…
                    _ => {}
                }
            }
        }
        None => pieces.push(without_placeholders(message.get("text").and_then(Value::as_str).unwrap_or_default())),
    }
    attachments(message, &mut pieces);
    let mut text = join_pieces(&pieces);
    sources.name_from(&titles);
    if !you
        && !text.is_empty()
        && let Some(list) = sources.render()
    {
        text.push_str("\n\n");
        text.push_str(&list);
    }
    text
}

/// Files that came with a message: the text Claude was given (a pasted note, a PDF's text) is
/// kept, folded under the file's name; files without text in the export (pictures) are named.
fn attachments(message: &Value, pieces: &mut Vec<String>) {
    let mut names = Vec::new();
    let mut with_text = HashSet::new();
    for file in message.get("attachments").and_then(Value::as_array).into_iter().flatten() {
        let name = file.get("file_name").and_then(Value::as_str).map(one_line).unwrap_or_default();
        let content = file.get("extracted_content").and_then(Value::as_str).unwrap_or_default();
        if !content.trim().is_empty() {
            let label = if name.is_empty() { "Pasted text".to_owned() } else { format!("Attached: {name}") };
            pieces.push(folded(&label, content));
            with_text.insert(name.to_lowercase());
        } else if !name.is_empty() {
            names.push(name);
        }
    }
    for file in message.get("files").and_then(Value::as_array).into_iter().flatten() {
        let name = file.get("file_name").and_then(Value::as_str).map(one_line).unwrap_or_default();
        if !name.is_empty() && !with_text.contains(&name.to_lowercase()) && !names.contains(&name) {
            names.push(name);
        }
    }
    pieces.extend(attached_line(&names));
}

/// What Claude did with a tool: an artifact or file it wrote in full, or a short line in italics.
fn tool_use(block: &Value, artifacts: &mut Artifacts) -> Option<String> {
    let name = block.get("name").and_then(Value::as_str).unwrap_or_default().trim();
    let input = block.get("input").filter(|i| i.is_object()).unwrap_or(&Value::Null);
    let field = |k: &str| text_of(input, k);
    let body = |k: &str| input.get(k).and_then(Value::as_str).filter(|s| !s.trim().is_empty());
    match name {
        "web_search" => field("query").map(|q| format!("*Searched the web: {}*", one_line(q))),
        "web_fetch" => field("url").map(|u| format!("*Read {}*", one_line(u))),
        "create_file" => {
            let path = field("path").unwrap_or("file");
            let text = body("file_text")?;
            Some(format!("**File: {}**\n\n{}", one_line(archive::file_name(path)), fenced(language_of(path), text)))
        }
        "str_replace" | "str_replace_based_edit_tool" => {
            field("path").map(|p| format!("*Edited {}*", one_line(archive::file_name(p))))
        }
        "repl" => body("code").map(|code| format!("*Ran code:*\n\n{}", fenced("javascript", code))),
        "bash_tool" | "bash" => field("command").map(|c| format!("*Ran a command:*\n\n{}", fenced("bash", c))),
        "view" | "present_files" => None,
        _ if name == "artifacts" || (field("title").is_some() && body("content").is_some()) => {
            let id = field("id").unwrap_or_default().to_owned();
            let known = artifacts.get(&id).cloned();
            let title = field("title").map(one_line).or_else(|| known.as_ref().map(|k| k.0.clone()));
            let title = title.unwrap_or_else(|| "Untitled".to_owned());
            let language = field("language")
                .map(one_line)
                .or_else(|| field("type").map(|t| language_of(t).to_owned()))
                .or_else(|| known.map(|k| k.1))
                .unwrap_or_default();
            if !id.is_empty() {
                artifacts.insert(id, (title.clone(), language.clone()));
            }
            match (field("command"), body("content"), body("new_str")) {
                (Some("update"), _, Some(new)) => {
                    Some(format!("**Artifact: {title}** (edited)\n\n{}", fenced(&language, new)))
                }
                (_, Some(content), _) => Some(format!("**Artifact: {title}**\n\n{}", fenced(&language, content))),
                _ => None,
            }
        }
        "" => None,
        _ => {
            let app = block.get("integration_name").and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty());
            Some(match app {
                Some(app) => format!("*Used {} ({app})*", one_line(name)),
                None => format!("*Used {}*", one_line(name)),
            })
        }
    }
}

static PLACEHOLDER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^[ \t]*```[^\n]*\n[ \t]*(?:This block is not supported on your current device yet\.|Viewing artifacts created via the Analysis Tool web feature preview isn.t yet supported on mobile\.)[ \t]*\n[ \t]*```[ \t]*$",
    )
    .ok()
});

/// An old export's flat text, without the placeholders Claude's app left where artifacts and tool
/// results were.
fn without_placeholders(text: &str) -> String {
    let mut text = text.to_owned();
    if let Some(re) = PLACEHOLDER.as_ref() {
        text = re.replace_all(&text, "").into_owned();
    }
    for sentence in [
        "This block is not supported on your current device yet.",
        "Viewing artifacts created via the Analysis Tool web feature preview isn’t yet supported on mobile.",
    ] {
        text = text.replace(sentence, "");
    }
    collapse_blank_lines(&text).trim().to_owned()
}

/// Runs of blank lines as one, except in code: blank lines between ``` fences are kept.
fn collapse_blank_lines(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut blank = 0;
    let mut fence: Option<(char, usize)> = None;
    for line in text.split('\n') {
        if fence.is_none() && line.trim_matches([' ', '\t']).is_empty() {
            blank += 1;
            out.push(line);
            continue;
        }
        if blank > 1 {
            out.truncate(out.len() - blank);
            out.push("");
        }
        blank = 0;
        out.push(line);
        let trimmed = line.trim_start_matches([' ', '\t']);
        let run = |c: char| trimmed.chars().take_while(|&x| x == c).count();
        fence = match fence {
            // "```npm install```" is code in a line, not a fence.
            None => ['`', '~']
                .into_iter()
                .map(|c| (c, run(c)))
                .find(|&(c, n)| n >= 3 && !(c == '`' && trimmed[n..].contains('`'))),
            // A fence closes with as many of its marks, and nothing after them.
            Some((c, n)) if run(c) >= n && trimmed.trim_start_matches(c).trim().is_empty() => None,
            open => open,
        };
    }
    if blank > 1 {
        out.truncate(out.len() - blank);
        out.push("");
    }
    out.join("\n")
}

// ---------------------------------------------------------------------------------------------
// Projects and memory

struct Project {
    id: String,
    name: String,
    description: String,
    instructions: String,
    created: Option<DateTime<Utc>>,
    updated: Option<DateTime<Utc>>,
    /// (file name, text, added)
    docs: Vec<(String, String, Option<DateTime<Utc>>)>,
    /// The account's email, from the export it came in.
    email: Option<String>,
}

/// Every project, from `projects.json` (older exports) or `projects/<id>.json`, one per project,
/// in a fixed order so their folders are named the same way every time.
fn read_projects(export: &Archive, accounts: &AccountFiles, report: &mut Report) -> Vec<Project> {
    let mut names = export.matching(|n| {
        archive::file_name(n) == "projects.json"
            || (n.ends_with(".json") && archive::file_name(archive::parent(n)) == "projects")
    });
    names.sort_unstable();
    let mut found: Vec<Project> = Vec::new();
    for name in names {
        // A project belongs to the account of the export it came in.
        let read = |v: &Value| {
            let mut project = parse_project(v)?;
            project.email = accounts.email(name, v.pointer("/creator/uuid").and_then(Value::as_str));
            Some(project)
        };
        match export.read_json(name) {
            Ok(Value::Array(list)) => found.extend(list.iter().filter_map(read)),
            Ok(one) => found.extend(read(&one)),
            Err(e) => report.warnings.push(e.to_string()),
        }
    }
    let mut kept: Vec<Project> = Vec::new();
    for project in found {
        match kept.iter_mut().find(|p| p.id == project.id) {
            Some(existing) if project.updated > existing.updated => *existing = project,
            Some(_) => {}
            None => kept.push(project),
        }
    }
    kept.sort_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
    kept
}

fn parse_project(v: &Value) -> Option<Project> {
    let id = text_of(v, "uuid")?.to_owned();
    if !["name", "docs", "prompt_template"].iter().any(|k| v.get(*k).is_some()) || v.get("chat_messages").is_some() {
        return None;
    }
    let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    let docs = v
        .get("docs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let content = d.get("content").and_then(Value::as_str).filter(|c| !c.trim().is_empty())?;
            let name = text_of(d, "filename").or_else(|| text_of(d, "file_name")).unwrap_or("Untitled file");
            Some((one_line(name), content.to_owned(), d.get("created_at").and_then(from_iso)))
        })
        .collect();
    Some(Project {
        id,
        name: Some(one_line(&text("name"))).filter(|n| !n.is_empty()).unwrap_or_else(|| "Untitled project".into()),
        description: text("description"),
        instructions: text("prompt_template"),
        created: v.get("created_at").and_then(from_iso),
        updated: v.get("updated_at").and_then(from_iso),
        docs,
        email: None,
    })
}

/// Something Claude remembers: the summary of your chats, a project's memory, or one of the
/// files of its newer memory (`/profile.md`…).
struct Memory {
    /// Which memory it is, the same in every export and no other memory's: its project, then its
    /// whole path, or a hash of its text when it has none (the summary of your chats and a
    /// project's memory are each "summary").
    key: String,
    /// Whose memory it is: the account id it names or its export names, else that account's
    /// email. None when the export doesn't say.
    account: Option<String>,
    /// Where it goes under `memories/`, as folder and file names (not yet made safe).
    path: Vec<String>,
    project: Option<String>,
    text: String,
    updated: Option<DateTime<Utc>>,
    /// The account's email, from the export it came in.
    email: Option<String>,
}

impl Memory {
    /// Its id in the states, with whose it is: every account has a summary of its chats.
    fn id(&self) -> String {
        format!("{}:{}", self.account.as_deref().unwrap_or_default(), self.key)
    }
}

/// Whose a memory is, as (account id or else email, email).
type Owner = (Option<String>, Option<String>);

/// Claude's memory, from `memories.json` (`[{"conversations_memory": …, "project_memories":
/// {<project id>: …}}]`) or the files of `memories-000.zip`, whose shape isn't documented: any
/// object with a path or name and text is read as one memory file.
fn read_memories(export: &Archive, accounts: &AccountFiles, report: &mut Report) -> Vec<Memory> {
    let mut names = export.matching(|n| {
        archive::file_name(n) == "memories.json"
            || (n.ends_with(".json") && archive::file_name(archive::parent(n)) == "memories")
    });
    names.sort_unstable();
    let mut found = Vec::new();
    let mut unread = 0;
    for name in &names {
        let before = found.len();
        // A memory belongs to the account it names, or else to that of the export it came in.
        let owner = |account: Option<&str>| -> Owner {
            let user = accounts.account(name, account);
            let email = user.map(|u| u.1.clone());
            (account.map(str::to_owned).or_else(|| user.and_then(|u| u.0.clone())).or_else(|| email.clone()), email)
        };
        match export.read_json(name) {
            Ok(json) => collect_memories(&json, None, &owner, &mut found, 0),
            Err(e) => report.warnings.push(e.to_string()),
        }
        if found.len() == before {
            unread += 1;
        }
    }
    if unread > 0 && found.is_empty() {
        report.warnings.push("Claude's memory is in the export but couldn't be read".into());
    }
    newest_memories(found)
}

/// One copy of each memory (two downloads can be in the folder you picked): the newest, or on a
/// tie the one read last, as downloads are named by date.
fn newest_memories(found: Vec<Memory>) -> Vec<Memory> {
    let mut kept: Vec<Memory> = Vec::new();
    for memory in found {
        match kept.iter_mut().find(|m| m.email == memory.email && m.id() == memory.id()) {
            Some(existing) if memory.updated >= existing.updated => *existing = memory,
            Some(_) => {}
            None => kept.push(memory),
        }
    }
    kept
}

/// The memories in `v`, each with whose it is (`owner`, given the account id it names).
fn collect_memories(
    v: &Value,
    account: Option<&str>,
    owner: &dyn Fn(Option<&str>) -> Owner,
    out: &mut Vec<Memory>,
    depth: usize,
) {
    if depth > 4 {
        return;
    }
    match v {
        Value::Array(list) => list.iter().for_each(|item| collect_memories(item, account, owner, out, depth + 1)),
        Value::Object(map) => {
            let updated = v.get("updated_at").and_then(from_iso);
            let account = text_of(v, "account_uuid").or(account);
            let memory = |key: &str, path: Vec<String>, project: Option<String>, text: &str| {
                let (account, email) = owner(account);
                let key = format!("{}/{key}", project.as_deref().unwrap_or_default());
                Memory { key, account, path, project, text: text.to_owned(), updated, email }
            };
            if let Some(text) = text_of(v, "conversations_memory") {
                out.push(memory("summary", vec!["Memory".into()], None, text));
            }
            for (project, text) in map.get("project_memories").and_then(Value::as_object).into_iter().flatten() {
                if let Some(text) = text.as_str().map(str::trim).filter(|t| !t.is_empty()) {
                    out.push(memory("summary", Vec::new(), Some(project.clone()), text));
                }
            }
            let text = ["content", "text", "memory", "body"].iter().find_map(|k| text_of(v, k));
            if let Some(text) = text.filter(|_| !map.contains_key("chat_messages")) {
                let path = ["path", "file_path", "name", "title"].iter().find_map(|k| text_of(v, k));
                // Two files can share their last folders; files without a path differ by their text.
                let key = match path.map(|p| path_parts(p).join("/")).filter(|p| !p.is_empty()) {
                    Some(whole) => format!("path:{whole}"),
                    None => format!("text:{:016x}", naming::stable_hash(text.as_bytes())),
                };
                let project = text_of(v, "project_uuid").map(str::to_owned);
                out.push(memory(&key, memory_path(path.unwrap_or("Memory")), project, text));
            }
            for key in ["memories", "files", "items"] {
                if let Some(list) = map.get(key) {
                    collect_memories(list, account, owner, out, depth + 1);
                }
            }
        }
        _ => {}
    }
}

/// `/people/sarah.md` → `["people", "sarah.md"]`, nothing that climbs out.
fn path_parts(path: &str) -> Vec<String> {
    path.split(['/', '\\'])
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .map(str::to_owned)
        .collect()
}

/// `/people/sarah.md` → `["people", "sarah"]`: at most four levels, nothing that climbs out.
fn memory_path(path: &str) -> Vec<String> {
    let mut parts = path_parts(path);
    if let Some(last) = parts.last_mut()
        && let Some(stem) = strip_ext(last, ".md").map(str::to_owned)
    {
        *last = stem;
    }
    let skip = parts.len().saturating_sub(4);
    let parts: Vec<String> = parts.into_iter().skip(skip).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() { vec!["Memory".into()] } else { parts }
}

/// `name` without `ext` (".md") at its end, in any case. Cut by the bytes of the name itself, so a
/// name whose lowercase is longer or shorter ("GROẞ.md") is cut in the right place.
fn strip_ext<'a>(name: &'a str, ext: &str) -> Option<&'a str> {
    let cut = name.len().checked_sub(ext.len())?;
    name.get(cut..).filter(|end| end.eq_ignore_ascii_case(ext)).map(|_| &name[..cut])
}

fn local_time(t: Option<DateTime<Utc>>) -> Value {
    t.map(|t| t.with_timezone(&Local).to_rfc3339()).unwrap_or_default().into()
}

/// A name for a file in `folder` not already given out in this import ("notes", "notes (2)"…),
/// compared the way disks compare names (ignoring case and how accents are encoded).
fn free_name(folder: &VPath, name: &str, taken: &mut HashSet<String>) -> Result<VPath> {
    let safe = naming::sanitize(name, 110);
    let mut candidate = safe.clone();
    let mut n = 2;
    while !taken.insert(vpath::fold(&candidate)) {
        candidate = format!("{safe} ({n})");
        n += 1;
    }
    md_path(folder, &candidate)
}

/// Each project gets a folder under `projects/` (kept when it's renamed) with what it's about,
/// its instructions and memory, and the text of each of its files. Returns how many files.
fn file_projects(
    drive: &Drive,
    places: &Places,
    projects: &[Project],
    memories: &[Memory],
    report: &mut Report,
) -> Result<usize> {
    let mut accounts: BTreeMap<(VPath, String), Vec<&Project>> = BTreeMap::new();
    for project in projects {
        let place = places.of(Some(&project.id), project.email.as_deref(), "claude projects");
        accounts.entry(place).or_default().push(project);
    }
    let mut files = 0;
    for ((base, key), list) in accounts {
        let mut state = SourceState::load(drive, &key)?;
        let root = base.join("projects")?;
        for project in list {
            file_project(drive, &root, project, memories, &mut state, &key, report)?;
            files += project.docs.len();
        }
        state.save(drive, &key)?;
    }
    Ok(files)
}

/// One project's folder under `root`. It's written again only when something in the project
/// changed (or one of its files is gone), so importing the same export on a computer in another
/// time zone, which shows its times differently, changes nothing.
fn file_project(
    drive: &Drive,
    root: &VPath,
    project: &Project,
    memories: &[Memory],
    state: &mut SourceState,
    key: &str,
    report: &mut Report,
) -> Result<()> {
    let previous = state.items.get(&project.id).cloned();
    let recorded = previous.as_ref().and_then(|i| VPath::parse(&i.path).ok());
    let folder = match recorded.filter(|f| f.starts_with(root)) {
        Some(folder) => folder,
        None => {
            let folder = unique_child(drive, root, &project.name)?;
            // Recorded before anything is written, so an import that stops halfway uses it again.
            state.record(drive, key, project.id.clone(), ItemState { path: folder.to_string(), version: None })?;
            folder
        }
    };
    let memories: Vec<&Memory> =
        memories.iter().filter(|m| m.project.as_deref() == Some(project.id.as_str())).collect();
    let mut taken = HashSet::new();
    let mut docs = Vec::new();
    let mut body = project.description.clone();
    if !project.instructions.is_empty() {
        body.push_str(&format!("\n\n## Instructions\n\n{}", project.instructions));
    }
    if !project.docs.is_empty() {
        let list: Vec<String> = project.docs.iter().map(|d| format!("- {}", d.0)).collect();
        body.push_str(&format!("\n\n## Files\n\n{}", list.join("\n")));
    }
    let about = Doc {
        fields: vec![
            ("service", CLAUDE.name.into()),
            ("project", project.name.clone().into()),
            ("created", local_time(project.created)),
            ("updated", local_time(project.updated)),
            ("project_id", project.id.clone().into()),
        ],
        title: project.name.clone(),
        body: body.trim().to_owned(),
    };
    let modified = project.updated.or(project.created).map(|t| t.timestamp());
    docs.push((free_name(&folder, "About this project", &mut taken)?, about, modified));
    for memory in &memories {
        let doc = Doc {
            fields: vec![
                ("service", CLAUDE.name.into()),
                ("project", project.name.clone().into()),
                ("kind", "memory".into()),
            ],
            title: format!("What Claude remembers about {}", project.name),
            body: memory.text.clone(),
        };
        docs.push((free_name(&folder, "Project memory", &mut taken)?, doc, memory.updated.map(|t| t.timestamp())));
    }
    for (name, content, added) in &project.docs {
        let stem = [".md", ".markdown", ".txt"]
            .iter()
            .find_map(|ext| strip_ext(name, ext))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(name);
        let doc = Doc {
            fields: vec![
                ("service", CLAUDE.name.into()),
                ("project", project.name.clone().into()),
                ("file", name.clone().into()),
                ("added", local_time(*added)),
            ],
            title: name.clone(),
            body: content.clone(),
        };
        docs.push((free_name(&folder, stem, &mut taken)?, doc, added.map(|t| t.timestamp())));
    }
    let version = project_version(project, &memories);
    if previous.is_some_and(|p| p.version.as_deref() == Some(version.as_str()))
        && docs.iter().all(|(path, ..)| drive.os_path(path).exists())
    {
        report.unchanged += docs.len();
        return Ok(());
    }
    for (path, doc, modified) in &docs {
        put_doc(drive, path, doc, *modified, report)?;
    }
    state.record(drive, key, project.id.clone(), ItemState { path: folder.to_string(), version: Some(version) })
}

/// Changes whenever anything filed for a project changes, and never with the time zone (like a
/// conversation's version).
fn project_version(project: &Project, memories: &[&Memory]) -> String {
    let at = |t: Option<DateTime<Utc>>| t.map_or(0, |t| t.timestamp());
    let mut text = format!(
        "{}\u{0}{}\u{0}{}\u{0}{}\u{0}{}",
        project.name,
        project.description,
        project.instructions,
        at(project.created),
        at(project.updated)
    );
    for (name, content, added) in &project.docs {
        text.push_str(&format!("\u{0}{name}\u{0}{}\u{0}{content}", at(*added)));
    }
    for memory in memories {
        text.push_str(&format!("\u{0}{}\u{0}{}", at(memory.updated), memory.text));
    }
    format!("{:016x}", naming::stable_hash(text.as_bytes()))
}

/// Claude's memory under `memories/`: the summary of your chats, its memory files, and the memory
/// of projects that aren't in the export (the others are in the project's folder). Like a
/// project, a memory keeps its file and is written again only when it changed.
fn file_memories(
    drive: &Drive,
    places: &Places,
    projects: &[Project],
    memories: &[Memory],
    report: &mut Report,
) -> Result<bool> {
    let mut accounts: BTreeMap<(VPath, String), Vec<(String, &Memory)>> = BTreeMap::new();
    for memory in memories {
        if memory.project.as_ref().is_some_and(|id| projects.iter().any(|p| &p.id == id)) {
            continue;
        }
        // Where it was filed before, also when whose it is wasn't known then (its zip picked
        // without `users.json`); else under the account of its export.
        let unknown = format!(":{}", memory.key);
        let id = if !places.knows(&memory.id()) && places.knows(&unknown) { unknown } else { memory.id() };
        let place = places.of(Some(&id), memory.email.as_deref(), "claude memories");
        accounts.entry(place).or_default().push((id, memory));
    }
    for ((base, key), list) in accounts {
        let mut state = SourceState::load(drive, &key)?;
        let root = base.join("memories")?;
        let recorded = |state: &SourceState, id: &str| {
            state.items.get(id).and_then(|i| VPath::parse(&i.path).ok()).filter(|p| p.starts_with(&root))
        };
        // The files these memories were given before stay theirs: a new one gets another name.
        let mut taken: HashMap<VPath, HashSet<String>> = HashMap::new();
        for (id, _) in &list {
            if let Some(file) = recorded(&state, id)
                && let (Some(folder), Some(name)) = (file.parent(), file.name())
            {
                taken.entry(folder).or_default().insert(vpath::fold(name.strip_suffix(".md").unwrap_or(name)));
            }
        }
        for (id, memory) in list {
            let path = match &memory.project {
                Some(id) => vec![format!("Project memory {}", id.chars().take(8).collect::<String>())],
                None => memory.path.clone(),
            };
            let Some((file, folders)) = path.split_last() else { continue };
            let mut folder = root.clone();
            for part in folders {
                folder = folder.join(&naming::sanitize(part, 100))?;
            }
            let name = match recorded(&state, &id).filter(|f| f.parent().as_ref() == Some(&folder)) {
                Some(name) => name,
                None => free_name(&folder, file, taken.entry(folder.clone()).or_default())?,
            };
            let doc = Doc {
                fields: vec![
                    ("service", CLAUDE.name.into()),
                    ("kind", "memory".into()),
                    ("updated", local_time(memory.updated)),
                ],
                title: if path == ["Memory"] { "What Claude remembers".to_owned() } else { one_line(file) },
                body: memory.text.clone(),
            };
            let at = memory.updated.map_or(0, |t| t.timestamp());
            let version = format!("{}\u{0}{at}\u{0}{}", doc.title, doc.body);
            let version = format!("{:016x}", naming::stable_hash(version.as_bytes()));
            match state.items.get(&id) {
                Some(p)
                    if p.version.as_deref() == Some(version.as_str())
                        && p.path == name.to_string()
                        && drive.os_path(&name).exists() =>
                {
                    report.unchanged += 1;
                }
                _ => {
                    put_doc(drive, &name, &doc, memory.updated.map(|t| t.timestamp()), report)?;
                    let item = ItemState { path: name.to_string(), version: Some(version) };
                    state.record(drive, &key, id, item)?;
                }
            }
        }
        state.save(drive, &key)?;
    }
    Ok(!memories.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_falls_back_to_content_blocks() {
        let raw = json!({
            "uuid": "u1", "name": "", "created_at": "2026-05-16T12:00:00Z", "updated_at": "2026-05-16T12:30:00Z",
            "chat_messages": [
                { "sender": "human", "text": "Summarise the term sheet", "attachments": [{ "file_name": "Term_Sheet.pdf" }] },
                { "sender": "assistant", "text": "", "content": [{ "type": "text", "text": "Key terms: $2.5M on a SAFE." }] }
            ]
        });
        let c = parse_conversation(&raw).expect("parses");
        assert_eq!(c.title, "Untitled conversation");
        assert!(c.messages[0].2.contains("[attached: Term_Sheet.pdf]"));
        assert_eq!(c.messages[1].2, "Key terms: $2.5M on a SAFE.");
    }

    #[test]
    fn old_flat_text_loses_its_placeholders() {
        let text = " I'll search.\n```\nThis block is not supported on your current device yet.\n```\n\n\n\nHere's what I found.";
        assert_eq!(without_placeholders(text), "I'll search.\n\nHere's what I found.");
    }

    #[test]
    fn blank_lines_are_collapsed_outside_code_only() {
        let text = "a\n\n\n```js\nx\n\n\ny\n```\n \n\t\nb ```inline``` c\n\n\n~~~~\n\n\n```\n~~~~\n\n\nd";
        assert_eq!(
            collapse_blank_lines(text),
            "a\n\n```js\nx\n\n\ny\n```\n\nb ```inline``` c\n\n~~~~\n\n\n```\n~~~~\n\nd"
        );
    }

    #[test]
    fn memory_paths_stay_inside_the_memory_folder() {
        assert_eq!(memory_path("/people/sarah.md"), ["people", "sarah"]);
        assert_eq!(memory_path("../../etc/passwd"), ["etc", "passwd"]);
        assert_eq!(memory_path("/"), ["Memory"]);
        assert_eq!(memory_path("a/b/c/d/e.MD"), ["b", "c", "d", "e"]);
        // Cut by the name's own bytes: "ẞ" is longer than its lowercase "ß".
        assert_eq!(memory_path("/people/STRAẞE.md"), ["people", "STRAẞE"]);
        assert_eq!(memory_path("/\u{212a}.md"), ["\u{212a}"]);
    }
}
