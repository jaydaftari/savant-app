//! Slack, from a workspace export (Workspace settings → Import/Export data):
//!
//! ```text
//! /work/slack/acme/general/2026-05.md                    a channel, one document per month
//! /work/slack/acme/Alex Morgan, Sarah Chen/2026-05.md    a direct message
//! ```
//!
//! The export has `users.json`, `channels.json` (with `groups.json`, `dms.json` and `mpims.json`
//! when it includes private conversations) and a folder per conversation holding a file per day.
//! People and channels are named, mentions and links read as plain text, and thread replies sit
//! under the message that started them. Shared files are listed by name and link: Slack leaves them
//! out of the export. The workspace's name isn't in it either, so it's read from links
//! (`acme.slack.com`) when there are any.

use std::collections::{BTreeMap, HashMap, HashSet};

use regex::{Captures, Regex};
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{link, one_line, unescape_html};
use crate::ingest::facebook::{Chat, Chats, Said, Split};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "slack",
    name: "Slack",
    category: Category::Messages,
    service: "slack",
    brings: "Channels and their threads.",
    steps: &[
        "A workspace owner or admin opens Admin → Workspace settings → Security → Import & export data → Export, and starts an export. Free and Pro plans export public channels only; private channels and DMs need Business+ (with Slack's approval) or Enterprise.",
        "Open the email Slack sends, download the .zip from the export page and import it.",
    ],
    url: None,
    accepts: &["zip"],
    live: None,
    default_vault: "work",
    unit: ("channel", "channels"),
};

/// A conversation listed in the export.
struct Conversation {
    id: String,
    /// Its folder in the export.
    folder: String,
    title: String,
    /// Its folder's name in the drive.
    name: String,
    kind: &'static str,
    about: String,
}

/// Who and what ids stand for, to turn `<@U123>` and `<#C123>` into names.
struct Names {
    users: HashMap<String, String>,
    channels: HashMap<String, String>,
    token: Regex,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let (Ok(day_file), Ok(token)) = (Regex::new(r"^\d{4}-\d{2}-\d{2}\.json$"), Regex::new(r"<([^<>\s][^<>]*)>")) else {
        return Err(Error::Import("bad pattern".into()));
    };
    // Where the lists are: the top of the export (or a folder around it, if it was unzipped and zipped again).
    let root = ["channels.json", "users.json", "dms.json", "groups.json", "mpims.json"]
        .iter()
        .find_map(|file| {
            export.matching(|n| archive::file_name(n) == *file).into_iter().min_by_key(|n| n.matches('/').count())
        })
        .map(|n| archive::parent(n).to_owned());
    let at_root = |file: &str| match root.as_deref() {
        Some(root) if !root.is_empty() => format!("{root}/{file}"),
        _ => file.to_owned(),
    };
    let list = |file: &str| -> Vec<Value> {
        export.read_json(&at_root(file)).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default()
    };

    let mut names = Names { users: HashMap::new(), channels: HashMap::new(), token };
    for user in list("users.json").iter().chain(list("org_users.json").iter()) {
        let Some(id) = user.get("id").and_then(Value::as_str) else { continue };
        let name = ["/profile/real_name", "/real_name", "/profile/display_name", "/name"]
            .iter()
            .find_map(|p| user.pointer(p).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty()));
        if let Some(name) = name {
            names.users.insert(id.to_owned(), name);
        }
    }

    let mut conversations = Vec::new();
    for (file, kind) in [
        ("channels.json", "public channel"),
        ("groups.json", "private channel"),
        ("mpims.json", "group message"),
        ("dms.json", "direct message"),
    ] {
        for c in list(file) {
            let Some(id) = c.get("id").and_then(Value::as_str) else { continue };
            let name = c.get("name").and_then(Value::as_str).map(one_line).unwrap_or_else(|| id.to_owned());
            let channel = kind.ends_with("channel");
            if channel {
                names.channels.insert(id.to_owned(), name.clone());
            }
            let members: Vec<String> = c
                .get("members")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .chain(c.get("user"))
                .filter_map(Value::as_str)
                .map(|m| names.users.get(m).cloned().unwrap_or_else(|| m.to_owned()))
                .collect();
            let (title, drive_name) = if channel || members.is_empty() {
                (if channel { format!("#{name}") } else { name.clone() }, name.clone())
            } else {
                (members.join(", "), members.join(", "))
            };
            let about = ["/purpose/value", "/topic/value"]
                .iter()
                .find_map(|p| c.pointer(p).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty()))
                .unwrap_or_default();
            // Direct messages are filed in the export by id, everything else by name.
            let folder = if kind == "direct message" { id.to_owned() } else { name };
            conversations.push(Conversation { id: id.to_owned(), folder, title, name: drive_name, kind, about });
        }
    }

    let mut days: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for name in export.names() {
        if day_file.is_match(archive::file_name(name)) {
            days.entry(archive::parent(name).to_owned()).or_default().push(name);
        }
    }
    // A conversation's folder, by name or (private channels in some exports) by id.
    let mut claimed = HashSet::new();
    let mut found: Vec<(Conversation, &Vec<&str>)> = Vec::new();
    for mut c in conversations {
        let folder = [at_root(&c.folder), at_root(&c.id)].into_iter().find(|f| days.contains_key(f));
        if let Some(folder) = folder.filter(|f| claimed.insert(f.clone())) {
            let files = &days[&folder];
            c.folder = folder;
            found.push((c, files));
        }
    }
    // Folders the lists don't mention are still conversations.
    for (folder, files) in &days {
        if claimed.contains(folder) || folder.is_empty() {
            continue;
        }
        let name = archive::file_name(folder).to_owned();
        let conversation = Conversation {
            id: format!("folder {name}"),
            folder: folder.clone(),
            title: format!("#{name}"),
            name,
            kind: "channel",
            about: String::new(),
        };
        found.push((conversation, files));
    }
    if found.is_empty() && root.is_none() {
        return Err(Error::Import(
            "this doesn't look like a Slack export: ask a workspace admin for the .zip from Workspace settings → Import & export data"
                .into(),
        ));
    }

    let given = target.account.is_some_and(|a| !a.trim().is_empty());
    let workspace = if given { None } else { workspace_in(export, found.iter().flat_map(|(_, f)| f.iter().copied())) };
    let account = target.account(workspace.clone());
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut chats = Chats::load(drive, format!("slack {} {account}", target.vault), INFO.name, Split::Monthly)?;
    let mut report = Report::default();
    for (c, files) in found {
        let mut files = files.clone();
        files.sort_unstable();
        let mut messages = BTreeMap::new();
        for name in files {
            match export.read_json(name) {
                Ok(day) => messages.extend(day.as_array().into_iter().flatten().filter_map(|m| said(m, &names))),
                Err(e) => report.warnings.push(e.to_string()),
            }
        }
        if messages.is_empty() {
            continue;
        }
        let folder = chats.folder(&c.id, &base, &c.name)?;
        let mut fields = vec![("kind", Value::from(c.kind))];
        if let Some(workspace) = &workspace {
            fields.push(("workspace", workspace.clone().into()));
        }
        fields.push(("about", c.about.into()));
        chats.write(&folder, Chat { id: c.id, title: c.title, fields, note: None, messages }, &mut report)?;
    }
    chats.save()?;
    Ok(report)
}

/// One message from a day file: (its id, the message). Joins and leaves are skipped.
fn said(m: &Value, names: &Names) -> Option<(String, Said)> {
    let subtype = m.get("subtype").and_then(Value::as_str).unwrap_or_default();
    if matches!(subtype, "channel_join" | "channel_leave" | "group_join" | "group_leave" | "message_deleted") {
        return None;
    }
    let ts = m.get("ts").and_then(Value::as_str)?;
    let at = ts.split('.').next()?.parse::<i64>().ok()?;
    let text_at = |p: &str| m.pointer(p).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty());
    let user = m.get("user").and_then(Value::as_str);
    let who = user
        .and_then(|u| names.users.get(u).cloned())
        .or_else(|| {
            ["/user_profile/real_name", "/user_profile/display_name", "/username", "/bot_profile/name"]
                .iter()
                .find_map(|p| text_at(p))
        })
        .or_else(|| user.map(str::to_owned))
        .unwrap_or_else(|| "Someone".to_owned());

    let mut lines = Vec::new();
    let text = names.readable(m.get("text").and_then(Value::as_str).unwrap_or_default());
    if !text.trim().is_empty() {
        lines.push(text.trim().to_owned());
    }
    for file in m.get("files").and_then(Value::as_array).into_iter().flatten() {
        let name = ["title", "name"]
            .iter()
            .find_map(|k| file.get(*k).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty()));
        let url = ["permalink", "url_private"].iter().find_map(|k| file.get(*k).and_then(Value::as_str));
        lines.push(match (name, url) {
            (Some(name), Some(url)) => format!("📎 {}", link(&name, url)),
            (Some(name), None) => format!("📎 {name}"),
            _ => "📎 a file that's no longer available".to_owned(),
        });
    }
    for shared in m.get("attachments").and_then(Value::as_array).into_iter().flatten() {
        let get = |k: &str| shared.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let url = get("title_link").or_else(|| get("from_url")).or_else(|| get("original_url"));
        if let Some(url) = url {
            lines.push(format!("🔗 {}", link(get("title").or_else(|| get("service_name")).unwrap_or(url), url)));
        } else if let Some(text) = get("text").or_else(|| get("fallback")) {
            lines.push(format!("> {}", one_line(&names.readable(text))));
        }
    }
    if lines.is_empty() {
        return None;
    }
    let reply_to = m.get("thread_ts").and_then(Value::as_str).filter(|t| *t != ts).map(str::to_owned);
    Some((ts.to_owned(), Said { at, who, text: lines.join("\n"), files: Vec::new(), reply_to }))
}

impl Names {
    /// Slack's markup as plain text: `<@U123>` → "@Sarah Chen", `<#C123|general>` → "#general",
    /// `<!here>` → "@here", `<https://x.com|a link>` → a Markdown link, `&amp;` → "&".
    fn readable(&self, text: &str) -> String {
        let replaced = self.token.replace_all(text, |caps: &Captures<'_>| {
            let inner = &caps[1];
            let (target, label) = match inner.split_once('|') {
                Some((target, label)) => (target, Some(label)),
                None => (inner, None),
            };
            if let Some(id) = target.strip_prefix('@') {
                format!("@{}", self.users.get(id).map(String::as_str).or(label).unwrap_or(id))
            } else if let Some(id) = target.strip_prefix('#') {
                format!("#{}", self.channels.get(id).map(String::as_str).or(label).unwrap_or(id))
            } else if let Some(special) = target.strip_prefix('!') {
                // `<!here>`, `<!subteam^S1|@design>`, `<!date^1392734382^{date}|Feb 18, 2014>`…
                let word = special.split('^').next().unwrap_or(special);
                match label {
                    Some(label) if !matches!(word, "here" | "channel" | "everyone") => label.to_owned(),
                    _ => format!("@{word}"),
                }
            } else {
                let shown = target.strip_prefix("mailto:").unwrap_or(target);
                match label.filter(|l| *l != target && *l != shown) {
                    Some(label) => link(label, target),
                    None => shown.to_owned(),
                }
            }
        });
        unescape_html(&replaced)
    }
}

/// The workspace's name, from the first link to it (`https://acme.slack.com/archives/…`) in the
/// conversations. Slack writes `/` as `\/` in its files.
fn workspace_in<'a>(export: &Archive, files: impl Iterator<Item = &'a str>) -> Option<String> {
    let pattern = r"https:\\?/\\?/([a-z0-9][a-z0-9-]*)\.(?:enterprise\.)?slack\.com\\?/(?:files|archives)\\?/";
    let workspace_link = Regex::new(pattern).ok()?;
    for name in files {
        let Ok(text) = export.read_text(name) else { continue };
        let found = workspace_link
            .captures_iter(&text)
            .map(|c| c[1].to_owned())
            .find(|w| !matches!(w.as_str(), "app" | "files" | "api" | "www"));
        if found.is_some() {
            return found;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Names {
        Names {
            users: HashMap::from([("U1".to_owned(), "Sarah Chen".to_owned())]),
            channels: HashMap::from([("C1".to_owned(), "general".to_owned())]),
            token: Regex::new(r"<([^<>\s][^<>]*)>").expect("pattern"),
        }
    }

    #[test]
    fn mentions_channels_and_links_read_as_text() {
        let n = names();
        assert_eq!(n.readable("<@U1> see <#C1> and <#C9|random>"), "@Sarah Chen see #general and #random");
        assert_eq!(
            n.readable("<!here> <!subteam^S1|@design> <!date^1392734382^{date}|Feb 18, 2014>"),
            "@here @design Feb 18, 2014"
        );
        assert_eq!(
            n.readable("<https://acme.com/a?b=1&amp;c=2|the plan> &lt;3"),
            "[the plan](https://acme.com/a?b=1&c=2) <3"
        );
        assert_eq!(
            n.readable("<https://acme.com> <mailto:a@acme.com|a@acme.com> <@U2|bo>"),
            "https://acme.com a@acme.com @bo"
        );
    }

    #[test]
    fn replies_point_at_their_thread_and_joins_are_skipped() {
        let n = names();
        let reply = serde_json::json!({ "type": "message", "user": "U1", "text": "On it", "ts": "1778587200.000200", "thread_ts": "1778587100.000100",
            "files": [{ "title": "Deck v2", "permalink": "https://acme.slack.com/files/U1/F1/deck.pdf" }] });
        let (id, said) = said(&reply, &n).expect("message");
        assert_eq!((id.as_str(), said.reply_to.as_deref()), ("1778587200.000200", Some("1778587100.000100")));
        assert_eq!(said.text, "On it\n📎 [Deck v2](https://acme.slack.com/files/U1/F1/deck.pdf)");
        let join =
            serde_json::json!({ "subtype": "channel_join", "user": "U1", "text": "<@U1> has joined", "ts": "1.0" });
        assert!(super::said(&join, &n).is_none());
    }
}
