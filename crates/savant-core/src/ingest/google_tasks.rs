//! Google Tasks, from Google Takeout ("Tasks"): one document per list, what's left to do first.
//!
//! ```text
//! /personal/tasks/me/My Tasks.md
//! /personal/tasks/me/Fundraising.md
//! ```
//!
//! Takeout writes every list to `Tasks/Tasks.json`. A list keeps its file when it's renamed;
//! subtasks sit under their task, and deleted tasks are left out.

use std::collections::HashMap;

use chrono::{DateTime, Local, NaiveDate};
use serde_json::{Value, json};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, link, one_line, put_doc};
use crate::ingest::keep::ItemFiles;
use crate::ingest::{Report, source_folder, takeout};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "google-tasks",
    name: "Google Tasks",
    category: Category::Google,
    service: "tasks",
    brings: "Your task lists, done and to do.",
    steps: &["Go to takeout.google.com and choose only Tasks.", "Download it and import the .zip."],
    url: Some("https://takeout.google.com/"),
    accepts: &["zip", "json"],
    live: None,
    default_vault: "personal",
    unit: ("list", "lists"),
};

struct Task {
    id: String,
    parent: Option<String>,
    title: String,
    notes: String,
    done: bool,
    due: Option<NaiveDate>,
    completed: Option<DateTime<Local>>,
    /// (text, url): an email or a doc the task came from.
    links: Vec<(String, String)>,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut lists = Vec::new();
    for name in task_files(export) {
        let Ok(json) = export.read_json(name) else { continue };
        lists.extend(task_lists(&json).into_iter().flatten().cloned());
    }
    if lists.is_empty() {
        return Err(Error::Import(
            "this doesn't look like a Google Tasks export: choose Tasks on takeout.google.com and import the .zip"
                .into(),
        ));
    }
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut files = ItemFiles::load(drive, format!("tasks {} {account}", target.vault))?;
    let mut report = Report::default();
    for list in &lists {
        let title = list.get("title").and_then(Value::as_str).map(one_line).filter(|t| !t.is_empty());
        let title = title.unwrap_or_else(|| "Tasks".to_owned());
        let id = list.get("id").and_then(Value::as_str).filter(|id| !id.trim().is_empty());
        let id = id.map_or_else(|| format!("title {title}"), |id| format!("id {id}"));
        let path = files.path(drive, &id, &base, &title)?;
        let updated = list.get("updated").and_then(Value::as_str).and_then(parse_time);
        put_doc(drive, &path, &list_doc(&title, list), updated.map(|t| t.timestamp()), &mut report)?;
    }
    files.save(drive)?;
    Ok(report)
}

/// `Tasks.json` (any file of that name), the JSON in Takeout's Tasks folder whatever the account's
/// language calls it, or, picked on their own, JSON files that hold task lists.
fn task_files(export: &Archive) -> Vec<&str> {
    let mut named = export.matching(|n| archive::file_name(n) == "tasks.json");
    let folders = takeout::folders(export);
    for name in takeout::entries_in(export, &folders, takeout::Holds::Tasks) {
        if name.to_lowercase().ends_with(".json") && !named.contains(&name) {
            named.push(name);
        }
    }
    if !named.is_empty() || takeout::looks_like_takeout(export) {
        return named;
    }
    export.matching(|n| n.ends_with(".json"))
}

/// The task lists in Takeout's `{"kind": "tasks#taskLists", "items": [list…]}` (or a bare list of
/// them). `None` when it's something else.
fn task_lists(json: &Value) -> Option<&Vec<Value>> {
    let lists = json.as_array().or_else(|| json.get("items")?.as_array())?;
    let is_list = |l: &Value| {
        l.get("kind").and_then(Value::as_str).is_some_and(|k| k.starts_with("tasks#task"))
            || (l.get("title").is_some() && l.get("items").is_some_and(Value::is_array))
    };
    let kind = json.get("kind").and_then(Value::as_str);
    (kind == Some("tasks#taskLists") || (!lists.is_empty() && lists.iter().all(is_list))).then_some(lists)
}

fn parse_time(text: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(text.trim()).ok().map(|t| t.with_timezone(&Local))
}

/// A due date. Google keeps only the day, at midnight UTC; a due time that isn't midnight UTC was
/// written in someone's local midnight, so it's read in this computer's zone.
fn due_date(text: &str) -> Option<NaiveDate> {
    let at = DateTime::parse_from_rfc3339(text.trim()).ok()?;
    let utc = at.naive_utc();
    if utc.time() == chrono::NaiveTime::MIN { Some(utc.date()) } else { Some(at.with_timezone(&Local).date_naive()) }
}

fn task_from_json(t: &Value) -> Option<Task> {
    let text = |k: &str| t.get(k).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    if t.get("deleted").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let (title, notes) = (one_line(&text("title")), text("notes"));
    if title.is_empty() && notes.is_empty() {
        return None;
    }
    let mut links: Vec<(String, String)> = t
        .get("links")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|l| {
            let url = l.get("link").and_then(Value::as_str)?.to_owned();
            let label = l.get("description").and_then(Value::as_str).map(one_line).filter(|d| !d.is_empty());
            Some((label.unwrap_or_else(|| "link".to_owned()), url))
        })
        .collect();
    if let Some(url) = t.pointer("/assignment_info/link").and_then(Value::as_str) {
        let source = match t.pointer("/assignment_info/surface_type").and_then(Value::as_str) {
            Some("DOCUMENT") => "assigned in a Google Doc",
            Some("SPACE") => "assigned in Google Chat",
            _ => "assigned to you",
        };
        links.push((source.to_owned(), url.to_owned()));
    }
    Some(Task {
        id: text("id"),
        parent: Some(text("parent")).filter(|p| !p.is_empty()),
        title: if title.is_empty() { "(untitled task)".to_owned() } else { title },
        notes,
        done: text("status") == "completed",
        due: t.get("due").and_then(Value::as_str).and_then(due_date),
        completed: t.get("completed").and_then(Value::as_str).and_then(parse_time),
        links,
    })
}

fn list_doc(title: &str, list: &Value) -> Doc<'static> {
    let mut raw: Vec<&Value> = list.get("items").and_then(Value::as_array).into_iter().flatten().collect();
    // In the app's order when Takeout gives it (`position` sorts as text).
    if raw.iter().all(|t| t.get("position").and_then(Value::as_str).is_some()) {
        raw.sort_by_key(|t| t.get("position").and_then(Value::as_str).unwrap_or_default());
    }
    let tasks: Vec<Task> = raw.into_iter().filter_map(task_from_json).collect();
    let mut children: HashMap<&str, Vec<&Task>> = HashMap::new();
    let ids: std::collections::HashSet<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
    let mut top = Vec::new();
    for task in &tasks {
        match task.parent.as_deref().filter(|p| ids.contains(p) && *p != task.id) {
            Some(parent) => children.entry(parent).or_default().push(task),
            None => top.push(task),
        }
    }
    let (open, done): (Vec<&Task>, Vec<&Task>) = top.into_iter().partition(|t| !t.done);
    let mut body = String::new();
    for (heading, group) in [("To do", &open), ("Done", &done)] {
        if group.is_empty() {
            continue;
        }
        body.push_str(&format!("## {heading}\n\n"));
        for task in group {
            task_lines(task, &children, 0, &mut body);
        }
        body.push('\n');
    }
    if tasks.is_empty() {
        body.push_str("No tasks.\n");
    }
    let to_do = tasks.iter().filter(|t| !t.done).count();
    Doc {
        fields: vec![
            ("service", INFO.name.into()),
            ("list", title.to_owned().into()),
            ("to_do", json!(to_do)),
            ("done", json!(tasks.len() - to_do)),
        ],
        title: title.to_owned(),
        body,
    }
}

fn task_lines(task: &Task, children: &HashMap<&str, Vec<&Task>>, depth: usize, out: &mut String) {
    let indent = "  ".repeat(depth);
    let mut line = format!("{indent}- [{}] {}", if task.done { "x" } else { " " }, task.title);
    if let Some(due) = task.due {
        line.push_str(&format!(" · due {}", due.format("%-d %B %Y")));
    }
    if let Some(done) = task.completed.filter(|_| task.done) {
        line.push_str(&format!(" · done {}", done.format("%-d %B %Y")));
    }
    for (text, url) in &task.links {
        line.push_str(&format!(" · {}", link(text, url)));
    }
    out.push_str(&line);
    out.push('\n');
    for note_line in task.notes.lines().filter(|l| !l.trim().is_empty()) {
        out.push_str(&format!("{indent}  {}\n", note_line.trim_end()));
    }
    // Depth is capped so a malformed export with a loop of parents can't recurse forever.
    if depth < 8 {
        for child in children.get(task.id.as_str()).into_iter().flatten() {
            task_lines(child, children, depth + 1, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn due_dates_keep_their_day() {
        assert_eq!(due_date("2026-05-15T00:00:00.000Z"), NaiveDate::from_ymd_opt(2026, 5, 15));
        let local_midnight = Local
            .from_local_datetime(&NaiveDate::from_ymd_opt(2026, 5, 15).expect("day").and_hms_opt(0, 0, 0).expect("t"))
            .earliest()
            .expect("local");
        assert_eq!(due_date(&local_midnight.to_rfc3339()), NaiveDate::from_ymd_opt(2026, 5, 15));
    }

    #[test]
    fn subtasks_sit_under_their_task_and_done_ones_come_last() {
        let list = json!({ "kind": "tasks#tasks", "id": "L1", "title": "Fundraising", "items": [
            { "kind": "tasks#task", "id": "a", "title": "Book flights", "status": "completed", "completed": "2026-05-10T12:00:00Z" },
            { "kind": "tasks#task", "id": "b", "title": "Send the deck", "status": "needsAction", "due": "2026-05-15T00:00:00.000Z", "notes": "v3, with the new numbers" },
            { "kind": "tasks#task", "id": "c", "title": "Fix the cap table slide", "status": "needsAction", "parent": "b" },
            { "kind": "tasks#task", "id": "d", "title": "Gone", "status": "needsAction", "deleted": true }
        ]});
        let text = list_doc("Fundraising", &list).render();
        assert!(text.contains("to_do: 2\ndone: 1\n"), "{text}");
        assert!(
            text.contains("## To do\n\n- [ ] Send the deck · due 15 May 2026\n  v3, with the new numbers\n  - [ ] Fix the cap table slide\n"),
            "{text}"
        );
        let done = DateTime::parse_from_rfc3339("2026-05-10T12:00:00Z").expect("time").with_timezone(&Local);
        assert!(
            text.contains(&format!("## Done\n\n- [x] Book flights · done {}\n", done.format("%-d %B %Y"))),
            "{text}"
        );
        assert!(!text.contains("Gone"));
    }
}
