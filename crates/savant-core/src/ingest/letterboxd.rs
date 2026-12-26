//! Letterboxd, from Settings → Data → Export your data (a .zip of CSV files):
//!
//! ```text
//! /personal/letterboxd/alexm/diary/2026-05.md       every film you logged, by day
//! /personal/letterboxd/alexm/reviews.md             your reviews, in full
//! /personal/letterboxd/alexm/ratings.md
//! /personal/letterboxd/alexm/watched.md
//! /personal/letterboxd/alexm/watchlist.md
//! /personal/letterboxd/alexm/likes.md
//! /personal/letterboxd/alexm/lists/Best of 2026.md
//! ```
//!
//! The account is your Letterboxd username (from `profile.csv`). The diary merges across imports;
//! the rest are snapshots, rewritten when they change. Entries Letterboxd lists under `deleted/`
//! are left out.

use std::collections::{BTreeMap, HashMap};

use chrono::{Local, NaiveDate, TimeZone};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, csv_records, csv_rows, link, one_line, put_doc, unique_stems};
use crate::ingest::goodreads::html_to_text;
use crate::ingest::ledger::Ledger;
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result, VPath};

pub const INFO: Connector = Connector {
    id: "letterboxd",
    name: "Letterboxd",
    category: Category::Media,
    service: "letterboxd",
    brings: "Your diary, ratings, reviews, watchlist and lists.",
    steps: &[
        "On letterboxd.com open Settings → Data → Export your data.",
        "Download the .zip Letterboxd makes for you, and import it.",
    ],
    url: Some("https://letterboxd.com/settings/data/"),
    accepts: &["zip", "csv"],
    live: None,
    default_vault: "personal",
    unit: ("film", "films"),
};

type Row = HashMap<String, String>;

/// One film from any of the export's files.
struct Film {
    name: String,
    year: String,
    uri: String,
    /// When it was logged (YYYY-MM-DD).
    date: String,
    rating: String,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let username = export
        .matching(|n| archive::file_name(n) == "profile.csv" && kept(n))
        .first()
        .and_then(|n| export.read_text(n).ok())
        .and_then(|text| {
            let rows = csv_rows(&text);
            let column = rows.first()?.iter().position(|h| h.trim().eq_ignore_ascii_case("username"))?;
            rows.get(1)?.get(column).map(|u| u.trim().to_owned()).filter(|u| !u.is_empty())
        });
    let account = target.account(username);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("letterboxd {} {account}", target.vault);
    let mut report = Report::default();
    let mut recognised = false;

    // The diary: the date you watched each film, merged across imports.
    let mut diary = Ledger::new(format!("{key} diary"));
    for row in records(export, "diary.csv", &mut recognised)? {
        let Some(film) = film(&row) else { continue };
        let watched = field(&row, &["watched date"]).unwrap_or_else(|| film.date.clone());
        let Some(at) = local_day(&watched) else {
            continue;
        };
        let mut line = film_title(&film);
        if !film.rating.is_empty() {
            line.push_str(&format!(" · rated {}/5", film.rating));
        }
        if field(&row, &["rewatch"]).is_some_and(|r| r.eq_ignore_ascii_case("yes")) {
            line.push_str(" · rewatch");
        }
        if let Some(tags) = field(&row, &["tags"]) {
            line.push_str(&format!(" · tags: {}", one_line(&tags)));
        }
        // Each diary entry has its own address on Letterboxd, even for the same film twice.
        let id = if film.uri.is_empty() { format!("{watched}|{}|{}", film.name, film.year) } else { film.uri.clone() };
        diary.add_day(at.date_naive(), id, line);
    }
    diary.write(drive, &base.join("diary")?, "Diary", INFO.name, &mut report)?;

    let reviews = records(export, "reviews.csv", &mut recognised)?;
    if !reviews.is_empty() {
        let mut list: Vec<(String, String)> = reviews
            .iter()
            .filter_map(|row| {
                let film = film(row)?;
                let text = html_to_text(&field(row, &["review"])?);
                let watched = field(row, &["watched date"]).unwrap_or_else(|| film.date.clone());
                let mut about = vec![format!("watched {watched}")];
                if !film.rating.is_empty() {
                    about.push(format!("rated {}/5", film.rating));
                }
                if field(row, &["rewatch"]).is_some_and(|r| r.eq_ignore_ascii_case("yes")) {
                    about.push("rewatch".to_owned());
                }
                let heading = film_title(&film).replace("**", "");
                let section = format!("## {heading}\n\n{}\n\n{text}\n\n", about.join(" · "));
                Some((watched, section))
            })
            .collect();
        list.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let doc = Doc {
            fields: vec![("service", INFO.name.into()), ("reviews", list.len().into())],
            title: "Letterboxd reviews".into(),
            body: list.into_iter().map(|(_, s)| s).collect(),
        };
        put_doc(drive, &base.join("reviews.md")?, &doc, None, &mut report)?;
    }

    let mut ratings: Vec<Film> = records(export, "ratings.csv", &mut recognised)?.iter().filter_map(film).collect();
    if !ratings.is_empty() {
        let score = |f: &Film| f.rating.parse::<f64>().unwrap_or(0.0);
        ratings.sort_by(|a, b| score(b).total_cmp(&score(a)).then_with(|| a.name.cmp(&b.name)));
        let lines: Vec<String> =
            ratings.iter().map(|f| format!("- {} · rated {}/5", film_title(f), f.rating)).collect();
        write_list(drive, &base.join("ratings.md")?, "Letterboxd ratings", "films", &lines, &mut report)?;
    }

    // Everything you've marked as seen (by name: the date is when it was marked, often all at once).
    let mut watched: Vec<Film> = records(export, "watched.csv", &mut recognised)?.iter().filter_map(film).collect();
    if !watched.is_empty() {
        watched.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.year.cmp(&b.year)));
        let lines: Vec<String> = watched.iter().map(|f| format!("- {}", film_title(f))).collect();
        write_list(drive, &base.join("watched.md")?, "Films watched", "films", &lines, &mut report)?;
    }

    let mut watchlist: Vec<Film> = records(export, "watchlist.csv", &mut recognised)?.iter().filter_map(film).collect();
    if !watchlist.is_empty() {
        watchlist.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.name.cmp(&b.name)));
        let lines: Vec<String> = watchlist
            .iter()
            .map(|f| match f.date.as_str() {
                "" => format!("- {}", film_title(f)),
                date => format!("- {} · added {date}", film_title(f)),
            })
            .collect();
        write_list(drive, &base.join("watchlist.md")?, "Letterboxd watchlist", "films", &lines, &mut report)?;
    }

    let mut liked: Vec<Film> = Vec::new();
    for name in export.matching(|n| archive::file_name(n) == "films.csv" && parent_is(n, "likes")) {
        recognised = true;
        liked.extend(csv_records(&export.read_text(name)?, "Date").iter().filter_map(film));
    }
    if !liked.is_empty() {
        liked.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.name.cmp(&b.name)));
        let lines: Vec<String> = liked.iter().map(|f| format!("- {}", film_title(f))).collect();
        write_list(drive, &base.join("likes.md")?, "Liked films", "films", &lines, &mut report)?;
    }

    let mut lists: BTreeMap<String, Doc<'static>> = BTreeMap::new();
    for name in export.matching(|n| n.ends_with(".csv") && parent_is(n, "lists")) {
        recognised = true;
        let file = archive::file_name(name);
        let stem = file.get(..file.len().saturating_sub(4)).unwrap_or(file);
        let (title, doc) = list_doc(&export.read_text(name)?, stem);
        lists.insert(title, doc);
    }
    let stems = unique_stems(lists.keys().map(String::as_str));
    for (title, doc) in &lists {
        let stem = stems.get(title).cloned().unwrap_or_else(|| title.clone());
        put_doc(drive, &base.join("lists")?.join(&format!("{stem}.md"))?, doc, None, &mut report)?;
    }

    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a Letterboxd export: pick the .zip from Settings → Data → Export your data".into(),
        ));
    }
    Ok(report)
}

/// Files the export keeps for your account: at the top (or in `orphaned/`, for films Letterboxd
/// no longer has), never in `deleted/`, `lists/` or `likes/`.
fn kept(name: &str) -> bool {
    !["deleted", "lists", "likes"].iter().any(|folder| parent_is(name, folder))
}

fn parent_is(name: &str, folder: &str) -> bool {
    archive::file_name(archive::parent(name)).eq_ignore_ascii_case(folder)
}

/// Every row of the kept files called `file` (`diary.csv`, also `orphaned/diary.csv`…).
fn records(export: &Archive, file: &str, recognised: &mut bool) -> Result<Vec<Row>> {
    let mut rows = Vec::new();
    for name in export.matching(|n| archive::file_name(n) == file && kept(n)) {
        *recognised = true;
        rows.extend(csv_records(&export.read_text(name)?, "Date"));
    }
    Ok(rows)
}

/// The first of `keys` (lowercased headers) the row has a value for.
fn field(row: &Row, keys: &[&str]) -> Option<String> {
    keys.iter().filter_map(|k| row.get(*k)).map(|v| v.trim()).find(|v| !v.is_empty()).map(str::to_owned)
}

fn film(row: &Row) -> Option<Film> {
    Some(Film {
        name: one_line(&field(row, &["name"])?),
        year: field(row, &["year"]).unwrap_or_default(),
        uri: field(row, &["letterboxd uri", "url"]).unwrap_or_default(),
        date: field(row, &["date"]).unwrap_or_default(),
        rating: field(row, &["rating"]).unwrap_or_default(),
    })
}

/// "**[Free Solo](https://boxd.it/iEEq)** (2018)".
fn film_title(film: &Film) -> String {
    let mut title = format!("**{}**", link(&film.name, &film.uri));
    if !film.year.is_empty() {
        title.push_str(&format!(" ({})", film.year));
    }
    title
}

/// Midnight (local time) on a "2026-05-12" day: Letterboxd records the day, not the time.
fn local_day(text: &str) -> Option<chrono::DateTime<Local>> {
    let day = NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok()?;
    Local.from_local_datetime(&day.and_hms_opt(0, 0, 0)?).earliest()
}

fn write_list(
    drive: &Drive,
    path: &VPath,
    title: &str,
    count_name: &'static str,
    lines: &[String],
    report: &mut Report,
) -> Result<()> {
    let doc = Doc {
        fields: vec![("service", INFO.name.into()), (count_name, lines.len().into())],
        title: title.to_owned(),
        body: lines.join("\n"),
    };
    put_doc(drive, path, &doc, None, report)
}

/// A list export ("Letterboxd list export v7"): a line naming the format, the list's own row
/// (`Date,Name,Tags,URL,Description`), a blank line, then one row per film
/// (`Position,Name,Year,URL,Description`). Returns the list's name and its document.
fn list_doc(text: &str, fallback_name: &str) -> (String, Doc<'static>) {
    let rows = csv_rows(text);
    let is_header = |r: &Vec<String>, first: &str| r.first().is_some_and(|c| c.trim().eq_ignore_ascii_case(first));
    let lower = |r: &Vec<String>| r.iter().map(|h| h.trim().to_lowercase()).collect::<Vec<_>>();
    let mut name = fallback_name.to_owned();
    let mut about: HashMap<String, String> = HashMap::new();
    let mut films = Vec::new();
    if let Some(at) = rows.iter().position(|r| is_header(r, "Date")) {
        if let Some(row) = rows.get(at + 1) {
            about = lower(&rows[at]).into_iter().zip(row.iter().cloned()).collect();
        }
        if let Some(n) = field(&about, &["name"]) {
            name = one_line(&n);
        }
    }
    if let Some(at) = rows.iter().position(|r| is_header(r, "Position")) {
        let header = lower(&rows[at]);
        for row in &rows[at + 1..] {
            let item: Row = header.iter().cloned().zip(row.iter().cloned()).collect();
            let Some(film) = film(&item) else { continue };
            let mut line =
                format!("{}. {}", field(&item, &["position"]).unwrap_or_else(|| "-".into()), film_title(&film));
            if let Some(note) = field(&item, &["description"]) {
                line.push_str(&format!(" — {}", one_line(&html_to_text(&note))));
            }
            films.push(line);
        }
    }
    let mut body = String::new();
    if let Some(description) = field(&about, &["description"]) {
        body.push_str(&format!("{}\n\n", html_to_text(&description)));
    }
    body.push_str(&films.join("\n"));
    let doc = Doc {
        fields: vec![
            ("service", INFO.name.into()),
            ("list", name.clone().into()),
            ("films", films.len().into()),
            ("tags", field(&about, &["tags"]).unwrap_or_default().into()),
            ("url", field(&about, &["url"]).unwrap_or_default().into()),
        ],
        title: name.clone(),
        body,
    };
    (name, doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_export_reads_its_name_and_films_in_order() {
        let csv = "Letterboxd list export v7\r\nDate,Name,Tags,URL,Description\r\n2026-09-22,Batmen,,https://boxd.it/LSTb2,Every one\r\n\r\nPosition,Name,Year,URL,Description\r\n1,Batman,1989,https://boxd.it/2aIU,\r\n2,Batman,1943,https://boxd.it/47tQ,The serial\r\n";
        let (name, doc) = list_doc(csv, "batmen");
        assert_eq!(name, "Batmen");
        assert_eq!(
            doc.body,
            "Every one\n\n1. **[Batman](https://boxd.it/2aIU)** (1989)\n2. **[Batman](https://boxd.it/47tQ)** (1943) — The serial"
        );
    }

    #[test]
    fn deleted_entries_and_lists_are_not_history() {
        assert!(kept("diary.csv") && kept("letterboxd-alexm-2026/diary.csv") && kept("orphaned/diary.csv"));
        assert!(!kept("deleted/diary.csv") && !kept("lists/diary.csv"));
    }
}
