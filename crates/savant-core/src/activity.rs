//! The activity log: AI requests and owner changes, in append-only JSON lines.
//! Old entries without an actor are AI requests. Owner entries never contain file contents or secrets.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;

use serde::{Deserialize, Serialize};

use crate::{Drive, Error, Result, VPath};

const MAX_PATHS: usize = 50;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Actor {
    #[default]
    Ai,
    You,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Filter {
    #[default]
    All,
    Ai,
    You,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub at: String,
    #[serde(default)]
    pub actor: Actor,
    pub client: String,
    pub tool: String,
    /// The request in a few words, e.g. `grep "fundraising" in /startup`.
    pub detail: String,
    /// Files shown to an AI app, or paths touched by an owner action.
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Event {
    pub fn new(client: &str, tool: &str, detail: impl Into<String>) -> Self {
        Self {
            at: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, false),
            actor: Actor::Ai,
            client: client.to_owned(),
            tool: tool.to_owned(),
            detail: detail.into(),
            paths: Vec::new(),
            error: None,
        }
    }

    pub fn owner(tool: &str, detail: impl Into<String>, paths: &[&VPath]) -> Self {
        Self { actor: Actor::You, paths: paths.iter().map(|p| p.to_string()).collect(), ..Self::new("", tool, detail) }
    }
}

pub fn record(drive: &Drive, mut event: Event) -> Result<()> {
    let mut seen = HashSet::new();
    event.paths.retain(|path| seen.insert(path.clone()));
    event.paths.truncate(MAX_PATHS);
    // Only into an open drive: if it's gone (locked, unplugged), nothing is written — never plain
    // text onto the disk underneath.
    if !drive.is_open() {
        return Ok(());
    }
    let mut line = serde_json::to_string(&event).map_err(std::io::Error::other)?;
    line.push('\n');
    let mut file = OpenOptions::new().create(true).append(true).open(drive.internal_dir().join("activity.jsonl"))?;
    file.write_all(line.as_bytes())?;
    Ok(())
}

fn read(drive: &Drive) -> Result<Vec<Event>> {
    drive.ensure_open()?;
    let text = match fs::read_to_string(drive.internal_dir().join("activity.jsonl")) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    Ok(text.lines().filter_map(|line| serde_json::from_str::<Event>(line).ok()).collect())
}

/// Legacy app/CLI view: newest `limit` entries in append order, oldest first.
/// Kept alongside `recent_filtered` so existing callers and per-app screens keep working.
pub fn recent(drive: &Drive, client: Option<&str>, limit: usize) -> Result<Vec<Event>> {
    let mut events: Vec<_> =
        read(drive)?.into_iter().filter(|e| client.is_none_or(|c| e.actor == Actor::Ai && e.client == c)).collect();
    let skip = events.len().saturating_sub(limit);
    events.drain(..skip);
    Ok(events)
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub client: String,
    pub requests: usize,
    /// Distinct files shared by read tools; writes and failed requests do not count.
    pub files_shared: usize,
}

#[derive(Debug, Serialize)]
pub struct Page {
    pub events: Vec<Event>,
    /// Exclusive timestamp cursor. All entries at the boundary instant are on the same page.
    pub before: Option<String>,
    pub summary: Vec<Summary>,
}

/// Newest first, optionally before an RFC3339 timestamp. The limit is a target: all entries at
/// the boundary instant are included, so old logs with second-resolution timestamps never lose
/// entries between pages. Summary always covers all AI requests in the last seven days, regardless
/// of the selected filter or page (including apps that have since been removed).
pub fn recent_filtered(drive: &Drive, filter: Filter, before: Option<&str>, limit: usize) -> Result<Page> {
    let before = before
        .map(chrono::DateTime::parse_from_rfc3339)
        .transpose()
        .map_err(|_| Error::Config("Choose a valid activity date.".into()))?;
    let now = chrono::Utc::now();
    let since = now - chrono::Duration::days(7);
    let mut summaries: BTreeMap<String, (usize, HashSet<String>)> = BTreeMap::new();
    let mut events = Vec::new();
    for event in read(drive)? {
        let Ok(at) = chrono::DateTime::parse_from_rfc3339(&event.at) else { continue };
        if event.actor == Actor::Ai && at >= since && at <= now {
            let (requests, paths) = summaries.entry(event.client.clone()).or_default();
            *requests += 1;
            if event.error.is_none()
                && matches!(event.tool.as_str(), "cat" | "grep" | "get_original" | "find" | "stat" | "ls" | "tally")
            {
                paths.extend(event.paths.iter().cloned());
            }
        }
        let matches = match filter {
            Filter::All => true,
            Filter::Ai => event.actor == Actor::Ai,
            Filter::You => event.actor == Actor::You,
        };
        if matches && before.is_none_or(|before| at < before) {
            events.push((at, event));
        }
    }
    // Stable sort, then reverse: ties keep the latest appended entry first.
    events.sort_by_key(|(at, _)| *at);
    events.reverse();
    let mut end = limit.clamp(1, 200).min(events.len());
    while end < events.len() && events[end].0 == events[end - 1].0 {
        end += 1;
    }
    let before = if end < events.len() { Some(events[end - 1].1.at.clone()) } else { None };
    events.truncate(end);
    Ok(Page {
        events: events.into_iter().map(|(_, event)| event).collect(),
        before,
        summary: summaries
            .into_iter()
            .map(|(client, (requests, paths))| Summary { client, requests, files_shared: paths.len() })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_logged_into_a_drive_that_is_gone() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        std::fs::remove_file(drive.internal_dir().join("config.toml")).expect("remove");
        record(&drive, Event::new("app", "grep", "secret question")).expect("record");
        assert!(!drive.internal_dir().join("activity.jsonl").exists());
    }

    #[test]
    fn events_are_kept_in_order_and_filterable_by_app() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        for (client, n) in [("claude-desktop", 1), ("cursor", 2), ("claude-desktop", 3)] {
            let mut event = Event::new(client, "grep", format!("request {n}"));
            event.paths = vec!["/startup/a.md".into(), "/startup/a.md".into()];
            record(&drive, event).expect("record");
        }
        let claude = recent(&drive, Some("claude-desktop"), 10).expect("read");
        assert_eq!(claude.iter().map(|e| e.detail.as_str()).collect::<Vec<_>>(), ["request 1", "request 3"]);
        assert_eq!(claude[0].paths, ["/startup/a.md"]);
        assert_eq!(recent(&drive, None, 1).expect("read")[0].detail, "request 3");
    }
}
