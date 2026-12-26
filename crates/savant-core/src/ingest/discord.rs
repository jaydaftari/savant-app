//! Discord, from the data package (User Settings → Data & Privacy → Request all of my data):
//!
//! ```text
//! /personal/discord/alexm/Rust Community/general.md       a server channel
//! /personal/discord/alexm/direct messages/sarah.md        a direct message
//! /personal/discord/alexm/direct messages/Book club/2025.md   a long one, one document per year
//! ```
//!
//! The package only has the messages you sent, not the other side of a conversation. It has a
//! folder per channel (`Messages/c123…/channel.json`) with the messages in `messages.json`
//! (packages since 2024) or `messages.csv` (before), and `index.json` naming each channel. Older
//! packages name the folders without the "c", and folder names are in your language ("Compte",
//! "Mensajes"…), so they're found by what's in them.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, FixedOffset, Local, NaiveDateTime, TimeZone};
use regex::{Captures, Regex};
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{csv_records, link, one_line};
use crate::ingest::facebook::{Chat, Chats, Said, Split};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result, naming};

pub const INFO: Connector = Connector {
    id: "discord",
    name: "Discord",
    category: Category::Messages,
    service: "discord",
    brings: "Your messages in servers and DMs.",
    steps: &[
        "In Discord open User Settings → Data & Privacy → Request all of my data.",
        "Download the package from the email and import the .zip.",
    ],
    url: None,
    accepts: &["zip"],
    live: None,
    default_vault: "personal",
    unit: ("channel", "channels"),
};

/// Who and which channel ids stand for, to read `<@123>` and `<#123>`.
struct Names {
    people: HashMap<String, String>,
    channels: HashMap<String, String>,
    token: Regex,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let Ok(token) = Regex::new(r"<(?:(@!?|@&|#)(\d+)|a?:(\w+):\d+|t:(-?\d+)(?::[tTdDfFR])?)>") else {
        return Err(Error::Import("bad pattern".into()));
    };
    let channel_files = export.matching(|n| {
        archive::file_name(n) == "channel.json" && is_channel_folder(archive::file_name(archive::parent(n)))
    });
    let messages_root = channel_files.first().map(|n| archive::parent(archive::parent(n)).to_owned());
    let package_root = messages_root.as_deref().map(archive::parent);
    // `<package>/Account/user.json`, not the ones deeper down in Activities.
    let user = export
        .matching(|n| archive::file_name(n) == "user.json")
        .into_iter()
        .filter(|n| package_root.is_none_or(|root| archive::parent(archive::parent(n)) == root))
        .find_map(|n| export.read_json(n).ok().filter(|u| u.get("id").is_some()));
    if channel_files.is_empty() && user.is_none() {
        return Err(Error::Import(
            "this doesn't look like a Discord data package: request it under User Settings → Data & Privacy, then import the .zip".into(),
        ));
    }
    let user = user.unwrap_or(Value::Null);
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty());
    let me = text(&user, "username");
    let my_id = id_text(user.get("id"));
    let account = target.account(me.clone());
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();

    let mut names = Names { people: HashMap::new(), channels: HashMap::new(), token };
    if let (Some(id), Some(me)) = (&my_id, &me) {
        names.people.insert(id.clone(), me.clone());
    }
    for friend in user.get("relationships").and_then(Value::as_array).into_iter().flatten() {
        let person = friend.get("user").unwrap_or(&Value::Null);
        let name =
            text(friend, "nickname").or_else(|| text(person, "global_name")).or_else(|| text(person, "username"));
        if let (Some(id), Some(name)) = (id_text(person.get("id")).or_else(|| id_text(friend.get("id"))), name) {
            names.people.insert(id, name);
        }
    }
    let index = messages_root
        .as_deref()
        .and_then(|root| export.read_json(&join(root, "index.json")).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    for (id, name) in &index {
        // "general in Rust Community"; direct messages are "Direct Message with sarah".
        if let Some((channel, _)) = name.as_str().and_then(|n| n.split_once(" in ")) {
            names.channels.insert(id.clone(), one_line(channel));
        }
    }

    let present: HashSet<&str> = export.names().collect();
    let mut chats =
        Chats::load(drive, format!("discord {} {account}", target.vault), INFO.name, Split::YearlyWhenLong)?;
    for channel_file in channel_files {
        let folder = archive::parent(channel_file);
        let info = match export.read_json(channel_file) {
            Ok(info) => info,
            Err(e) => {
                report.warnings.push(e.to_string());
                continue;
            }
        };
        let id =
            id_text(info.get("id")).unwrap_or_else(|| archive::file_name(folder).trim_start_matches('c').to_owned());
        let (json, csv) = (join(folder, "messages.json"), join(folder, "messages.csv"));
        let rows = if present.contains(json.as_str()) {
            export.read_json(&json).map(|file| rows_from_json(&file))
        } else if present.contains(csv.as_str()) {
            export.read_text(&csv).map(|text| rows_from_csv(&text))
        } else {
            continue;
        };
        let rows = match rows {
            Ok(rows) => rows,
            Err(e) => {
                report.warnings.push(e.to_string());
                continue;
            }
        };
        let who = me.clone().unwrap_or_else(|| "You".to_owned());
        let mut messages = BTreeMap::new();
        let mut undated = 0;
        for (message_id, timestamp, contents, attachments) in rows {
            let Some(at) = parse_time(&timestamp) else {
                undated += 1;
                continue;
            };
            let mut lines = vec![names.readable(contents.trim())];
            lines.extend(attachments.split_whitespace().filter(|u| u.starts_with("http")).map(|url| {
                let file = url.split('?').next().unwrap_or(url).rsplit('/').next().unwrap_or("file");
                format!("📎 {}", link(file, url))
            }));
            let text = lines.join("\n").trim().to_owned();
            if !text.is_empty() {
                let said = Said { at: at.timestamp(), who: who.clone(), text, files: Vec::new(), reply_to: None };
                messages.insert(message_id, said);
            }
        }
        if undated > 0 {
            report.warnings.push(format!("channel {id}: {undated} messages without a readable date were skipped"));
        }
        if messages.is_empty() {
            continue;
        }

        let index_name = index.get(&id).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty());
        let recipients: Vec<String> = info
            .get("recipients")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|r| id_text(Some(r)))
            .collect();
        let kind = info.get("type");
        let type_is = |number: i64, word: &str| {
            kind.and_then(Value::as_i64) == Some(number) || kind.and_then(Value::as_str) == Some(word)
        };
        let person = |id: &String| names.people.get(id).cloned();
        let (parent, name, title, kind) = if let Some(server) = info.pointer("/guild/name").and_then(Value::as_str) {
            let server = one_line(server);
            let name = text(&info, "name")
                .or_else(|| index_name.as_deref().and_then(|n| n.split_once(" in ")).map(|(c, _)| c.to_owned()))
                .unwrap_or_else(|| format!("channel {id}"));
            let title = format!("#{name} in {server}");
            (base.join(&naming::sanitize(&server, 120))?, name, title, "server channel")
        } else if type_is(1, "DM") {
            let other = recipients
                .iter()
                .find(|r| Some(*r) != my_id.as_ref())
                .and_then(person)
                .or_else(|| index_name.as_deref().map(dm_name))
                .unwrap_or_else(|| "someone".to_owned());
            (base.join("direct messages")?, other.clone(), format!("Direct messages with {other}"), "direct message")
        } else if type_is(3, "GROUP_DM") || recipients.len() > 2 {
            let others: Vec<String> =
                recipients.iter().filter(|r| Some(*r) != my_id.as_ref()).filter_map(person).collect();
            let name = text(&info, "name")
                .or(index_name)
                .or_else(|| (!others.is_empty()).then(|| others.join(", ")))
                .unwrap_or_else(|| format!("group {id}"));
            (base.join("direct messages")?, name.clone(), name, "group message")
        } else {
            let name = index_name.or_else(|| text(&info, "name")).unwrap_or_else(|| format!("channel {id}"));
            (base.join("other")?, name.clone(), name, "channel")
        };
        let folder = chats.folder(&id, &parent, &name)?;
        let mut fields = vec![("kind", Value::from(kind))];
        if let Some(server) = info.pointer("/guild/name").and_then(Value::as_str) {
            fields.push(("server", one_line(server).into()));
        }
        let note = Some("Discord's data package only has the messages you sent.".to_owned());
        chats.write(&folder, Chat { id, title, fields, note, messages }, &mut report)?;
    }
    chats.save()?;
    Ok(report)
}

/// `c1234…` (or, in packages from before 2022, just the number).
fn is_channel_folder(name: &str) -> bool {
    let digits = name.strip_prefix('c').unwrap_or(name);
    (15..=25).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_digit())
}

fn join(folder: &str, file: &str) -> String {
    if folder.is_empty() { file.to_owned() } else { format!("{folder}/{file}") }
}

/// An id written as text or as a number.
fn id_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// "Direct Message with sarah#0" → "sarah".
fn dm_name(index_name: &str) -> String {
    let name = index_name.strip_prefix("Direct Message with ").unwrap_or(index_name);
    name.strip_suffix("#0").unwrap_or(name).to_owned()
}

/// (id, time, text, attachment links) from `messages.json`.
fn rows_from_json(file: &Value) -> Vec<(String, String, String, String)> {
    let text = |m: &Value, k: &str| match m.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
        _ => String::new(),
    };
    file.as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some((id_text(m.get("ID"))?, text(m, "Timestamp"), text(m, "Contents"), text(m, "Attachments")))
        })
        .collect()
}

/// The same from `messages.csv` (packages from before 2024).
fn rows_from_csv(text: &str) -> Vec<(String, String, String, String)> {
    csv_records(text, "ID")
        .into_iter()
        .filter_map(|mut r| {
            let mut take = |k: &str| r.remove(k).unwrap_or_default();
            let id = take("id");
            (!id.trim().is_empty())
                .then(|| (id.trim().to_owned(), take("timestamp"), take("contents"), take("attachments")))
        })
        .collect()
}

/// "2024-03-01 12:00:00.123000+00:00", "2024-03-01T12:00:00+00:00", or a time without a zone (UTC).
fn parse_time(text: &str) -> Option<DateTime<FixedOffset>> {
    let text = text.trim();
    DateTime::parse_from_rfc3339(text)
        .ok()
        .or_else(|| DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%:z").ok())
        .or_else(|| DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%z").ok())
        .or_else(|| {
            let naive = NaiveDateTime::parse_from_str(text.trim_end_matches('Z'), "%Y-%m-%d %H:%M:%S%.f")
                .or_else(|_| NaiveDateTime::parse_from_str(text.trim_end_matches('Z'), "%Y-%m-%dT%H:%M:%S%.f"));
            naive.ok().map(|t| t.and_utc().fixed_offset())
        })
}

impl Names {
    /// Discord's markup as text: `<@123>` → "@sarah", `<#123>` → "#general", `<:wave:123>` →
    /// ":wave:", `<t:1700000000:F>` → the date.
    fn readable(&self, text: &str) -> String {
        self.token
            .replace_all(text, |caps: &Captures<'_>| {
                if let Some(kind) = caps.get(1) {
                    let id = &caps[2];
                    match kind.as_str() {
                        "#" => format!("#{}", self.channels.get(id).map_or("channel", String::as_str)),
                        "@&" => "@role".to_owned(),
                        _ => format!("@{}", self.people.get(id).map_or("someone", String::as_str)),
                    }
                } else if let Some(emoji) = caps.get(3) {
                    format!(":{}:", emoji.as_str())
                } else {
                    caps.get(4)
                        .and_then(|t| t.as_str().parse::<i64>().ok())
                        .and_then(|t| Local.timestamp_opt(t, 0).single())
                        .map_or_else(|| caps[0].to_owned(), |t| t.format("%Y-%m-%d %H:%M").to_string())
                }
            })
            .into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_timestamp_format_in_the_package_reads() {
        let utc = |s: &str| parse_time(s).map(|t| t.timestamp());
        assert_eq!(utc("2021-01-01 12:00:00.123000+00:00"), Some(1_609_502_400));
        assert_eq!(utc("2021-01-01 12:00:00+00:00"), Some(1_609_502_400));
        assert_eq!(utc("2021-01-01 13:00:00+0100"), Some(1_609_502_400));
        assert_eq!(utc("2021-01-01T12:00:00.000+00:00"), Some(1_609_502_400));
        assert_eq!(utc("2021-01-01 12:00:00"), Some(1_609_502_400));
        assert_eq!(utc("yesterday"), None);
    }

    #[test]
    fn mentions_and_emoji_read_as_text() {
        let names = Names {
            people: HashMap::from([("111".to_owned(), "sarah".to_owned())]),
            channels: HashMap::from([("222".to_owned(), "general".to_owned())]),
            token: Regex::new(r"<(?:(@!?|@&|#)(\d+)|a?:(\w+):\d+|t:(-?\d+)(?::[tTdDfFR])?)>").expect("pattern"),
        };
        assert_eq!(
            names.readable("<@111> <@!999> see <#222> <@&5> <:wave:123> <a:party:456>"),
            "@sarah @someone see #general @role :wave: :party:"
        );
        assert!(!names.readable("<t:1700000000:F>").contains("<t:"));
        assert!(is_channel_folder("c1234567890123456789") && is_channel_folder("123456789012345678"));
        assert!(!is_channel_folder("index.json") && !is_channel_folder("c12"));
    }

    #[test]
    fn old_csv_and_new_json_messages_read_the_same() {
        let csv = "ID,Timestamp,Contents,Attachments\n1001,2021-01-01 12:00:00.123000+00:00,\"Hi, all\",https://cdn.discordapp.com/a/b/cat.png\n";
        let json = serde_json::json!([{ "ID": 1001, "Timestamp": "2021-01-01 12:00:00", "Contents": "Hi, all", "Attachments": "https://cdn.discordapp.com/a/b/cat.png" }]);
        let (old, new) = (rows_from_csv(csv), rows_from_json(&json));
        assert_eq!(old.len(), 1);
        assert_eq!((&old[0].0, &old[0].2, &old[0].3), (&new[0].0, &new[0].2, &new[0].3));
    }
}
