//! YouTube sync, into the same files as the Takeout import:
//!
//! ```text
//! /personal/youtube/alex@gmail.com/liked videos.md
//! /personal/youtube/alex@gmail.com/subscriptions.md
//! /personal/youtube/alex@gmail.com/playlists/Road trip.md
//! ```
//!
//! YouTube's API doesn't give out watch or search history (only Takeout has those), so those stay
//! export-only. Each run reads the lists again; a document is only rewritten when it changed.

use std::collections::BTreeMap;

use savant_core::Drive;
use savant_core::ingest::doc::{Doc, link, md_path, one_line, put_doc};
use savant_core::ingest::{self, Report};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::google::Google;
use crate::{Error, ProgressFn, Result, UniquePaths, load_state, numbered, reporter, save_state};

#[derive(Default, Serialize, Deserialize)]
struct YouTubeState {
    /// Where each playlist is filed, by its id (so same-named ones never swap files).
    #[serde(default)]
    playlists: BTreeMap<String, String>,
}

pub async fn sync_youtube(
    google: &Google,
    drive: &Drive,
    vault: &str,
    account: &str,
    progress: ProgressFn<'_>,
) -> Result<Report> {
    let api = format!("{}/youtube/v3", google.endpoints.youtube);
    let base = ingest::source_folder(drive, vault, "youtube", account)?;
    let report_progress = reporter(progress, account, "youtube");
    let mut report = Report::default();
    let mut failures: Vec<Error> = Vec::new();

    report_progress("Reading liked videos", 0, 3);
    match liked(google, &api).await {
        Ok(lines) => {
            let doc = Doc {
                fields: vec![("service", json!("YouTube")), ("videos", json!(lines.len()))],
                title: "YouTube liked videos".into(),
                body: lines.join("\n"),
            };
            put_doc(drive, &base.join("liked videos.md")?, &doc, None, &mut report)?;
        }
        Err(e) => failures.push(e),
    }

    report_progress("Reading subscriptions", 1, 3);
    match subscriptions(google, &api).await {
        Ok(lines) => {
            // The same document the Takeout import writes.
            let doc = Doc {
                fields: vec![("service", json!("YouTube")), ("channels", json!(lines.len()))],
                title: "YouTube subscriptions".into(),
                body: lines.join("\n"),
            };
            put_doc(drive, &base.join("subscriptions.md")?, &doc, None, &mut report)?;
        }
        Err(e) => failures.push(e),
    }

    report_progress("Reading playlists", 2, 3);
    let key = format!("sync youtube {vault} {account}");
    let mut state: YouTubeState = load_state(drive, &key)?;
    let result = playlists(google, &api, drive, &base, &mut state, &mut report).await;
    save_state(drive, &key, &state)?;
    if let Err(e) = result {
        failures.push(e);
    }

    if let Some(i) = failures.iter().position(|e| matches!(e, Error::SignInExpired)) {
        return Err(failures.swap_remove(i));
    }
    if failures.len() == 3 {
        return Err(failures.swap_remove(0));
    }
    report.warnings.extend(failures.iter().map(ToString::to_string));
    report_progress("Up to date", 3, 3);
    Ok(report)
}

/// Every item of a YouTube list, page by page. A list that doesn't exist (no channel yet) is empty.
async fn all(google: &Google, url: &str, params: &[(&str, &str)]) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    let mut page: Option<String> = None;
    loop {
        let mut query: Vec<(&str, String)> = params.iter().map(|(k, v)| (*k, (*v).to_owned())).collect();
        query.push(("maxResults", "50".to_owned()));
        if let Some(token) = &page {
            query.push(("pageToken", token.clone()));
        }
        let response: Value = match google.get_json(url, &query).await {
            Ok(response) => response,
            Err(Error::NotFound(_)) => return Ok(items),
            Err(e) => return Err(e),
        };
        items.extend(response.get("items").and_then(Value::as_array).into_iter().flatten().cloned());
        match response.get("nextPageToken").and_then(Value::as_str) {
            Some(token) if items.len() < 20_000 => page = Some(token.to_owned()),
            _ => return Ok(items),
        }
    }
}

fn text(v: &Value, pointer: &str) -> String {
    v.pointer(pointer).and_then(Value::as_str).map(one_line).unwrap_or_default()
}

fn channel_link(name: &str, id: &str) -> String {
    if id.is_empty() { name.to_owned() } else { link(name, &format!("https://www.youtube.com/channel/{id}")) }
}

/// `- [Title](https://youtu.be/ID) — [Channel](…)`, most recently liked first.
async fn liked(google: &Google, api: &str) -> Result<Vec<String>> {
    let videos = all(google, &format!("{api}/videos"), &[("part", "snippet"), ("myRating", "like")]).await?;
    Ok(videos
        .iter()
        .filter_map(|v| {
            let id = v.get("id").and_then(Value::as_str)?;
            let mut line = format!("- {}", link(&text(v, "/snippet/title"), &format!("https://youtu.be/{id}")));
            let channel = text(v, "/snippet/channelTitle");
            if !channel.is_empty() {
                line.push_str(&format!(" — {}", channel_link(&channel, &text(v, "/snippet/channelId"))));
            }
            Some(line)
        })
        .collect())
}

/// `- [Channel](https://www.youtube.com/channel/ID)`, in A–Z order like the Takeout import.
async fn subscriptions(google: &Google, api: &str) -> Result<Vec<String>> {
    let subs = all(google, &format!("{api}/subscriptions"), &[("part", "snippet"), ("mine", "true")]).await?;
    let mut lines: Vec<String> = subs
        .iter()
        .filter_map(|s| {
            let name = text(s, "/snippet/title");
            (!name.is_empty()).then(|| format!("- {}", channel_link(&name, &text(s, "/snippet/resourceId/channelId"))))
        })
        .collect();
    lines.sort_by_key(|l| l.to_lowercase());
    Ok(lines)
}

/// Each of your playlists as `playlists/<title>.md`, like the Takeout import (with titles, which
/// Takeout leaves out).
async fn playlists(
    google: &Google,
    api: &str,
    drive: &Drive,
    base: &savant_core::VPath,
    state: &mut YouTubeState,
    report: &mut Report,
) -> Result<()> {
    let mut lists =
        all(google, &format!("{api}/playlists"), &[("part", "snippet,contentDetails"), ("mine", "true")]).await?;
    // Same-named playlists each get a file, in a stable order, and keep it from then on.
    lists.sort_by_key(|p| p.get("id").and_then(Value::as_str).unwrap_or_default().to_owned());
    let folder = base.join("playlists")?;
    let mut paths = UniquePaths::new(std::mem::take(&mut state.playlists));
    let result = file_playlists(google, api, drive, &folder, &lists, &mut paths, report).await;
    state.playlists = paths.into_known();
    result
}

async fn file_playlists(
    google: &Google,
    api: &str,
    drive: &Drive,
    folder: &savant_core::VPath,
    lists: &[Value],
    paths: &mut UniquePaths,
    report: &mut Report,
) -> Result<()> {
    for playlist in lists {
        let Some(id) = playlist.get("id").and_then(Value::as_str) else { continue };
        let mut title = text(playlist, "/snippet/title");
        if title.is_empty() {
            title = "Untitled playlist".into();
        }
        let path = paths.path_for(id, |n| Ok(md_path(folder, &numbered(&title, n))?))?;
        let items = match all(
            google,
            &format!("{api}/playlistItems"),
            &[("part", "snippet,contentDetails"), ("playlistId", id)],
        )
        .await
        {
            Ok(items) => items,
            Err(Error::SignInExpired) => return Err(Error::SignInExpired),
            Err(e) => {
                report.warnings.push(format!("{title}: {e}"));
                continue;
            }
        };
        let lines: Vec<String> = items
            .iter()
            .filter_map(|item| {
                let video =
                    item.pointer("/contentDetails/videoId").or_else(|| item.pointer("/snippet/resourceId/videoId"));
                let video = video.and_then(Value::as_str)?;
                let name = text(item, "/snippet/title");
                let name = if name.is_empty() { format!("youtu.be/{video}") } else { name };
                let mut line = format!("- {}", link(&name, &format!("https://youtu.be/{video}")));
                let channel = text(item, "/snippet/videoOwnerChannelTitle");
                if !channel.is_empty() {
                    line.push_str(&format!(" — {channel}"));
                }
                let added: String = text(item, "/snippet/publishedAt").chars().take(10).collect();
                if !added.is_empty() {
                    line.push_str(&format!(" · added {added}"));
                }
                Some(line)
            })
            .collect();
        let description = text(playlist, "/snippet/description");
        let mut body = String::new();
        if !description.is_empty() {
            body.push_str(&format!("{description}\n\n"));
        }
        body.push_str(&lines.join("\n"));
        let doc = Doc {
            fields: vec![("service", json!("YouTube")), ("playlist", json!(title)), ("videos", json!(lines.len()))],
            title: title.clone(),
            body,
        };
        put_doc(drive, &path, &doc, None, report)?;
    }
    Ok(())
}
