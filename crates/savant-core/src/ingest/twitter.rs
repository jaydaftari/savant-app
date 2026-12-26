//! X (Twitter), from "Download an archive of your data":
//!
//! ```text
//! /personal/x/alexm/posts/2026-05.md        your posts, replies and reposts; photos in posts/media/
//! /personal/x/alexm/likes/2026-05.md        posts you liked, by when they were posted
//! /personal/x/alexm/messages/@sarahc.md     one per conversation, its photos in the folder beside it
//! ```
//!
//! Every file in the archive's `data/` folder is JavaScript (`window.YTD.tweets.part0 = [ … ]`):
//! the JSON after the `=` is read. Big archives split posts over `tweets-part1.js`…, and older
//! ones call the file `tweet.js`. A long post (X Premium) is cut short in `tweets.js`; its whole
//! text is in `note-tweet.js`, matched to it by id or by when it was posted. Short t.co links are
//! expanded. The archive doesn't say when you
//! liked something, so likes are dated by when the post was made (it's in the post's id). Other
//! people appear by their @handle when one of your posts mentions them, otherwise by their number.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, FixedOffset, Local, TimeZone};
use regex::Regex;
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{link, one_line, unescape_html};
use crate::ingest::facebook::{Chat, Chats, Media, Said, Split, block};
use crate::ingest::ledger::Ledger;
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result, VPath};

pub const INFO: Connector = Connector {
    id: "x",
    name: "X (Twitter)",
    category: Category::Social,
    service: "x",
    brings: "Your posts, likes and direct messages.",
    steps: &[
        "On X open Settings → Your account → Download an archive of your data.",
        "Download the .zip when it's ready and import it.",
    ],
    url: Some("https://x.com/settings/download_your_data"),
    accepts: &["zip"],
    live: None,
    default_vault: "personal",
    unit: ("item", "items"),
};

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let (Ok(tweets_file), Ok(likes_file), Ok(messages_file), Ok(notes_file)) = (
        Regex::new(r"^tweets?(-part\d+)?\.js$"),
        Regex::new(r"^like(-part\d+)?\.js$"),
        Regex::new(r"^direct-messages(-group)?(-part\d+)?\.js$"),
        Regex::new(r"^note-tweets?(-part\d+)?\.js$"),
    ) else {
        return Err(Error::Import("bad pattern".into()));
    };
    let files = |pattern: &Regex| export.matching(|n| pattern.is_match(archive::file_name(n)));
    let read = |name: &str| -> Result<Value> {
        ytd_json(&export.read_text(name)?).ok_or_else(|| Error::Import(format!("{name} can't be read")))
    };
    let mut report = Report::default();
    let mut recognised = false;

    let account_file = export.matching(|n| archive::file_name(n) == "account.js").into_iter().next();
    let info = account_file.and_then(|n| read(n).ok()).and_then(|v| v.pointer("/0/account").cloned());
    let info = info.unwrap_or(Value::Null);
    let me = text(&info, "username");
    let my_id = info.get("accountId").and_then(id_text);
    recognised |= account_file.is_some();
    let account = target.account(me.clone());
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("x {} {account}", target.vault);
    let mut media = Media::new(export);

    let mut tweets = Vec::new();
    for name in files(&tweets_file) {
        recognised = true;
        match read(name) {
            Ok(list) => tweets.extend(list.as_array().cloned().unwrap_or_default()),
            Err(e) => report.warnings.push(e.to_string()),
        }
    }
    let mut notes = NoteTweets::default();
    for name in files(&notes_file) {
        match read(name) {
            Ok(list) => notes.add(&list),
            Err(e) => report.warnings.push(e.to_string()),
        }
    }
    // Handles of people your posts mention or answer, to name them in messages.
    let mut people = People { handles: HashMap::new(), me: my_id };
    if let (Some(id), Some(me)) = (&people.me, &me) {
        people.handles.insert(id.clone(), me.clone());
    }
    for item in &tweets {
        let tweet = item.get("tweet").unwrap_or(item);
        for mention in tweet.pointer("/entities/user_mentions").and_then(Value::as_array).into_iter().flatten() {
            if let (Some(id), Some(handle)) = (mention.get("id_str").and_then(id_text), text(mention, "screen_name")) {
                people.handles.insert(id, handle);
            }
        }
        if let (Some(id), Some(handle)) =
            (tweet.get("in_reply_to_user_id_str").and_then(id_text), text(tweet, "in_reply_to_screen_name"))
        {
            people.handles.insert(id, handle);
        }
    }

    let posts_folder = base.join("posts")?;
    let mut posts = Ledger::new(format!("{key} posts"));
    for item in &tweets {
        let tweet = item.get("tweet").unwrap_or(item);
        let whole = notes.find(tweet);
        if let Some((at, id, line)) =
            tweet_line(drive, &mut media, tweet, whole, me.as_deref(), &posts_folder, &mut report)?
        {
            posts.add(at, id, line);
        }
    }
    posts.write(drive, &posts_folder, "Posts", "X", &mut report)?;

    let mut likes = Ledger::new(format!("{key} likes"));
    let mut undated = 0;
    for name in files(&likes_file) {
        recognised = true;
        for item in read(name)?.as_array().into_iter().flatten() {
            let like = item.get("like").unwrap_or(item);
            let Some(id) = like.get("tweetId").and_then(id_text) else { continue };
            let Some(at) = posted_at(&id) else {
                undated += 1;
                continue;
            };
            let words = like.get("fullText").and_then(Value::as_str).map(|t| block(&unescape_html(t)));
            let url = text(like, "expandedUrl").unwrap_or_else(|| format!("https://x.com/i/web/status/{id}"));
            let line = format!(
                "{} · {}",
                words.filter(|w| !w.is_empty()).unwrap_or_else(|| "_A post_".into()),
                link("on X", &url)
            );
            likes.add(at, id, line);
        }
    }
    if undated > 0 {
        report.warnings.push(format!("{undated} liked posts from before November 2010 have no date and were skipped"));
    }
    likes.write(drive, &base.join("likes")?, "Liked posts (by when they were posted)", "X", &mut report)?;

    let mut chats = Chats::load(drive, format!("{key} chats"), "X", Split::YearlyWhenLong)?;
    let folder = base.join("messages")?;
    for name in files(&messages_file) {
        recognised = true;
        let list = match read(name) {
            Ok(list) => list,
            Err(e) => {
                report.warnings.push(e.to_string());
                continue;
            }
        };
        for item in list.as_array().into_iter().flatten() {
            let Some(conversation) = item.get("dmConversation") else { continue };
            write_conversation(drive, &mut media, &mut chats, &folder, conversation, &people, &mut report)?;
        }
    }
    chats.save()?;

    if !recognised {
        return Err(Error::Import(
            "this doesn't look like an X archive: request it under Settings → Your account → Download an archive of your data, then import the .zip".into(),
        ));
    }
    Ok(report)
}

/// The JSON in an archive file: `window.YTD.tweets.part0 = [ … ]` without the part up to the `=`.
fn ytd_json(text: &str) -> Option<Value> {
    let text = text.trim_start_matches('\u{feff}').trim();
    let json = if text.starts_with("window.") { text.split_once('=')?.1 } else { text };
    serde_json::from_str(json.trim().trim_end_matches(';')).ok()
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty())
}

/// An id written as text or as a number.
fn id_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// When a post was made, from its id (ids since November 2010 start with the time).
fn posted_at(id: &str) -> Option<DateTime<Local>> {
    let id: u64 = id.parse().ok()?;
    if id < 1_000_000_000_000 {
        return None;
    }
    let ms = i64::try_from(id >> 22).ok()? + 1_288_834_974_657;
    Local.timestamp_millis_opt(ms).single()
}

/// The last part of a link, without its query: `https://pbs.twimg.com/media/Abc.jpg?x=1` → `Abc.jpg`.
fn url_file(url: &str) -> &str {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.rsplit('/').next().unwrap_or(path)
}

/// The whole text of long posts, from `note-tweet.js`: `{"noteTweet": {"noteTweetId": "…",
/// "createdAt": "2024-03-04T17:20:31.000Z", "core": {"text": "…", "urls": [{"shortUrl": …,
/// "expandedUrl": …}]}}}`.
#[derive(Default)]
struct NoteTweets {
    by_id: HashMap<String, NoteTweet>,
    /// Ids by the second they were posted.
    by_second: HashMap<i64, Vec<String>>,
}

struct NoteTweet {
    /// As written, with short links: what the cut-short post starts with.
    raw: String,
    /// With links expanded.
    text: String,
}

impl NoteTweets {
    fn add(&mut self, list: &Value) {
        for item in list.as_array().into_iter().flatten() {
            let note = item.get("noteTweet").unwrap_or(item);
            let Some(id) = note.get("noteTweetId").and_then(id_text) else { continue };
            let Some(raw) = note.pointer("/core/text").and_then(Value::as_str).map(str::to_owned) else { continue };
            let mut body = raw.clone();
            for url in note.pointer("/core/urls").and_then(Value::as_array).into_iter().flatten() {
                if let (Some(short), Some(long)) = (text(url, "shortUrl"), text(url, "expandedUrl")) {
                    body = body.replace(&short, &long);
                }
            }
            if let Some(at) = text(note, "createdAt").and_then(|t| DateTime::parse_from_rfc3339(&t).ok()) {
                self.by_second.entry(at.timestamp()).or_default().push(id.clone());
            }
            self.by_id.insert(id, NoteTweet { raw, text: body });
        }
    }

    /// The whole text of a post cut short in `tweets.js`: the note it names, or else the note
    /// posted the same second that starts the same way.
    fn find(&self, tweet: &Value) -> Option<&str> {
        let named = ["/noteTweetId", "/note_tweet/noteTweetId", "/note_tweet/note_tweet_id", "/note_tweet_id"]
            .iter()
            .find_map(|p| tweet.pointer(p).and_then(id_text));
        if let Some(note) = named.and_then(|id| self.by_id.get(&id)) {
            return Some(&note.text);
        }
        let created = tweet.get("created_at").and_then(Value::as_str)?;
        let at = DateTime::parse_from_str(created, "%a %b %d %H:%M:%S %z %Y").ok()?.timestamp();
        let short = tweet.get("full_text").or_else(|| tweet.get("text")).and_then(Value::as_str).unwrap_or_default();
        let start: String = one_line(&unescape_html(short)).chars().take(40).collect();
        let start = start.trim_end_matches('…').trim();
        // Too little to go on (a post with only a photo): not a long post.
        if start.chars().count() < 10 {
            return None;
        }
        let same_time: Vec<&NoteTweet> = (at - 1..=at + 1)
            .flat_map(|s| self.by_second.get(&s).into_iter().flatten())
            .filter_map(|id| self.by_id.get(id))
            .collect();
        same_time.iter().find(|n| one_line(&unescape_html(&n.raw)).starts_with(start)).map(|n| n.text.as_str())
    }
}

/// A post as one history line: its text with links expanded (the whole text, when `whole` has
/// it), marked when it's a reply or a repost, a link to it on X, and its photos and videos (saved
/// in `posts/media/`).
fn tweet_line(
    drive: &Drive,
    media: &mut Media<'_>,
    tweet: &Value,
    whole: Option<&str>,
    me: Option<&str>,
    folder: &VPath,
    report: &mut Report,
) -> Result<Option<(DateTime<FixedOffset>, String, String)>> {
    let Some(id) = tweet.get("id_str").or_else(|| tweet.get("id")).and_then(id_text) else { return Ok(None) };
    let created = tweet.get("created_at").and_then(Value::as_str).unwrap_or_default();
    let Ok(at) = DateTime::parse_from_str(created, "%a %b %d %H:%M:%S %z %Y") else { return Ok(None) };
    let mut body = match whole {
        Some(text) => text.to_owned(),
        None => {
            tweet.get("full_text").or_else(|| tweet.get("text")).and_then(Value::as_str).unwrap_or_default().to_owned()
        }
    };
    for url in tweet.pointer("/entities/urls").and_then(Value::as_array).into_iter().flatten() {
        if let (Some(short), Some(long)) = (text(url, "url"), text(url, "expanded_url")) {
            body = body.replace(&short, &long);
        }
    }
    let photos = tweet
        .pointer("/extended_entities/media")
        .or_else(|| tweet.pointer("/entities/media"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut extras = Vec::new();
    for photo in &photos {
        if let Some(short) = text(photo, "url") {
            body = body.replace(&short, "");
        }
        let video = photo.get("type").and_then(Value::as_str).is_some_and(|t| t != "photo");
        let (icon, kind) = if video { ("🎬", "a video") } else { ("📷", "a photo") };
        let web = text(photo, "media_url_https").or_else(|| text(photo, "media_url")).unwrap_or_default();
        // The archive keeps each one as `tweets_media/<post id>-<file name>`.
        let mut candidates = vec![url_file(&web).to_owned()];
        for variant in photo.pointer("/video_info/variants").and_then(Value::as_array).into_iter().flatten() {
            candidates.extend(text(variant, "url").map(|u| url_file(&u).to_owned()));
        }
        let found = candidates.iter().filter(|c| !c.is_empty()).find(|c| media.find(&format!("{id}-{c}")).is_some());
        let saved = match found {
            Some(file) => {
                media.save(drive, &format!("{id}-{file}"), &folder.join("media")?, Some(at.timestamp()), report)?
            }
            None => None,
        };
        extras.push(match saved {
            Some(name) => format!("{icon} {}", link(&name, &format!("media/{name}"))),
            None => format!("{icon} {}", link(kind, &web)),
        });
    }
    let body = unescape_html(body.trim());
    let mut line = if let Some(rest) = body.strip_prefix("RT @") {
        let (who, said) = rest.split_once(':').unwrap_or((rest, ""));
        format!("Reposted @{who}: {}", block(said))
    } else if let Some(status) = tweet.get("in_reply_to_status_id_str").and_then(id_text) {
        let to = text(tweet, "in_reply_to_screen_name");
        let target = to.as_deref().map_or_else(|| "a post".to_owned(), |h| format!("@{h}"));
        let url = format!("https://x.com/{}/status/{status}", to.as_deref().unwrap_or("i/web"));
        format!("Replying to {}: {}", link(&target, &url), block(&body))
    } else {
        block(&body)
    };
    line.push_str(&format!(" · {}", link("on X", &format!("https://x.com/{}/status/{id}", me.unwrap_or("i/web")))));
    for extra in extras {
        line.push_str(&format!("\n  {extra}"));
    }
    Ok(Some((at, id, line)))
}

/// Who's who in messages, which only have numbers: your id, and the handles your posts show.
struct People {
    handles: HashMap<String, String>,
    me: Option<String>,
}

impl People {
    fn name(&self, id: Option<String>) -> String {
        match id {
            Some(id) => self.handles.get(&id).map_or_else(|| format!("user {id}"), |h| format!("@{h}")),
            None => "Someone".to_owned(),
        }
    }
}

/// One conversation from `direct-messages.js` or `direct-messages-group.js`.
fn write_conversation(
    drive: &Drive,
    media: &mut Media<'_>,
    chats: &mut Chats<'_>,
    folder: &VPath,
    conversation: &Value,
    people: &People,
    report: &mut Report,
) -> Result<()> {
    let Some(id) = text(conversation, "conversationId") else { return Ok(()) };
    let events: Vec<&Value> = conversation.get("messages").and_then(Value::as_array).into_iter().flatten().collect();
    // Who's in it (a two-person conversation's id is their two numbers), and its latest name.
    let mut members: BTreeSet<String> = BTreeSet::new();
    if let Some((a, b)) = id.split_once('-') {
        members.extend([a.to_owned(), b.to_owned()]);
    }
    let mut named: Option<(String, String)> = None;
    for event in &events {
        if let Some(m) = event.get("messageCreate") {
            members.extend(["senderId", "recipientId"].iter().filter_map(|k| m.get(*k).and_then(id_text)));
        }
        for (kind, list) in [("joinConversation", "participantsSnapshot"), ("participantsJoin", "userIds")] {
            let ids = event.get(kind).and_then(|e| e.get(list)).and_then(Value::as_array).into_iter().flatten();
            members.extend(ids.filter_map(id_text));
        }
        if let Some(rename) = event.get("conversationNameUpdate")
            && let (Some(name), Some(when)) = (text(rename, "name"), text(rename, "createdAt"))
            && named.as_ref().is_none_or(|(at, _)| when > *at)
        {
            named = Some((when, name));
        }
    }
    let others: Vec<String> =
        members.iter().filter(|m| Some(*m) != people.me.as_ref()).map(|m| people.name(Some(m.clone()))).collect();
    let name = named
        .map(|(_, n)| n)
        .unwrap_or_else(|| if others.is_empty() { "Conversation".into() } else { others.join(", ") });
    let title = format!("Messages with {name}");
    let chat_folder = chats.folder(&format!("conversation {id}"), folder, &name)?;

    let mut messages = BTreeMap::new();
    for event in &events {
        if let Some(m) = event.get("messageCreate") {
            let Some(message_id) = m.get("id").and_then(id_text) else { continue };
            let Some(at) = text(m, "createdAt").and_then(|t| DateTime::parse_from_rfc3339(&t).ok()) else { continue };
            let mut body = m.get("text").and_then(Value::as_str).unwrap_or_default().to_owned();
            for url in m.get("urls").and_then(Value::as_array).into_iter().flatten() {
                if let (Some(short), Some(long)) = (text(url, "url"), text(url, "expanded")) {
                    body = body.replace(&short, &long);
                }
            }
            let mut said = Said {
                at: at.timestamp(),
                who: people.name(m.get("senderId").and_then(id_text)),
                text: unescape_html(body.trim()),
                files: Vec::new(),
                reply_to: None,
            };
            // Kept as `direct_messages_media/<message id>-<file name>`.
            for url in m.get("mediaUrls").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                let file = format!("{message_id}-{}", url_file(url));
                match media.save(drive, &file, &chat_folder, Some(at.timestamp()), report)? {
                    Some(saved) => said.files.push(saved),
                    None => said.text.push_str("\n📷 a photo or video that's not in the archive"),
                }
            }
            said.text = said.text.trim().to_owned();
            if !said.text.is_empty() || !said.files.is_empty() {
                messages.insert(message_id, said);
            }
        } else if let Some(rename) = event.get("conversationNameUpdate") {
            let (Some(name), Some(when)) = (text(rename, "name"), text(rename, "createdAt")) else { continue };
            let Ok(at) = DateTime::parse_from_rfc3339(&when) else { continue };
            let text = format!("_named the conversation “{name}”_");
            let said = Said {
                at: at.timestamp(),
                who: people.name(rename.get("initiatingUserId").and_then(id_text)),
                text,
                files: Vec::new(),
                reply_to: None,
            };
            messages.insert(format!("name {when}"), said);
        }
    }
    if messages.is_empty() {
        return Ok(());
    }
    let fields = vec![("participants", Value::from(others))];
    chats.write(&chat_folder, Chat { id: format!("conversation {id}"), title, fields, note: None, messages }, report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_javascript_around_the_data_is_stripped() {
        let file = "window.YTD.tweets.part0 = [ {\n  \"tweet\" : { \"id_str\" : \"1\" }\n} ]";
        assert_eq!(ytd_json(file), Some(json!([{ "tweet": { "id_str": "1" } }])));
        assert_eq!(ytd_json("window.YTD.like.part2 = [];\n"), Some(json!([])));
        assert_eq!(ytd_json("[1]"), Some(json!([1])));
        assert_eq!(ytd_json("window.YTD.broken.part0 = [ {"), None);
    }

    #[test]
    fn links_are_expanded_and_replies_and_reposts_marked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(&dir.path().join("drive")).expect("init");
        std::fs::write(dir.path().join("empty.js"), "").expect("write");
        let export = Archive::open(&dir.path().join("empty.js")).expect("open");
        let mut media = Media::new(&export);
        let folder = VPath::parse("/personal/x/alexm/posts").expect("path");
        let mut line = |tweet: Value| {
            tweet_line(&drive, &mut media, &tweet, None, Some("alexm"), &folder, &mut Report::default())
                .expect("line")
                .expect("a post")
                .2
        };
        let reply = json!({ "id_str": "20", "created_at": "Tue May 12 16:14:00 +0000 2026", "in_reply_to_status_id_str": "10",
            "in_reply_to_screen_name": "sarahc", "full_text": "@sarahc Agreed &amp; see https://t.co/abc",
            "entities": { "urls": [{ "url": "https://t.co/abc", "expanded_url": "https://savant.ai/plan" }] } });
        assert_eq!(
            line(reply),
            "Replying to [@sarahc](https://x.com/sarahc/status/10): @sarahc Agreed & see https://savant.ai/plan · [on X](https://x.com/alexm/status/20)"
        );
        let repost = json!({ "id_str": "21", "created_at": "Tue May 12 16:15:00 +0000 2026", "full_text": "RT @sarahc: We're hiring" });
        assert!(line(repost).starts_with("Reposted @sarahc: We're hiring · "));
    }

    #[test]
    fn a_post_id_tells_when_it_was_made() {
        // 1787512345678901248 was posted on 6 May 2024.
        let at = posted_at("1787512345678901248").expect("dated").with_timezone(&chrono::Utc);
        assert_eq!(at.format("%Y-%m-%d").to_string(), "2024-05-06");
        assert_eq!(posted_at("20"), None, "ids from before November 2010 carry no time");
    }
}
