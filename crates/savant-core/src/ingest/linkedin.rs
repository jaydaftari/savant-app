//! LinkedIn, from Settings & Privacy → Data privacy → Download your data (a .zip of CSV files):
//!
//! ```text
//! /work/linkedin/Alex Morgan/profile.md                    headline, summary, experience, education, skills
//! /work/linkedin/Alex Morgan/connections.md
//! /work/linkedin/Alex Morgan/messages/Sarah Chen.md        one document per conversation
//! /work/linkedin/Alex Morgan/posts/2026-05.md              what you posted, by day
//! /work/linkedin/Alex Morgan/comments/2026-05.md
//! ```
//!
//! The account is your name from `Profile.csv` (or your email). LinkedIn sends the export in two
//! parts (a quick one, then everything a day later); either can be imported, in any order.
//! Conversations keep their file when they grow; posts and comments merge across imports.
//!
//! The Savant app also reads new messages live, through LinkedIn's own site in a window of its
//! own ([`file_live`], [`voyager`]). Each conversation's messages are kept in `.savant/state/`, and
//! every export and live sync adds to them, so neither ever loses what the other brought in.

pub mod voyager;

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, csv_records, link, one_line, put_doc};
use crate::ingest::goodreads::html_to_text;
use crate::ingest::ledger::Ledger;
use crate::ingest::{Report, source_folder, unique_child};
use crate::state::{ItemState, SourceState};
use crate::{Drive, Error, Result, VPath};

pub const INFO: Connector = Connector {
    id: "linkedin",
    name: "LinkedIn",
    category: Category::Social,
    service: "linkedin",
    brings: "Connections, messages, posts, comments and your profile.",
    steps: &[
        "On LinkedIn open Me → Settings & Privacy → Data privacy → Download your data, choose the larger archive, and request it.",
        "LinkedIn emails you when it's ready (part of it within minutes, the rest within a day). Download the .zip and import it.",
    ],
    url: Some("https://www.linkedin.com/mypreferences/d/download-my-data"),
    accepts: &["zip", "csv"],
    live: None,
    default_vault: "work",
    unit: ("item", "items"),
};

type Row = HashMap<String, String>;

/// One message from `messages.csv`.
struct Message {
    from: String,
    to: Vec<String>,
    at: DateTime<Utc>,
    subject: String,
    text: String,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut recognised = false;
    let profile = records(export, |f| f == "profile.csv", "First Name", &mut recognised)?;
    let me = profile.first().and_then(|p| {
        let name = [field(p, &["first name"]), field(p, &["last name"])].into_iter().flatten().collect::<Vec<_>>();
        (!name.is_empty()).then(|| one_line(&name.join(" ")))
    });
    let emails = records(export, |f| f == "email addresses.csv", "Email Address", &mut recognised)?;
    let email = emails
        .iter()
        .find(|r| field(r, &["primary"]).is_some_and(|p| p.eq_ignore_ascii_case("yes")))
        .or(emails.first())
        .and_then(|r| field(r, &["email address"]));
    let account = target.account(me.clone().or(email));
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("linkedin {} {account}", target.vault);
    let mut report = Report::default();

    let connections = records(export, |f| f == "connections.csv", "First Name", &mut recognised)?;
    if !connections.is_empty() {
        let mut lines: Vec<(String, String)> = connections.iter().filter_map(connection_line).collect();
        lines.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let doc = Doc {
            fields: vec![("service", INFO.name.into()), ("connections", lines.len().into())],
            title: "LinkedIn connections".into(),
            body: lines.into_iter().map(|(_, line)| line).collect::<Vec<_>>().join("\n"),
        };
        put_doc(drive, &base.join("connections.md")?, &doc, None, &mut report)?;
    }

    let positions = records(export, |f| f == "positions.csv", "Company Name", &mut recognised)?;
    let education = records(export, |f| f == "education.csv", "School Name", &mut recognised)?;
    let skills = records(export, |f| f == "skills.csv", "Name", &mut recognised)?;
    if !(profile.is_empty() && positions.is_empty() && education.is_empty() && skills.is_empty()) {
        let doc = profile_doc(profile.first(), &positions, &education, &skills, me.as_deref());
        put_doc(drive, &base.join("profile.md")?, &doc, None, &mut report)?;
    }

    let messages = records(export, |f| f == "messages.csv", "CONVERSATION ID", &mut recognised)?;
    if !messages.is_empty() {
        import_messages(drive, &base, &format!("{key} messages"), &messages, me.as_deref(), &mut report)?;
    }

    // Shares.csv (Shares_<member id>.csv in newer exports): what you posted.
    let mut posts = Ledger::new(format!("{key} posts"));
    for row in records(export, |f| numbered(f, "shares"), "Date", &mut recognised)? {
        let Some(at) = field(&row, &["date"]).as_deref().and_then(parse_utc) else { continue };
        let share = field(&row, &["sharelink"]).unwrap_or_default();
        let shared = field(&row, &["sharedurl"]);
        let mut line = match field(&row, &["sharecommentary"]) {
            Some(text) => format!("{} · {}", one_line(&text), link("on LinkedIn", &share)),
            None => format!("Shared {}", link("a post", &share)),
        };
        if let Some(url) = shared {
            line.push_str(&format!(" · {}", link(&url, &url)));
        }
        posts.add(at, if share.is_empty() { format!("{}|{line}", at.timestamp()) } else { share.clone() }, line);
    }
    posts.write(drive, &base.join("posts")?, "Posts", INFO.name, &mut report)?;

    let mut comments = Ledger::new(format!("{key} comments"));
    for row in records_with(export, |f| numbered(f, "comments"), "Date", &mut recognised, backslash_records)? {
        let (Some(at), Some(text)) = (field(&row, &["date"]).as_deref().and_then(parse_utc), field(&row, &["message"]))
        else {
            continue;
        };
        let post = field(&row, &["link"]).unwrap_or_default();
        let line = format!("On {}: {}", link("a post", &post), one_line(&text));
        comments.add(at, format!("{}|{post}", at.timestamp()), line);
    }
    comments.write(drive, &base.join("comments")?, "Comments", INFO.name, &mut report)?;

    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a LinkedIn export: pick the .zip from Settings & Privacy → Data privacy → Download your data"
                .into(),
        ));
    }
    Ok(report)
}

/// Every row of the files whose name passes `test` (given in lowercase), with their header row
/// starting with `first_column` (Connections.csv has notes above it).
fn records(
    export: &Archive,
    test: impl Fn(&str) -> bool,
    first_column: &str,
    recognised: &mut bool,
) -> Result<Vec<Row>> {
    records_with(export, test, first_column, recognised, csv_records)
}

/// Like `records`, with the CSV read by `parse`.
fn records_with(
    export: &Archive,
    test: impl Fn(&str) -> bool,
    first_column: &str,
    recognised: &mut bool,
    parse: fn(&str, &str) -> Vec<Row>,
) -> Result<Vec<Row>> {
    let mut rows = Vec::new();
    for name in export.matching(|n| test(archive::file_name(n))) {
        *recognised = true;
        rows.extend(parse(&export.read_text(name)?, first_column));
    }
    Ok(rows)
}

/// The rows of `Comments.csv`, which escapes a quote inside a comment as `\"` rather than `""`:
/// read as plain CSV, the comment would end at its first quote. Other backslashes are text
/// ("¯\_(ツ)_/¯").
fn backslash_records(text: &str, first_column: &str) -> Vec<Row> {
    csv_records(&quotes_escaped_as_csv(text), first_column)
}

/// The CSV with each `\"` inside a quoted field written `""`, as CSV escapes a quote. Where that
/// `\"` could also end the field (before a comma, a line break or the end) and no later quote
/// could end it instead, it's a backslash ending the field ("C:\").
fn quotes_escaped_as_csv(text: &str) -> String {
    let bytes = text.as_bytes();
    let ends_field = |at: usize| bytes.get(at).is_none_or(|b| matches!(b, b',' | b'\n' | b'\r'));
    let mut out = Vec::with_capacity(bytes.len());
    let (mut quoted, mut field_start) = (false, true);
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if !quoted {
            quoted = b == b'"' && field_start;
            field_start = matches!(b, b',' | b'\n' | b'\r');
            out.push(b);
            i += 1;
            continue;
        }
        i += match (b, bytes.get(i + 1)) {
            (b'"', Some(b'"')) => {
                out.extend_from_slice(b"\"\"");
                2
            }
            // A backslash ending the field, then its closing quote.
            (b'\\', Some(b'"')) if ends_field(i + 2) && !closed_later(&bytes[i + 2..]) => {
                out.extend_from_slice(b"\\\"");
                quoted = false;
                2
            }
            (b'\\', Some(b'"')) => {
                out.extend_from_slice(b"\"\"");
                2
            }
            // A plain quote ends the field.
            _ => {
                quoted = b != b'"';
                out.push(b);
                1
            }
        };
    }
    // Only ASCII was changed, so it's still UTF-8.
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Whether the next quote in `rest` that isn't `\"` or `""` could end a field: a comma, a line
/// break or the end comes after it.
fn closed_later(rest: &[u8]) -> bool {
    let mut i = 0;
    while i < rest.len() {
        match (rest[i], rest.get(i + 1)) {
            (b'\\' | b'"', Some(b'"')) => i += 2,
            (b'"', next) => return next.is_none_or(|b| matches!(b, b',' | b'\n' | b'\r')),
            _ => i += 1,
        }
    }
    false
}

/// `shares.csv`, or `shares_<member id>.csv` as newer exports call it.
fn numbered(file: &str, stem: &str) -> bool {
    file.strip_suffix(".csv")
        .and_then(|f| f.strip_prefix(stem))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))
}

/// The first of `keys` (lowercased headers) the row has a value for.
fn field(row: &Row, keys: &[&str]) -> Option<String> {
    keys.iter().filter_map(|k| row.get(*k)).map(|v| v.trim()).find(|v| !v.is_empty()).map(str::to_owned)
}

/// "2026-05-12 16:14:00 UTC" (messages) or "2026-05-12 16:14:00" (posts, also UTC).
fn parse_utc(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim().trim_end_matches(" UTC").trim_end_matches(" GMT");
    ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M", "%Y/%m/%d %H:%M:%S"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(text, f).ok())
        .map(|t| t.and_utc())
        .or_else(|| DateTime::parse_from_rfc3339(text).ok().map(|t| t.with_timezone(&Utc)))
}

/// "12 May 2026" (or the other ways it has been written) → "2026-05-12"; anything else as it is.
fn tidy_day(text: &str) -> String {
    ["%d %b %Y", "%b %d, %Y", "%Y-%m-%d", "%m/%d/%Y", "%m/%d/%y", "%d-%b-%y"]
        .iter()
        .find_map(|f| NaiveDate::parse_from_str(text.trim(), f).ok())
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| text.trim().to_owned())
}

/// (sort key, line) for a connection.
fn connection_line(row: &Row) -> Option<(String, String)> {
    let name = [field(row, &["first name"]), field(row, &["last name"])].into_iter().flatten().collect::<Vec<_>>();
    if name.is_empty() {
        return None;
    }
    let name = one_line(&name.join(" "));
    let mut line = format!("- {}", link(&name, &field(row, &["url"]).unwrap_or_default()));
    match (field(row, &["position"]), field(row, &["company"])) {
        (Some(role), Some(company)) => line.push_str(&format!(" — {}, {}", one_line(&role), one_line(&company))),
        (Some(one), None) | (None, Some(one)) => line.push_str(&format!(" — {}", one_line(&one))),
        (None, None) => {}
    }
    if let Some(day) = field(row, &["connected on"]) {
        line.push_str(&format!(" · connected {}", tidy_day(&day)));
    }
    if let Some(email) = field(row, &["email address"]) {
        line.push_str(&format!(" · {email}"));
    }
    Some((name.to_lowercase(), line))
}

fn profile_doc(
    profile: Option<&Row>,
    positions: &[Row],
    education: &[Row],
    skills: &[Row],
    me: Option<&str>,
) -> Doc<'static> {
    let get = |keys: &[&str]| profile.and_then(|p| field(p, keys));
    let mut body = String::new();
    if let Some(headline) = get(&["headline"]) {
        body.push_str(&format!("{}\n\n", one_line(&headline)));
    }
    let about: Vec<String> =
        [get(&["industry"]), get(&["geo location", "location"]), get(&["websites"])].into_iter().flatten().collect();
    if !about.is_empty() {
        body.push_str(&format!("{}\n\n", about.iter().map(|a| one_line(a)).collect::<Vec<_>>().join(" · ")));
    }
    if let Some(summary) = get(&["summary"]) {
        body.push_str(&format!("{}\n\n", summary.trim()));
    }
    if !positions.is_empty() {
        body.push_str("## Experience\n\n");
        for p in positions {
            let title = field(p, &["title"]).unwrap_or_default();
            let company = field(p, &["company name", "company"]).unwrap_or_default();
            body.push_str(&format!(
                "### {}\n\n",
                [title, company].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" — ")
            ));
            let when = span(field(p, &["started on", "start date"]), field(p, &["finished on", "end date"]));
            let line: Vec<String> = [when, field(p, &["location"])].into_iter().flatten().collect();
            if !line.is_empty() {
                body.push_str(&format!("{}\n\n", line.join(" · ")));
            }
            if let Some(description) = field(p, &["description"]) {
                body.push_str(&format!("{}\n\n", description.trim()));
            }
        }
    }
    if !education.is_empty() {
        body.push_str("## Education\n\n");
        for e in education {
            body.push_str(&format!("### {}\n\n", field(e, &["school name"]).unwrap_or_default()));
            let when = span(field(e, &["start date"]), field(e, &["end date"]));
            let line: Vec<String> = [field(e, &["degree name"]), when].into_iter().flatten().collect();
            if !line.is_empty() {
                body.push_str(&format!("{}\n\n", line.join(" · ")));
            }
            for extra in [field(e, &["activities"]), field(e, &["notes"])].into_iter().flatten() {
                body.push_str(&format!("{}\n\n", extra.trim()));
            }
        }
    }
    let skills: Vec<String> = skills.iter().filter_map(|s| field(s, &["name"])).map(|s| one_line(&s)).collect();
    if !skills.is_empty() {
        body.push_str(&format!("## Skills\n\n{}\n", skills.join(" · ")));
    }
    Doc {
        fields: vec![
            ("service", INFO.name.into()),
            ("positions", positions.len().into()),
            ("skills", skills.len().into()),
        ],
        title: me.map_or_else(|| "LinkedIn profile".to_owned(), str::to_owned),
        body,
    }
}

/// "Mar 2020 – present".
fn span(start: Option<String>, end: Option<String>) -> Option<String> {
    match (start, end) {
        (None, None) => None,
        (start, end) => Some(format!("{} – {}", start.unwrap_or_default(), end.unwrap_or_else(|| "present".into()))),
    }
}

/// One document per conversation. A conversation keeps the file it was first given, so a new
/// message (or a new title) updates it in place.
fn import_messages(
    drive: &Drive,
    base: &VPath,
    key: &str,
    rows: &[Row],
    me: Option<&str>,
    report: &mut Report,
) -> Result<()> {
    let mut conversations: BTreeMap<String, (String, Vec<Message>)> = BTreeMap::new();
    for row in rows {
        // Drafts were never sent.
        if field(row, &["is message draft"]).is_some_and(|d| d.eq_ignore_ascii_case("yes")) {
            continue;
        }
        let (Some(id), Some(at)) =
            (field(row, &["conversation id"]), field(row, &["date"]).as_deref().and_then(parse_utc))
        else {
            continue;
        };
        let raw = field(row, &["content"]).unwrap_or_default();
        let text = if raw.contains("</") || raw.contains("<br") { html_to_text(&raw) } else { raw.trim().to_owned() };
        let message = Message {
            from: field(row, &["from"]).map(|f| one_line(&f)).unwrap_or_else(|| "LinkedIn Member".into()),
            to: field(row, &["to"])
                .map(|t| t.split(',').map(one_line).filter(|n| !n.is_empty()).collect())
                .unwrap_or_default(),
            at,
            subject: field(row, &["subject"]).map(|s| one_line(&s)).unwrap_or_default(),
            text,
        };
        let entry = conversations.entry(id).or_default();
        if let Some(title) = field(row, &["conversation title"]) {
            entry.0 = one_line(&title);
        }
        entry.1.push(message);
    }
    // Without a profile, "you" are whoever is in the most conversations.
    let me = me.map(str::to_owned).or_else(|| {
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for (_, messages) in conversations.values() {
            let mut names: Vec<&str> = messages
                .iter()
                .flat_map(|m| std::iter::once(m.from.as_str()).chain(m.to.iter().map(String::as_str)))
                .collect();
            names.sort_unstable();
            names.dedup();
            for name in names {
                *seen.entry(name).or_default() += 1;
            }
        }
        seen.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0))).map(|(n, _)| n.to_owned())
    });
    write_conversations(drive, base, key, conversations, me.as_deref(), report)
}

/// A conversation's messages as every import and live sync so far brought them in.
#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    title: String,
    /// By [`message_key`].
    #[serde(default)]
    messages: BTreeMap<String, StoredMessage>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredMessage {
    /// Unix seconds.
    at: i64,
    from: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    to: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    subject: String,
    text: String,
}

/// Names a message the same whichever way it came in: the export has no message ids, so it's the
/// second it was sent, who sent it, and how its text starts (letters and digits only, so styling
/// and spacing don't matter).
fn message_key(at: i64, from: &str, text: &str) -> String {
    let gist: String = text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).take(24).collect();
    format!("{at}|{}|{gist}", from.to_lowercase())
}

fn stored_file(drive: &Drive, key: &str, id: &str) -> std::path::PathBuf {
    let name = format!("{key} {id}");
    drive.state_dir().join(format!(
        "{} {:016x}.json",
        crate::naming::sanitize(&name, 80),
        crate::naming::stable_hash(name.as_bytes())
    ))
}

/// Merges each conversation (id → title and messages) with what was kept of it before, keeps the
/// result, and writes its document.
fn write_conversations(
    drive: &Drive,
    base: &VPath,
    key: &str,
    conversations: BTreeMap<String, (String, Vec<Message>)>,
    me: Option<&str>,
    report: &mut Report,
) -> Result<()> {
    let mut state = SourceState::load(drive, key)?;
    let folder = base.join("messages")?;
    for (id, (title, messages)) in conversations {
        let file = stored_file(drive, key, &id);
        let mut stored: Stored = match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Stored::default(),
        };
        if !title.is_empty() {
            stored.title = title;
        }
        for m in messages {
            let at = m.at.timestamp();
            stored.messages.insert(
                message_key(at, &m.from, &m.text),
                StoredMessage { at, from: m.from, to: m.to, subject: m.subject, text: m.text },
            );
        }
        drive.ensure_open()?;
        let json = serde_json::to_vec(&stored).map_err(|e| Error::Import(e.to_string()))?;
        crate::drive::write_atomic(&file, &json)?;

        let mut messages: Vec<&StoredMessage> = stored.messages.values().collect();
        messages.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.from.cmp(&b.from)));
        let mut people: Vec<String> = Vec::new();
        for name in messages.iter().flat_map(|m| std::iter::once(&m.from).chain(m.to.iter())) {
            if Some(name.as_str()) != me && !people.contains(name) {
                people.push(name.clone());
            }
        }
        let title = if !stored.title.is_empty() {
            stored.title.clone()
        } else if people.is_empty() {
            "LinkedIn conversation".to_owned()
        } else if people.len() > 4 {
            format!("{} and {} others", people[..3].join(", "), people.len() - 3)
        } else {
            people.join(", ")
        };
        let local = |at: i64| Local.timestamp_opt(at, 0).single();
        let mut body = String::new();
        for m in &messages {
            let when = local(m.at).map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
            body.push_str(&format!("**{}** · {when}\n\n", m.from));
            if !m.subject.is_empty() {
                body.push_str(&format!("Subject: {}\n\n", m.subject));
            }
            if !m.text.is_empty() {
                body.push_str(&format!("{}\n\n", m.text));
            }
        }
        let (first, last) = (messages.first().map(|m| m.at), messages.last().map(|m| m.at));
        let stamp = |at: Option<i64>| at.and_then(local).map(|t| t.to_rfc3339()).unwrap_or_default();
        let doc = Doc {
            fields: vec![
                ("service", INFO.name.into()),
                ("title", title.clone().into()),
                ("participants", json!(people)),
                ("messages", messages.len().into()),
                ("started", stamp(first).into()),
                ("updated", stamp(last).into()),
                ("conversation_id", id.clone().into()),
            ],
            title: title.clone(),
            body,
        };
        let known = state.items.get(&id).and_then(|item| VPath::parse(&item.path).ok());
        let path = match known {
            Some(path) => path,
            None => unique_child(drive, &folder, &format!("{}.md", crate::naming::sanitize(&title, 120)))?,
        };
        put_doc(drive, &path, &doc, last, report)?;
        state.items.insert(id, ItemState { path: path.to_string(), version: None });
    }
    state.save(drive, key)
}

/// A conversation as LinkedIn's own site shows it (see [`voyager`]).
#[derive(Debug, Clone, PartialEq)]
pub struct LiveConversation {
    /// The thread's id, as the export names it too ("2-YjE2…").
    pub id: String,
    /// Empty when LinkedIn doesn't give it one (most one-to-one conversations).
    pub title: String,
    /// Everyone in it, by name.
    pub participants: Vec<String>,
    pub messages: Vec<LiveMessage>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LiveMessage {
    pub at: DateTime<Utc>,
    pub from: String,
    pub text: String,
}

/// Files conversations read live into the documents an export of the same account makes
/// (`/<vault>/linkedin/<account>/messages/…`), merged with whatever is there. `me` is your name.
pub fn file_live(
    drive: &Drive,
    vault: &str,
    account: &str,
    me: &str,
    conversations: Vec<LiveConversation>,
    report: &mut Report,
) -> Result<()> {
    let base = source_folder(drive, vault, INFO.service, account)?;
    let key = format!("linkedin {vault} {account} messages");
    let mut merged: BTreeMap<String, (String, Vec<Message>)> = BTreeMap::new();
    for conversation in conversations.into_iter().filter(|c| !c.messages.is_empty()) {
        let entry = merged.entry(conversation.id).or_default();
        entry.0 = one_line(&conversation.title);
        for m in conversation.messages {
            let from = Some(one_line(&m.from)).filter(|f| !f.is_empty()).unwrap_or_else(|| "LinkedIn Member".into());
            let to = conversation.participants.iter().filter(|p| **p != from).map(|p| one_line(p)).collect();
            entry.1.push(Message { from, to, at: m.at, subject: String::new(), text: m.text.trim().to_owned() });
        }
    }
    write_conversations(drive, &base, &key, merged, Some(me), report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connections_read_past_the_notes_at_the_top() {
        let csv = "Notes:\n\"When exporting your connection data, you may notice that some of the email addresses are missing. You will only see email addresses for connections who have allowed their connections to see or download their email address using this setting https://www.linkedin.com/psettings/privacy/email. You can learn more about this here: https://www.linkedin.com/help/linkedin/answer/261\"\n\nFirst Name,Last Name,URL,Email Address,Company,Position,Connected On\nSarah,Chen,https://www.linkedin.com/in/sarahchen,,Northstar Ventures,Partner,12 May 2026\n";
        let rows = csv_records(csv, "First Name");
        let (_, line) = connection_line(&rows[0]).expect("line");
        assert_eq!(
            line,
            "- [Sarah Chen](https://www.linkedin.com/in/sarahchen) — Partner, Northstar Ventures · connected 2026-05-12"
        );
    }

    #[test]
    fn newer_exports_number_their_post_files() {
        assert!(numbered("shares.csv", "shares") && numbered("shares_252701747.csv", "shares"));
        assert!(!numbered("shares summary.csv", "shares") && !numbered("comments.csv", "shares"));
    }

    #[test]
    fn backslashes_stay_unless_they_escape_a_quote() {
        let rows = |csv: &str| crate::ingest::doc::csv_rows(&quotes_escaped_as_csv(csv));
        assert_eq!(rows("a,\"say \\\"hi\\\", ok\"\n")[0][1], "say \"hi\", ok");
        assert_eq!(rows("a,\"¯\\_(ツ)_/¯\"\n")[0][1], "¯\\_(ツ)_/¯");
        let ends = rows("a,\"C:\\\"\nb,\"next\"\n");
        assert_eq!((ends[0][1].as_str(), ends[1][1].as_str()), ("C:\\", "next"));
        assert_eq!(rows("a,\"C:\\\",b,\"c\"\n")[0], ["a", "C:\\", "b", "c"]);
        assert_eq!(rows("a,\"two\nlines \\\"quoted\\\"\nend\"\n")[0][1], "two\nlines \"quoted\"\nend");
    }

    #[test]
    fn both_date_styles_read_as_utc() {
        let with_zone = parse_utc("2026-05-12 16:14:00 UTC").expect("messages");
        assert_eq!(parse_utc("2026-05-12 16:14:00"), Some(with_zone));
        assert_eq!(tidy_day("Jan 15, 2024"), "2024-01-15");
        assert_eq!(tidy_day("sometime"), "sometime");
    }
}
