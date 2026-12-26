//! Spotify, from "Download your data" (Account data and/or Extended streaming history):
//!
//! ```text
//! /personal/spotify/alex@gmail.com/listening/2026-05.md    every play, by day
//! /personal/spotify/alex@gmail.com/searches/2026-05.md
//! /personal/spotify/alex@gmail.com/library.md              saved songs, albums, artists, podcasts
//! /personal/spotify/alex@gmail.com/playlists/Road trip.md
//! ```
//!
//! Account data covers the last year; extended history goes back to the start (`endsong_N.json` in
//! older downloads). Both can be imported, in any order: plays merge without doubling, and a play
//! in both keeps extended history's fuller line (album, to the second). Extended history comes
//! without Userdata.json, so without an account given it joins the vault's one Spotify account.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;

use chrono::{DateTime, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::drive::write_atomic;
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, md_path, numbered, one_line, put_doc};
use crate::ingest::ledger::Ledger;
use crate::ingest::{Report, safe_name, source_folder};
use crate::{Drive, Error, Result, VPath, naming};

pub const INFO: Connector = Connector {
    id: "spotify",
    name: "Spotify",
    category: Category::Media,
    service: "spotify",
    brings: "Listening history, library, playlists and searches.",
    steps: &[
        "On spotify.com open Account → Privacy settings → Download your data. Tick Extended streaming history too for every play since you joined.",
        "Download the .zip from the email and import it.",
    ],
    url: Some("https://www.spotify.com/account/privacy/"),
    accepts: &["zip", "json"],
    live: Some("spotify"),
    default_vault: "personal",
    unit: ("item", "items"),
};

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut report = Report::default();
    let user =
        export.matching(|n| archive::file_name(n) == "userdata.json").first().and_then(|n| export.read_json(n).ok());
    let field = |k: &str| {
        let value = user.as_ref().and_then(|u| u.get(k)).and_then(Value::as_str).map(str::trim);
        value.filter(|s| !s.is_empty()).map(str::to_owned)
    };
    let mut recognised = false;
    let mut found = Vec::new();
    // Older extended history names its user on every play; account data says it in Userdata.json.
    let mut play_users = BTreeSet::new();
    for name in export.matching(|n| {
        let file = archive::file_name(n);
        file.ends_with(".json")
            && (file.starts_with("streaminghistory")
                || file.starts_with("streaming_history_")
                || file.starts_with("endsong"))
    }) {
        recognised = true;
        for play in export.read_json(name)?.as_array().into_iter().flatten() {
            if let Some(user) = play.get("username").and_then(Value::as_str).map(str::trim).filter(|u| !u.is_empty()) {
                play_users.insert(user.to_owned());
            }
            found.extend(play_line(play));
        }
    }

    // The username is the Spotify user's id, the one a live connection signs in as.
    let only_play_user = (play_users.len() == 1).then(|| play_users.pop_first()).flatten();
    let (email, user_id) = (field("email"), field("username").or(only_play_user));
    let account = match target.account.map(str::trim).filter(|a| !a.is_empty()) {
        Some(given) => given.to_owned(),
        None => account_in(drive, target.vault, email, user_id.as_deref(), &mut report)?,
    };
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("spotify {} {account}", target.vault);

    let mut plays = plays_ledger(target.vault, &account);
    for play in found {
        let id = play_key(play.at, &play.name, play.by.as_deref());
        let same = same_play(play.at, &play.name, play.ms);
        if play.to_the_minute {
            // Account data only fills gaps: the same play from extended history or a live sync
            // (imported before or in this same import) keeps its line.
            plays.add_if_new(play.at, id, play.line, same);
        } else {
            // Extended history's line is the fullest: it takes the place of the same play's
            // line from account data or a live sync.
            plays.add_replacing(play.at, id, play.line, same);
        }
    }
    write_plays(drive, &base, plays, &mut report)?;

    let mut searches = Ledger::new(format!("{key} searches"));
    for name in export.matching(|n| archive::file_name(n) == "searchqueries.json") {
        recognised = true;
        for search in export.read_json(name)?.as_array().into_iter().flatten() {
            let query = search.get("searchQuery").and_then(Value::as_str).map(one_line).unwrap_or_default();
            let at = search.get("searchTime").and_then(Value::as_str).and_then(parse_time);
            if let (Some(at), false) = (at, query.is_empty()) {
                searches.add(at, format!("{}|{query}", at.timestamp()), format!("Searched “{query}”"));
            }
        }
    }
    searches.write(drive, &base.join("searches")?, "Searches", INFO.name, &mut report)?;

    for name in export.matching(|n| archive::file_name(n) == "yourlibrary.json") {
        recognised = true;
        let library = export.read_json(name)?;
        put_doc(drive, &base.join("library.md")?, &library_doc(&library), None, &mut report)?;
    }

    // Spotify lets playlists share a name, and the export has no ids: each gets a file by its name
    // and its place in the export ("Chill", "Chill (2)", "chill (3)", in the order the export lists
    // them, which re-importing keeps), numbered the way live sync numbers them.
    let folder = base.join("playlists")?;
    let mut taken: HashSet<String> = HashSet::new();
    let mut files = export.matching(|n| {
        let file = archive::file_name(n);
        file.starts_with("playlist") && file.ends_with(".json")
    });
    // Playlist1.json, Playlist2.json… in that order (not Playlist10 before Playlist2).
    files.sort_by_key(|n| {
        let digits: String = archive::file_name(n).chars().filter(char::is_ascii_digit).collect();
        (digits.len(), digits, n.to_owned())
    });
    for name in files {
        recognised = true;
        for playlist in export.read_json(name)?.get("playlists").and_then(Value::as_array).into_iter().flatten() {
            let Some(title) = playlist.get("name").and_then(Value::as_str).map(one_line).filter(|t| !t.is_empty())
            else {
                continue;
            };
            let mut path = md_path(&folder, &title)?;
            for n in 2..10_000 {
                if !taken.contains(&path.to_string().to_lowercase()) {
                    break;
                }
                path = md_path(&folder, &numbered(&title, n))?;
            }
            taken.insert(path.to_string().to_lowercase());
            put_doc(drive, &path, &playlist_doc(&title, playlist), None, &mut report)?;
        }
    }

    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a Spotify export: pick the my_spotify_data.zip Spotify emails you".into(),
        ));
    }
    if let Some(user_id) = &user_id {
        remember_folder_user(drive, target.vault, &account, user_id, false)?;
    }
    Ok(report)
}

/// Whose export this is, when the import isn't told: the folder a live connection or an earlier
/// export of the same Spotify user files into, else the export's email (or username). Extended
/// history doesn't say: it joins the one Spotify account in the vault, so its plays merge with the
/// account data's or the live sync's. With none it's "me" — and with several too, saying which
/// there are, so the account can be given.
fn account_in(
    drive: &Drive,
    vault: &str,
    email: Option<String>,
    user_id: Option<&str>,
    report: &mut Report,
) -> Result<String> {
    let folders = account_folders(drive, vault)?;
    if let Some(user_id) = user_id {
        let users = folder_users(drive, vault)?;
        if let Some((_, account)) =
            folders.iter().find(|(f, _)| users.users.get(&folder_key(f)).is_some_and(|u| u == user_id))
        {
            return Ok(account.clone());
        }
    }
    if let Some(named) = email.or_else(|| user_id.map(str::to_owned)) {
        return Ok(named);
    }
    Ok(match folders.as_slice() {
        [(_, only)] => only.clone(),
        [] => "me".to_owned(),
        several => {
            report.warnings.push(format!(
                "this download doesn't say whose plays they are, and this vault has {} Spotify accounts ({}): they went into “me” — import it again with the account to file them with one of those",
                several.len(),
                several.iter().map(|(folder, _)| folder.as_str()).collect::<Vec<_>>().join(", ")
            ));
            "me".to_owned()
        }
    })
}

/// The Spotify accounts in a vault: (folder, account) for those of live connections — filed under
/// the connection's own name, which its history is kept by — and those with a folder there already.
fn account_folders(drive: &Drive, vault: &str) -> Result<Vec<(String, String)>> {
    let config = drive.config()?;
    let mut folders: Vec<(String, String)> = Vec::new();
    let connections = config.connections.iter().filter(|c| c.provider == "spotify" && c.vault == vault);
    for account in connections.map(|c| c.account.clone()) {
        let folder = naming::sanitize(&account, 120);
        if !folders.iter().any(|(f, _)| f.eq_ignore_ascii_case(&folder)) {
            folders.push((folder, account));
        }
    }
    let spotify = drive.os_path(&VPath::root().join(vault)?.join(INFO.service)?);
    let on_disk = std::fs::read_dir(spotify)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'));
    for folder in on_disk {
        if !folders.iter().any(|(f, _)| f.eq_ignore_ascii_case(&folder)) {
            folders.push((folder.clone(), folder));
        }
    }
    folders.sort();
    Ok(folders)
}

/// Which Spotify user each account folder in a vault holds (lowercased folder name → Spotify user
/// id), from a live connection's sign-in or an export's Userdata.json: so an export joins its
/// user's live folder, and connecting joins its user's export and never takes another user's.
#[derive(Default, Serialize, Deserialize)]
struct FolderUsers {
    #[serde(default)]
    users: BTreeMap<String, String>,
}

fn folder_users_file(drive: &Drive, vault: &str) -> PathBuf {
    drive.state_dir().join(format!("spotify users {}.json", naming::sanitize(vault, 60)))
}

fn folder_users(drive: &Drive, vault: &str) -> Result<FolderUsers> {
    match std::fs::read_to_string(folder_users_file(drive, vault)) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| Error::Import(format!("Spotify folders of {vault}: {e}"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(FolderUsers::default()),
        Err(e) => Err(e.into()),
    }
}

fn folder_key(folder: &str) -> String {
    safe_name(folder).to_lowercase()
}

/// The Spotify user (their id) whose plays a folder in the vault holds, if Savant knows.
pub fn folder_user(drive: &Drive, vault: &str, folder: &str) -> Result<Option<String>> {
    Ok(folder_users(drive, vault)?.users.get(&folder_key(folder)).cloned())
}

/// Remembers whose plays a folder in the vault holds. A live sign-in is `sure`; an export only
/// fills in a folder nobody is known for yet (an account given for someone else's export doesn't
/// change whose it is).
pub fn remember_folder_user(drive: &Drive, vault: &str, folder: &str, user_id: &str, sure: bool) -> Result<()> {
    let mut folders = folder_users(drive, vault)?;
    let key = folder_key(folder);
    match folders.users.get(&key) {
        _ if user_id.is_empty() => return Ok(()),
        Some(known) if known == user_id || !sure => return Ok(()),
        _ => {}
    }
    folders.users.insert(key, user_id.to_owned());
    drive.ensure_open()?;
    let json = serde_json::to_vec(&folders).map_err(|e| Error::Import(e.to_string()))?;
    write_atomic(&folder_users_file(drive, vault), &json)
}

/// The history every Spotify play goes into — from exports and from live sync alike — so the same
/// play from both ends up as one line.
pub fn plays_ledger(vault: &str, account: &str) -> Ledger {
    Ledger::new(format!("spotify {vault} {account} plays"))
}

/// Writes plays to `<account folder>/listening/YYYY-MM.md`; returns how many were new.
pub fn write_plays(drive: &Drive, base: &VPath, plays: Ledger, report: &mut Report) -> Result<usize> {
    plays.write(drive, &base.join("listening")?, "Listening", INFO.name, report)
}

/// What makes a play unique. The same play is in every format (to the minute in one, the second in
/// another, and only some name the album): key it by the minute it ended, the name and who it's by.
pub fn play_key(ended: DateTime<Utc>, name: &str, by: Option<&str>) -> String {
    format!("{}|{}|{}", ended.timestamp() / 60, one_line(name), by.map(one_line).unwrap_or_default())
}

/// How else the same play may be keyed, by how the key starts (see [`Ledger::add_if_new`]): the
/// minute it ended and its name, whoever it's by — formats disagree on that (the album's artist or
/// the song's own). They also round the minute differently, so the minutes either side count too,
/// but only for a play that lasted over two minutes (`ms`, 0 when unknown): nothing else could end
/// that soon after it, while a short song played again does end in the next minute.
pub fn same_play(ended: DateTime<Utc>, name: &str, ms: u64) -> Vec<(DateTime<Utc>, String)> {
    let shifts: &[i64] = if ms > 120_000 { &[0, -60, 60] } else { &[0] };
    shifts
        .iter()
        .map(|shift| ended + chrono::Duration::seconds(*shift))
        .map(|at| (at, format!("{}|{}|", at.timestamp() / 60, one_line(name))))
        .collect()
}

/// The line shown for a play: `**Song** — Artist · Album (3:50) · skipped`. `kind` is "" for music,
/// " (podcast)" or " (audiobook)"; `ms_played` 0 when unknown.
pub fn play_text(
    name: &str,
    by: Option<&str>,
    album: Option<&str>,
    kind: &str,
    ms_played: u64,
    skipped: bool,
) -> String {
    let mut line = format!("**{}**", one_line(name));
    if let Some(by) = by.map(one_line).filter(|b| !b.is_empty()) {
        line.push_str(&format!(" — {by}"));
    }
    if let Some(album) = album.map(one_line).filter(|a| !a.is_empty()) {
        line.push_str(&format!(" · {album}"));
    }
    line.push_str(kind);
    if ms_played > 0 {
        line.push_str(&format!(" ({}:{:02})", ms_played / 60_000, ms_played / 1000 % 60));
    }
    if skipped {
        line.push_str(" · skipped");
    }
    line
}

/// One play, from either history format.
struct Play {
    at: DateTime<Utc>,
    name: String,
    by: Option<String>,
    line: String,
    /// How long it played (0 when unknown).
    ms: u64,
    /// From account data: the minute it ended, and no album.
    to_the_minute: bool,
}

fn play_line(play: &Value) -> Option<Play> {
    let text = |k: &str| play.get(k).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty());
    let ms = play.get("ms_played").or_else(|| play.get("msPlayed")).and_then(Value::as_u64).unwrap_or(0);
    // Extended history: `ts` and long field names. Account data: `endTime` (UTC) and short ones.
    // (name, by, album, kind)
    let (at, name, by, album, kind) = if let Some(ts) = text("ts") {
        let at = parse_time(&ts)?;
        if let Some(track) = text("master_metadata_track_name") {
            (at, track, text("master_metadata_album_artist_name"), text("master_metadata_album_album_name"), "")
        } else if let Some(episode) = text("episode_name") {
            (at, episode, text("episode_show_name"), None, " (podcast)")
        } else {
            let chapter = text("audiobook_chapter_title")?;
            (at, chapter, text("audiobook_title"), None, " (audiobook)")
        }
    } else {
        let at = parse_time(&text("endTime")?)?;
        if let Some(track) = text("trackName") {
            (at, track, text("artistName"), None, "")
        } else if let Some(episode) = text("episodeName") {
            (at, episode, text("podcastName"), None, " (podcast)")
        } else {
            // StreamingHistory_audiobook_N.json: named like extended history's, chapter by book.
            let chapter = text("chapterName")?;
            (at, chapter, text("audiobookName"), None, " (audiobook)")
        }
    };
    let skipped = play.get("skipped").and_then(Value::as_bool) == Some(true);
    let line = play_text(&name, by.as_deref(), album.as_deref(), kind, ms, skipped);
    Some(Play { at, name, by, line, ms, to_the_minute: play.get("ts").is_none() })
}

/// "2024-01-01T12:00:00Z", "2024-01-01 12:00" (UTC) or "2024-01-01T12:00:00.000Z[UTC]".
fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    let text = text.split('[').next().unwrap_or(text).trim();
    DateTime::parse_from_rfc3339(text)
        .map(|t| t.with_timezone(&Utc))
        .ok()
        .or_else(|| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").ok().map(|t| t.and_utc()))
}

/// `- **Name** — by · extra`, leaving out the parts that are empty.
fn entry(name: &str, by: &str, extra: &str) -> String {
    let mut line = format!("- **{name}**");
    if !by.is_empty() {
        line.push_str(&format!(" — {by}"));
    }
    if !extra.is_empty() {
        line.push_str(&format!(" · {extra}"));
    }
    line
}

/// `library.md` from the export's `YourLibrary.json` shape (`tracks`: track/artist/album, `albums`:
/// album/artist, `artists`: name, `shows`: name/publisher, `episodes`: name/show). Live sync builds
/// the same shape, so both write the same document.
pub fn library_doc(library: &Value) -> Doc<'static> {
    let list = |k: &str| library.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(one_line).unwrap_or_default();
    let mut body = String::new();
    let mut section = |title: &str, lines: Vec<String>| {
        if !lines.is_empty() {
            body.push_str(&format!("## {title} ({})\n\n{}\n\n", lines.len(), lines.join("\n")));
        }
    };
    let tracks = list("tracks");
    section(
        "Saved songs",
        tracks.iter().map(|t| entry(&text(t, "track"), &text(t, "artist"), &text(t, "album"))).collect(),
    );
    section("Albums", list("albums").iter().map(|a| entry(&text(a, "album"), &text(a, "artist"), "")).collect());
    section("Artists", list("artists").iter().map(|a| format!("- {}", text(a, "name"))).collect());
    section("Podcasts", list("shows").iter().map(|s| entry(&text(s, "name"), &text(s, "publisher"), "")).collect());
    section("Saved episodes", list("episodes").iter().map(|e| entry(&text(e, "name"), &text(e, "show"), "")).collect());
    Doc {
        fields: vec![("service", INFO.name.into()), ("saved_songs", tracks.len().into())],
        title: "Spotify library".into(),
        body,
    }
}

/// `playlists/<name>.md` from the export's playlist shape (`name`, `description`,
/// `lastModifiedDate`, `items`: each a `track` {trackName, artistName, albumName}, an `episode`
/// {episodeName, showName} or a `localTrack` {uri}, with `addedDate`). Live sync builds the same shape.
pub fn playlist_doc(title: &str, playlist: &Value) -> Doc<'static> {
    let text =
        |v: Option<&Value>, k: &str| v.and_then(|v| v.get(k)).and_then(Value::as_str).map(one_line).unwrap_or_default();
    let mut lines = Vec::new();
    for item in playlist.get("items").and_then(Value::as_array).into_iter().flatten() {
        let mut line = if let Some(track) = item.get("track").filter(|t| !t.is_null()) {
            entry(&text(Some(track), "trackName"), &text(Some(track), "artistName"), &text(Some(track), "albumName"))
        } else if let Some(episode) = item.get("episode").filter(|e| !e.is_null()) {
            format!("{} (podcast)", entry(&text(Some(episode), "episodeName"), &text(Some(episode), "showName"), ""))
        } else if let Some(local) = item.get("localTrack").filter(|l| !l.is_null()) {
            format!("- {} (local file)", text(Some(local), "uri"))
        } else {
            continue;
        };
        let added = text(Some(item), "addedDate");
        if !added.is_empty() {
            line.push_str(&format!(" · added {added}"));
        }
        lines.push(line);
    }
    let description = text(Some(playlist), "description");
    let mut body = String::new();
    if !description.is_empty() {
        body.push_str(&format!("{description}\n\n"));
    }
    body.push_str(&lines.join("\n"));
    Doc {
        fields: vec![
            ("service", INFO.name.into()),
            ("playlist", title.to_owned().into()),
            ("tracks", lines.len().into()),
            ("modified", text(Some(playlist), "lastModifiedDate").into()),
        ],
        title: title.to_owned(),
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn both_history_formats_read_and_the_same_play_matches() {
        let short = json!({ "endTime": "2026-05-12 16:14", "artistName": "Phoebe Bridgers", "trackName": "Motion Sickness", "msPlayed": 230_000 });
        let long = json!({ "ts": "2026-05-12T16:14:31Z", "ms_played": 230_000, "master_metadata_track_name": "Motion Sickness",
            "master_metadata_album_artist_name": "Phoebe Bridgers", "master_metadata_album_album_name": "Stranger in the Alps", "skipped": false });
        let (short, long) = (play_line(&short).expect("short"), play_line(&long).expect("long"));
        assert_eq!(short.line, "**Motion Sickness** — Phoebe Bridgers (3:50)");
        assert_eq!(long.line, "**Motion Sickness** — Phoebe Bridgers · Stranger in the Alps (3:50)");
        let id = |p: &Play| play_key(p.at, &p.name, p.by.as_deref());
        assert_eq!(id(&short), id(&long), "the same play in both formats");
        assert!(short.to_the_minute && !long.to_the_minute);
        let podcast = json!({ "ts": "2026-05-12T17:00:00Z", "ms_played": 60_000, "episode_name": "Seed rounds", "episode_show_name": "Acquired" });
        assert_eq!(play_line(&podcast).expect("podcast").line, "**Seed rounds** — Acquired (podcast) (1:00)");
        // An audiobook chapter in either format is the same play.
        let book = json!({ "endTime": "2026-05-12 18:00", "audiobookName": "Dune", "chapterName": "Chapter 1", "authorName": "Frank Herbert", "msPlayed": 600_000 });
        let book_long = json!({ "ts": "2026-05-12T18:00:40Z", "ms_played": 600_000, "audiobook_title": "Dune", "audiobook_chapter_title": "Chapter 1" });
        let (book, book_long) = (play_line(&book).expect("book"), play_line(&book_long).expect("book long"));
        assert_eq!(book.line, "**Chapter 1** — Dune (audiobook) (10:00)");
        assert_eq!(id(&book), id(&book_long));
        assert!(parse_time("2026-05-12T16:14:00.000Z[UTC]").is_some());
    }
}
