//! Pinterest, from Settings → Privacy and data → Request your data. It arrives as web pages
//! ("Subject Access Request Data"): one page in older exports, or a zip with a folder per kind of
//! data (`pins/0001.html`, `boards/…`, `search_history/…`) in newer ones. Each kind becomes one
//! searchable document, with the pins and boards it links to listed at the end:
//!
//! ```text
//! /personal/pinterest/me/Pins.md
//! /personal/pinterest/me/Boards.md
//! /personal/pinterest/me/Search history.md
//! ```
//!
//! Pinterest doesn't document the pages' layout and has changed it, so they're kept as text rather
//! than read field by field.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::json;

use crate::connectors::{Category, Connector, Target};
use crate::extract::html_to_text;
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, md_path, put_doc};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "pinterest",
    name: "Pinterest",
    category: Category::Social,
    service: "pinterest",
    brings: "Your pins, boards, searches, comments and messages.",
    steps: &[
        "On pinterest.com open Settings → Privacy and data, and under Request your data choose Start request.",
        "Pinterest emails a secure download link (within 48 hours). Save the file and import it.",
    ],
    url: Some("https://www.pinterest.com/settings/privacy"),
    accepts: &["zip", "html"],
    live: None,
    default_vault: "personal",
    unit: ("page", "pages"),
};

static PIN: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"https?://(?:[a-z]{2,3}\.)?pinterest\.[a-z.]+/pin/\d+/?"#).ok());
static BOARD: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"https?://(?:[a-z]{2,3}\.)?pinterest\.[a-z.]+/[A-Za-z0-9_.-]+/[A-Za-z0-9_-]+/"#).ok()
});

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    // Pages by the kind of data they hold, in order.
    let mut sections: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in export.matching(|n| n.ends_with(".html") || n.ends_with(".htm")) {
        let html = export.read_text(name)?;
        if !html.contains("Subject Access Request Data") {
            continue;
        }
        let folder = archive::parent(name).rsplit('/').next().unwrap_or_default();
        let section = match folder {
            "" | "pinterest" => "Pinterest data".to_owned(),
            other => title_of(other),
        };
        sections.entry(section).or_default().push(name.to_owned());
    }
    if sections.is_empty() {
        return Err(Error::Import(
            "this doesn't look like a Pinterest data export: pick what Pinterest sent after Settings → Privacy and data → Request your data".into(),
        ));
    }
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    for (section, mut pages) in sections {
        pages.sort();
        let mut body = String::new();
        let mut pins: BTreeSet<String> = BTreeSet::new();
        let mut boards: BTreeSet<String> = BTreeSet::new();
        for page in &pages {
            let html = export.read_text(page)?;
            if let Some(re) = PIN.as_ref() {
                pins.extend(re.find_iter(&html).map(|m| m.as_str().to_owned()));
            }
            if let Some(re) = BOARD.as_ref() {
                boards.extend(re.find_iter(&html).map(|m| m.as_str().to_owned()).filter(|u| !u.contains("/pin/")));
            }
            let text = html_to_text(&html, 400);
            body.push_str(text.trim());
            body.push_str("\n\n");
        }
        if !pins.is_empty() {
            body.push_str("## Pins\n\n");
            body.extend(pins.iter().map(|p| format!("- {p}\n")));
            body.push('\n');
        }
        if !boards.is_empty() {
            body.push_str("## Boards\n\n");
            body.extend(boards.iter().map(|b| format!("- {b}\n")));
        }
        let doc = Doc {
            fields: vec![("service", json!("pinterest")), ("section", json!(section)), ("pages", json!(pages.len()))],
            title: format!("Pinterest — {section}"),
            body,
        };
        put_doc(drive, &md_path(&base, &section)?, &doc, None, &mut report)?;
    }
    Ok(report)
}

/// "search_history" → "Search history", "boards_followed" → "Boards followed".
fn title_of(folder: &str) -> String {
    let words = folder.replace(['_', '-'], " ");
    let mut chars = words.trim().chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "Pinterest data".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_read_as_titles() {
        assert_eq!(title_of("search_history"), "Search history");
        assert_eq!(title_of("pins"), "Pins");
    }
}
