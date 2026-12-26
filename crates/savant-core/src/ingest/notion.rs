//! Notion, from Settings → Workspace → General → "Export all workspace content" as Markdown & CSV:
//!
//! ```text
//! /work/notion/me/Roadmap.md                  a page (Notion's id dropped from the name)
//! /work/notion/me/Roadmap/Q3 launch.md        its sub-pages, in a folder named after it
//! /work/notion/me/Roadmap/diagram.png         images and files on the page
//! /work/notion/me/Roadmap/Tasks.md            a database, as a table linking to each row
//! /work/notion/me/Roadmap/Tasks/Ship v2.md    a row's own page
//! ```
//!
//! Notion names everything "Title <32-character id>", and big workspaces come as a zip of zips
//! (`Export-…-Part-1.zip`). Each page's id is remembered, so a page renamed in Notion keeps its
//! file, and links between pages are rewritten to point at the files here.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use regex::Regex;
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::Archive;
use crate::ingest::doc::{Doc, csv_rows, link, one_line, put_doc, put_file};
use crate::ingest::{Report, source_folder};
use crate::state::{ItemState, SourceState};
use crate::vpath::fold;
use crate::{Drive, Error, Result, VPath, naming};

pub const INFO: Connector = Connector {
    id: "notion",
    name: "Notion",
    category: Category::Notes,
    service: "notion",
    brings: "Pages, sub-pages and databases, with their images and files.",
    steps: &[
        "In Notion open Settings → Workspace → General → Export all workspace content, and choose Markdown & CSV.",
        "Download the .zip from the email Notion sends you, and import it.",
    ],
    url: Some("https://www.notion.so/"),
    accepts: &["zip"],
    live: None,
    default_vault: "work",
    unit: ("page", "pages"),
};

/// The longest a database cell gets in its table when the row has its own page (which has it all).
const MAX_CELL_CHARS: usize = 300;

/// What one folder of the export holds.
#[derive(Default)]
struct Folder<'a> {
    folders: BTreeSet<&'a str>,
    /// (file name, the entry to read it by)
    files: Vec<(&'a str, &'a str)>,
}

/// A page or database in one folder: its .md or .csv and its folder of sub-pages share an id.
#[derive(Default)]
struct Node<'a> {
    id: Option<String>,
    title: String,
    page: Option<&'a str>,
    table: Option<&'a str>,
    /// The "_all" CSV, which has every column and row (the plain one only shows the view's).
    table_all: Option<&'a str>,
    folder: Option<String>,
}

enum Work<'a> {
    Page { entry: &'a str, path: VPath, dir: String, id: String, title: String, database: Option<String> },
    Table { entry: &'a str, path: VPath, id: String, title: String, rows: Option<String> },
    File { entry: &'a str, path: VPath },
}

/// Where everything in the export goes, worked out before anything is written so links between
/// pages can point anywhere.
#[derive(Default)]
struct Plan<'a> {
    work: Vec<Work<'a>>,
    /// Export path (`Roadmap <id>/Tasks <id>.csv`) → where it went.
    targets: HashMap<String, VPath>,
    /// Notion id → where its page or database went.
    by_id: HashMap<String, VPath>,
    /// Export folder → the pages directly in it, as (title, where it went), to link database rows.
    pages_in: HashMap<String, Vec<(String, VPath)>>,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let entries: Vec<(&str, Vec<&str>)> = export.names().filter_map(|n| inner_parts(n).map(|p| (n, p))).collect();
    let file_of = |parts: &[&str]| parts.last().copied().unwrap_or_default().to_owned();
    if !entries.iter().any(|(_, parts)| page_or_table(&file_of(parts)).is_some_and(|(_, id, _)| id.is_some())) {
        let html = entries.iter().any(|(_, parts)| {
            file_of(parts).to_lowercase().strip_suffix(".html").is_some_and(|stem| split_id(stem).1.is_some())
        });
        return Err(Error::Import(if html {
            "this doesn't look like a Notion export in Markdown: it's the HTML one. Export again and choose Markdown & CSV".into()
        } else {
            "this doesn't look like a Notion export: in Notion use Settings → Workspace → General → Export all workspace content, as Markdown & CSV".into()
        }));
    }

    // The export doesn't name the workspace.
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("notion {} {account}", target.vault);
    let mut state = SourceState::load(drive, &key)?;
    let mut report = Report::default();

    let mut tree: BTreeMap<String, Folder<'_>> = BTreeMap::new();
    let mut seen = HashSet::new();
    for (name, parts) in &entries {
        let Some((file, folders)) = parts.split_last() else { continue };
        // Two zip parts can hold the same file: the first one wins.
        if !seen.insert(parts.join("/")) {
            continue;
        }
        for i in 0..folders.len() {
            tree.entry(folders[..i].join("/")).or_default().folders.insert(folders[i]);
        }
        tree.entry(folders.join("/")).or_default().files.push((file, name));
    }

    let plan = plan(&tree, &base, &mut state)?;
    for work in &plan.work {
        let (entry, written) = match work {
            Work::Page { entry, path, dir, id, title, database } => {
                let page = Page { entry, path, dir, id, title, database: database.as_deref() };
                (*entry, write_page(drive, export, &plan, &page, &mut report))
            }
            Work::Table { entry, path, id, title, rows } => {
                let pages = rows.as_ref().and_then(|r| plan.pages_in.get(r)).map(Vec::as_slice).unwrap_or_default();
                let database = Database { entry, path, id, title, pages };
                (*entry, write_database(drive, export, &database, &mut report))
            }
            Work::File { entry, path } => {
                (*entry, export.read(entry).and_then(|bytes| put_file(drive, path, &bytes, None, &mut report)))
            }
        };
        if let Err(e) = written {
            report.warnings.push(format!("{entry}: {e}"));
        }
    }
    state.save(drive, &key)?;
    Ok(report)
}

/// The path inside the export without its wrappers (the zip parts and the folder they unzip to),
/// or `None` for files to leave out (macOS's `__MACOSX` copies, hidden files).
fn inner_parts(name: &str) -> Option<Vec<&str>> {
    let mut parts: Vec<&str> = name.split('/').filter(|p| !p.is_empty()).collect();
    if parts.iter().any(|p| p.starts_with('.') || *p == "__MACOSX") {
        return None;
    }
    while parts.len() > 1 && is_wrapper(parts[0]) {
        parts.remove(0);
    }
    (!parts.is_empty()).then_some(parts)
}

/// "Export-2c1f…-Part-1.zip", "Export-2c1f…" (the folder it unzips to) or any other zip.
fn is_wrapper(part: &str) -> bool {
    let lower = part.to_ascii_lowercase();
    if lower.ends_with(".zip") {
        return true;
    }
    let Some(rest) = lower.strip_prefix("export-") else { return false };
    let rest = match rest.rsplit_once("-part-") {
        Some((before, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => before,
        _ => rest,
    };
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// "Roadmap 0123…cdef" → ("Roadmap", Some(id)). Notion puts a space and the page's 32-character id
/// after every title; an untitled page is just the id.
fn split_id(stem: &str) -> (String, Option<String>) {
    let len = stem.len();
    if len >= 32 && stem.is_char_boundary(len - 32) {
        let (title, id) = stem.split_at(len - 32);
        if id.bytes().all(|b| b.is_ascii_hexdigit()) && (title.is_empty() || title.ends_with(' ')) {
            let title = title.trim();
            let title = if title.is_empty() { "Untitled" } else { title };
            return (title.to_owned(), Some(id.to_ascii_lowercase()));
        }
    }
    (stem.trim().to_owned(), None)
}

/// A page (`Title <id>.md`) or a database (`Title <id>.csv`, `Title <id>_all.csv`): (title, id,
/// and for a database whether it's the "_all" file). `None` for anything else.
fn page_or_table(file: &str) -> Option<(String, Option<String>, Option<bool>)> {
    let lower = file.to_ascii_lowercase();
    if lower.ends_with(".md") {
        let (title, id) = split_id(&file[..file.len() - 3]);
        return Some((title, id, None));
    }
    if lower.ends_with(".csv") {
        let stem = &file[..file.len() - 4];
        let (stem, all) = match stem.strip_suffix("_all") {
            Some(s) => (s, true),
            None => (stem, false),
        };
        let (title, id) = split_id(stem);
        return Some((title, id, Some(all)));
    }
    None
}

/// Names already given out in each drive folder, compared the way the disk compares them, with who
/// holds each (a Notion id, or "" for a file). Names from earlier imports stay with their page.
#[derive(Default)]
struct Names {
    taken: HashMap<String, HashMap<String, String>>,
}

impl Names {
    fn from_state(state: &SourceState) -> Self {
        let mut names = Self::default();
        for (id, item) in &state.items {
            let Ok(path) = VPath::parse(&item.path) else { continue };
            let (Some(parent), Some(name)) = (path.parent(), path.name()) else { continue };
            names.hold(&parent, name.strip_suffix(".md").unwrap_or(name), id);
        }
        names
    }

    /// A page's name holds both "name" (its folder) and "name.md".
    fn hold(&mut self, folder: &VPath, stem: &str, holder: &str) {
        let taken = self.taken.entry(fold(&folder.to_string())).or_default();
        taken.insert(fold(stem), holder.to_owned());
        taken.insert(fold(&format!("{stem}.md")), holder.to_owned());
    }

    fn free(&self, folder: &VPath, name: &str, holder: &str) -> bool {
        self.taken.get(&fold(&folder.to_string())).and_then(|t| t.get(&fold(name))).is_none_or(|h| h == holder)
    }

    /// The name for a page or folder: the one it had (`saved`) if no other page holds it, or its
    /// title made safe, numbered "(2)", "(3)"… when another page has it.
    fn page(&mut self, folder: &VPath, title: &str, holder: &str, saved: Option<String>) -> String {
        let stem = saved.filter(|s| self.free(folder, s, holder)).unwrap_or_else(|| {
            let base = naming::sanitize(title, 120);
            (1..)
                .map(|n| if n == 1 { base.clone() } else { format!("{base} ({n})") })
                .find(|s| self.free(folder, s, holder) && self.free(folder, &format!("{s}.md"), holder))
                .unwrap_or(base)
        });
        self.hold(folder, &stem, holder);
        stem
    }

    /// The name for an image or file (`holder`: where it is in the export), numbered before its
    /// extension when taken — also by another file whose name cleans up the same ("a?.png", "a*.png").
    fn file(&mut self, folder: &VPath, name: &str, holder: &str) -> String {
        let base = naming::sanitize(name, 150);
        let (stem, ext) = match base.rsplit_once('.') {
            Some((stem, ext)) if !stem.trim().is_empty() => (stem.trim_end().to_owned(), format!(".{ext}")),
            _ => (base.clone(), String::new()),
        };
        let chosen = (1..)
            .map(|n| if n == 1 { base.clone() } else { format!("{stem} ({n}){ext}") })
            .find(|s| self.free(folder, s, holder))
            .unwrap_or(base);
        self.taken.entry(fold(&folder.to_string())).or_default().insert(fold(&chosen), holder.to_owned());
        chosen
    }
}

/// Decides where every page, database and file goes, folder by folder from the top, and records
/// each page's place in `state`.
fn plan<'a>(tree: &BTreeMap<String, Folder<'a>>, base: &VPath, state: &mut SourceState) -> Result<Plan<'a>> {
    let mut plan = Plan::default();
    let mut names = Names::from_state(state);
    // (export folder, drive folder, the database whose rows it holds)
    let mut queue: VecDeque<(String, VPath, Option<String>)> = VecDeque::from([(String::new(), base.clone(), None)]);
    while let Some((dir, folder, database)) = queue.pop_front() {
        let Some(contents) = tree.get(&dir) else { continue };
        let join = |name: &str| if dir.is_empty() { name.to_owned() } else { format!("{dir}/{name}") };

        let mut nodes: BTreeMap<String, Node<'a>> = BTreeMap::new();
        let mut files = Vec::new();
        for sub in &contents.folders {
            let (title, id) = split_id(sub);
            let node = nodes.entry(id.clone().unwrap_or_else(|| format!("folder {sub}"))).or_default();
            node.id = id;
            node.folder = Some(join(sub));
            if node.title.is_empty() {
                node.title = title;
            }
        }
        for &(file, entry) in &contents.files {
            match page_or_table(file) {
                Some((title, Some(id), kind)) => {
                    let node = nodes.entry(id.clone()).or_default();
                    match kind {
                        None => node.page = Some(entry),
                        Some(true) => node.table_all = Some(entry),
                        Some(false) => node.table = Some(entry),
                    }
                    node.id = Some(id);
                    // The page's own file names it best (a folder's name can be cut shorter).
                    if node.title.is_empty() || kind.is_none() {
                        node.title = title;
                    }
                }
                _ => files.push((file, entry)),
            }
        }

        let mut ordered: Vec<(String, Node<'a>)> = nodes.into_iter().collect();
        ordered.sort_by(|a, b| fold(&a.1.title).cmp(&fold(&b.1.title)).then_with(|| a.0.cmp(&b.0)));
        for (key, node) in ordered {
            // The name it was given before, if it's still in the same folder.
            let saved = node.id.as_ref().and_then(|id| state.items.get(id)).and_then(|item| {
                let path = VPath::parse(&item.path).ok()?;
                let name = path.name()?;
                (path.parent().is_some_and(|p| fold(&p.to_string()) == fold(&folder.to_string())))
                    .then(|| name.strip_suffix(".md").unwrap_or(name).to_owned())
            });
            let stem = names.page(&folder, &node.title, &key, saved);
            let doc = folder.join(&format!("{stem}.md"))?;
            let sub = folder.join(&stem)?;
            let table = node.table_all.or(node.table);
            if let Some(entry) = node.page {
                plan.work.push(Work::Page {
                    entry,
                    path: doc.clone(),
                    dir: dir.clone(),
                    id: node.id.clone().unwrap_or_default(),
                    title: node.title.clone(),
                    database: database.clone(),
                });
                plan.pages_in.entry(dir.clone()).or_default().push((node.title.clone(), doc.clone()));
            } else if let Some(entry) = table {
                plan.work.push(Work::Table {
                    entry,
                    path: doc.clone(),
                    id: node.id.clone().unwrap_or_default(),
                    title: node.title.clone(),
                    rows: node.folder.clone(),
                });
            }
            for entry in [node.page, node.table, node.table_all].into_iter().flatten() {
                if let Some(parts) = inner_parts(entry) {
                    plan.targets.insert(parts.join("/"), doc.clone());
                }
            }
            let has_doc = node.page.is_some() || table.is_some();
            if let Some(id) = &node.id {
                if has_doc {
                    plan.by_id.insert(id.clone(), doc.clone());
                }
                let path = if has_doc { doc.to_string() } else { sub.to_string() };
                state.items.insert(id.clone(), ItemState { path, version: None });
            }
            if let Some(sub_dir) = node.folder {
                plan.targets.insert(sub_dir.clone(), sub.clone());
                let rows_of = (node.page.is_none() && table.is_some()).then(|| node.title.clone());
                queue.push_back((sub_dir, sub, rows_of));
            }
        }

        files.sort();
        for (file, entry) in files {
            let path = folder.join(&names.file(&folder, file, entry))?;
            plan.targets.insert(join(file), path.clone());
            plan.work.push(Work::File { entry, path });
        }
    }
    Ok(plan)
}

/// A page to write: where it came from and where it goes.
struct Page<'a> {
    entry: &'a str,
    path: &'a VPath,
    /// The export folder it's in, which its links are relative to.
    dir: &'a str,
    id: &'a str,
    title: &'a str,
    /// The database it's a row of.
    database: Option<&'a str>,
}

fn write_page(drive: &Drive, export: &Archive, plan: &Plan<'_>, page: &Page<'_>, report: &mut Report) -> Result<()> {
    let text = export.read_text(page.entry)?;
    let (heading, body) = split_title(&text);
    let from = page.path.parent().unwrap_or_default();
    let body = rewrite_links(body, |url| {
        resolve(plan, page.dir, url).map(|(to, section)| format!("{}{section}", relative(&from, &to)))
    });
    let mut fields = vec![("service", Value::from(INFO.name))];
    if let Some(database) = page.database {
        fields.push(("database", database.into()));
    }
    fields.push(("notion_id", page.id.into()));
    let doc = Doc { fields, title: heading.unwrap_or(page.title).to_owned(), body };
    put_doc(drive, page.path, &doc, None, report)
}

/// A database to write: its CSV, where it goes, and the pages of its rows.
struct Database<'a> {
    entry: &'a str,
    path: &'a VPath,
    id: &'a str,
    title: &'a str,
    pages: &'a [(String, VPath)],
}

fn write_database(drive: &Drive, export: &Archive, database: &Database<'_>, report: &mut Report) -> Result<()> {
    let text = export.read_text(database.entry)?;
    let (body, rows) = table(&text, database.pages, database.path);
    let doc = Doc {
        fields: vec![
            ("service", INFO.name.into()),
            ("database", database.title.into()),
            ("rows", rows.into()),
            ("notion_id", database.id.into()),
        ],
        title: database.title.to_owned(),
        body,
    };
    put_doc(drive, database.path, &doc, None, report)
}

/// Notion starts every page with its "# Title" line: (that title, the rest).
fn split_title(text: &str) -> (Option<&str>, &str) {
    match text.trim_start().strip_prefix("# ") {
        Some(rest) => {
            let (line, body) = rest.split_once('\n').unwrap_or((rest, ""));
            (Some(line.trim()).filter(|t| !t.is_empty()), body.trim_start_matches(['\r', '\n']))
        }
        None => (None, text),
    }
}

/// Where a link on a page in export folder `dir` points in the drive, plus its `#section`: a
/// relative path to another file of the export, or a notion.so address of an exported page.
fn resolve(plan: &Plan<'_>, dir: &str, url: &str) -> Option<(VPath, String)> {
    let url = url.trim();
    let (address, section) = match url.find('#') {
        Some(i) => (&url[..i], url[i..].to_owned()),
        None => (url, String::new()),
    };
    if let Some((_, rest)) = address.split_once("://") {
        let host = rest.split('/').next()?;
        if !(host.ends_with("notion.so") || host.ends_with("notion.site")) {
            return None;
        }
        let id = rest.split('?').next()?.rsplit(['/', '-']).next()?;
        let known = (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| plan.by_id.get(&id.to_ascii_lowercase()))
            .flatten()?;
        return Some((known.clone(), section));
    }
    if address.is_empty() || address.contains(':') {
        return None; // a section of this page, mailto:…
    }
    let mut parts: Vec<String> = dir.split('/').filter(|p| !p.is_empty()).map(str::to_owned).collect();
    for part in percent_decode(address.split('?').next()?).split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p.to_owned()),
        }
    }
    plan.targets.get(&parts.join("/")).cloned().map(|to| (to, section))
}

/// The longest link address looked for.
const MAX_ADDRESS: usize = 2048;

/// Replaces the address of every Markdown link and image (`[text](address)`) that `new` has a
/// replacement for. Addresses can hold parentheses ("Notes (draft) <id>.md"), so they're matched.
fn rewrite_links(text: &str, mut new: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("](") {
        let start = at + 2;
        out.push_str(&rest[..start]);
        let mut depth = 0usize;
        let mut end = None;
        // Addresses are short: looking only this far keeps a long line with many "](" linear.
        for (i, c) in rest[start..].char_indices().take(MAX_ADDRESS) {
            match c {
                '(' => depth += 1,
                ')' if depth == 0 => {
                    end = Some(start + i);
                    break;
                }
                ')' => depth -= 1,
                '\n' => break,
                _ => {}
            }
        }
        let Some(end) = end else {
            rest = &rest[start..];
            continue;
        };
        let url = &rest[start..end];
        out.push_str(&new(url).unwrap_or_else(|| url.to_owned()));
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// A relative link from a drive folder to a file, e.g. `../Tasks/Ship%20v2.md`.
fn relative(from: &VPath, to: &VPath) -> String {
    let (a, b) = (from.parts(), to.parts());
    let common = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let mut parts: Vec<String> = vec!["..".to_owned(); a.len() - common];
    parts.extend(b[common..].iter().map(|p| encode(p)));
    parts.join("/")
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

/// Undoes `%20`-style escapes (Notion writes its links that way).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let hex = |i: usize| bytes.get(i).and_then(|b| (*b as char).to_digit(16));
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(high), Some(low)) = (hex(i + 1), hex(i + 2))
        {
            out.push((high * 16 + low) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A database as a Markdown table, its first column linking each row to the row's own page (found
/// in `pages` by title). Returns the table and how many rows it has.
fn table(csv: &str, pages: &[(String, VPath)], doc: &VPath) -> (String, usize) {
    let mut rows = csv_rows(csv).into_iter().filter(|r| r.iter().any(|c| !c.trim().is_empty()));
    let Some(header) = rows.next() else {
        return ("This database is empty.".into(), 0);
    };
    let mut by_title: HashMap<&str, VecDeque<&VPath>> = HashMap::new();
    for (title, path) in pages {
        by_title.entry(title.trim()).or_default().push_back(path);
    }
    let from = doc.parent().unwrap_or_default();
    let line = |cells: Vec<String>| format!("| {} |", cells.join(" | "));
    let mut lines = vec![
        line(header.iter().map(|h| one_line(h).replace('|', "\\|")).collect()),
        line(vec!["---".to_owned(); header.len()]),
    ];
    let mut count = 0;
    for row in rows {
        count += 1;
        let page = row.first().and_then(|t| by_title.get_mut(t.trim())).and_then(VecDeque::pop_front);
        let cells = (0..header.len())
            .map(|i| {
                let mut cell = clean_cell(row.get(i).map(String::as_str).unwrap_or_default());
                if page.is_some() && cell.chars().count() > MAX_CELL_CHARS {
                    cell = cell.chars().take(MAX_CELL_CHARS).collect::<String>() + "…";
                }
                let cell = match page {
                    Some(page) if i == 0 => link(&cell, &relative(&from, page)),
                    _ => cell,
                };
                cell.replace('|', "\\|")
            })
            .collect();
        lines.push(line(cells));
    }
    (lines.join("\n"), count)
}

/// A cell on one line, without the "(Other%20page%20<id>.md)" Notion adds after related pages.
fn clean_cell(cell: &str) -> String {
    static REFS: std::sync::OnceLock<Option<Regex>> = std::sync::OnceLock::new();
    let refs = REFS.get_or_init(|| Regex::new(r"\s*\([^()\s]*[0-9a-fA-F]{32}[^()\s]*\)").ok());
    match refs {
        Some(refs) => one_line(&refs.replace_all(cell, "")),
        None => one_line(cell),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn ids_come_off_titles_and_untitled_pages_get_a_name() {
        assert_eq!(split_id(&format!("Roadmap {ID}")), ("Roadmap".into(), Some(ID.into())));
        assert_eq!(
            split_id(&format!("Q3 – launch 🚀 {}", ID.to_uppercase())),
            ("Q3 – launch 🚀".into(), Some(ID.into()))
        );
        assert_eq!(split_id(ID), ("Untitled".into(), Some(ID.into())));
        assert_eq!(split_id(&format!("hash{ID}")).1, None, "an id always follows a space");
        assert_eq!(split_id("Photos 2026"), ("Photos 2026".into(), None));
        let (title, id, all) = page_or_table(&format!("Tasks {ID}_all.csv")).expect("a database");
        assert_eq!((title.as_str(), id.as_deref(), all), ("Tasks", Some(ID), Some(true)));
        assert!(page_or_table("diagram.png").is_none());
    }

    #[test]
    fn zip_parts_and_the_export_folder_are_not_part_of_the_tree() {
        let name = format!("Export-2c1f7a3e-9d4e-4f8a-9b0c-1d2e3f4a5b6c-Part-1.zip/Roadmap {ID}/Q3 {ID}.md");
        assert_eq!(inner_parts(&name).expect("kept"), [format!("Roadmap {ID}"), format!("Q3 {ID}.md")]);
        assert_eq!(
            inner_parts(&format!("Export-2c1f7a3e/Roadmap {ID}.md")).expect("kept"),
            [format!("Roadmap {ID}.md")]
        );
        assert_eq!(inner_parts("Export plans.md").expect("kept"), ["Export plans.md"]);
        assert!(inner_parts("__MACOSX/._Roadmap.md").is_none());
    }

    #[test]
    fn pages_with_the_same_title_get_numbered_and_keep_their_names() {
        let folder = VPath::parse("/work/notion/me").expect("path");
        let mut names = Names::default();
        assert_eq!(names.page(&folder, "Ideas", "a", None), "Ideas");
        assert_eq!(names.page(&folder, "ideas", "b", None), "ideas (2)", "the disk ignores case");
        assert_eq!(names.file(&folder, "Ideas.md", "x/Ideas.md"), "Ideas (3).md", "a file can't take a page's name");
        // Two files whose names clean up the same, or differ only in case, each keep their own.
        assert_eq!(names.file(&folder, "a?.png", "x/a?.png"), "a .png");
        assert_eq!(names.file(&folder, "a*.png", "x/a*.png"), "a (2).png");
        assert_eq!(names.file(&folder, "Photo.png", "x/Photo.png"), "Photo.png");
        assert_eq!(names.file(&folder, "photo.png", "x/photo.png"), "photo (2).png");
        assert_eq!(names.page(&folder, "Renamed", "a", Some("Ideas".into())), "Ideas", "a page keeps its name");

        // Names remembered from an earlier import stay with their page, whatever order comes now.
        let mut state = SourceState::default();
        state.items.insert("b".into(), ItemState { path: "/work/notion/me/Ideas.md".into(), version: None });
        let mut names = Names::from_state(&state);
        assert_eq!(names.page(&folder, "Ideas", "a", None), "Ideas (2)");
        assert_eq!(names.page(&folder, "Ideas", "b", Some("Ideas".into())), "Ideas");
    }

    #[test]
    fn links_are_rewritten_including_addresses_with_parentheses() {
        let text = "See [Q3](Roadmap%20abc/Notes%20(draft).md#goals), ![x](img.png) and [web](https://x.com/a_(b)).";
        let out = rewrite_links(text, |url| url.starts_with("Roadmap").then(|| "Roadmap/Notes.md#goals".to_owned()));
        assert_eq!(out, "See [Q3](Roadmap/Notes.md#goals), ![x](img.png) and [web](https://x.com/a_(b)).");
        assert_eq!(percent_decode("Q3%20launch%20%F0%9F%9A%80%2"), "Q3 launch 🚀%2");
        let from = VPath::parse("/work/notion/me/Roadmap").expect("path");
        let to = VPath::parse("/work/notion/me/Tasks/Ship v2 (final).md").expect("path");
        assert_eq!(relative(&from, &to), "../Tasks/Ship%20v2%20%28final%29.md");
    }

    #[test]
    fn database_cells_lose_notion_ids_and_rows_link_to_their_pages() {
        let csv =
            format!("Name,Status,Company\nShip v2,Done,\"Acme (../Companies%20{ID}/Acme%20{ID}.md)\"\nLonely,To do,\n");
        let doc = VPath::parse("/work/notion/me/Tasks.md").expect("path");
        let pages = [("Ship v2".to_owned(), VPath::parse("/work/notion/me/Tasks/Ship v2.md").expect("path"))];
        let (body, rows) = table(&csv, &pages, &doc);
        assert_eq!(rows, 2);
        assert!(body.contains("| [Ship v2](Tasks/Ship%20v2.md) | Done | Acme |"), "{body}");
        assert!(body.contains("| Lonely | To do |  |"), "{body}");
    }

    #[test]
    fn long_lines_and_wide_databases_stay_fast() {
        // Sized so the old, quadratic way took far longer than these limits (even in a debug build
        // with other tests running); the bounded way takes a small fraction of them.
        let line = "[x](".repeat(20_000);
        let started = std::time::Instant::now();
        assert_eq!(rewrite_links(&line, |_| Some("y".into())), line);
        assert!(started.elapsed().as_secs() < 20, "links: {:?}", started.elapsed());
        let started = std::time::Instant::now();
        for i in 0..20_000 {
            assert!(!clean_cell(&format!("cell {i} (Page%20{ID}.md)")).contains(ID));
        }
        assert!(started.elapsed().as_secs() < 20, "cells: {:?}", started.elapsed());
    }
}
