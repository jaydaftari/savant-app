//! Evernote, from notebooks or notes exported as ENEX (`.enex` files):
//!
//! ```text
//! /personal/evernote/me/Travel/Japan trip.md                  a note, with its tags, tasks and source
//! /personal/evernote/me/Travel/Japan trip files/receipt.pdf   the images and files in it
//! ```
//!
//! Each .enex file is a notebook, named after the file. The export gives notes no id, so a note is
//! known by its notebook, title and when it was created: importing a newer export updates it in
//! place. The file is read note by note, and each image or file is saved as soon as it's decoded.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use quick_xml::events::Event;
use quick_xml::reader::Reader;
use regex::Regex;
use serde_json::{Value, json};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, link, one_line, put_doc, put_file};
use crate::ingest::gemini::limit_nesting;
use crate::ingest::{Report, move_file, source_folder};
use crate::state::{ItemState, SourceState};
use crate::vpath::fold;
use crate::{Drive, Error, Result, VPath, frontmatter, naming};

pub const INFO: Connector = Connector {
    id: "evernote",
    name: "Evernote",
    category: Category::Notes,
    service: "evernote",
    brings: "Every note, with its tags, images and attachments.",
    steps: &[
        "In the Evernote desktop app, right-click a notebook (or select notes) and choose Export…, then pick ENEX. Do this for each notebook.",
        "Pick the .enex file (or a folder of them) and import it.",
    ],
    url: None,
    accepts: &["enex", "zip"],
    live: None,
    default_vault: "personal",
    unit: ("note", "notes"),
};

/// Lines are never wrapped when a note becomes text, so phrases stay searchable.
const NO_WRAP: usize = 10_000;

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    // Not macOS's "__MACOSX/._Travel.enex" copies, which aren't notes.
    let mut files =
        export.matching(|n| n.ends_with(".enex") && !n.split('/').any(|p| p.starts_with('.') || p == "__macosx"));
    if files.is_empty() {
        return Err(Error::Import(
            "this doesn't look like an Evernote export: pick the .enex file the Evernote desktop app saved".into(),
        ));
    }
    files.sort_unstable();
    // ENEX doesn't say whose account it came from.
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("evernote {} {account}", target.vault);
    let mut state = SourceState::load(drive, &key)?;
    let mut report = Report::default();
    let patterns = Patterns::new()?;

    let mut first_error = None;
    let mut read_any = false;
    for name in files {
        let file = archive::file_name(name);
        let notebook = file[..file.len() - ".enex".len()].trim();
        let notebook = if notebook.is_empty() { "Notebook" } else { notebook };
        let mut book = Notebook::new(drive, notebook, base.join(&naming::sanitize(notebook, 120))?, &state, &patterns);
        // The whole file is read once; notes are taken from it one at a time without copying.
        let read = export.read_text(name).and_then(|xml| book.read(&xml, &mut state, &mut report));
        match read {
            Ok(()) => read_any = true,
            Err(e) => {
                report.warnings.push(format!("{file}: {e}"));
                first_error.get_or_insert(e);
            }
        }
    }
    state.save(drive, &key)?;
    match first_error {
        Some(e) if !read_any => Err(e),
        _ => Ok(report),
    }
}

/// One note as it's read.
#[derive(Default)]
struct Note {
    title: String,
    content: String,
    created: Option<DateTime<Utc>>,
    updated: Option<DateTime<Utc>>,
    tags: Vec<String>,
    author: String,
    source_url: String,
    /// Where it's filed: decided when its first file arrives, or when the note ends.
    place: Option<Place>,
    files: Vec<NoteFile>,
    /// Evernote 10's tasks (`<task>` beside the content).
    tasks: Vec<Task>,
}

/// A task in a note (Evernote 10 and later).
#[derive(Default)]
struct Task {
    title: String,
    done: bool,
    due: Option<DateTime<Utc>>,
    /// The due date has a time of day too.
    due_time: bool,
    flagged: bool,
    /// The task group in the note's content it's shown in (`--en-id` of its `--en-task-group`).
    group: String,
    sort: String,
}

impl Note {
    fn modified(&self) -> Option<i64> {
        self.updated.or(self.created).map(|t| t.timestamp())
    }
}

struct Place {
    doc: VPath,
    /// The folder beside the note for its files: "<note> files", which can't be another note's
    /// document (those end in ".md").
    folder: VPath,
    /// Names given out in that folder (folded the way the disk compares them).
    names: HashSet<String>,
}

/// An image or file saved from a note.
struct NoteFile {
    /// MD5 of its bytes, which the note's `<en-media hash="…">` names it by.
    hash: String,
    name: String,
    mime: String,
}

#[derive(Default)]
struct Resource {
    data: Base64,
    mime: String,
    file_name: String,
}

/// The patterns ENML is cleaned up with, made once per import.
struct Patterns {
    prolog: Regex,
    todo: Regex,
    checked: Regex,
    task_group: Regex,
    en_id: Regex,
    media: Regex,
    hash: Regex,
    crypt: Regex,
    note: Regex,
    blank_lines: Regex,
}

impl Patterns {
    fn new() -> Result<Self> {
        let re = |p: &str| Regex::new(p).map_err(|e| Error::Import(e.to_string()));
        Ok(Self {
            prolog: re(r"(?is)<\?xml.*?\?>|<!DOCTYPE[^>]*>")?,
            todo: re(r"(?i)<en-todo\b([^>]*?)/?>(?:\s*</en-todo>)?")?,
            checked: re(r"(?i)<li\b([^>]*?)--en-checked\s*:\s*(true|false)([^>]*)>(\s*<div\b[^>]*>)?")?,
            // Evernote fills the group's place with a "Content not supported" box.
            task_group: re(
                r"(?is)<div\b([^>]*--en-task-group\s*:\s*true[^>]*)>(?:\s*<div\b[^>]*>[^<]*</div>)*\s*</div>",
            )?,
            en_id: re(r#"(?i)--en-id\s*:\s*([^;"']+)"#)?,
            media: re(r"(?i)<en-media\b([^>]*?)/?>(?:\s*</en-media>)?")?,
            hash: re(r#"(?i)\bhash\s*=\s*["']([0-9a-f]+)["']"#)?,
            crypt: re(r"(?is)<en-crypt\b[^>]*>.*?</en-crypt>")?,
            note: re(r"(?i)<(/?)en-note\b")?,
            blank_lines: re(r"\n{3,}")?,
        })
    }
}

/// Reads one .enex file into one notebook folder.
struct Notebook<'a> {
    drive: &'a Drive,
    name: &'a str,
    folder: VPath,
    patterns: &'a Patterns,
    /// Note names given out in the folder → the note holding each (from earlier imports too).
    taken: HashMap<String, String>,
    /// Notes seen in this file, so two identical ones are both kept.
    seen: HashSet<String>,
}

impl<'a> Notebook<'a> {
    fn new(drive: &'a Drive, name: &'a str, folder: VPath, state: &SourceState, patterns: &'a Patterns) -> Self {
        let mut taken = HashMap::new();
        for (key, item) in &state.items {
            let Ok(path) = VPath::parse(&item.path) else { continue };
            if path.parent().is_some_and(|p| p == folder)
                && let Some(name) = path.name()
            {
                taken.insert(fold(name.strip_suffix(".md").unwrap_or(name)), key.clone());
            }
        }
        Self { drive, name, folder, patterns, taken, seen: HashSet::new() }
    }

    fn read(&mut self, xml: &str, state: &mut SourceState, report: &mut Report) -> Result<()> {
        let mut reader = Reader::from_str(xml);
        reader.config_mut().allow_dangling_amp = true;
        let mut stack: Vec<String> = Vec::new();
        let mut text = String::new();
        let mut note: Option<Note> = None;
        let mut resource: Option<Resource> = None;
        let mut task: Option<Task> = None;
        let mut is_enex = false;
        loop {
            let event = reader.read_event().map_err(|e| {
                Error::Import(format!("the file is damaged near byte {}: {e}", reader.buffer_position()))
            })?;
            match event {
                Event::Start(e) => {
                    let name = e.local_name().as_ref().to_owned();
                    match name.as_str() {
                        "en-export" => is_enex = true,
                        "note" if is_enex => note = Some(Note::default()),
                        "resource" if note.is_some() => resource = Some(Resource::default()),
                        "task" if note.is_some() => task = Some(Task::default()),
                        _ => {}
                    }
                    stack.push(name);
                    text.clear();
                }
                // Images and files are decoded as they're read, never kept as text.
                Event::Text(e) if top(&stack) == ("resource", "data") => {
                    if let Some(r) = resource.as_mut() {
                        r.data.push(&e);
                    }
                }
                Event::Text(e) if wanted(&stack) => text.push_str(&e),
                Event::CData(e) if wanted(&stack) => text.push_str(&e),
                Event::GeneralRef(e) if wanted(&stack) => match e.resolve_char_ref() {
                    Ok(Some(c)) => text.push(c),
                    _ => text.push_str(match &*e {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        other => other,
                    }),
                },
                Event::End(_) => {
                    let (parent, name) = top(&stack);
                    let value = std::mem::take(&mut text);
                    match (note.as_mut(), parent, name) {
                        (Some(n), "note", "title") => n.title = one_line(&value),
                        (Some(n), "note", "content") => n.content = value,
                        (Some(n), "note", "created") => n.created = parse_time(&value),
                        (Some(n), "note", "updated") => n.updated = parse_time(&value),
                        (Some(n), "note", "tag") if !value.trim().is_empty() => n.tags.push(one_line(&value)),
                        (Some(n), "note-attributes", "author") => n.author = one_line(&value),
                        (Some(n), "note-attributes", "source-url") => n.source_url = value.trim().to_owned(),
                        (Some(_), "task", field) => {
                            if let Some(t) = task.as_mut() {
                                let value = value.trim();
                                match field {
                                    "title" => t.title = one_line(value),
                                    "taskStatus" => t.done = value.eq_ignore_ascii_case("completed"),
                                    "dueDate" => t.due = parse_time(value),
                                    "dueDateUIOption" => t.due_time = value.eq_ignore_ascii_case("date_time"),
                                    "taskFlag" => t.flagged = value.eq_ignore_ascii_case("true"),
                                    "taskGroupNoteLevelID" => t.group = value.to_owned(),
                                    "sortWeight" => t.sort = value.to_owned(),
                                    _ => {}
                                }
                            }
                        }
                        (Some(n), _, "task") => {
                            if let Some(t) = task.take().filter(|t| !t.title.is_empty()) {
                                n.tasks.push(t);
                            }
                        }
                        (Some(_), "resource", "mime") => {
                            if let Some(r) = resource.as_mut() {
                                r.mime = value.trim().to_ascii_lowercase();
                            }
                        }
                        (Some(_), "resource-attributes", "file-name") => {
                            if let Some(r) = resource.as_mut() {
                                r.file_name = one_line(&value);
                            }
                        }
                        (Some(n), _, "resource") => {
                            if let Some(r) = resource.take()
                                && let Err(e) = self.save_file(n, r, state, report)
                            {
                                report.warnings.push(format!("{} › {}: {e}", self.name, n.title));
                            }
                        }
                        (Some(_), _, "note") => {
                            if let Some(n) = note.take()
                                && let Err(e) = self.save_note(n, state, report)
                            {
                                report.warnings.push(format!("{}: {e}", self.name));
                            }
                        }
                        _ => {}
                    }
                    stack.pop();
                }
                Event::Eof => break,
                _ => {}
            }
        }
        if !is_enex {
            return Err(Error::Import("this doesn't look like an Evernote export: it has no notes in it".into()));
        }
        Ok(())
    }

    /// Where a note goes: the file it had before, or its title made safe (numbered when another
    /// note in the notebook has it).
    fn place(&mut self, note: &Note, state: &mut SourceState) -> Result<Place> {
        let title = if note.title.is_empty() { "Untitled note" } else { note.title.as_str() };
        let created = note.created.map(|t| t.timestamp().to_string()).unwrap_or_default();
        let first = format!("{}\u{1f}{title}\u{1f}{created}", self.name);
        let key = (1..)
            .map(|n| if n == 1 { first.clone() } else { format!("{first}\u{1f}{n}") })
            .find(|k| self.seen.insert(k.clone()))
            .unwrap_or(first);
        let free = |taken: &HashMap<String, String>, stem: &str| taken.get(&fold(stem)).is_none_or(|k| *k == key);
        let saved = state.items.get(&key).and_then(|item| VPath::parse(&item.path).ok()).and_then(|path| {
            let name = path.name()?;
            (path.parent()? == self.folder).then(|| name.strip_suffix(".md").unwrap_or(name).to_owned())
        });
        let stem = saved.filter(|s| free(&self.taken, s)).unwrap_or_else(|| {
            let base = naming::sanitize(title, 120);
            (1..)
                .map(|n| if n == 1 { base.clone() } else { format!("{base} ({n})") })
                .find(|s| free(&self.taken, s))
                .unwrap_or(base)
        });
        self.taken.insert(fold(&stem), key.clone());
        let doc = self.folder.join(&format!("{stem}.md"))?;
        state.items.insert(key, ItemState { path: doc.to_string(), version: None });
        let folder = self.folder.join(&format!("{stem} files"))?;
        self.move_old_files(&doc, &stem, &folder)?;
        Ok(Place { doc, folder, names: HashSet::new() })
    }

    /// Earlier versions put a note's files in "<note>/" rather than "<note> files/". The ones they
    /// saved there (the note's `attachments`, linked from it into that folder) move over, so
    /// importing again doesn't keep a second copy, and the old folder goes once nothing else is in
    /// it.
    fn move_old_files(&self, doc: &VPath, stem: &str, folder: &VPath) -> Result<()> {
        let old = self.folder.join(stem)?;
        let old_os = self.drive.os_path(&old);
        if !old_os.is_dir() {
            return Ok(());
        }
        self.drive.ensure_open()?;
        let text = std::fs::read_to_string(self.drive.os_path(doc)).unwrap_or_default();
        let saved = frontmatter::parse(&text).and_then(|(mut fields, _)| fields.remove("attachments"));
        for name in saved.as_ref().and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            let (Ok(from), Ok(to)) = (old.join(name), folder.join(name)) else { continue };
            let linked = text.contains(&format!("]({}/{})", encode(stem), encode(name)));
            if linked && self.drive.os_path(&from).is_file() && !self.drive.os_path(&to).exists() {
                move_file(self.drive, &from, &to)?;
            }
        }
        // Fails, leaving it, unless it's empty.
        let _ = std::fs::remove_dir(&old_os);
        Ok(())
    }

    fn save_file(&mut self, note: &mut Note, r: Resource, state: &mut SourceState, report: &mut Report) -> Result<()> {
        let bytes = r.data.finish().ok_or_else(|| Error::Import("a file in this note is damaged".into()))?;
        let hash = md5_hex(&bytes);
        if bytes.is_empty() || note.files.iter().any(|f| f.hash == hash) {
            return Ok(());
        }
        if note.place.is_none() {
            note.place = Some(self.place(note, state)?);
        }
        let modified = note.modified();
        let Some(place) = note.place.as_mut() else { return Ok(()) };
        let wanted = if r.file_name.is_empty() {
            let ext: String = r
                .mime
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .take(8)
                .collect();
            let n = note.files.len() + 1;
            if ext.is_empty() { format!("attachment-{n}") } else { format!("attachment-{n}.{ext}") }
        } else {
            r.file_name.clone()
        };
        let base = naming::sanitize(&wanted, 150);
        let (stem, ext) = match base.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => (stem.to_owned(), format!(".{ext}")),
            _ => (base.clone(), String::new()),
        };
        let name = (1..)
            .map(|n| if n == 1 { base.clone() } else { format!("{stem} ({n}){ext}") })
            .find(|n| place.names.insert(fold(n)))
            .unwrap_or(base);
        put_file(self.drive, &place.folder.join(&name)?, &bytes, modified, report)?;
        note.files.push(NoteFile { hash, name, mime: r.mime });
        Ok(())
    }

    fn save_note(&mut self, mut note: Note, state: &mut SourceState, report: &mut Report) -> Result<()> {
        let place = match note.place.take() {
            Some(place) => place,
            None => self.place(&note, state)?,
        };
        let folder = place.folder.name().unwrap_or_default().to_owned();
        note.tasks.sort_by(|a, b| a.sort.cmp(&b.sort).then_with(|| a.title.cmp(&b.title)));
        let body = note_text(self.patterns, &note.content, &note.files, &folder, &note.tasks);
        let time =
            |t: Option<DateTime<Utc>>| t.map(|t| t.to_rfc3339_opts(SecondsFormat::Secs, true)).unwrap_or_default();
        let doc = Doc {
            fields: vec![
                ("service", INFO.name.into()),
                ("notebook", self.name.into()),
                ("created", time(note.created).into()),
                ("updated", time(note.updated).into()),
                ("tags", json!(note.tags)),
                ("author", note.author.clone().into()),
                ("source_url", note.source_url.clone().into()),
                ("attachments", Value::from(note.files.iter().map(|f| f.name.clone()).collect::<Vec<_>>())),
            ],
            title: if note.title.is_empty() { "Untitled note".into() } else { note.title.clone() },
            body,
        };
        put_doc(self.drive, &place.doc, &doc, note.modified(), report)
    }
}

/// The innermost element and its parent: ("resource", "data").
fn top(stack: &[String]) -> (&str, &str) {
    match stack {
        [.., parent, name] => (parent, name),
        [name] => ("", name),
        [] => ("", ""),
    }
}

/// Elements whose text is kept (everything else, like recognition data, is skipped as it's read).
fn wanted(stack: &[String]) -> bool {
    matches!(
        top(stack),
        ("note", "title" | "content" | "created" | "updated" | "tag")
            | ("note-attributes", "author" | "source-url")
            | (
                "task",
                "title"
                    | "taskStatus"
                    | "dueDate"
                    | "dueDateUIOption"
                    | "taskFlag"
                    | "taskGroupNoteLevelID"
                    | "sortWeight"
            )
            | ("resource", "mime")
            | ("resource-attributes", "file-name")
    )
}

/// ENEX times: "20260512T091400Z" (UTC).
fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    NaiveDateTime::parse_from_str(text, "%Y%m%dT%H%M%SZ")
        .map(|t| t.and_utc())
        .ok()
        .or_else(|| DateTime::parse_from_rfc3339(text).ok().map(|t| t.with_timezone(&Utc)))
}

/// A task as one line: "☐ Book ryokan · due 2026-05-20 · flagged".
fn task_line(task: &Task) -> String {
    let mut line = format!("{} {}", if task.done { "☑" } else { "☐" }, task.title);
    if let Some(due) = task.due {
        let due = due.with_timezone(&chrono::Local);
        line.push_str(&format!(" · due {}", due.format(if task.due_time { "%Y-%m-%d %H:%M" } else { "%Y-%m-%d" })));
    }
    if task.flagged {
        line.push_str(" · flagged");
    }
    line
}

/// A note's ENML (Evernote's XHTML) as readable Markdown: checkboxes and ticked checklist items
/// become ☑/☐, tasks are listed where their group sits (or at the end), images and files link to
/// where they were saved (in `folder`, beside the note), and encrypted text is left out.
fn note_text(patterns: &Patterns, enml: &str, files: &[NoteFile], folder: &str, tasks: &[Task]) -> String {
    let mut linked = HashSet::new();
    let html = patterns.prolog.replace_all(enml, "");
    let html = patterns.todo.replace_all(&html, |caps: &regex::Captures<'_>| {
        if caps[1].to_ascii_lowercase().replace(' ', "").contains("checked=\"true\"") { "☑ " } else { "☐ " }
    });
    // Evernote 10's checklists: `<li style="--en-checked:true;">`.
    let html = patterns.checked.replace_all(&html, |caps: &regex::Captures<'_>| {
        let mark = if caps[2].eq_ignore_ascii_case("true") { "☑" } else { "☐" };
        // Inside the item's first line, so the mark stays on it.
        format!("<li{}{}>{}{mark} ", &caps[1], &caps[3], caps.get(4).map_or("", |m| m.as_str()))
    });
    // Each task group's place, swapped for its tasks after the HTML becomes text.
    let mut groups: Vec<String> = Vec::new();
    let html = patterns.task_group.replace_all(&html, |caps: &regex::Captures<'_>| {
        let id = patterns.en_id.captures(&caps[1]).map(|c| c[1].trim().to_owned()).unwrap_or_default();
        groups.push(id);
        format!("<div>\u{e002}{}\u{e003}</div>", groups.len() - 1)
    });
    let html = patterns.media.replace_all(&html, |caps: &regex::Captures<'_>| {
        let hash = patterns.hash.captures(&caps[1]).map(|h| h[1].to_ascii_lowercase()).unwrap_or_default();
        match files.iter().position(|f| f.hash == hash) {
            Some(i) => {
                linked.insert(i);
                // Swapped for the link after the HTML becomes text.
                format!(" \u{e000}{i}\u{e001} ")
            }
            None => " [a file that isn't in the export] ".to_owned(),
        }
    });
    let html = patterns.crypt.replace_all(&html, "[encrypted text]");
    let html = patterns.note.replace_all(&html, "<${1}div");
    let html = limit_nesting(&html);
    let mut text = html2text::config::plain()
        .string_from_read(html.as_bytes(), NO_WRAP)
        .unwrap_or_else(|_| html.clone().into_owned());

    let link_to = |f: &NoteFile| {
        let url = format!("{}/{}", encode(folder), encode(&f.name));
        let link = link(&f.name, &url);
        if f.mime.starts_with("image/") { format!("!{link}") } else { link }
    };
    for (i, file) in files.iter().enumerate() {
        text = text.replace(&format!("\u{e000}{i}\u{e001}"), &link_to(file));
    }
    let mut placed = vec![false; tasks.len()];
    for (i, group) in groups.iter().enumerate() {
        let lines: Vec<String> = tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| !group.is_empty() && t.group == *group)
            .map(|(n, t)| {
                placed[n] = true;
                task_line(t)
            })
            .collect();
        text = text.replace(&format!("\u{e002}{i}\u{e003}"), &lines.join("\n"));
    }
    let unplaced: Vec<String> =
        tasks.iter().zip(&placed).filter(|(_, placed)| !**placed).map(|(t, _)| task_line(t)).collect();
    if !unplaced.is_empty() {
        text.push_str(&format!("\n\nTasks:\n\n{}\n", unplaced.join("\n")));
    }
    let unlinked: Vec<String> = files
        .iter()
        .enumerate()
        .filter(|(i, _)| !linked.contains(i))
        .map(|(_, f)| format!("- {}", link_to(f)))
        .collect();
    if !unlinked.is_empty() {
        text.push_str(&format!("\n\nAttachments:\n\n{}\n", unlinked.join("\n")));
    }
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let text = lines.join("\n").replace('\u{a0}', " ");
    patterns.blank_lines.replace_all(text.trim(), "\n\n").into_owned()
}

/// A name made safe inside a Markdown link address.
fn encode(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '%' => out.push_str("%25"),
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '#' => out.push_str("%23"),
            '[' => out.push_str("%5B"),
            ']' => out.push_str("%5D"),
            c => out.push(c),
        }
    }
    out
}

/// Base64 decoded a piece at a time, as the XML reader hands it over. Line breaks and spaces are
/// skipped; anything else that isn't Base64 marks the data as damaged.
#[derive(Default)]
struct Base64 {
    out: Vec<u8>,
    bits: u32,
    count: u8,
    padded: bool,
    damaged: bool,
}

impl Base64 {
    fn push(&mut self, text: &str) {
        self.out.reserve(text.len() / 4 * 3);
        for b in text.bytes() {
            let value = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' | b'-' => 62,
                b'/' | b'_' => 63,
                b'=' => {
                    self.padded = true;
                    continue;
                }
                b if b.is_ascii_whitespace() => continue,
                _ => {
                    self.damaged = true;
                    continue;
                }
            };
            if self.padded {
                self.damaged = true;
                continue;
            }
            self.bits = (self.bits << 6) | u32::from(value);
            self.count += 6;
            if self.count >= 8 {
                self.count -= 8;
                self.out.push((self.bits >> self.count) as u8);
                self.bits &= (1 << self.count) - 1;
            }
        }
    }

    /// The decoded bytes, or `None` if the data was damaged.
    fn finish(self) -> Option<Vec<u8>> {
        (!self.damaged).then_some(self.out)
    }
}

/// MD5 (RFC 1321) as hex. Evernote names a note's images and files by the MD5 of their bytes.
fn md5_hex(data: &[u8]) -> String {
    const SHIFTS: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14,
        20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6,
        10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76a_a478, 0xe8c7_b756, 0x2420_70db, 0xc1bd_ceee, 0xf57c_0faf, 0x4787_c62a, 0xa830_4613, 0xfd46_9501,
        0x6980_98d8, 0x8b44_f7af, 0xffff_5bb1, 0x895c_d7be, 0x6b90_1122, 0xfd98_7193, 0xa679_438e, 0x49b4_0821,
        0xf61e_2562, 0xc040_b340, 0x265e_5a51, 0xe9b6_c7aa, 0xd62f_105d, 0x0244_1453, 0xd8a1_e681, 0xe7d3_fbc8,
        0x21e1_cde6, 0xc337_07d6, 0xf4d5_0d87, 0x455a_14ed, 0xa9e3_e905, 0xfcef_a3f8, 0x676f_02d9, 0x8d2a_4c8a,
        0xfffa_3942, 0x8771_f681, 0x6d9d_6122, 0xfde5_380c, 0xa4be_ea44, 0x4bde_cfa9, 0xf6bb_4b60, 0xbebf_bc70,
        0x289b_7ec6, 0xeaa1_27fa, 0xd4ef_3085, 0x0488_1d05, 0xd9d4_d039, 0xe6db_99e5, 0x1fa2_7cf8, 0xc4ac_5665,
        0xf429_2244, 0x432a_ff97, 0xab94_23a7, 0xfc93_a039, 0x655b_59c3, 0x8f0c_cc92, 0xffef_f47d, 0x8584_5dd1,
        0x6fa8_7e4f, 0xfe2c_e6e0, 0xa301_4314, 0x4e08_11a1, 0xf753_7e82, 0xbd3a_f235, 0x2ad7_d2bb, 0xeb86_d391,
    ];
    let mut state: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    let mut block = |chunk: &[u8; 64]| {
        let words = chunk.as_chunks::<4>().0;
        let m: [u32; 16] = std::array::from_fn(|i| u32::from_le_bytes(words[i]));
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let rotated = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]).rotate_left(SHIFTS[i]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(rotated);
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(v);
        }
    };
    let (blocks, rest) = data.as_chunks::<64>();
    for chunk in blocks {
        block(chunk);
    }
    // The rest, a 1 bit, zeros, and the length in bits.
    let mut tail = rest.to_vec();
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_le_bytes());
    for chunk in tail.as_chunks::<64>().0 {
        block(chunk);
    }
    state.iter().flat_map(|s| s.to_le_bytes()).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_the_reference_values() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(md5_hex(b"The quick brown fox jumps over the lazy dog"), "9e107d9d372bb6826bd81d3542a419d6");
        let long = "1234567890".repeat(8);
        assert_eq!(md5_hex(long.as_bytes()), "57edf4a22be3c955ac49da2e2107b67a");
    }

    #[test]
    fn base64_decodes_in_pieces_across_line_breaks() {
        let mut data = Base64::default();
        data.push("TWFu\nTW");
        data.push("E=\r\n");
        assert_eq!(data.finish().expect("valid"), b"ManMa");
        let mut one = Base64::default();
        one.push("TQ==");
        assert_eq!(one.finish().expect("valid"), b"M");
        let mut damaged = Base64::default();
        damaged.push("TW*u");
        assert!(damaged.finish().is_none());
    }

    #[test]
    fn enex_times_are_utc() {
        let at = parse_time("20260512T091400Z").expect("time");
        assert_eq!(at.to_rfc3339_opts(SecondsFormat::Secs, true), "2026-05-12T09:14:00Z");
        assert!(parse_time("yesterday").is_none());
    }

    #[test]
    fn enml_becomes_markdown_with_checkboxes_and_links_to_files() {
        let enml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE en-note SYSTEM "http://xml.evernote.com/pub/enml2.dtd">
<en-note><div><b>Packing</b> list</div><div><en-todo checked="true"/>Passport</div><div><en-todo/>Adapter&nbsp;plug</div>
<div><en-media type="image/png" hash="0CC175B9C0F1B6A831C399E269772661"/></div><div><en-media type="application/pdf" hash="ffff"></en-media></div>
<en-crypt hint="pin">U2FsdGVkX1+abc</en-crypt><ul><li>Tokyo</li><li>Kyoto</li></ul></en-note>"#;
        let files = [
            NoteFile {
                hash: "0cc175b9c0f1b6a831c399e269772661".into(),
                name: "map (1).png".into(),
                mime: "image/png".into(),
            },
            NoteFile {
                hash: "92eb5ffee6ae2fec3ad71c777531578f".into(),
                name: "ticket.pdf".into(),
                mime: "application/pdf".into(),
            },
        ];
        let text = note_text(&Patterns::new().expect("patterns"), enml, &files, "Japan trip", &[]);
        assert!(text.contains("**Packing** list"), "{text}");
        assert!(text.contains("☑ Passport") && text.contains("☐ Adapter plug"), "{text}");
        assert!(text.contains("![map (1).png](Japan%20trip/map%20%281%29.png)"), "{text}");
        assert!(text.contains("[a file that isn't in the export]"), "{text}");
        assert!(text.contains("[encrypted text]") && !text.contains("U2Fsd"), "{text}");
        assert!(text.contains("* Tokyo\n* Kyoto"), "{text}");
        assert!(
            text.ends_with("Attachments:\n\n- [ticket.pdf](Japan%20trip/ticket.pdf)"),
            "files not shown in the note are listed: {text}"
        );
    }
}
