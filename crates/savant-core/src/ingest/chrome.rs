//! Chrome, from Google Takeout ("Chrome"): browsing history by month, and bookmarks.
//!
//! ```text
//! /personal/chrome/me/history/2026-05.md      every page visited, by day
//! /personal/bookmarks/me/…                    bookmarks (filed by the bookmarks importer)
//! ```
//!
//! History comes from `History.json` (some Takeouts call it `BrowserHistory.json`, and Google
//! translates the name: `Verlauf.json`, `Historial.json`…), known by its "Browser History" list.
//! It merges across imports, so a newer Takeout adds to what's there.

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{link, one_line};
use crate::ingest::ledger::Ledger;
use crate::ingest::{self, Report, source_folder, takeout};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "chrome",
    name: "Chrome",
    category: Category::Browsing,
    service: "chrome",
    brings: "Browsing history and bookmarks.",
    steps: &["Go to takeout.google.com and choose only Chrome.", "Download it and import the .zip."],
    url: Some("https://takeout.google.com/"),
    accepts: &["zip", "json", "html"],
    live: None,
    default_vault: "personal",
    unit: ("item", "items"),
};

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    let mut recognised = false;

    let mut history = Ledger::new(format!("chrome {} {account} history", target.vault));
    let folders = takeout::folders(export);
    let in_chrome = takeout::entries_in(export, &folders, takeout::Holds::Chrome);
    let lone = export.names().count() == 1;
    let candidates: Vec<&str> = export
        .names()
        .filter(|n| {
            let lower = n.to_lowercase();
            lower.ends_with(".json")
                && (lone || HISTORY_FILES.contains(&archive::file_name(&lower)) || in_chrome.contains(n))
        })
        .collect();
    for name in candidates {
        let Ok(json) = export.read_json(name) else { continue };
        let Some(visits) = json.get("Browser History").and_then(Value::as_array) else { continue };
        recognised = true;
        let mut skipped = 0;
        for visit in visits {
            if visit.get("url").and_then(Value::as_str).is_some_and(is_browser_page) {
                continue;
            }
            match visit_line(visit) {
                Some((at, id, line)) => history.add(at, id, line),
                None => skipped += 1,
            }
        }
        if skipped > 0 {
            report.warnings.push(format!("History: {skipped} visits without a date or address were skipped"));
        }
    }
    history.write(drive, &base.join("history")?, "Browsing history", INFO.name, &mut report)?;

    // Bookmarks are filed with every other browser's, by their own importer.
    let bookmarks = |n: &&str| {
        let lower = n.to_lowercase();
        lower.ends_with(".html")
            && (ingest::bookmarks::is_bookmarks_name(archive::file_name(&lower)) || in_chrome.contains(n))
    };
    if export.names().any(|n| bookmarks(&n)) {
        recognised = true;
        match ingest::bookmarks::import(drive, export, target) {
            Ok(more) => takeout::merge(&mut report, more, "Bookmarks: "),
            Err(e) => report.warnings.push(format!("Bookmarks: {e}")),
        }
    }

    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a Chrome export: choose Chrome on takeout.google.com and import the .zip".into(),
        ));
    }
    Ok(report)
}

/// What Takeout calls Chrome's history file, in the languages it's most used in.
const HISTORY_FILES: &[&str] = &[
    "history.json",
    "browserhistory.json",
    "browser history.json",
    "verlauf.json",
    "historial.json",
    "historique.json",
    "cronologia.json",
    "histórico.json",
    "historico.json",
    "geschiedenis.json",
    "履歴.json",
    "历史记录.json",
    "기록.json",
    "история.json",
    "historia.json",
    "geçmiş.json",
];

/// Chrome's own pages (new tab, settings, extensions) aren't somewhere you went.
fn is_browser_page(url: &str) -> bool {
    let url = url.trim();
    ["chrome://", "chrome-extension://", "chrome-native://", "chrome-search://", "about:", "edge://"]
        .iter()
        .any(|p| url.get(..p.len()).is_some_and(|start| start.eq_ignore_ascii_case(p)))
}

/// One visit: (when, an id, the line to show). `None` when it has no time or address.
fn visit_line(visit: &Value) -> Option<(DateTime<Utc>, String, String)> {
    let url = visit.get("url").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty())?;
    let usec = visit.get("time_usec").and_then(|t| t.as_i64().or_else(|| t.as_str()?.trim().parse().ok()))?;
    let at = DateTime::from_timestamp(usec.div_euclid(1_000_000), 0)?;
    let title = visit.get("title").and_then(Value::as_str).map(one_line).filter(|t| !t.is_empty());
    let mut line = link(title.as_deref().unwrap_or(url), url);
    if let Some(host) = host(url).filter(|_| title.is_some()) {
        line.push_str(&format!(" · {host}"));
    }
    // The same page again in the same minute (a reload, a redirect) is one visit.
    Some((at, format!("{}|{url}", at.timestamp() / 60), line))
}

/// `https://www.example.com/a?b` → `example.com`.
fn host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = host.strip_prefix("www.").unwrap_or(host);
    (!host.is_empty()).then_some(host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn visits_read_titles_hosts_and_skip_chrome_pages() {
        let visit = json!({ "favicon_url": "https://www.ycombinator.com/favicon.ico", "page_transition": "LINK",
            "title": "Startup School", "ptoken": {}, "url": "https://www.ycombinator.com/library?x=1", "client_id": "abc", "time_usec": 1_778_602_440_123_456_i64 });
        let (at, id, line) = visit_line(&visit).expect("a visit");
        assert_eq!(at.timestamp(), 1_778_602_440);
        assert_eq!(id, "29643374|https://www.ycombinator.com/library?x=1");
        assert_eq!(line, "[Startup School](https://www.ycombinator.com/library?x=1) · ycombinator.com");
        assert!(is_browser_page("chrome://newtab/") && is_browser_page("Chrome-Extension://abc/options.html"));
        assert!(!is_browser_page("https://chrome.google.com/webstore"));
        assert!(visit_line(&json!({ "title": "No time", "url": "https://a.b" })).is_none());
    }
}
