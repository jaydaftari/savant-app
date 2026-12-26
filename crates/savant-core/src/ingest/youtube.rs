//! YouTube, from Google Takeout ("YouTube and YouTube Music"):
//!
//! ```text
//! /personal/youtube/me/watch history/2026-05.md     what you watched, by day
//! /personal/youtube/me/search history/2026-05.md
//! /personal/youtube/me/comments/2026-05.md
//! /personal/youtube/me/subscriptions.md
//! /personal/youtube/me/playlists/Road trip.md
//! /personal/youtube/me/music library.md
//! ```
//!
//! History comes as JSON or (Takeout's default) HTML; both are read, with dates in the account's
//! language ("27.08.2026, 20:04:54 MESZ"). Google translates the folder and file names too
//! ("YouTube und YouTube Music/Verlauf/Wiedergabeverlauf.json"), so files are known by what's in
//! them: a watch links to a video, a search to search results. Ads you were shown are left out.
//! Histories merge across imports, so a newer Takeout adds to what's there.

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, csv_rows, link, one_line, put_doc, unescape_html};
use crate::ingest::keep::ItemFiles;
use crate::ingest::ledger::Ledger;
use crate::ingest::{Report, dates, source_folder, takeout};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "youtube",
    name: "YouTube",
    category: Category::Google,
    service: "youtube",
    brings: "Watch and search history, playlists, subscriptions and comments.",
    steps: &[
        "Go to takeout.google.com and choose only YouTube and YouTube Music. Under its options, pick JSON for history.",
        "Download it and import the .zip.",
    ],
    url: Some("https://takeout.google.com/"),
    accepts: &["zip", "json", "csv", "html"],
    live: Some("google"),
    default_vault: "personal",
    unit: ("item", "items"),
};

/// One thing from Takeout's activity history.
struct Activity {
    at: DateTime<Utc>,
    title: String,
    url: String,
    channel: Option<(String, String)>,
    music: bool,
}

/// What a history entry is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum History {
    Watch,
    Search,
}

impl History {
    /// YouTube's search results, or YouTube Music's (`music.youtube.com/search?q=…`).
    fn of_url(url: &str) -> Self {
        if url.contains("search_query=") || url.contains("/results?") || url.contains("music.youtube.com/search") {
            Self::Search
        } else {
            Self::Watch
        }
    }
}

/// Entries of a history that couldn't be read, by why.
#[derive(Default)]
struct Skipped {
    date: usize,
    link: usize,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("youtube {} {account}", target.vault);
    let mut report = Report::default();
    let mut recognised = false;

    let folders = takeout::folders(export);
    let in_youtube: HashSet<&str> =
        takeout::entries_in(export, &folders, takeout::Holds::YouTube).into_iter().collect();
    let lone = export.names().count() == 1;
    let takeout = takeout::looks_like_takeout(export);
    // Files that may be history: in YouTube's folder, named like a history file, or picked alone.
    let candidates: Vec<&str> = export
        .names()
        .filter(|n| {
            let lower = n.to_lowercase();
            (lower.ends_with(".json") || lower.ends_with(".html"))
                && (lone || in_youtube.contains(n) || history_by_name(archive::file_name(&lower)).is_some())
        })
        .collect();

    let mut watch = Ledger::new(format!("{key} watch-history"));
    let mut search = Ledger::new(format!("{key} search-history"));
    let (mut watch_skipped, mut search_skipped) = (Skipped::default(), Skipped::default());
    for name in candidates {
        let lower = name.to_lowercase();
        let (found, skipped) = if lower.ends_with(".json") {
            let Ok(json) = export.read_json(name) else { continue };
            let Some(items) = json.as_array().filter(|items| is_history_json(items)) else { continue };
            activities_from_json(items)
        } else {
            let html = export.read_text(name)?;
            if !html.contains("outer-cell") {
                continue;
            }
            activities_from_html(&html)
        };
        if found.is_empty() && skipped.date + skipped.link == 0 {
            continue;
        }
        recognised = true;
        // What couldn't be read counts toward what the file is: by its name, or what most of it is.
        let searches = found.iter().filter(|a| History::of_url(&a.url) == History::Search).count();
        let kind = history_by_name(archive::file_name(&lower)).unwrap_or(if searches * 2 > found.len() {
            History::Search
        } else {
            History::Watch
        });
        let into = if kind == History::Search { &mut search_skipped } else { &mut watch_skipped };
        into.date += skipped.date;
        into.link += skipped.link;
        for a in &found {
            match History::of_url(&a.url) {
                History::Search => add(&mut search, a, true),
                History::Watch => add(&mut watch, a, false),
            }
        }
    }
    for (ledger, skipped, folder, title) in [
        (watch, watch_skipped, "watch history", "Watch history"),
        (search, search_skipped, "search history", "Search history"),
    ] {
        if skipped.date > 0 {
            report.warnings.push(format!("{title}: {} entries couldn't be read (date format)", skipped.date));
        }
        if skipped.link > 0 {
            report.warnings.push(format!(
                "{title}: {} entries without a link (removed or private videos) were skipped",
                skipped.link
            ));
        }
        ledger.write(drive, &base.join(folder)?, title, INFO.name, &mut report)?;
    }

    let csvs: Vec<&str> = export
        .names()
        .filter(|n| n.to_lowercase().ends_with(".csv") && (!takeout || lone || in_youtube.contains(n)))
        .collect();
    let mut subscriptions: Vec<String> = Vec::new();
    let mut found_subscriptions = false;
    let mut comments = Ledger::new(format!("{key} comments"));
    let mut songs = Vec::new();
    let mut playlists = Vec::new();
    for &name in &csvs {
        let file = archive::file_name(name).to_lowercase();
        let rows = csv_rows(&export.read_text(name)?);
        if matches!(file.as_str(), "music library songs.csv" | "musik-mediathek-songs.csv") {
            songs.push(rows);
        } else if is_subscriptions(&file, &rows) {
            found_subscriptions = true;
            subscriptions.extend(
                rows.iter()
                    .skip(1)
                    .filter(|r| r.len() >= 3 && !r[2].trim().is_empty())
                    .map(|r| format!("- {}", link(&r[2], &r[1]))),
            );
        } else if let Some(found) = comments_from_rows(&rows).filter(|_| !is_live_chat(&rows)) {
            recognised = true;
            for (at, video, text) in found {
                let line =
                    format!("On {}: {}", link("this video", &format!("https://youtu.be/{video}")), one_line(&text));
                comments.add(at, format!("{}|{video}", at.timestamp()), line);
            }
        } else if is_playlist(name, &rows) {
            playlists.push((name, rows));
        }
    }
    if found_subscriptions {
        recognised = true;
        subscriptions.sort_by_key(|l| l.to_lowercase());
        subscriptions.dedup();
        let doc = Doc {
            fields: vec![("service", INFO.name.into()), ("channels", subscriptions.len().into())],
            title: "YouTube subscriptions".into(),
            body: subscriptions.join("\n"),
        };
        put_doc(drive, &base.join("subscriptions.md")?, &doc, None, &mut report)?;
    }
    comments.write(drive, &base.join("comments")?, "Comments", INFO.name, &mut report)?;
    if !playlists.is_empty() {
        recognised = true;
        import_playlists(drive, &base, &format!("{key} playlists"), playlists, &mut report)?;
    }

    for rows in songs {
        recognised = true;
        let header = rows.first().cloned().unwrap_or_default();
        let col = |want: &str| header.iter().position(|h| h.trim().eq_ignore_ascii_case(want));
        let (song, album, artist) = (col("Song Title"), col("Album Title"), col("Artist Name 1"));
        let lines: Vec<String> = rows
            .iter()
            .skip(1)
            .filter_map(|r| {
                let get = |i: Option<usize>| i.and_then(|i| r.get(i)).map(|s| s.trim()).filter(|s| !s.is_empty());
                let mut line = format!("- **{}**", one_line(get(song)?));
                if let Some(a) = get(artist) {
                    line.push_str(&format!(" — {}", one_line(a)));
                }
                if let Some(a) = get(album) {
                    line.push_str(&format!(" · {}", one_line(a)));
                }
                Some(line)
            })
            .collect();
        let doc = Doc {
            fields: vec![("service", "YouTube Music".into()), ("songs", lines.len().into())],
            title: "YouTube Music library".into(),
            body: lines.join("\n"),
        };
        put_doc(drive, &base.join("music library.md")?, &doc, None, &mut report)?;
    }

    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a YouTube export: choose “YouTube and YouTube Music” on takeout.google.com".into(),
        ));
    }
    Ok(report)
}

/// What a history file is from its (lowercase) name, in the languages Takeout is most used in.
fn history_by_name(file: &str) -> Option<History> {
    const WATCH: &[&str] = &[
        "watch-history",
        "wiedergabeverlauf",
        "historial-de-reproducciones",
        "historique-des-vidéos-regardées",
        "historique des vidéos regardées",
        "cronologia-visualizzazioni",
        "cronologia delle visualizzazioni",
        "histórico-de-visualização",
        "histórico de visualização",
        "kijkgeschiedenis",
        "再生履歴",
        "观看记录",
        "시청 기록",
    ];
    const SEARCH: &[&str] = &[
        "search-history",
        "suchverlauf",
        "historial-de-búsqueda",
        "historial de búsqueda",
        "historique-des-recherches",
        "historique des recherches",
        "cronologia-ricerche",
        "cronologia delle ricerche",
        "histórico-de-pesquisa",
        "histórico de pesquisa",
        "zoekgeschiedenis",
        "検索履歴",
        "搜索记录",
        "검색 기록",
    ];
    let stem = file.strip_suffix(".json").or_else(|| file.strip_suffix(".html"))?;
    let stem = crate::vpath::nfc(stem);
    if WATCH.contains(&stem.as_str()) {
        Some(History::Watch)
    } else if SEARCH.contains(&stem.as_str()) {
        Some(History::Search)
    } else {
        None
    }
}

fn add(ledger: &mut Ledger, a: &Activity, search: bool) {
    let mut line = if search {
        format!("Searched {}", link(&format!("“{}”", a.title), &a.url))
    } else {
        link(&a.title, &a.url)
    };
    if let Some((name, url)) = &a.channel {
        line.push_str(&format!(" — {}", link(name, url)));
    }
    if a.music {
        line.push_str(" · YouTube Music");
    }
    ledger.add(a.at, format!("{}|{}", a.at.timestamp(), a.url), line);
}

/// What Takeout writes before a title ("Watched …", "Searched for …") in the languages it's most
/// used in.
const VERB_BEFORE: &[&str] = &[
    "Watched ",
    "Searched for ",
    "Viewed ",
    "Angesehen: ",
    "Gesucht nach: ",
    "Gesucht nach ",
    "Sie haben ",
    "Has visto ",
    "Viste ",
    "Has buscado ",
    "Buscaste ",
    "Vous avez regardé ",
    "Vous avez recherché ",
    "Hai guardato ",
    "Hai cercato ",
    "Você assistiu a ",
    "Assistiu a ",
    "Assistiu ",
    "Você pesquisou ",
    "Pesquisou por ",
    "Pesquisou ",
    "Je hebt ",
    "Bekeken: ",
    "Gezocht naar ",
    "Obejrzano: ",
    "Obejrzano ",
    "Wyszukano: ",
    "Смотрели ",
    "Вы смотрели ",
    "Вы искали ",
    "Ați vizionat ",
    "Anda menonton ",
    "Ditonton ",
    "Đã xem ",
    "已观看 ",
    "观看了 ",
    "已搜索 ",
];

/// What Takeout writes after a title ("… angesehen", "… を視聴しました").
const VERB_AFTER: &[&str] = &[
    " angesehen",
    " gesucht",
    " bekeken",
    " を視聴しました",
    "を視聴しました",
    " を検索しました",
    "を検索しました",
    "을(를) 시청함",
    "를 시청했습니다",
    "을 시청했습니다",
    " 시청함",
    " 검색함",
    " 已觀看",
    " 观看过",
];

/// The first half of a verb in two halves, around the title ("Je hebt … bekeken", "Sie haben …
/// angesehen").
const HALF_VERB_BEFORE: &[&str] = &["Je hebt ", "Sie haben "];

/// The title without the verb Takeout puts around it (in the account's language): the one before
/// it, or else the one after it (both only for a verb in two halves), so a title that itself ends
/// like a verb ("Watched Aktenzeichen XY: Zeugen gesucht") keeps its last word.
fn strip_verb(title: &str) -> String {
    let title = clean_title(title);
    let mut rest = title.as_str();
    let before = VERB_BEFORE.iter().find(|v| rest.strip_prefix(**v).is_some_and(|r| !r.trim().is_empty()));
    if let Some(verb) = before {
        rest = &rest[verb.len()..];
    }
    if before.is_none_or(|v| HALF_VERB_BEFORE.contains(v))
        && let Some(cut) = VERB_AFTER.iter().find_map(|v| rest.strip_suffix(v)).filter(|r| !r.trim().is_empty())
    {
        rest = cut;
    }
    rest.trim().to_owned()
}

/// A title on one line, Google's no-break spaces as plain ones.
fn clean_title(title: &str) -> String {
    one_line(&title.replace('\u{a0}', " "))
}

/// Words for an ad ("From Google Ads") in the languages Takeout is most used in.
fn says_ads(text: &str) -> bool {
    let text = text.to_lowercase();
    [
        "google ads",
        "google anzeigen",
        "google-anzeigen",
        "annonces google",
        "anuncios de google",
        "annunci google",
        "annunci di google",
        "programmi pubblicitari google",
        "advertenties",
        "anúncios do google",
        "anúncios google",
        "google 広告",
        "google广告",
        "google 广告",
        "google 광고",
        "реклам",
        "reklam",
    ]
    .iter()
    .any(|w| text.contains(w))
}

/// Ads you were shown are in the history too; they aren't something you watched. In watch history
/// only an ad carries a "details" item ("From Google Ads", in the account's language), so any entry
/// with one is left out.
fn is_ad(item: &Value) -> bool {
    item.get("details").and_then(Value::as_array).is_some_and(|d| {
        d.iter().any(|x| x.get("name").and_then(Value::as_str).is_some_and(|n| says_ads(n) || !n.trim().is_empty()))
    })
}

/// A JSON array that is activity history: entries with a time and a title.
fn is_history_json(items: &[Value]) -> bool {
    items.iter().take(20).any(|i| i.get("time").is_some() && i.get("title").is_some())
}

/// The entries of a JSON history file, ads left out, and what couldn't be read.
fn activities_from_json(items: &[Value]) -> (Vec<Activity>, Skipped) {
    let mut found = Vec::new();
    let mut skipped = Skipped::default();
    for item in items.iter().filter(|i| !is_ad(i)) {
        let Some(url) = item.get("titleUrl").and_then(Value::as_str).filter(|u| !u.trim().is_empty()) else {
            skipped.link += 1;
            continue;
        };
        let at = item.get("time").and_then(Value::as_str).and_then(|t| DateTime::parse_from_rfc3339(t.trim()).ok());
        let Some(at) = at else {
            skipped.date += 1;
            continue;
        };
        let channel = item.pointer("/subtitles/0").and_then(|s| {
            let name = s.get("name")?.as_str()?.to_owned();
            Some((name, s.get("url").and_then(Value::as_str).unwrap_or_default().to_owned()))
        });
        found.push(Activity {
            at: at.with_timezone(&Utc),
            title: strip_verb(item.get("title").and_then(Value::as_str).unwrap_or_default()),
            url: url.trim().to_owned(),
            channel,
            music: item.get("header").and_then(Value::as_str) == Some("YouTube Music"),
        });
    }
    (found, skipped)
}

static HEADER_CELL: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?s)class="header-cell[^"]*"[^>]*>\s*<p[^>]*>(.*?)<"#).ok());
static BODY_CELL: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?s)<div class="content-cell[^"]*mdl-typography--body-1">(.*?)</div>"#).ok());
static CAPTION_CELL: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?s)<div class="content-cell[^"]*mdl-typography--caption">(.*?)</div>"#).ok());
static ANCHOR: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r#"(?s)<a href="([^"]*)"[^>]*>(.*?)</a>"#).ok());
static TAG: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").ok());

/// Whether an entry's caption ("Products: YouTube · Details: From Google Ads · Why is this
/// here?…") marks it as an ad: a "Details" part (only ads have one), in any language.
fn caption_is_ad(caption: &str) -> bool {
    const DETAILS: &[&str] = &[
        "details",
        "detalles",
        "détails",
        "dettagli",
        "detalhes",
        "szczegóły",
        "詳細",
        "详细信息",
        "詳細資料",
        "세부정보",
        "подробности",
        "ayrıntılar",
        "detaljer",
        "yksityiskohdat",
    ];
    caption.split("<b>").skip(1).any(|part| {
        let (label, value) = part.split_once("</b>").unwrap_or((part, ""));
        let label = unescape_html(label).replace('\u{a0}', " ");
        let label = label.trim().trim_end_matches(':').trim().to_lowercase();
        let value = TAG.as_ref().map_or(value.to_owned(), |re| re.replace_all(value, " ").into_owned());
        DETAILS.contains(&label.as_str()) || says_ads(&unescape_html(&value))
    })
}

/// Takeout's HTML history: an `outer-cell` per entry, its first content cell holding
/// `Watched <a href=…>Title</a><br><a href=…>Channel</a><br>May 12, 2026, 9:14:00 AM PDT<br>` (in
/// the account's language), and a caption saying which product and, for an ad, "Details: From
/// Google Ads". Returns the entries read, ads left out, and what couldn't be read.
fn activities_from_html(html: &str) -> (Vec<Activity>, Skipped) {
    let (Some(body), Some(anchor)) = (BODY_CELL.as_ref(), ANCHOR.as_ref()) else {
        return (Vec::new(), Skipped::default());
    };
    // Each entry with its date as written.
    let mut found: Vec<(String, Activity)> = Vec::new();
    let mut skipped = Skipped::default();
    for block in html.split("<div class=\"outer-cell").skip(1) {
        if CAPTION_CELL.as_ref().and_then(|re| re.captures(block)).is_some_and(|c| caption_is_ad(&c[1])) {
            continue;
        }
        let Some(cell) = body.captures(block) else { continue };
        let header = HEADER_CELL.as_ref().and_then(|re| re.captures(block)).map(|c| unescape_html(&c[1]));
        let parts: Vec<&str> = cell[1].split("<br>").collect();
        let Some(first) = parts.first().and_then(|p| anchor.captures(p)) else {
            skipped.link += 1;
            continue;
        };
        let date = parts.iter().skip(1).rev().find_map(|p| {
            let text = unescape_html(p);
            dates::activity_time(&text).map(|at| (text, at))
        });
        let Some((date, at)) = date else {
            skipped.date += 1;
            continue;
        };
        let channel = parts
            .get(1)
            .and_then(|p| anchor.captures(p))
            .map(|c| (one_line(&unescape_html(&c[2])), unescape_html(&c[1])));
        let activity = Activity {
            at,
            // The verb is outside the link: its text is the whole title.
            title: clean_title(&unescape_html(&first[2])),
            url: unescape_html(&first[1]),
            channel,
            music: header.as_deref().map(str::trim) == Some("YouTube Music"),
        };
        found.push((date, activity));
    }
    // "IST" is Irish summer time when the page's own dates also say plain "GMT".
    let irish = dates::irish_time(found.iter().map(|(date, _)| date.as_str()));
    let found = found
        .into_iter()
        .map(|(date, mut activity)| {
            if irish && let Some(at) = dates::activity_time_in(&date, true) {
                activity.at = at;
            }
            activity
        })
        .collect();
    (found, skipped)
}

fn is_video_id(s: &str) -> bool {
    s.len() == 11 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Live chat messages (`live chats.csv`, `Livechats.csv`) look like comments but aren't.
fn is_live_chat(rows: &[Vec<String>]) -> bool {
    rows.first().is_some_and(|h| h.iter().any(|c| c.to_lowercase().contains("chat")))
}

/// `subscriptions.csv` (or `Abos.csv`…): channel id, channel link, channel name.
fn is_subscriptions(file: &str, rows: &[Vec<String>]) -> bool {
    file == "subscriptions.csv"
        || rows.iter().skip(1).take(20).any(|r| r.len() >= 3 && r[1].contains("youtube.com/channel/"))
}

/// A playlist's CSV: video ids, each with when it was added.
fn is_playlist(name: &str, rows: &[Vec<String>]) -> bool {
    const FOLDERS: &[&str] = &[
        "playlists",
        "playlisten",
        "listas de reproducción",
        "listes de lecture",
        "playlist",
        "afspeellijsten",
        "再生リスト",
    ];
    let lower = name.to_lowercase();
    let in_folder = FOLDERS.contains(&archive::file_name(archive::parent(&lower)));
    let video = |r: &Vec<String>| r.first().is_some_and(|v| is_video_id(v.trim()));
    // "2026-05-12 16:14:00 UTC": when it was added.
    let dated = |r: &Vec<String>| {
        r.get(1)
            .map(|t| t.trim().as_bytes())
            .is_some_and(|t| t.len() >= 10 && t[..4].iter().all(u8::is_ascii_digit) && t[4] == b'-' && t[7] == b'-')
    };
    let index = archive::file_name(&lower) == "playlists.csv";
    !index && ((in_folder && rows.iter().any(video)) || rows.iter().any(|r| video(r) && dated(r)))
}

fn import_playlists(
    drive: &Drive,
    base: &crate::VPath,
    key: &str,
    found: Vec<(&str, Vec<Vec<String>>)>,
    report: &mut Report,
) -> Result<()> {
    let mut playlists: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (name, rows) in found {
        let file = archive::file_name(name);
        let stem = &file[..file.len() - 4];
        let lower = stem.to_lowercase();
        let title = ["-videos", "-vídeos", "-vidéos", "-video"]
            .iter()
            .find(|s| lower.ends_with(**s))
            .and_then(|s| stem.get(..stem.len() - s.len()))
            .unwrap_or(stem)
            .to_owned();
        let videos: Vec<(String, String)> = rows
            .into_iter()
            .filter(|r| r.first().is_some_and(|v| is_video_id(v.trim())))
            .map(|r| {
                (r[0].trim().to_owned(), r.get(1).map(|t| t.trim().chars().take(10).collect()).unwrap_or_default())
            })
            .collect();
        playlists.entry(title).or_default().extend(videos);
    }
    // Each playlist keeps its own document, even when two names clean up the same.
    let mut files = ItemFiles::load(drive, key.to_owned())?;
    let folder = base.join("playlists")?;
    for (title, videos) in playlists {
        let lines: Vec<String> = videos
            .iter()
            .map(|(id, added)| {
                let mut line = format!("- {}", link(&format!("youtu.be/{id}"), &format!("https://youtu.be/{id}")));
                if !added.is_empty() {
                    line.push_str(&format!(" · added {added}"));
                }
                line
            })
            .collect();
        let doc = Doc {
            fields: vec![
                ("service", INFO.name.into()),
                ("playlist", title.clone().into()),
                ("videos", lines.len().into()),
            ],
            title: title.clone(),
            body: lines.join("\n"),
        };
        let path = files.path_adopting(drive, &crate::vpath::nfc(&title), &folder, &title)?;
        put_doc(drive, &path, &doc, None, report)?;
    }
    files.save(drive)
}

/// (when, video id, text) from `comments.csv`, whose text column holds JSON pieces like
/// `{"text":"Great "},{"text":"video"}`. Columns are found by their English headers or, in
/// another language, by what's in them. `None` when it isn't a comments file.
fn comments_from_rows(rows: &[Vec<String>]) -> Option<Vec<(DateTime<Utc>, String, String)>> {
    let header = rows.first()?;
    let named = |want: &str| header.iter().position(|h| h.trim().eq_ignore_ascii_case(want));
    let sample = rows.get(1)?;
    let by_content = |test: &dyn Fn(&str) -> bool| sample.iter().position(|v| test(v.trim()));
    let time =
        named("Comment Create Timestamp").or_else(|| by_content(&|v| DateTime::parse_from_rfc3339(v).is_ok()))?;
    let video = named("Video ID").or_else(|| by_content(&is_video_id))?;
    let body = named("Comment Text").or_else(|| by_content(&|v| v.starts_with("{\"text\"")))?;
    Some(
        rows.iter()
            .skip(1)
            .filter_map(|r| {
                let at = DateTime::parse_from_rfc3339(r.get(time)?.trim()).ok()?.with_timezone(&Utc);
                let video = r.get(video)?.trim().to_owned();
                let raw = r.get(body)?;
                let text = serde_json::from_str::<Value>(&format!("[{raw}]"))
                    .ok()
                    .and_then(|v| {
                        v.as_array().map(|parts| {
                            parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<String>()
                        })
                    })
                    .unwrap_or_else(|| raw.to_owned());
                (!video.is_empty() && !text.trim().is_empty()).then_some((at, video, text))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_history_reads_titles_channels_and_dates() {
        let html = r#"<div class="outer-cell mdl-cell"><div class="mdl-grid"><div class="header-cell mdl-cell mdl-cell--12-col"><p class="mdl-typography--title">YouTube<br></p></div><div class="content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1">Watched&nbsp;<a href="https://www.youtube.com/watch?v=abc123DEF45">How to raise a seed round &amp; not regret it</a><br><a href="https://www.youtube.com/channel/UC1">Y Combinator</a><br>May 12, 2026, 9:14:00 AM PDT<br></div></div></div>
<div class="outer-cell mdl-cell"><div class="mdl-grid"><div class="header-cell mdl-cell mdl-cell--12-col"><p class="mdl-typography--title">YouTube<br></p></div><div class="content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1">Watched a video that has been removed<br></div></div></div>"#;
        let (found, skipped) = activities_from_html(html);
        assert_eq!((found.len(), skipped.link, skipped.date), (1, 1, 0));
        assert_eq!(found[0].title, "How to raise a seed round & not regret it");
        assert_eq!(found[0].channel.as_ref().map(|c| c.0.as_str()), Some("Y Combinator"));
    }

    #[test]
    fn comment_text_pieces_are_joined() {
        let csv = "Comment ID,Channel ID,Comment Create Timestamp,Price,Parent Comment ID,Post ID,Video ID,Comment Text\n\
                   c1,UC1,2026-05-12T16:14:00+00:00,,,,abc123DEF45,\"{\"\"text\"\":\"\"Great \"\"},{\"\"text\"\":\"\"talk\"\"}\"\n";
        let comments = comments_from_rows(&csv_rows(csv)).expect("comments");
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0].2, "Great talk");
    }

    #[test]
    fn verbs_in_other_languages_leave_the_title() {
        assert_eq!(strip_verb("Has visto Cómo levantar una ronda semilla"), "Cómo levantar una ronda semilla");
        assert_eq!(strip_verb("How to raise a seed round angesehen"), "How to raise a seed round");
        assert_eq!(strip_verb("Vous avez regardé\u{a0}Lever des fonds"), "Lever des fonds");
        assert_eq!(strip_verb("Hai guardato Come raccogliere fondi"), "Come raccogliere fondi");
        assert_eq!(strip_verb("Je hebt Hoe je geld ophaalt bekeken"), "Hoe je geld ophaalt");
        assert_eq!(strip_verb("Watched"), "Watched", "nothing left: kept as it is");
        assert_eq!(strip_verb("Watched Aktenzeichen XY: Zeugen gesucht"), "Aktenzeichen XY: Zeugen gesucht");
        assert_eq!(strip_verb("Sie haben Gründen in Berlin angesehen"), "Gründen in Berlin");
    }

    #[test]
    fn ist_on_a_page_that_also_has_plain_gmt_is_irish_summer_time() {
        let cell = |id: &str, date: &str| {
            format!(
                r#"<div class="outer-cell mdl-cell"><div class="mdl-grid"><div class="content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1">Watched&nbsp;<a href="https://www.youtube.com/watch?v={id}">A talk</a><br>{date}<br></div></div></div>"#
            )
        };
        let html = [cell("aaaaaaaaaa1", "12 Jan 2026, 14:05:33 GMT"), cell("aaaaaaaaaa2", "12 May 2026, 14:05:33 IST")]
            .concat();
        let (found, _) = activities_from_html(&html);
        assert_eq!(found[1].at.to_rfc3339(), "2026-05-12T13:05:33+00:00");
        let (india, _) = activities_from_html(&cell("aaaaaaaaaa2", "12 May 2026, 14:05:33 IST"));
        assert_eq!(india[0].at.to_rfc3339(), "2026-05-12T08:35:33+00:00");
    }
}
