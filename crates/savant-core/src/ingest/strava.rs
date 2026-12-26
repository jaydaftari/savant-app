//! Strava, from the account archive (Settings → My Account → Download or Delete Your Account →
//! Request your archive, `export_<id>.zip`), read from its `activities.csv`:
//!
//! ```text
//! /personal/strava/alex@example.com/workouts/2026-05.md
//!
//! - 07:01 · **Run** · 13.44 km · 1 h 11 min · 120 m climbed · average heart rate 148 · Morning run
//! ```
//!
//! The file has two of several columns: the first "Distance" is for show (kilometres, or metres
//! for a swim, in the account's number format), the second is metres; the first "Elapsed Time" is
//! whole seconds, the second exact. The second ones are used. Column names, dates ("Sep 20, 2026,
//! 2:12:12 PM", "18 mai 2026, 05:35:05") and activity types follow the account's language, and
//! the date is the start in UTC. Names are known in English; other languages are read by position,
//! which is the same in every language.

use std::collections::HashMap;
use std::sync::LazyLock;

use chrono::{DateTime, NaiveDateTime, Utc};
use regex::Regex;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::dates::activity_time;
use crate::ingest::doc::{csv_rows, one_line};
use crate::ingest::health::{self, Workout};
use crate::ingest::money::{parse_amount, table};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "strava",
    name: "Strava",
    category: Category::Health,
    service: "strava",
    brings: "Every activity: runs, rides, swims and workouts, with distance, time, climb and heart rate.",
    steps: &[
        "On strava.com open Settings → My Account → Download or Delete Your Account → Get Started, and choose Request Your Archive.",
        "Strava emails a link to export_….zip (it can take a few hours). Download it and import it.",
    ],
    url: Some("https://www.strava.com/athlete/delete_your_account"),
    accepts: &["zip", "csv"],
    live: None,
    default_vault: "personal",
    unit: ("activity", "activities"),
};

/// Where each column is in every language: (English name, which of that name, position).
const COLUMNS: &[(&str, usize, usize)] = &[
    ("Activity ID", 1, 0),
    ("Activity Date", 1, 1),
    ("Activity Name", 1, 2),
    ("Activity Type", 1, 3),
    ("Activity Description", 1, 4),
    ("Elapsed Time", 1, 5),
    ("Distance", 1, 6),
    ("Elapsed Time", 2, 15),
    ("Moving Time", 1, 16),
    ("Distance", 2, 17),
    ("Elevation Gain", 1, 20),
    ("Average Heart Rate", 1, 31),
    ("Calories", 1, 34),
];

/// "[strava://athletes/123/4]Sam" in a description → "Sam".
static MENTION: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\[strava://[^\]]*\]").ok());

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let Some(name) = export.matching(|n| archive::file_name(n) == "activities.csv").into_iter().next() else {
        return Err(Error::Import(
            "this doesn't look like a Strava archive: pick the export_….zip from Request Your Archive (it has activities.csv)".into(),
        ));
    };
    let rows = csv_rows(&export.read_text(name)?.replace('\0', ""));
    let Some(header) = rows.first() else {
        return Err(Error::Import("activities.csv is empty".into()));
    };
    let index = column_index(header);
    let get = |row: &[String], name: &str, which: usize| -> Option<String> {
        let at = *index.get(&(name, which))?;
        row.get(at).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
    };
    let number = |row: &[String], name: &str, which: usize| -> Option<f64> {
        get(row, name, which).and_then(|v| v.parse::<f64>().ok().or_else(|| parse_amount(&v).map(|(n, _)| n)))
    };

    let mut workouts = Vec::new();
    let mut skipped = 0;
    for row in rows.iter().skip(1) {
        let Some(at) = get(row, "Activity Date", 1).and_then(|d| utc(&d)) else {
            skipped += 1;
            continue;
        };
        let kind = get(row, "Activity Type", 1).unwrap_or_else(|| "Activity".into());
        // Metres; the shown distance only when there's no exact one (kilometres, or metres for a swim).
        let distance_m = number(row, "Distance", 2).or_else(|| {
            let shown = number(row, "Distance", 1)?;
            Some(if kind.to_lowercase().contains("swim") { shown } else { shown * 1000.0 })
        });
        let duration_s = number(row, "Moving Time", 1)
            .filter(|s| *s > 0.0)
            .or_else(|| number(row, "Elapsed Time", 2))
            .or_else(|| number(row, "Elapsed Time", 1));
        let note = get(row, "Activity Description", 1).map(|d| match MENTION.as_ref() {
            Some(re) => re.replace_all(&d, "").into_owned(),
            None => d,
        });
        workouts.push(Workout {
            at: Some(at),
            kind: one_line(&kind),
            name: get(row, "Activity Name", 1),
            duration_s,
            distance_m,
            kcal: number(row, "Calories", 1),
            elevation_m: number(row, "Elevation Gain", 1),
            average_hr: number(row, "Average Heart Rate", 1),
            note,
            id: get(row, "Activity ID", 1).map(|id| format!("strava {id}")),
        });
    }
    let email = export
        .matching(|n| archive::file_name(n) == "profile.csv")
        .first()
        .and_then(|n| export.read_text(n).ok())
        .and_then(|text| table(&text, &["email address"]).first().and_then(|r| r.get("email address").cloned()))
        .filter(|e| e.contains('@'));
    let account = target.account(email);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    let key = format!("strava {} {account}", target.vault);
    health::write(drive, &base, &key, INFO.name, &Default::default(), &workouts, &mut report)?;
    if skipped > 0 {
        report.warnings.push(format!("{skipped} activities without a readable date were skipped"));
    }
    Ok(report)
}

/// (English name, which of that name) → position. English headers are read by name; others by
/// the positions every language shares.
fn column_index(header: &[String]) -> HashMap<(&'static str, usize), usize> {
    let english = header.first().is_some_and(|h| h.trim().eq_ignore_ascii_case("Activity ID"));
    let mut index = HashMap::new();
    if english {
        let mut seen: HashMap<String, usize> = HashMap::new();
        for (at, name) in header.iter().enumerate() {
            let name = name.trim().to_owned();
            let which = {
                let n = seen.entry(name.clone()).or_insert(0);
                *n += 1;
                *n
            };
            if let Some((known, which, _)) = COLUMNS.iter().find(|(c, w, _)| *c == name && *w == which) {
                index.insert((*known, *which), at);
            }
        }
    } else {
        for (name, which, at) in COLUMNS {
            if *at < header.len() {
                index.insert((*name, *which), *at);
            }
        }
    }
    index
}

/// The start, in UTC, in the account's language: "Sep 20, 2026, 2:12:12 PM", "24 Dec 2021,
/// 14:11:29", "18 mai 2026, 05:35:05".
fn utc(text: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(text.trim(), "%b %d, %Y, %I:%M:%S %p")
        .map(|t| t.and_utc())
        .ok()
        .or_else(|| activity_time(&format!("{} UTC", text.trim())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_read_in_the_accounts_language_as_utc() {
        assert_eq!(utc("Sep 20, 2026, 2:12:12 PM").map(|t| t.to_rfc3339()), Some("2026-09-20T14:12:12+00:00".into()));
        assert_eq!(utc("24 Dec 2021, 14:11:29").map(|t| t.to_rfc3339()), Some("2021-12-24T14:11:29+00:00".into()));
        assert_eq!(utc("18 mai 2026, 05:35:05").map(|t| t.to_rfc3339()), Some("2026-05-18T05:35:05+00:00".into()));
    }
}
