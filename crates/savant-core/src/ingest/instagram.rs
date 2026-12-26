//! Instagram, from "Download your information" in JSON:
//!
//! ```text
//! /personal/instagram/alexm/messages/sarah.md         one per chat, its photos in the folder beside it
//! /personal/instagram/alexm/posts/2026-05.md          your posts and reels, their photos in posts/media/
//! /personal/instagram/alexm/comments/2026-05.md
//! /personal/instagram/alexm/likes/2026-05.md
//! /personal/instagram/alexm/saved/2026-05.md
//! ```
//!
//! Reads today's layout (`your_instagram_activity/…`, posts under `media/` or `content/`) and the
//! older one without that folder, and both shapes Meta has used for likes and saved posts. Chats
//! and text repair are shared with Facebook: Meta mangles accents and emoji the same way in both.

use chrono::{DateTime, Local, TimeZone};
use regex::Regex;
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{link, one_line};
use crate::ingest::facebook::{Chats, Media, Split, block, import_meta_chats, media_line, read_meta_json, records};
use crate::ingest::ledger::Ledger;
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result, VPath, naming};

pub const INFO: Connector = Connector {
    id: "instagram",
    name: "Instagram",
    category: Category::Social,
    service: "instagram",
    brings: "Messages, posts, comments, likes and saved posts.",
    steps: &[
        "In Instagram open Meta Account (called Accounts Center until recently) → Your information and permissions → Export your information (once Download your information), choose JSON and create the export.",
        "Download the .zip when it's ready and import it.",
    ],
    url: Some("https://accountscenter.instagram.com/info_and_permissions/"),
    accepts: &["zip"],
    live: None,
    default_vault: "personal",
    unit: ("item", "items"),
};

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let account = target.account(username(export));
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("instagram {} {account}", target.vault);
    let mut report = Report::default();
    let mut media = Media::new(export);

    let mut chats = Chats::load(drive, format!("{key} chats"), INFO.name, Split::YearlyWhenLong)?;
    let mut recognised =
        import_meta_chats(drive, export, &mut media, &mut chats, &base.join("messages")?, &mut report)?;
    chats.save()?;

    let (Ok(posts_file), Ok(comments_file)) =
        (Regex::new(r"^(posts_\d+|reels(_\d+)?)\.json$"), Regex::new(r"^(post_comments(_\d+)?|reels_comments)\.json$"))
    else {
        return Err(Error::Import("bad pattern".into()));
    };
    let in_folder = |n: &str, folders: &[&str]| folders.contains(&archive::file_name(archive::parent(n)));

    let posts_folder = base.join("posts")?;
    let mut posts = Ledger::new(format!("{key} posts"));
    for name in export.matching(|n| in_folder(n, &["media", "content"]) && posts_file.is_match(archive::file_name(n))) {
        recognised = true;
        let reel = archive::file_name(name).starts_with("reels");
        let file = read_meta_json(export, name)?;
        for post in records(&file, &["ig_reels_media"]) {
            if let Some((at, id, line)) = post_line(drive, &mut media, post, &posts_folder, reel, &mut report)? {
                posts.add(at, id, line);
            }
        }
    }
    posts.write(drive, &posts_folder, "Posts", INFO.name, &mut report)?;

    let mut comments = Ledger::new(format!("{key} comments"));
    for name in export.matching(|n| in_folder(n, &["comments"]) && comments_file.is_match(archive::file_name(n))) {
        recognised = true;
        let file = read_meta_json(export, name)?;
        for item in records(&file, &["comments_media_comments", "comments_reels_comments"]) {
            if let Some((at, id, line)) = comment_line(item) {
                comments.add(at, id, line);
            }
        }
    }
    comments.write(drive, &base.join("comments")?, "Comments", INFO.name, &mut report)?;

    for (file, keys, folder, title, verb) in [
        ("liked_posts.json", &["likes_media_likes"][..], "likes", "Likes", "Liked"),
        ("saved_posts.json", &["saved_saved_media"][..], "saved", "Saved posts", "Saved"),
    ] {
        let mut ledger = Ledger::new(format!("{key} {folder}"));
        for name in export.matching(|n| archive::file_name(n) == file) {
            recognised = true;
            for (at, owner, href) in activity_items(&read_meta_json(export, name)?, keys) {
                let Some(at) = Local.timestamp_opt(at, 0).single() else { continue };
                let what = owner.as_deref().map_or_else(|| "a post".to_owned(), |o| format!("@{o}'s post"));
                let line = format!("{verb} {}", link(&what, href.as_deref().unwrap_or_default()));
                ledger.add(at, format!("{}|{}", at.timestamp(), href.or(owner).unwrap_or_default()), line);
            }
        }
        ledger.write(drive, &base.join(folder)?, title, INFO.name, &mut report)?;
    }

    if !recognised {
        let html = export.names().any(|n| n.to_lowercase().ends_with("message_1.html"));
        return Err(Error::Import(if html {
            "this Instagram export is in HTML: download it again and pick JSON as the format".into()
        } else {
            "this doesn't look like an Instagram export: in Export your information (once Download your information) pick JSON, then import the .zip"
                .into()
        }));
    }
    Ok(report)
}

/// The username in `personal_information.json` (or `profile.json` in old exports).
fn username(export: &Archive) -> Option<String> {
    let names = export.matching(|n| matches!(archive::file_name(n), "personal_information.json" | "profile.json"));
    names.into_iter().find_map(|name| {
        let file = read_meta_json(export, name).ok()?;
        let found = file
            .pointer("/profile_user/0/string_map_data/Username/value")
            .or_else(|| file.get("username"))
            .and_then(Value::as_str)?;
        Some(one_line(found)).filter(|s| !s.is_empty())
    })
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty())
}

/// A post or reel: its caption, then its photos and videos (saved in `posts/media/`).
fn post_line(
    drive: &Drive,
    media: &mut Media<'_>,
    post: &Value,
    folder: &VPath,
    reel: bool,
    report: &mut Report,
) -> Result<Option<(DateTime<Local>, String, String)>> {
    let items: Vec<&Value> = post.get("media").and_then(Value::as_array).into_iter().flatten().collect();
    // A post with one photo keeps its caption and time on the photo.
    let caption = post
        .get("title")
        .or_else(|| items.first().and_then(|m| m.get("title")))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let time = post.get("creation_timestamp").or_else(|| items.first().and_then(|m| m.get("creation_timestamp")));
    let Some(at) = time.and_then(Value::as_i64).and_then(|t| Local.timestamp_opt(t, 0).single()) else {
        return Ok(None);
    };
    let mut line = if caption.is_empty() { "_A post_".to_owned() } else { block(caption) };
    if reel {
        line = format!("Reel: {line}");
    }
    for item in &items {
        line.push_str(&format!(
            "\n  {}",
            media_line(drive, media, item, &folder.join("media")?, "media/", false, report)?
        ));
    }
    let first = items.first().and_then(|m| m.get("uri")).and_then(Value::as_str).unwrap_or(caption);
    Ok(Some((at, format!("{}|{:016x}", at.timestamp(), naming::stable_hash(first.as_bytes())), line)))
}

/// A comment: `{"string_map_data": {"Comment": …, "Media Owner": …, "Time": …}}`.
fn comment_line(item: &Value) -> Option<(DateTime<Local>, String, String)> {
    let map = item.get("string_map_data")?.as_object()?;
    let field = |want: &str| map.iter().find(|(k, _)| k.eq_ignore_ascii_case(want)).map(|(_, v)| v);
    let comment = field("Comment").and_then(|v| v.get("value")).and_then(Value::as_str).map(str::trim)?;
    let owner = field("Media Owner").and_then(|v| text(v, "value"));
    let time = field("Time")
        .and_then(|v| v.get("timestamp"))
        .and_then(Value::as_i64)
        .or_else(|| map.values().find_map(|v| v.get("timestamp").and_then(Value::as_i64).filter(|t| *t > 0)));
    let at = Local.timestamp_opt(time?, 0).single()?;
    if comment.is_empty() {
        return None;
    }
    let mut line = block(comment);
    if let Some(owner) = owner {
        line.push_str(&format!(" — on @{owner}'s post"));
    }
    Some((at, format!("{}|{:016x}", at.timestamp(), naming::stable_hash(comment.as_bytes())), line))
}

/// (when, whose post, its link) from a likes or saved-posts file, in either shape Meta has used:
/// `{"title": owner, "string_list_data": [{"href", "timestamp"}]}` (or `string_map_data`), or
/// `{"timestamp", "label_values": [{"label": "URL", "href"}, {"title": "Owner", "dict": […]}]}`.
fn activity_items(file: &Value, keys: &[&str]) -> Vec<(i64, Option<String>, Option<String>)> {
    records(file, keys)
        .into_iter()
        .filter_map(|item| {
            let mut owner = text(item, "title");
            let mut href = None;
            let mut time = item.get("timestamp").and_then(Value::as_i64).filter(|t| *t > 0);
            let lists = item.get("string_list_data").and_then(Value::as_array).into_iter().flatten();
            let maps = item.get("string_map_data").and_then(Value::as_object).into_iter().flat_map(|m| m.values());
            for entry in lists.chain(maps) {
                href = href.or_else(|| text(entry, "href"));
                time = time.or_else(|| entry.get("timestamp").and_then(Value::as_i64).filter(|t| *t > 0));
            }
            for label in item.get("label_values").and_then(Value::as_array).into_iter().flatten() {
                if label.get("label").and_then(Value::as_str) == Some("URL") {
                    href = href.or_else(|| text(label, "href")).or_else(|| text(label, "value"));
                } else if label.get("title").and_then(Value::as_str) == Some("Owner") {
                    owner = owner.or_else(|| labelled(label, "Username"));
                }
            }
            Some((time?, owner, href))
        })
        .collect()
}

/// The value labelled `want` anywhere in nested `dict` lists.
fn labelled(value: &Value, want: &str) -> Option<String> {
    if value.get("label").and_then(Value::as_str) == Some(want) {
        return text(value, "value");
    }
    value.get("dict").and_then(Value::as_array).into_iter().flatten().find_map(|v| labelled(v, want))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn likes_read_in_both_shapes_meta_has_used() {
        let old = json!({ "likes_media_likes": [{ "title": "sarah.chen",
            "string_list_data": [{ "href": "https://www.instagram.com/p/AAA/", "value": "👍", "timestamp": 1_778_587_200 }] }] });
        let new = json!([{ "timestamp": 1_778_587_200, "media": [], "label_values": [
            { "label": "URL", "value": "https://www.instagram.com/p/AAA/", "href": "https://www.instagram.com/p/AAA/" },
            { "title": "Owner", "dict": [{ "title": "", "dict": [{ "label": "Name", "value": "Sarah" }, { "label": "Username", "value": "sarah.chen" }] }] }
        ] }]);
        let expected =
            vec![(1_778_587_200, Some("sarah.chen".to_owned()), Some("https://www.instagram.com/p/AAA/".to_owned()))];
        assert_eq!(activity_items(&old, &["likes_media_likes"]), expected);
        assert_eq!(activity_items(&new, &["likes_media_likes"]), expected);

        let saved = json!({ "saved_saved_media": [{ "title": "nasa",
            "string_map_data": { "Saved on": { "href": "https://www.instagram.com/p/BBB/", "timestamp": 1_778_587_300 } } }] });
        assert_eq!(activity_items(&saved, &["saved_saved_media"])[0].1.as_deref(), Some("nasa"));
    }

    #[test]
    fn a_comment_names_whose_post_it_was_on() {
        let item = json!({ "media_list_data": [{ "uri": "" }], "string_map_data": {
            "Comment": { "value": "Congrats!" }, "Media Owner": { "value": "sarah.chen" }, "Time": { "timestamp": 1_778_587_200 } } });
        let (_, _, line) = comment_line(&item).expect("comment");
        assert_eq!(line, "Congrats! — on @sarah.chen's post");
    }
}
