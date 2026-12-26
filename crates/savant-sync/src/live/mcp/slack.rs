//! A Slack workspace, read live: messages are found with Slack's message search and read a thread
//! at a time with `slack_read_thread`. A thread (or a message on its own) is the file
//! `<channel>/<yyyy-mm-dd> <ts>.md`, where the channel folder is `#name C0123ABCD` (or just the
//! channel id while its name isn't known) and `ts` is the first message's Slack timestamp.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use savant_core::Error;
use savant_core::live::{LiveDoc, LiveEntry, LiveHit, LiveQuery, LiveSource};
use serde_json::{Value, json};

use super::client::{Mcp, Tool};
use super::{ABOUT, call, pick, queries, shorten, text_at, tools};

const ABOUT_TEXT: &str = "\
# Your Slack workspace, read live

Nothing of Slack is copied to this computer (Slack doesn't allow it): Savant asks Slack every time.

- grep finds messages: it asks Slack's search, then shows the lines of each thread that match.
- ls shows the channels and threads found or read lately (Slack can't list everything at once).
- cat reads a thread as Markdown. Folders end with the channel's id, files with the time of the
  thread's first message.
";

/// Threads remembered at most, for `ls`.
const REMEMBER: usize = 1000;

/// Search tools, in the order they're preferred (the first reaches private channels and DMs too).
const SEARCH_TOOLS: &[&str] =
    &["slack_search_public_and_private", "slack_search_messages_and_files", "slack_search_public"];

#[derive(Default)]
struct Seen {
    /// Channel id → name.
    names: BTreeMap<String, String>,
    /// Channel id → thread ts → its link.
    threads: BTreeMap<String, BTreeMap<String, Option<String>>>,
    count: usize,
}

pub(crate) struct SlackSource {
    account: String,
    mcp: Arc<Mcp>,
    seen: Mutex<Seen>,
}

impl SlackSource {
    pub(crate) fn new(account: String, mcp: Arc<Mcp>) -> Self {
        Self { account, mcp, seen: Mutex::new(Seen::default()) }
    }

    fn folder(&self, channel: &str) -> String {
        let name = self.seen.lock().ok().and_then(|s| s.names.get(channel).cloned());
        channel_folder(channel, name.as_deref())
    }

    fn remember(&self, found: &Found) {
        let Ok(mut seen) = self.seen.lock() else { return };
        if let Some(name) = &found.channel_name {
            seen.names.insert(found.channel.clone(), name.clone());
        }
        if seen.count >= REMEMBER {
            return;
        }
        let threads = seen.threads.entry(found.channel.clone()).or_default();
        let added = !threads.contains_key(&found.ts);
        let link = threads.entry(found.ts.clone()).or_default();
        if found.link.is_some() {
            link.clone_from(&found.link);
        }
        if added {
            seen.count += 1;
        }
    }

    fn link(&self, channel: &str, ts: &str) -> String {
        self.seen
            .lock()
            .ok()
            .and_then(|s| s.threads.get(channel).and_then(|t| t.get(ts)).cloned().flatten())
            .unwrap_or_else(|| format!("https://slack.com/archives/{channel}/p{}", ts.replace('.', "")))
    }
}

impl LiveSource for SlackSource {
    fn cache_lists(&self) -> bool {
        false
    }

    fn name(&self) -> String {
        format!("slack {}", self.account)
    }

    fn list(&self, rel: &[String]) -> savant_core::Result<Vec<LiveEntry>> {
        let seen = self.seen.lock().map_err(|_| Error::Live("poisoned".into()))?;
        match rel {
            [] => {
                let mut out = vec![LiveEntry::file(ABOUT, Some(ABOUT_TEXT.len() as u64), None)];
                out.extend(
                    seen.threads
                        .keys()
                        .map(|c| LiveEntry::folder(channel_folder(c, seen.names.get(c).map(String::as_str)))),
                );
                Ok(out)
            }
            [name] if name == ABOUT => Err(Error::NotAFolder(name.clone())),
            [folder] => {
                let channel = channel_of(folder).ok_or_else(|| Error::NotFound(folder.clone()))?;
                Ok(seen
                    .threads
                    .get(&channel)
                    .map(|threads| threads.keys().map(|ts| LiveEntry::file(thread_file(ts), None, None)).collect())
                    .unwrap_or_default())
            }
            [folder, file] if channel_of(folder).is_some() && ts_of(file).is_some() => {
                Err(Error::NotAFolder(rel.join("/")))
            }
            _ => Err(Error::NotFound(rel.join("/"))),
        }
    }

    fn stat(&self, rel: &[String]) -> savant_core::Result<LiveEntry> {
        match rel {
            [] => Ok(LiveEntry::folder("")),
            [name] if name == ABOUT => Ok(LiveEntry::file(ABOUT, Some(ABOUT_TEXT.len() as u64), None)),
            [folder] if channel_of(folder).is_some() => Ok(LiveEntry::folder(folder.clone())),
            [folder, file] if channel_of(folder).is_some() && ts_of(file).is_some() => {
                Ok(LiveEntry::file(file.clone(), None, None))
            }
            _ => Err(Error::NotFound(rel.join("/"))),
        }
    }

    fn read(&self, rel: &[String]) -> savant_core::Result<LiveDoc> {
        if let [name] = rel
            && name == ABOUT
        {
            return Ok(LiveDoc { text: ABOUT_TEXT.to_owned(), ..Default::default() });
        }
        let (channel, ts) = match rel {
            [folder, file] => channel_of(folder).zip(ts_of(file)),
            _ => None,
        }
        .ok_or_else(|| Error::NotFound(rel.join("/")))?;
        let tools = tools(&self.mcp)?;
        let read = pick(&tools, &["slack_read_thread"], |n| n.contains("read_thread"))
            .map_or("slack_read_thread", |t| t.name.as_str())
            .to_owned();
        let answer = call(&self.mcp, &read, json!({ "channel_id": channel, "message_ts": ts }))?;
        let body = match answer.json() {
            Some(json) => render_thread(&json).unwrap_or_else(|| answer.text.clone()),
            None => answer.text.clone(),
        };
        let folder = self.folder(&channel);
        let day = date_of(&ts).unwrap_or_default();
        let text = format!("# Slack thread in {folder}, {day}\n\n{}\n", body.trim_end());
        let mut headers = BTreeMap::new();
        headers.insert("channel".to_owned(), Value::String(folder));
        headers.insert("date".to_owned(), Value::String(day));
        Ok(LiveDoc {
            size: Some(text.len() as u64),
            text,
            headers,
            modified: None,
            file_type: Some("text/markdown".into()),
            link: Some(self.link(&channel, &ts)),
        })
    }

    fn search(&self, query: &LiveQuery) -> savant_core::Result<Vec<LiveHit>> {
        let only = match query.within.as_slice() {
            [] => None,
            [folder] => Some(channel_of(folder).ok_or_else(|| Error::NotFound(folder.clone()))?),
            // Inside a thread: nothing below it to search.
            _ => return Ok(Vec::new()),
        };
        let tools = tools(&self.mcp)?;
        let tool =
            pick(&tools, SEARCH_TOOLS, |n| n.contains("search") && (n.contains("message") || n.contains("public")))
                .ok_or_else(|| Error::Live("Slack's MCP server offers no message search".into()))?
                .clone();
        let mut hits: Vec<LiveHit> = Vec::new();
        for text in queries(&query.terms, true) {
            let mut arguments = json!({ "query": text });
            if takes(&tool, "limit") {
                arguments["limit"] = json!(query.limit.clamp(1, 50));
            }
            // Only the messages found, not the ones around them.
            if takes(&tool, "include_context") {
                arguments["include_context"] = json!(false);
            }
            let answer = call(&self.mcp, &tool.name, arguments)?;
            let found = match answer.json() {
                Some(json) => found_in_json(&json),
                None => found_in_text(&answer.text),
            };
            for found in found {
                if only.as_ref().is_some_and(|c| *c != found.channel) {
                    continue;
                }
                self.remember(&found);
                let rel = vec![self.folder(&found.channel), thread_file(&found.ts)];
                if hits.len() < query.limit && !hits.iter().any(|h| h.rel == rel) {
                    hits.push(LiveHit { rel, text: None });
                }
            }
        }
        Ok(hits)
    }
}

fn takes(tool: &Tool, argument: &str) -> bool {
    tool.arguments.iter().any(|a| a == argument)
}

/// The account's name: the workspace's, from the sign-in (else the person's email).
pub(super) async fn account(mcp: &Mcp, tools: &[Tool], answer: &Value) -> String {
    if let Some(team) = answer.get("team").and_then(|t| text_at(t, &["name", "id"])) {
        return team.to_owned();
    }
    if tools.iter().any(|t| t.name == "slack_read_user_profile")
        && let Ok(profile) = mcp.call("slack_read_user_profile", json!({})).await
    {
        let email = profile.json().as_ref().and_then(|p| find_text(p, "email"));
        if let Some(email) = email {
            return email.to_lowercase();
        }
    }
    "Slack".to_owned()
}

fn find_text(value: &Value, key: &str) -> Option<String> {
    match value {
        Value::Object(map) => map
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| map.values().find_map(|v| find_text(v, key))),
        Value::Array(items) => items.iter().find_map(|v| find_text(v, key)),
        _ => None,
    }
}

/// A message a search found: its channel, the thread it's in, and its link.
#[derive(Debug, Clone, PartialEq)]
struct Found {
    channel: String,
    channel_name: Option<String>,
    /// The thread's first message (the message itself when it's not in a thread).
    ts: String,
    link: Option<String>,
}

fn push(out: &mut Vec<Found>, found: Found) {
    match out.iter_mut().find(|f| f.channel == found.channel && f.ts == found.ts) {
        Some(known) => {
            if known.channel_name.is_none() {
                known.channel_name = found.channel_name;
            }
        }
        None => out.push(found),
    }
}

/// Messages in a search answer given as text: every Slack message link in it
/// (`https://acme.slack.com/archives/C0123ABCD/p1736071234000100?thread_ts=…`).
fn found_in_text(text: &str) -> Vec<Found> {
    let mut out = Vec::new();
    for (at, _) in text.match_indices("/archives/") {
        let rest = &text[at + "/archives/".len()..];
        let channel: String = rest.chars().take_while(char::is_ascii_alphanumeric).collect();
        let Some(digits) = rest[channel.len()..].strip_prefix("/p") else { continue };
        let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
        if !is_channel_id(&channel) || digits.len() < 11 {
            continue;
        }
        let ts = format!("{}.{}", &digits[..digits.len() - 6], &digits[digits.len() - 6..]);
        let start = text[..at].rfind("https://").filter(|s| !text[*s..at].contains(char::is_whitespace));
        let end = text[at..]
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | '>' | ']' | '"' | '|' | '\'' | '`'))
            .map_or(text.len(), |e| at + e);
        let link = start.map(|s| text[s..end].to_owned());
        let thread = link.as_deref().and_then(|l| {
            let after = &l[l.find("thread_ts=")? + "thread_ts=".len()..];
            let ts: String = after.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            is_ts(&ts).then_some(ts)
        });
        push(&mut out, Found { channel, channel_name: None, ts: thread.unwrap_or(ts), link });
    }
    out
}

/// Messages in a search answer given as JSON: objects with a channel and a message time, or a
/// message link.
fn found_in_json(value: &Value) -> Vec<Found> {
    let mut out = Vec::new();
    walk(value, &mut out);
    out
}

fn walk(value: &Value, out: &mut Vec<Found>) {
    match value {
        Value::Object(map) => {
            let channel_value = map.get("channel");
            let channel = text_at(value, &["channel_id"])
                .or_else(|| channel_value.and_then(Value::as_str))
                .or_else(|| channel_value.and_then(|c| text_at(c, &["id"])))
                .filter(|c| is_channel_id(c));
            let name = text_at(value, &["channel_name"])
                .or_else(|| channel_value.and_then(|c| text_at(c, &["name"])))
                .map(|n| n.trim_start_matches('#').to_owned());
            let ts = text_at(value, &["thread_ts", "ts", "message_ts"]).filter(|t| is_ts(t));
            let link = text_at(value, &["permalink"]).map(str::to_owned);
            if let (Some(channel), Some(ts)) = (channel, ts) {
                push(out, Found { channel: channel.to_owned(), channel_name: name, ts: ts.to_owned(), link });
                // Its replies or context can still hold other messages.
                for (key, child) in map {
                    if key != "permalink" && !child.is_string() {
                        walk(child, out);
                    }
                }
                return;
            }
            for child in map.values() {
                walk(child, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|i| walk(i, out)),
        Value::String(text) => {
            for found in found_in_text(text) {
                push(out, found);
            }
        }
        _ => {}
    }
}

/// A thread given as JSON (`{"messages": [{"user", "ts", "text"}…]}`) as Markdown.
fn render_thread(value: &Value) -> Option<String> {
    let messages = find_messages(value)?;
    let mut out = String::new();
    for m in messages {
        let who = text_at(m, &["user_name", "username", "real_name", "user"]).unwrap_or("someone");
        let when = text_at(m, &["ts"]).and_then(time_of).unwrap_or_default();
        let text = text_at(m, &["text"]).unwrap_or_default();
        out.push_str(&format!("**{who}** · {when}\n{text}\n\n"));
    }
    Some(out)
}

fn find_messages(value: &Value) -> Option<&Vec<Value>> {
    match value {
        Value::Object(map) => map
            .get("messages")
            .and_then(Value::as_array)
            .filter(|m| m.iter().any(|x| x.get("text").is_some()))
            .or_else(|| map.values().find_map(find_messages)),
        Value::Array(items) => items.iter().find_map(find_messages),
        _ => None,
    }
}

/// Slack ids of channels (C…), private channels (G…) and DMs (D…).
fn is_channel_id(id: &str) -> bool {
    (8..=16).contains(&id.len())
        && id.starts_with(['C', 'D', 'G'])
        && id.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// A Slack message time: `1736071234.000100`.
fn is_ts(ts: &str) -> bool {
    ts.split_once('.').is_some_and(|(s, f)| {
        !s.is_empty() && !f.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && f.bytes().all(|b| b.is_ascii_digit())
    })
}

fn moment(ts: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::from_timestamp(ts.split('.').next()?.parse().ok()?, 0)
}

fn date_of(ts: &str) -> Option<String> {
    moment(ts).map(|t| t.format("%Y-%m-%d").to_string())
}

fn time_of(ts: &str) -> Option<String> {
    moment(ts).map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
}

/// `#general C0123ABCD`, or the id alone.
fn channel_folder(channel: &str, name: Option<&str>) -> String {
    match name.map(|n| shorten(&savant_core::ingest::safe_name(n), 60)).filter(|n| !n.is_empty()) {
        Some(name) => format!("#{name} {channel}"),
        None => channel.to_owned(),
    }
}

fn channel_of(folder: &str) -> Option<String> {
    folder.rsplit(' ').next().filter(|id| is_channel_id(id)).map(str::to_owned)
}

/// `2025-01-05 1736071234.000100.md` (the date in UTC).
fn thread_file(ts: &str) -> String {
    match date_of(ts) {
        Some(day) => format!("{day} {ts}.md"),
        None => format!("{ts}.md"),
    }
}

fn ts_of(file: &str) -> Option<String> {
    file.strip_suffix(".md")?.rsplit(' ').next().filter(|ts| is_ts(ts)).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_links_in_text_become_threads() {
        let text = "1. #general — Alex: launch date is set\n   https://acme.slack.com/archives/C0123ABCD/p1736071234000100\n\
                    2. reply (<https://acme.slack.com/archives/C0123ABCD/p1736071299000200?thread_ts=1736071234.000100&cid=C0123ABCD>)\n\
                    3. https://acme.slack.com/archives/D0456EFGH/p1736000000000300";
        let found = found_in_text(text);
        assert_eq!(found.len(), 2, "the reply is in the first thread: {found:?}");
        assert_eq!((found[0].channel.as_str(), found[0].ts.as_str()), ("C0123ABCD", "1736071234.000100"));
        assert_eq!(found[0].link.as_deref(), Some("https://acme.slack.com/archives/C0123ABCD/p1736071234000100"));
        assert_eq!((found[1].channel.as_str(), found[1].ts.as_str()), ("D0456EFGH", "1736000000.000300"));
    }

    #[test]
    fn json_answers_name_their_channels() {
        let answer = json!({ "messages": [
            { "channel": { "id": "C0123ABCD", "name": "general" }, "ts": "1736071234.000100", "text": "launch",
              "permalink": "https://acme.slack.com/archives/C0123ABCD/p1736071234000100" },
            { "channel_id": "G0999ZZZZ", "thread_ts": "1736000000.000100", "ts": "1736000001.000200" },
        ]});
        let found = found_in_json(&answer);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].channel_name.as_deref(), Some("general"));
        assert_eq!(found[1].ts, "1736000000.000100", "a reply is read with its thread");
    }

    #[test]
    fn folders_and_files_carry_the_ids() {
        assert_eq!(channel_folder("C0123ABCD", Some("general")), "#general C0123ABCD");
        assert_eq!(channel_of("#general C0123ABCD").as_deref(), Some("C0123ABCD"));
        assert_eq!(channel_of("C0123ABCD").as_deref(), Some("C0123ABCD"));
        assert_eq!(channel_of("general"), None);
        assert_eq!(thread_file("1736071234.000100"), "2025-01-05 1736071234.000100.md");
        assert_eq!(ts_of("2025-01-05 1736071234.000100.md").as_deref(), Some("1736071234.000100"));
        assert_eq!(ts_of("notes.md"), None);
    }
}
