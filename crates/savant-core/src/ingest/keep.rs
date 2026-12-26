//! Google Keep, from Google Takeout ("Keep"): one document per note, named by its title.
//!
//! ```text
//! /personal/keep/alex@gmail.com/Groceries.md
//! /personal/keep/alex@gmail.com/Pitch ideas.md
//! /personal/keep/alex@gmail.com/attachments/1b2c3d4e.jpg     photos, drawings and recordings
//! ```
//!
//! Takeout has each note twice, as JSON (read here) and as HTML (ignored). A note keeps its file
//! when it's edited or renamed; notes in the bin are skipped, and archived ones are marked.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Local, TimeZone};
use serde_json::{Value, json};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, link, one_line, put_doc, put_file};
use crate::ingest::{Report, safe_name, source_folder, takeout};
use crate::state::{ItemState, SourceState};
use crate::{Drive, Error, Result, VPath, naming};

pub const INFO: Connector = Connector {
    id: "keep",
    name: "Google Keep",
    category: Category::Google,
    service: "keep",
    brings: "Every note and list, with their labels and images.",
    steps: &["Go to takeout.google.com and choose only Keep.", "Download it and import the .zip."],
    url: Some("https://takeout.google.com/"),
    accepts: &["zip", "json"],
    live: None,
    default_vault: "personal",
    unit: ("note", "notes"),
};

/// Attachments bigger than this are left out.
const MAX_ATTACHMENT_BYTES: usize = 100 << 20;

struct Note {
    /// Stays the same when the note is edited or renamed: when it was created.
    id: String,
    title: String,
    text: String,
    /// (ticked, text) for a list.
    items: Vec<(bool, String)>,
    labels: Vec<String>,
    pinned: bool,
    archived: bool,
    trashed: bool,
    created: Option<DateTime<Local>>,
    edited: Option<DateTime<Local>>,
    /// (file name as the note gives it, type), e.g. ("1b2c3d4e.jpeg", "image/jpeg").
    attachments: Vec<(String, String)>,
    /// Links Keep previewed: (title, url).
    links: Vec<(String, String)>,
    shared_with: Vec<String>,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut report = Report::default();
    let mut notes = Vec::new();
    let keep_files = keep_files(export);
    for name in note_files(export, &keep_files) {
        match export.read_json(name) {
            Ok(json) => notes.extend(note_from_json(&json, archive::file_name(name))),
            Err(e) => report.warnings.push(e.to_string()),
        }
    }
    if notes.is_empty() {
        return Err(Error::Import(
            "this doesn't look like a Google Keep export: choose Keep on takeout.google.com and import the .zip".into(),
        ));
    }
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let attachments = AttachmentFiles::index(&keep_files);
    let mut files = ItemFiles::load(drive, format!("keep {} {account}", target.vault))?;
    // The same note twice (two Takeouts picked together): the version edited last counts.
    let mut latest: HashMap<&str, &Note> = HashMap::new();
    for note in &notes {
        let newer = latest.get(note.id.as_str()).is_none_or(|seen| note.edited > seen.edited);
        if newer {
            latest.insert(&note.id, note);
        }
    }
    for note in notes.iter().filter(|n| latest.get(n.id.as_str()).is_some_and(|l| std::ptr::eq(*l, *n))) {
        if note.trashed {
            continue;
        }
        let path = files.path(drive, &note.id, &base, &note.title)?;
        let saved = save_attachments(drive, export, &attachments, note, &base, &mut report)?;
        put_doc(drive, &path, &note_doc(note, &saved), note.edited.map(|t| t.timestamp()), &mut report)?;
    }
    files.save(drive)?;
    Ok(report)
}

/// The files in Keep's folder: "Keep", or what Takeout calls it in the account's language ("Google
/// Notizen", "Conservar"), or a folder of notes whatever it's called.
fn keep_files(export: &Archive) -> Vec<&str> {
    let folders = takeout::folders(export);
    let mut files = takeout::entries_in(export, &folders, takeout::Holds::Keep);
    let seen: HashSet<&str> = files.iter().copied().collect();
    let named = export.names().filter(|n| takeout::in_folder_named(n, takeout::Holds::Keep));
    let more: Vec<&str> = named.filter(|n| !seen.contains(n)).collect();
    files.extend(more);
    files
}

/// The notes' JSON files: in Takeout's Keep folder, or the JSON files picked on their own.
fn note_files<'a>(export: &'a Archive, keep_files: &[&'a str]) -> Vec<&'a str> {
    let in_keep: Vec<&str> = keep_files.iter().copied().filter(|n| n.to_lowercase().ends_with(".json")).collect();
    if !in_keep.is_empty() || takeout::looks_like_takeout(export) {
        return in_keep;
    }
    export.matching(|n| n.ends_with(".json"))
}

fn note_from_json(json: &Value, file: &str) -> Option<Note> {
    let usec = |k: &str| json.get(k).and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()));
    let (created, edited) = (usec("createdTimestampUsec"), usec("userEditedTimestampUsec"));
    let has_content = ["textContent", "listContent", "title"].iter().any(|k| json.get(k).is_some());
    if !has_content || (created.is_none() && edited.is_none()) {
        return None;
    }
    let time = |us: Option<i64>| {
        us.filter(|us| *us > 0).and_then(|us| Local.timestamp_opt(us.div_euclid(1_000_000), 0).single())
    };
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
    let flag = |k: &str| json.get(k).and_then(Value::as_bool).unwrap_or(false);
    let list = |k: &str| json.get(k).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();

    let items: Vec<(bool, String)> = list("listContent")
        .iter()
        .map(|i| (i.get("isChecked").and_then(Value::as_bool).unwrap_or(false), text(i, "text")))
        .filter(|(_, t)| !t.trim().is_empty())
        .collect();
    let body = text(json, "textContent");
    let title = Some(one_line(&text(json, "title")))
        .filter(|t| !t.is_empty())
        .or_else(|| first_words(&body))
        .or_else(|| items.first().and_then(|(_, t)| first_words(t)))
        .unwrap_or_else(|| "Untitled note".to_owned());
    Some(Note {
        id: match created {
            Some(us) => format!("created {us}"),
            None => format!("file {file}"),
        },
        title,
        text: body,
        items,
        labels: list("labels").iter().map(|l| one_line(&text(l, "name"))).filter(|l| !l.is_empty()).collect(),
        pinned: flag("isPinned"),
        archived: flag("isArchived"),
        trashed: flag("isTrashed"),
        created: time(created),
        edited: time(edited).or(time(created)),
        attachments: list("attachments")
            .iter()
            .map(|a| (text(a, "filePath"), text(a, "mimetype")))
            .filter(|(path, _)| !path.trim().is_empty())
            .collect(),
        links: list("annotations")
            .iter()
            .map(|a| (one_line(&text(a, "title")), text(a, "url")))
            .filter(|(_, url)| !url.trim().is_empty())
            .collect(),
        shared_with: list("sharees")
            .iter()
            .filter(|s| s.get("isOwner").and_then(Value::as_bool) != Some(true))
            .map(|s| text(s, "email"))
            .filter(|e| !e.trim().is_empty())
            .collect(),
    })
}

/// A title for an untitled note: the first words of its first line.
fn first_words(text: &str) -> Option<String> {
    let line = one_line(text.lines().find(|l| !l.trim().is_empty())?);
    let mut words: Vec<&str> = line.split(' ').take(8).collect();
    while words.len() > 1 && words.join(" ").chars().count() > 60 {
        words.pop();
    }
    let title: String = words.join(" ").chars().take(60).collect();
    Some(title).filter(|t| !t.is_empty())
}

/// The export's attachment files, found by name. Takeout sometimes gives a file another extension
/// than the note says (`.jpg` for `.jpeg`), so they're also found by name without the extension.
struct AttachmentFiles<'a> {
    by_name: HashMap<String, &'a str>,
    by_stem: HashMap<String, &'a str>,
}

impl<'a> AttachmentFiles<'a> {
    fn index(keep_files: &[&'a str]) -> Self {
        let mut files = Self { by_name: HashMap::new(), by_stem: HashMap::new() };
        for &name in keep_files {
            let lower = name.to_lowercase();
            if lower.ends_with(".json") || lower.ends_with(".html") {
                continue;
            }
            let file = archive::file_name(name).to_lowercase();
            files.by_stem.entry(stem(&file).to_owned()).or_insert(name);
            files.by_name.insert(file, name);
        }
        files
    }

    /// The file for an attachment. The note's name for it is only matched, never used as a path.
    fn find(&self, wanted: &str) -> Option<&'a str> {
        let wanted = archive::file_name(wanted.trim()).to_lowercase();
        self.by_name.get(&wanted).or_else(|| self.by_stem.get(stem(&wanted))).copied()
    }
}

fn stem(file: &str) -> &str {
    file.rsplit_once('.').map_or(file, |(stem, _)| stem)
}

/// Saves a note's attachments under `attachments/`. Returns (saved name, is an image) for each.
fn save_attachments(
    drive: &Drive,
    export: &Archive,
    files: &AttachmentFiles<'_>,
    note: &Note,
    base: &VPath,
    report: &mut Report,
) -> Result<Vec<(String, bool)>> {
    let mut saved = Vec::new();
    for (wanted, kind) in &note.attachments {
        let Some(found) = files.find(wanted) else {
            report.warnings.push(format!("{:?}: {wanted} isn't in the export", note.title));
            continue;
        };
        let bytes = export.read(found)?;
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            report.warnings.push(format!("{:?}: {wanted} is over 100 MB, left out", note.title));
            continue;
        }
        let name = safe_name(archive::file_name(found));
        let path = base.join("attachments")?.join(&name)?;
        put_file(drive, &path, &bytes, note.edited.map(|t| t.timestamp()), report)?;
        let image = kind.starts_with("image/")
            || matches!(stem_ext(&name).as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic");
        saved.push((name, image));
    }
    Ok(saved)
}

fn stem_ext(name: &str) -> String {
    name.rsplit_once('.').map(|(_, ext)| ext.to_lowercase()).unwrap_or_default()
}

fn note_doc(note: &Note, attachments: &[(String, bool)]) -> Doc<'static> {
    let mut body = String::new();
    if note.archived {
        body.push_str("*Archived in Keep.*\n\n");
    }
    if !note.text.trim().is_empty() {
        body.push_str(&format!("{}\n\n", note.text.trim_end()));
    }
    for (ticked, text) in &note.items {
        body.push_str(&format!("- [{}] {}\n", if *ticked { "x" } else { " " }, one_line(text)));
    }
    if !note.items.is_empty() {
        body.push('\n');
    }
    for (name, image) in attachments {
        body.push_str(&format!("{}{}\n\n", if *image { "!" } else { "" }, link(name, &format!("attachments/{name}"))));
    }
    if !note.links.is_empty() {
        body.push_str("## Links\n\n");
        for (title, url) in &note.links {
            body.push_str(&format!("- {}\n", link(if title.is_empty() { url } else { title }, url)));
        }
    }
    let time = |t: Option<DateTime<Local>>| t.map(|t| t.to_rfc3339()).unwrap_or_default();
    let yes = |b: bool| if b { Value::Bool(true) } else { Value::Null };
    Doc {
        fields: vec![
            ("service", INFO.name.into()),
            ("title", note.title.clone().into()),
            ("created", time(note.created).into()),
            ("edited", time(note.edited).into()),
            ("labels", json!(note.labels)),
            ("pinned", yes(note.pinned)),
            ("archived", yes(note.archived)),
            ("shared_with", json!(note.shared_with)),
        ],
        title: note.title.clone(),
        body,
    }
}

/// Where each item that has a document of its own goes (a note, a contact, a task list, a
/// playlist, a book): where it was filed before, so edits update it in place and renames don't make
/// a copy; or, for a new one, a free `name.md` — numbered when another item's name cleans up the
/// same or differs only in case. New items are recorded at once, so an import that stops part-way
/// never files them twice. Shared by Keep, Tasks, Contacts, YouTube, Maps and Kindle.
pub(crate) struct ItemFiles {
    key: String,
    state: SourceState,
    /// Every recorded path, as the disk compares names.
    taken: HashSet<String>,
    /// The names in each folder on disk (as the disk compares names), read once per folder.
    on_disk: HashMap<String, HashSet<String>>,
}

impl ItemFiles {
    pub(crate) fn load(drive: &Drive, key: String) -> Result<Self> {
        let state = SourceState::load(drive, &key)?;
        let taken = state.items.values().map(|item| crate::vpath::fold(&item.path)).collect();
        Ok(Self { key, state, taken, on_disk: HashMap::new() })
    }

    /// Whether `file` is already in `folder` on disk, ignoring case and how accents are written.
    fn on_disk(&mut self, drive: &Drive, folder: &VPath, file: &str) -> bool {
        let names = self.on_disk.entry(folder.to_string()).or_insert_with(|| {
            std::fs::read_dir(drive.os_path(folder))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| crate::vpath::fold(&e.file_name().to_string_lossy()))
                .collect()
        });
        names.contains(&crate::vpath::fold(file))
    }

    /// The document for item `id`, called `name` (made safe) in `folder` if it's new.
    pub(crate) fn path(&mut self, drive: &Drive, id: &str, folder: &VPath, name: &str) -> Result<VPath> {
        if let Some(path) = self.state.items.get(id).and_then(|item| VPath::parse(&item.path).ok()) {
            return Ok(path);
        }
        let stem = naming::sanitize(name, 120);
        let mut n = 1;
        let path = loop {
            let file = if n == 1 { format!("{stem}.md") } else { format!("{stem} ({n}).md") };
            let path = folder.join(&file)?;
            if !self.taken.contains(&crate::vpath::fold(&path.to_string())) && !self.on_disk(drive, folder, &file) {
                break path;
            }
            n += 1;
        };
        self.record(drive, id, &path)?;
        Ok(path)
    }

    /// Like `path`, but a document already at the plain name that no item has claimed is this
    /// item's: it was filed before items were recorded.
    pub(crate) fn path_adopting(&mut self, drive: &Drive, id: &str, folder: &VPath, name: &str) -> Result<VPath> {
        if self.state.items.contains_key(id) {
            return self.path(drive, id, folder, name);
        }
        let plain = folder.join(&format!("{}.md", naming::sanitize(name, 120)))?;
        if !self.taken.contains(&crate::vpath::fold(&plain.to_string())) && drive.os_path(&plain).is_file() {
            self.record(drive, id, &plain)?;
            return Ok(plain);
        }
        self.path(drive, id, folder, name)
    }

    fn record(&mut self, drive: &Drive, id: &str, path: &VPath) -> Result<()> {
        self.taken.insert(crate::vpath::fold(&path.to_string()));
        if let (Some(folder), Some(file)) = (path.parent(), path.name())
            && let Some(names) = self.on_disk.get_mut(&folder.to_string())
        {
            names.insert(crate::vpath::fold(file));
        }
        self.state.record(drive, &self.key, id.to_owned(), ItemState { path: path.to_string(), version: None })
    }

    pub(crate) fn save(self, drive: &Drive) -> Result<()> {
        self.state.save(drive, &self.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_note_reads_its_items_labels_and_flags() {
        let json = json!({
            "color": "DEFAULT", "isTrashed": false, "isPinned": true, "isArchived": false, "title": "",
            "listContent": [{ "textHtml": "Oat milk", "text": "Oat milk", "isChecked": true }, { "text": "Coffee beans", "isChecked": false }],
            "labels": [{ "name": "Home" }], "userEditedTimestampUsec": 1_778_603_400_000_000_i64, "createdTimestampUsec": 1_778_600_000_000_000_i64,
            "sharees": [{ "isOwner": true, "type": "WRITER", "email": "alex@gmail.com" }, { "isOwner": false, "type": "WRITER", "email": "sam@gmail.com" }]
        });
        let note = note_from_json(&json, "Groceries.json").expect("a note");
        assert_eq!(note.title, "Oat milk", "untitled: named by its first item");
        assert_eq!(note.items, [(true, "Oat milk".to_owned()), (false, "Coffee beans".to_owned())]);
        assert_eq!((note.labels.as_slice(), note.pinned), (&["Home".to_owned()][..], true));
        assert_eq!(note.shared_with, ["sam@gmail.com"]);
        assert_eq!(note.id, "created 1778600000000000");
        let doc = note_doc(&note, &[]).render();
        assert!(doc.contains("- [x] Oat milk\n- [ ] Coffee beans\n") && doc.contains("pinned: true"), "{doc}");
        assert!(note_from_json(&json!({ "title": "x" }), "x.json").is_none(), "no timestamps: not a note");
    }

    #[test]
    fn untitled_notes_are_named_by_their_first_words() {
        assert_eq!(
            first_words("\n  Ask Sarah about the pro rata rights and the board seat before Friday\nsecond line")
                .as_deref(),
            Some("Ask Sarah about the pro rata rights and")
        );
        assert_eq!(first_words("   "), None);
    }
}
