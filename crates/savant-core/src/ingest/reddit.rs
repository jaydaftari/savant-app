//! Reddit, from the data request at reddit.com/settings/data-request (a .zip of CSV files):
//!
//! ```text
//! /personal/reddit/alexm/posts/2026-05.md        your posts, with their text, by day
//! /personal/reddit/alexm/comments/2026-05.md
//! /personal/reddit/alexm/messages/2026-05.md     private messages
//! /personal/reddit/alexm/chats/2026-05.md
//! /personal/reddit/alexm/saved.md                saved posts and comments
//! /personal/reddit/alexm/votes.md                posts you voted on
//! /personal/reddit/alexm/subreddits.md           what you're subscribed to
//! ```
//!
//! The account is the username in `statistics.csv`. Histories merge across imports (Reddit's
//! export covers your whole account, but deleted things drop out of later ones); the rest are
//! snapshots, rewritten when they change.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDateTime, Utc};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, csv_records, link, one_line, put_doc};
use crate::ingest::ledger::Ledger;
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result, VPath};

pub const INFO: Connector = Connector {
    id: "reddit",
    name: "Reddit",
    category: Category::Social,
    service: "reddit",
    brings: "Your posts, comments, messages, chats and saved posts.",
    steps: &[
        "On Reddit open reddit.com/settings/data-request, choose your whole account history, and send the request.",
        "Download the .zip from the message Reddit sends you, and import it.",
    ],
    url: Some("https://www.reddit.com/settings/data-request"),
    accepts: &["zip", "csv"],
    live: None,
    default_vault: "personal",
    unit: ("item", "items"),
};

type Row = HashMap<String, String>;

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut recognised = false;
    // statistics.csv: `statistic,value` rows, one of them "account name".
    let username = records(export, &["statistics.csv"], "statistic", &mut recognised)?.iter().find_map(|r| {
        let statistic = field(r, &["statistic"])?.to_lowercase().replace('_', " ");
        (statistic == "account name" || statistic == "username").then(|| field(r, &["value"])).flatten()
    });
    let account = target.account(username);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("reddit {} {account}", target.vault);
    let mut report = Report::default();
    let mut skipped = 0;

    let mut posts = Ledger::new(format!("{key} posts"));
    for row in records(export, &["posts.csv"], "id", &mut recognised)? {
        let (Some(at), Some(title)) = (time(&row), field(&row, &["title"])) else {
            skipped += 1;
            continue;
        };
        let permalink = field(&row, &["permalink"]).unwrap_or_default();
        let mut line = format!("{} · **{}**", subreddit(&row), link(&title, &permalink));
        if let Some(url) = field(&row, &["url"]).filter(|u| !u.contains("reddit.com/") && *u != permalink) {
            line.push_str(&format!(" → {}", link(&url, &url)));
        }
        if let Some(body) = field(&row, &["body"]) {
            line.push_str(&format!(": {}", one_line(&body)));
        }
        posts.add(at, field(&row, &["id"]).unwrap_or_else(|| permalink.clone()), line);
    }
    posts.write(drive, &base.join("posts")?, "Posts", INFO.name, &mut report)?;

    let mut comments = Ledger::new(format!("{key} comments"));
    for row in records(export, &["comments.csv"], "id", &mut recognised)? {
        let (Some(at), Some(body)) = (time(&row), field(&row, &["body"])) else {
            skipped += 1;
            continue;
        };
        let permalink = field(&row, &["permalink"]).unwrap_or_default();
        let line = format!("{} · {}: {}", subreddit(&row), link("comment", &permalink), one_line(&body));
        comments.add(at, field(&row, &["id"]).unwrap_or_else(|| permalink.clone()), line);
    }
    comments.write(drive, &base.join("comments")?, "Comments", INFO.name, &mut report)?;

    // messages.csv, and messages_archive.csv in newer exports: the same columns.
    let mut messages = Ledger::new(format!("{key} messages"));
    for row in records(export, &["messages.csv", "messages_archive.csv"], "id", &mut recognised)? {
        let (Some(at), Some(body)) = (time(&row), field(&row, &["body"])) else {
            skipped += 1;
            continue;
        };
        let mut line = format!(
            "**{}** → **{}**",
            field(&row, &["from"]).unwrap_or_else(|| "?".into()),
            field(&row, &["to"]).unwrap_or_else(|| "?".into())
        );
        if let Some(subject) = field(&row, &["subject"]) {
            line.push_str(&format!(" · “{}”", one_line(&subject)));
        }
        line.push_str(&format!(": {}", one_line(&body)));
        messages.add(at, field(&row, &["id"]).unwrap_or_else(|| format!("{}|{line}", at.timestamp())), line);
    }
    messages.write(drive, &base.join("messages")?, "Messages", INFO.name, &mut report)?;

    let mut chats = Ledger::new(format!("{key} chats"));
    for row in records(export, &["chat_history.csv"], "message_id", &mut recognised)? {
        let at = field(&row, &["created_at"]).as_deref().and_then(parse_time);
        let (Some(at), Some(text)) = (at, field(&row, &["message"])) else {
            skipped += 1;
            continue;
        };
        let who = field(&row, &["username"]).unwrap_or_else(|| "?".into());
        let mut line = format!("**{}**", who.trim_start_matches("/u/"));
        if let Some(channel) = field(&row, &["channel_name", "subreddit"]) {
            line.push_str(&format!(" in {}", one_line(&channel)));
        }
        line.push_str(&format!(": {}", one_line(&text)));
        chats.add(at, field(&row, &["message_id"]).unwrap_or_else(|| format!("{}|{line}", at.timestamp())), line);
    }
    chats.write(drive, &base.join("chats")?, "Chats", INFO.name, &mut report)?;

    // Saved posts and comments only come as links; their titles are read from the link itself.
    let saved_posts = records(export, &["saved_posts.csv"], "id", &mut recognised)?;
    let saved_comments = records(export, &["saved_comments.csv"], "id", &mut recognised)?;
    if !saved_posts.is_empty() || !saved_comments.is_empty() {
        let mut body = String::new();
        section(&mut body, "Saved posts", saved_posts.iter().filter_map(permalink_line).collect());
        section(&mut body, "Saved comments", saved_comments.iter().filter_map(permalink_line).collect());
        let count = saved_posts.len() + saved_comments.len();
        write(drive, &base.join("saved.md")?, "Saved on Reddit", ("saved", count), body, &mut report)?;
    }

    let votes = records(export, &["post_votes.csv"], "id", &mut recognised)?;
    let by_direction = |want: &str| -> Vec<String> {
        votes.iter().filter(|r| field(r, &["direction"]).as_deref() == Some(want)).filter_map(permalink_line).collect()
    };
    let (up, down) = (by_direction("up"), by_direction("down"));
    if !up.is_empty() || !down.is_empty() {
        let mut body = String::new();
        let count = up.len() + down.len();
        section(&mut body, "Upvoted", up);
        section(&mut body, "Downvoted", down);
        write(drive, &base.join("votes.md")?, "Posts you voted on", ("votes", count), body, &mut report)?;
    }

    let mut subreddits: Vec<String> = records(export, &["subscribed_subreddits.csv"], "subreddit", &mut recognised)?
        .iter()
        .filter_map(|r| field(r, &["subreddit"]))
        .collect();
    if !subreddits.is_empty() {
        subreddits.sort_by_key(|s| s.to_lowercase());
        subreddits.dedup();
        let lines: Vec<String> = subreddits
            .iter()
            .map(|s| format!("- {}", link(&format!("r/{s}"), &format!("https://www.reddit.com/r/{s}/"))))
            .collect();
        let count = lines.len();
        write(drive, &base.join("subreddits.md")?, "Subreddits", ("subreddits", count), lines.join("\n"), &mut report)?;
    }

    if skipped > 0 {
        report.warnings.push(format!("{skipped} entries without a date or any text were skipped"));
    }
    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a Reddit export: pick the .zip from reddit.com/settings/data-request".into(),
        ));
    }
    Ok(report)
}

/// Every row of the files called any of `files` (each with its header row starting with
/// `first_column`).
fn records(export: &Archive, files: &[&str], first_column: &str, recognised: &mut bool) -> Result<Vec<Row>> {
    let mut rows = Vec::new();
    for name in export.matching(|n| files.contains(&archive::file_name(n))) {
        *recognised = true;
        rows.extend(csv_records(&export.read_text(name)?, first_column));
    }
    Ok(rows)
}

/// The first of `keys` (lowercased headers) the row has a value for.
fn field(row: &Row, keys: &[&str]) -> Option<String> {
    keys.iter().filter_map(|k| row.get(*k)).map(|v| v.trim()).find(|v| !v.is_empty()).map(str::to_owned)
}

fn time(row: &Row) -> Option<DateTime<Utc>> {
    parse_time(&field(row, &["date"])?)
}

/// "2026-05-30 08:57:37 UTC".
fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim().trim_end_matches(" UTC");
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S")
        .map(|t| t.and_utc())
        .ok()
        .or_else(|| DateTime::parse_from_rfc3339(text).ok().map(|t| t.with_timezone(&Utc)))
}

/// "[r/rust](https://www.reddit.com/r/rust/)".
fn subreddit(row: &Row) -> String {
    match field(row, &["subreddit"]) {
        Some(sub) => link(&format!("r/{sub}"), &format!("https://www.reddit.com/r/{sub}/")),
        None => "Reddit".into(),
    }
}

/// A saved or voted item, named from its link:
/// `https://www.reddit.com/r/rust/comments/1abc/why_is_rust_fast/` → "r/rust: why is rust fast".
fn permalink_line(row: &Row) -> Option<String> {
    let url = field(row, &["permalink"])?;
    let url = if url.starts_with('/') { format!("https://www.reddit.com{url}") } else { url };
    Some(format!("- {}", link(&describe(&url), &url)))
}

fn describe(url: &str) -> String {
    let path = url.split("reddit.com").nth(1).unwrap_or(url).split(['?', '#']).next().unwrap_or_default();
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        ["r", sub, "comments", _, slug, rest @ ..] if *slug != "comment" => {
            let what = if rest.is_empty() { "" } else { " (comment)" };
            format!("r/{sub}: {}{what}", slug.replace('_', " "))
        }
        ["r", sub, "comments", _, rest @ ..] => {
            format!("r/{sub}{}", if rest.is_empty() { "" } else { " (comment)" })
        }
        _ => url.to_owned(),
    }
}

fn section(body: &mut String, title: &str, lines: Vec<String>) {
    if !lines.is_empty() {
        body.push_str(&format!("## {title} ({})\n\n{}\n\n", lines.len(), lines.join("\n")));
    }
}

fn write(
    drive: &Drive,
    path: &VPath,
    title: &str,
    count: (&'static str, usize),
    body: String,
    report: &mut Report,
) -> Result<()> {
    let doc =
        Doc { fields: vec![("service", INFO.name.into()), (count.0, count.1.into())], title: title.to_owned(), body };
    put_doc(drive, path, &doc, None, report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_links_are_named_after_their_post() {
        assert_eq!(
            describe("https://www.reddit.com/r/rust/comments/1abc/why_is_rust_fast/"),
            "r/rust: why is rust fast"
        );
        assert_eq!(
            describe("https://www.reddit.com/r/rust/comments/1abc/why_is_rust_fast/kx9/"),
            "r/rust: why is rust fast (comment)"
        );
        assert_eq!(
            describe("https://www.reddit.com/r/Peripheryband/comments/1trt6vo/comment/ooqa28h/"),
            "r/Peripheryband (comment)"
        );
        assert!(parse_time("2026-05-30 08:57:37 UTC").is_some());
    }
}
