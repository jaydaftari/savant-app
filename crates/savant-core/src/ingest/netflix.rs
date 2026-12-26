//! Netflix, from either of its downloads:
//!
//! ```text
//! /personal/netflix/alex@gmail.com/viewing/Alex/2026-05.md    the account download, per profile
//! /personal/netflix/me/viewing/2026-05.md                     one profile's NetflixViewingHistory.csv
//! ```
//!
//! A profile's "Download all" (`NetflixViewingHistory.csv`: title and day, written the way the
//! account's country writes dates) or the account's personal information download
//! (`CONTENT_INTERACTION/ViewingActivity.csv`: every profile, start time in UTC, how long). Viewing
//! merges across imports. Trailers and previews, and views you hid from your history, are left out.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::dates::{date_order, parse_day};
use crate::ingest::doc::{csv_records, csv_rows, one_line, unique_stems};
use crate::ingest::ledger::Ledger;
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result, naming};

pub const INFO: Connector = Connector {
    id: "netflix",
    name: "Netflix",
    category: Category::Media,
    service: "netflix",
    brings: "What you watched, and when.",
    steps: &[
        "On netflix.com open Account → Profiles → your profile → Viewing activity, and choose Download all at the bottom.",
        "For every profile at once, with times, ask for your data at netflix.com/account/getmyinfo instead.",
        "Import NetflixViewingHistory.csv, or download the .zip Netflix emails you and import it.",
    ],
    url: Some("https://www.netflix.com/viewingactivity"),
    accepts: &["csv", "zip"],
    live: None,
    default_vault: "personal",
    unit: ("title", "titles"),
};

type Row = HashMap<String, String>;

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let email = export
        .matching(|n| archive::file_name(n) == "accountdetails.csv")
        .first()
        .and_then(|n| export.read_text(n).ok())
        .and_then(|text| {
            let rows = csv_rows(&text);
            let column = rows.first()?.iter().position(|h| h.trim().eq_ignore_ascii_case("email address"))?;
            rows.get(1)?.get(column).map(|e| e.trim().to_owned()).filter(|e| e.contains('@'))
        });
    let account = target.account(email);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("netflix {} {account}", target.vault);
    let mut report = Report::default();
    let mut recognised = false;

    // The account download: every profile, to the second.
    let mut profiles: BTreeMap<String, Ledger> = BTreeMap::new();
    let mut skipped = 0;
    for name in export.matching(|n| archive::file_name(n) == "viewingactivity.csv") {
        recognised = true;
        let text = export.read_text(name)?;
        let rows = csv_records(&text, "Profile Name");
        // Netflix writes the column names in the account's language; only English ones are known.
        if rows.is_empty() && text.lines().nth(1).is_some() {
            report.warnings.push(format!("{name}: its column names aren't the English ones, so nothing was read"));
        }
        for row in rows {
            if is_extra(&row) {
                continue;
            }
            let (Some(title), Some(at)) =
                (field(&row, &["title"]), field(&row, &["start time"]).as_deref().and_then(parse_utc))
            else {
                skipped += 1;
                continue;
            };
            let profile = field(&row, &["profile name"]).unwrap_or_else(|| "Unknown profile".into());
            let title = one_line(&title);
            let mut line = format!("**{title}**");
            if let Some(length) = field(&row, &["duration"]).as_deref().and_then(duration) {
                line.push_str(&format!(" ({length})"));
            }
            let ledger =
                profiles.entry(profile.clone()).or_insert_with(|| Ledger::new(format!("{key} profile {profile}")));
            ledger.add(at, format!("{}|{title}", at.timestamp()), line);
        }
    }
    // One folder per profile, unique the way disks compare names, and never one a month's document
    // could be mistaken for ("2026-05.md").
    let stems = unique_stems(profiles.keys().map(String::as_str));
    for (profile, ledger) in profiles {
        let mut stem = stems.get(&profile).cloned().unwrap_or_else(|| naming::sanitize(&profile, 120));
        let looks_like_month =
            stem.len() >= 7 && stem.as_bytes()[4] == b'-' && stem[..4].bytes().all(|b| b.is_ascii_digit());
        if looks_like_month {
            stem = format!("Profile {stem}");
        }
        let folder = base.join("viewing")?.join(&stem)?;
        ledger.write(drive, &folder, &format!("Viewing activity ({profile})"), INFO.name, &mut report)?;
    }

    // One profile's "Download all": a title and the day.
    let mut viewing = Ledger::new(format!("{key} viewing"));
    for name in export.matching(|n| {
        let file = archive::file_name(n);
        file.starts_with("netflixviewinghistory") && file.ends_with(".csv")
    }) {
        recognised = true;
        let rows = csv_rows(&export.read_text(name)?);
        let order = date_order(rows.iter().filter_map(|r| r.get(1).map(String::as_str)));
        for (i, row) in rows.iter().enumerate() {
            let title = row.first().map(|t| one_line(t)).unwrap_or_default();
            let day = row.get(1).and_then(|d| parse_day(d, order));
            match (title.is_empty(), day.and_then(local_midnight)) {
                (false, Some(at)) => {
                    viewing.add_day(at.date_naive(), format!("{}|{title}", at.date_naive()), format!("**{title}**"));
                }
                // The first row is the header ("Title,Date").
                _ if i == 0 => {}
                _ => skipped += 1,
            }
        }
    }
    viewing.write(drive, &base.join("viewing")?, "Viewing activity", INFO.name, &mut report)?;

    if skipped > 0 {
        report.warnings.push(format!("{skipped} views without a title or a readable date were skipped"));
    }
    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a Netflix export: pick NetflixViewingHistory.csv from Viewing activity, or the .zip of your account data"
                .into(),
        ));
    }
    Ok(report)
}

/// The first of `keys` (lowercased headers) the row has a value for.
fn field(row: &Row, keys: &[&str]) -> Option<String> {
    keys.iter().filter_map(|k| row.get(*k)).map(|v| v.trim()).find(|v| !v.is_empty()).map(str::to_owned)
}

/// Trailers, previews and recaps ("Supplemental Video Type", "N/A" for none), and views you hid
/// from your viewing history, aren't things you watched.
fn is_extra(row: &Row) -> bool {
    let extra = field(row, &["supplemental video type"]).is_some_and(|t| !t.eq_ignore_ascii_case("n/a"));
    let hidden = field(row, &["attributes"]).is_some_and(|a| a.to_lowercase().contains("view was hidden"));
    extra || hidden
}

/// "2026-05-12 16:14:31" (UTC).
fn parse_utc(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim().trim_end_matches(" UTC");
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M"))
        .map(|t| t.and_utc())
        .ok()
        .or_else(|| DateTime::parse_from_rfc3339(text).ok().map(|t| t.with_timezone(&Utc)))
}

/// "00:42:10" → "42 min", "01:16:56" → "1 h 17 min". Nothing for under a minute's worth of zeros.
fn duration(text: &str) -> Option<String> {
    let parts: Vec<u64> = text.trim().split(':').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let [h, m, s] = parts[..] else { return None };
    let minutes = h.checked_mul(60)?.checked_add(m)?.checked_add(u64::from(s >= 30))?;
    match minutes {
        0 if s > 0 => Some(format!("{s} s")),
        0 => None,
        m if m < 60 => Some(format!("{m} min")),
        m => Some(format!("{} h {} min", m / 60, m % 60)),
    }
}

/// The history file gives the day only: it's filed at midnight, local time.
fn local_midnight(day: NaiveDate) -> Option<DateTime<Local>> {
    Local.from_local_datetime(&day.and_hms_opt(0, 0, 0)?).earliest()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ingest::dates::Order;

    #[test]
    fn dates_are_read_in_the_order_the_file_uses() {
        let us = ["5/12/26", "5/13/26"];
        assert_eq!(date_order(us.iter().copied()), Order::MonthDayYear);
        assert_eq!(parse_day("5/12/26", Order::MonthDayYear), NaiveDate::from_ymd_opt(2026, 5, 12));
        let uk = ["01/05/2026", "13/05/2026"];
        assert_eq!(date_order(uk.iter().copied()), Order::DayMonthYear);
        assert_eq!(parse_day("01/05/2026", Order::DayMonthYear), NaiveDate::from_ymd_opt(2026, 5, 1));
        assert_eq!(date_order(["12.05.26"].iter().copied()), Order::DayMonthYear);
        assert_eq!(date_order(["4/25/26", "5/1/26"].iter().copied()), Order::MonthDayYear);
        assert_eq!(date_order(["2026/05/12"].iter().copied()), Order::YearMonthDay);
        // Ambiguous with four-digit years: day first, as most countries write it.
        assert_eq!(date_order(["03/04/2026"].iter().copied()), Order::DayMonthYear);
    }

    #[test]
    fn trailers_and_hidden_views_are_left_out() {
        let row = |kind: &str, attributes: &str| -> Row {
            [("supplemental video type", kind), ("attributes", attributes)]
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        assert!(is_extra(&row("TRAILER", "")) && is_extra(&row("HOOK", "")));
        assert!(is_extra(&row("", "View was hidden; ")));
        assert!(!is_extra(&row("N/A", "Autoplayed: user action: None; ")) && !is_extra(&row("", "")));
        assert_eq!(duration("01:16:56").as_deref(), Some("1 h 17 min"));
        assert_eq!(duration("00:00:05").as_deref(), Some("5 s"));
    }
}
