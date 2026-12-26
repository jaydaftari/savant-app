//! Browser bookmarks, from the HTML file every browser exports (the "Netscape bookmark file":
//! `<DT><H3>Folder</H3><DL>…<DT><A HREF=… ADD_DATE=…>Title</A>…</DL>`):
//!
//! ```text
//! /personal/bookmarks/me/Bookmarks bar.md      one document per top-level folder,
//! /personal/bookmarks/me/Other bookmarks.md    with the folders inside it as headings
//! /personal/bookmarks/me/Bookmarks.md          bookmarks that aren't in any folder
//! ```
//!
//! Chrome, Edge, Firefox and Safari all write this format, and Google Takeout includes it as
//! `Chrome/Bookmarks.html`, so files are recognised by what's in them, not by their name. Each
//! import is a snapshot: a folder's document is rewritten when its bookmarks change.

use std::collections::BTreeMap;

use chrono::{Local, TimeZone};
use regex::Regex;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, link, md_path, one_line, put_doc, unescape_html};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "bookmarks",
    name: "Browser bookmarks",
    category: Category::Browsing,
    service: "bookmarks",
    brings: "Bookmarks from Chrome, Safari, Firefox or Edge.",
    steps: &[
        "Export bookmarks as HTML: Chrome or Edge → Bookmark manager → ⋮ → Export bookmarks; Safari → File → Export → Bookmarks; Firefox → Bookmarks → Manage bookmarks → Import and Backup → Export Bookmarks to HTML.",
        "Pick the .html file it saves and import it.",
    ],
    url: None,
    accepts: &["html", "htm"],
    live: None,
    default_vault: "personal",
    unit: ("bookmark", "bookmarks"),
};

#[derive(Debug, Default)]
struct Folder {
    name: String,
    links: Vec<Bookmark>,
    folders: Vec<Folder>,
}

#[derive(Debug)]
struct Bookmark {
    title: String,
    url: String,
    /// Unix seconds.
    added: Option<i64>,
    note: String,
}

impl Folder {
    fn count(&self) -> usize {
        self.links.len() + self.folders.iter().map(Folder::count).sum::<usize>()
    }
}

/// Whether a (lowercase) file name says bookmarks, in the languages Chrome is most used in:
/// "Bookmarks.html", "Lesezeichen.html", "Marcadores.html", "Favoris.html"…
pub(crate) fn is_bookmarks_name(file: &str) -> bool {
    [
        "bookmark",
        "lesezeichen",
        "marcadores",
        "favoris",
        "segnalibri",
        "favoritos",
        "bladwijzers",
        "ブックマーク",
        "书签",
        "書籤",
        "북마크",
        "закладки",
        "zakładki",
        "yer işaretleri",
        "bogmærker",
        "bokmerker",
        "bokmärken",
        "kirjanmerkit",
    ]
    .iter()
    .any(|w| file.contains(w))
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();

    // In a bigger export (Takeout), only the files called "…bookmarks…" (in any language) are read.
    let pages = export.matching(|n| n.ends_with(".html") || n.ends_with(".htm"));
    let named: Vec<&str> =
        pages.iter().copied().filter(|n| is_bookmarks_name(&archive::file_name(n).to_lowercase())).collect();
    // Each document by its name (ignoring case, as most disks do), with the folders it holds.
    let mut docs: BTreeMap<String, Vec<Folder>> = BTreeMap::new();
    let mut recognised = false;
    for name in if named.is_empty() { pages } else { named } {
        let html = export.read_text(name)?;
        if !is_bookmark_file(&html) {
            continue;
        }
        recognised = true;
        let Some((heading, root)) = parse(&html) else { continue };
        let loose = Folder { name: heading, links: root.links, folders: Vec::new() };
        for folder in std::iter::once(loose).chain(root.folders) {
            if folder.count() > 0 {
                docs.entry(folder.name.to_lowercase()).or_default().push(folder);
            }
        }
    }
    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a bookmarks export: save your bookmarks as an HTML file from the browser's bookmark manager"
                .into(),
        ));
    }

    for folders in docs.into_values() {
        let name = folders.first().map(|f| f.name.clone()).unwrap_or_default();
        let count: usize = folders.iter().map(Folder::count).sum();
        let mut body = String::new();
        for folder in &folders {
            render(folder, 0, &[], &mut body);
        }
        let doc = Doc {
            fields: vec![("service", INFO.name.into()), ("folder", name.clone().into()), ("bookmarks", count.into())],
            title: name.clone(),
            body,
        };
        put_doc(drive, &md_path(&base, &name)?, &doc, None, &mut report)?;
    }
    Ok(report)
}

fn is_bookmark_file(html: &str) -> bool {
    let start: String = html.chars().take(4096).collect::<String>().to_lowercase();
    start.contains("netscape-bookmark-file") || (html.to_lowercase().contains("<dt><a href") && start.contains("<dl"))
}

/// The file's heading (`<H1>`, e.g. "Bookmarks" or Firefox's "Bookmarks Menu") and its folders.
fn parse(html: &str) -> Option<(String, Folder)> {
    let tag = Regex::new(r"(?s)<(/?)([A-Za-z0-9]+)([^>]*)>").ok()?;
    let attribute = Regex::new(r#"(?i)([a-z_-]+)\s*=\s*"([^"]*)""#).ok()?;
    let mut heading = String::new();
    // Open folders, innermost last; the first is the file itself.
    let mut open: Vec<Folder> = vec![Folder::default()];
    // For each open <DL>: whether it started a folder (Chrome and Firefox wrap everything in one).
    let mut lists: Vec<bool> = Vec::new();
    let mut pending: Option<String> = None;
    let mut into = Text::Nothing;
    let mut text = String::new();
    let mut anchor: Option<(String, Option<i64>)> = None;
    // A <DD> right after a bookmark describes it (after a folder, the folder: not kept).
    let mut after_link = false;
    let mut last = 0;
    for caps in tag.captures_iter(html) {
        let (Some(whole), Some(name)) = (caps.get(0), caps.get(2)) else { continue };
        text.push_str(&html[last..whole.start()]);
        last = whole.end();
        let closing = &caps[1] == "/";
        let name = name.as_str().to_ascii_lowercase();
        // Every tag ends the text before it, except inside a title (which can't hold tags anyway).
        let collected = unescape_html(&one_line(&std::mem::take(&mut text)));
        match std::mem::replace(&mut into, Text::Nothing) {
            Text::Heading => heading = collected,
            Text::FolderName => pending = Some(collected),
            Text::Title => {
                if let Some((url, added)) = anchor.take() {
                    open.last_mut()?.links.push(Bookmark { title: collected, url, added, note: String::new() });
                    after_link = true;
                }
            }
            Text::Note => {
                if let Some(bookmark) = open.last_mut()?.links.last_mut() {
                    bookmark.note = collected;
                }
            }
            Text::Nothing => {}
        }
        match (closing, name.as_str()) {
            (false, "h1") => into = Text::Heading,
            (false, "h3") => {
                into = Text::FolderName;
                after_link = false;
            }
            (false, "a") => {
                let attrs = &caps[3];
                let get = |key: &str| {
                    attribute
                        .captures_iter(attrs)
                        .find(|a| a[1].eq_ignore_ascii_case(key))
                        .map(|a| unescape_html(&a[2]))
                };
                if let Some(url) = get("href") {
                    anchor = Some((url, get("add_date").and_then(|d| seconds(&d))));
                    into = Text::Title;
                }
            }
            (false, "dd") if after_link => {
                into = Text::Note;
                after_link = false;
            }
            (false, "dl") => {
                after_link = false;
                // Folders deeper than anyone makes (a hostile file can nest thousands) go into the
                // deepest one kept, so reading and writing them never runs out of stack.
                let starts_folder = pending.is_some() && open.len() <= MAX_DEPTH;
                if let Some(name) = pending.take().filter(|_| starts_folder) {
                    open.push(Folder { name, ..Folder::default() });
                }
                lists.push(starts_folder);
            }
            (true, "dl") => {
                let ends_folder = lists.pop() == Some(true);
                if ends_folder && open.len() > 1 {
                    let done = open.pop()?;
                    open.last_mut()?.folders.push(done);
                }
            }
            _ => {}
        }
    }
    // A file cut short: close what's still open.
    while open.len() > 1 {
        let done = open.pop()?;
        open.last_mut()?.folders.push(done);
    }
    let heading = if heading.is_empty() { "Bookmarks".to_owned() } else { heading };
    Some((heading, open.pop()?))
}

/// The most folder levels kept; deeper folders' bookmarks go into the deepest one.
const MAX_DEPTH: usize = 32;

/// What the text between two tags belongs to.
enum Text {
    Nothing,
    Heading,
    FolderName,
    Title,
    Note,
}

/// ADD_DATE is in seconds (some tools write milliseconds or microseconds).
fn seconds(text: &str) -> Option<i64> {
    let mut value: i64 = text.trim().parse().ok()?;
    while value > 100_000_000_000 {
        value /= 1000;
    }
    (value > 0).then_some(value)
}

/// A folder's bookmarks, then each folder inside it under a heading one level down. `path` is
/// the folders above (for headings deeper than Markdown has levels).
fn render(folder: &Folder, depth: usize, path: &[&str], out: &mut String) {
    if folder.count() == 0 {
        return;
    }
    if depth > 0 {
        let level = (depth + 1).min(6);
        let name = if depth + 1 > 6 { path.join(" › ") } else { folder.name.clone() };
        out.push_str(&format!("{} {}\n\n", "#".repeat(level), if name.is_empty() { "Untitled folder" } else { &name }));
    }
    let lines: Vec<String> = folder.links.iter().filter_map(bookmark_line).collect();
    if !lines.is_empty() {
        out.push_str(&lines.join("\n"));
        out.push_str("\n\n");
    }
    for inner in &folder.folders {
        let mut below = path.to_vec();
        below.push(&inner.name);
        render(inner, depth + 1, &below, out);
    }
}

fn bookmark_line(bookmark: &Bookmark) -> Option<String> {
    let url = bookmark.url.trim();
    // Firefox's saved searches ("place:…") aren't pages.
    if url.starts_with("place:") {
        return None;
    }
    let title = if bookmark.title.is_empty() { url } else { bookmark.title.as_str() };
    // Bookmarklets are code, not somewhere to go: kept by name only.
    let mut line = if url.to_lowercase().starts_with("javascript:") {
        format!("- {} (bookmarklet)", one_line(title))
    } else {
        format!("- {}", link(title, url))
    };
    if let Some(day) = bookmark.added.and_then(|t| Local.timestamp_opt(t, 0).single()) {
        line.push_str(&format!(" · added {}", day.format("%Y-%m-%d")));
    }
    if !bookmark.note.is_empty() {
        line.push_str(&format!(" — {}", bookmark.note));
    }
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIREFOX: &str = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<META HTTP-EQUIV="Content-Type" CONTENT="text/html; charset=UTF-8">
<TITLE>Bookmarks</TITLE>
<H1>Bookmarks Menu</H1>

<DL><p>
    <DT><A HREF="https://news.ycombinator.com/" ADD_DATE="1778580000" LAST_MODIFIED="1778580000">Hacker News</A>
    <DD>Startup news &amp; links
    <DT><H3 ADD_DATE="1600000000" LAST_MODIFIED="1700000000" PERSONAL_TOOLBAR_FOLDER="true">Bookmarks Toolbar</H3>
    <DL><p>
        <DT><H3>Fundraising</H3>
        <DL><p>
            <DT><A HREF="https://www.ycombinator.com/documents" ADD_DATE="1778580000000000">SAFE &quot;docs&quot;</A>
        </DL><p>
        <DT><A HREF="place:sort=8&maxResults=10">Most Visited</A>
    </DL><p>
</DL>"#;

    #[test]
    fn folders_nest_and_loose_bookmarks_keep_the_file_heading() {
        let (heading, root) = parse(FIREFOX).expect("parse");
        assert_eq!(heading, "Bookmarks Menu");
        assert_eq!(root.links.len(), 1);
        assert_eq!(root.links[0].note, "Startup news & links");
        assert_eq!(root.folders[0].name, "Bookmarks Toolbar");
        let fundraising = &root.folders[0].folders[0];
        assert_eq!((fundraising.name.as_str(), fundraising.links[0].title.as_str()), ("Fundraising", "SAFE \"docs\""));
        assert_eq!(fundraising.links[0].added, Some(1_778_580_000), "microseconds become seconds");
        let mut body = String::new();
        render(&root.folders[0], 0, &[], &mut body);
        assert!(
            body.starts_with("## Fundraising\n\n- [SAFE \"docs\"](https://www.ycombinator.com/documents) · added "),
            "{body}"
        );
        assert!(!body.contains("Most Visited"));
    }

    #[test]
    fn safari_folders_need_no_outer_list() {
        let safari = "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n\t<HTML>\n\t<Title>Bookmarks</Title>\n\t<H1>Bookmarks</H1>\n\t<DT><H3 FOLDED>Favourites</H3>\n\t<DL><p>\n\t\t<DT><A HREF=\"https://apple.com/\">Apple</A>\n\t</DL><p>\n\t<DT><H3 id=\"com.apple.ReadingList\" FOLDED>Reading List</H3>\n\t<DL><p>\n\t\t<DT><A HREF=\"https://example.com/long-read\">A long read</A>\n\t</DL><p>\n</HTML>";
        let (_, root) = parse(safari).expect("parse");
        let names: Vec<&str> = root.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Favourites", "Reading List"]);
        assert!(is_bookmark_file(safari) && !is_bookmark_file("<html><body>Watched</body></html>"));
    }

    #[test]
    fn folders_nested_thousands_deep_are_read_without_running_out_of_stack() {
        let depth = 20_000;
        let mut html = String::from("<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<H1>Bookmarks</H1>\n<DL><p>\n");
        for _ in 0..depth {
            html.push_str("<DT><H3>a</H3>\n<DL><p>\n");
        }
        html.push_str("<DT><A HREF=\"https://deep.example\">Deep</A>\n");
        for _ in 0..depth {
            html.push_str("</DL><p>\n");
        }
        html.push_str("</DL><p>\n");
        let (_, root) = parse(&html).expect("parses");
        assert_eq!(root.count(), 1);
        let mut out = String::new();
        render(&root, 0, &[], &mut out);
        assert!(out.contains("Deep") && out.len() < 10_000, "{} bytes", out.len());
    }
}
