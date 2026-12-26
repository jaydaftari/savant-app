//! Samsung Health, from Settings → Download personal data: a folder
//! (`samsunghealth_<account>_<time>/`) of CSV files, one per kind of data
//! (`com.samsung.shealth.tracker.pedometer_day_summary.<time>.csv`…).
//!
//! ```text
//! /personal/samsung-health/alex/days/2026-05.md        steps, distance, energy, sleep, heart, weight
//! /personal/samsung-health/alex/workouts/2026-05.md    every exercise
//! ```
//!
//! Each CSV starts with a line about itself, then the column names; times are UTC with the offset
//! in its own column (`UTC+0330`), so a day is the day where you were. Daily totals come once per
//! device plus once for all devices together (device `VfS0qUERdZ`), which is preferred.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, Utc};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::health::{self, BySource, Day, Workout};
use crate::ingest::money::{Row, field, table};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "samsung-health",
    name: "Samsung Health",
    category: Category::Health,
    service: "samsung-health",
    brings: "Steps, distance, sleep, heart rate and weight by day, and every exercise.",
    steps: &[
        "In Samsung Health tap ⋮ → Settings → Download personal data → Download, and confirm with your Samsung account.",
        "It saves a samsunghealth_… folder under Download/Samsung Health on the phone. Copy that folder to this computer and import it.",
    ],
    url: None,
    accepts: &["zip"],
    live: None,
    default_vault: "personal",
    unit: ("day", "days"),
};

/// The device that stands for all of them in daily totals.
const ALL_DEVICES: &str = "VfS0qUERdZ";

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    // The CSVs by the kind of data they hold.
    let mut files: HashMap<String, Vec<&str>> = HashMap::new();
    let mut account = None;
    for name in export.names() {
        let file = archive::file_name(name);
        let Some(stem) = file.strip_suffix(".csv") else { continue };
        let Some((kind, digits)) = stem.rsplit_once('.') else { continue };
        if kind.starts_with("com.samsung.") && digits.bytes().all(|b| b.is_ascii_digit()) && !digits.is_empty() {
            files.entry(kind.to_owned()).or_default().push(name);
            account = account.or_else(|| account_in(archive::parent(name)));
        }
    }
    if files.is_empty() {
        return Err(Error::Import(
            "this doesn't look like a Samsung Health export: pick the samsunghealth_… folder from Settings → Download personal data".into(),
        ));
    }
    let rows = |kind: &str, needed: &[&str]| -> Result<Vec<Row>> {
        let mut all = Vec::new();
        for name in files.get(kind).into_iter().flatten() {
            all.extend(table(&export.read_text(name)?, needed));
        }
        Ok(all)
    };

    let mut days: BTreeMap<NaiveDate, Day> = BTreeMap::new();
    // Daily step totals: all devices together where there is that, else the device that counted most.
    let mut combined: BTreeMap<NaiveDate, Day> = BTreeMap::new();
    let mut by_device = BySource::default();
    for row in rows("com.samsung.shealth.tracker.pedometer_day_summary", &["day_time", "step_count"])? {
        let Some(day) = field(&row, &["day_time"]).and_then(day_of) else { continue };
        let device = field(&row, &["deviceuuid"]).unwrap_or_default();
        let d = if device == ALL_DEVICES { combined.entry(day).or_default() } else { by_device.day(day, device) };
        d.steps = d.steps.max(number(&row, "step_count"));
        d.distance_m = d.distance_m.max(number(&row, "distance"));
        d.active_kcal = d.active_kcal.max(number(&row, "calorie"));
    }
    let mut devices: BTreeMap<NaiveDate, Day> = BTreeMap::new();
    by_device.merge_into(&mut devices);
    for (day, d) in devices {
        let into = days.entry(day).or_default();
        let c = combined.get(&day);
        into.steps = c.map_or(d.steps, |c| c.steps);
        into.distance_m = c.map_or(d.distance_m, |c| c.distance_m);
        into.active_kcal = c.map_or(d.active_kcal, |c| c.active_kcal);
    }
    for (day, c) in combined {
        let into = days.entry(day).or_default();
        into.steps = c.steps;
        into.distance_m = c.distance_m;
        into.active_kcal = c.active_kcal;
    }

    let prefixed = |row: &Row, kind: &str, name: &str| -> Option<String> {
        field(row, &[&format!("com.samsung.health.{kind}.{name}"), name]).map(str::to_owned)
    };
    for row in rows("com.samsung.shealth.sleep", &["com.samsung.health.sleep.end_time"])? {
        let offset = prefixed(&row, "sleep", "time_offset");
        let start = prefixed(&row, "sleep", "start_time").and_then(|t| utc(&t));
        let Some(end) = prefixed(&row, "sleep", "end_time").and_then(|t| utc(&t)) else { continue };
        let minutes = field(&row, &["sleep_duration"])
            .and_then(|m| m.parse::<f64>().ok())
            .filter(|m| *m > 0.0)
            .or_else(|| start.map(|s| (end - s).num_seconds() as f64 / 60.0))
            .unwrap_or(0.0);
        // On the day you woke up, where you were.
        days.entry(local_day(end, offset.as_deref())).or_default().asleep_min += minutes.max(0.0);
    }
    for row in rows("com.samsung.shealth.tracker.heart_rate", &["com.samsung.health.heart_rate.heart_rate"])? {
        let offset = prefixed(&row, "heart_rate", "time_offset");
        let (Some(at), Some(bpm)) = (
            prefixed(&row, "heart_rate", "start_time").and_then(|t| utc(&t)),
            prefixed(&row, "heart_rate", "heart_rate").and_then(|b| b.parse::<f64>().ok()),
        ) else {
            continue;
        };
        days.entry(local_day(at, offset.as_deref())).or_default().add_heart(bpm);
    }
    for row in rows("com.samsung.health.weight", &["weight"])? {
        let offset = prefixed(&row, "weight", "time_offset");
        let (Some(at), Some(kg)) = (
            prefixed(&row, "weight", "start_time").and_then(|t| utc(&t)),
            field(&row, &["weight"]).and_then(|w| w.parse::<f64>().ok()).filter(|w| *w > 0.0),
        ) else {
            continue;
        };
        days.entry(local_day(at, offset.as_deref())).or_default().weight_kg = Some(kg);
    }

    let mut workouts = Vec::new();
    for row in rows("com.samsung.shealth.exercise", &["com.samsung.health.exercise.start_time"])? {
        let Some(at) = prefixed(&row, "exercise", "start_time").and_then(|t| utc(&t)) else { continue };
        let value =
            |name: &str| prefixed(&row, "exercise", name).and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0);
        let code = prefixed(&row, "exercise", "exercise_type").and_then(|c| c.parse::<u32>().ok()).unwrap_or(0);
        let title =
            field(&row, &["title"]).or_else(|| field(&row, &["com.samsung.health.exercise.exercise_custom_type"]));
        workouts.push(Workout {
            at: Some(at),
            kind: exercise_name(code).map_or_else(|| title.unwrap_or("Exercise").to_owned(), str::to_owned),
            name: title.map(str::to_owned),
            duration_s: value("duration").map(|ms| ms / 1000.0),
            distance_m: value("distance"),
            kcal: value("calorie").or_else(|| field(&row, &["total_calorie"]).and_then(|c| c.parse().ok())),
            elevation_m: value("altitude_gain"),
            average_hr: value("mean_heart_rate"),
            note: None,
            id: prefixed(&row, "exercise", "datauuid"),
        });
    }

    let account = target.account(account);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    let key = format!("samsung-health {} {account}", target.vault);
    health::write(drive, &base, &key, INFO.name, &days, &workouts, &mut report)?;
    Ok(report)
}

fn number(row: &Row, name: &str) -> f64 {
    field(row, &[name]).and_then(|v| v.parse().ok()).unwrap_or(0.0)
}

/// "samsunghealth_alex.m_20260516123456" → "alex.m".
fn account_in(folder: &str) -> Option<String> {
    let folder = folder.rsplit('/').next()?;
    let rest = folder.strip_prefix("samsunghealth_")?;
    let (account, digits) = rest.rsplit_once('_')?;
    (digits.bytes().all(|b| b.is_ascii_digit()) && !account.is_empty()).then(|| account.to_owned())
}

/// A daily total's day: epoch milliseconds (the day at UTC midnight) or "2026-02-09 00:00:00.000".
fn day_of(text: &str) -> Option<NaiveDate> {
    match text.parse::<i64>() {
        Ok(ms) => DateTime::from_timestamp_millis(ms).map(|t| t.date_naive()),
        Err(_) => NaiveDate::parse_from_str(text.get(..10)?, "%Y-%m-%d").ok(),
    }
}

/// "2026-02-09 22:04:00.000" (UTC).
fn utc(text: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%d %H:%M:%S%.f").ok().map(|t| t.and_utc())
}

/// The day at `at` where you were: "UTC+0330", "UTC-0500".
fn local_day(at: DateTime<Utc>, offset: Option<&str>) -> NaiveDate {
    let offset = offset.and_then(|o| {
        let o = o.trim().strip_prefix("UTC")?;
        let (sign, digits) = o.split_at(1);
        let hours: i32 = digits.get(..2)?.parse().ok()?;
        let minutes: i32 = digits.get(2..4).unwrap_or("0").parse().ok()?;
        let seconds = (hours * 3600 + minutes * 60) * if sign == "-" { -1 } else { 1 };
        FixedOffset::east_opt(seconds)
    });
    match offset {
        Some(offset) => at.with_timezone(&offset).date_naive(),
        None => at.with_timezone(&chrono::Local).date_naive(),
    }
}

/// Samsung's exercise codes for the common kinds.
fn exercise_name(code: u32) -> Option<&'static str> {
    Some(match code {
        1001 => "Walking",
        1002 => "Running",
        11007 => "Cycling",
        13001 => "Hiking",
        14001 => "Swimming",
        15005 => "Treadmill",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_offsets_and_accounts_read_right() {
        assert_eq!(day_of("1770595200000"), NaiveDate::from_ymd_opt(2026, 2, 9));
        assert_eq!(day_of("2026-02-09 00:00:00.000"), NaiveDate::from_ymd_opt(2026, 2, 9));
        let late = utc("2026-02-09 22:04:00.000").unwrap_or_default();
        assert_eq!(local_day(late, Some("UTC+0330")), NaiveDate::from_ymd_opt(2026, 2, 10).unwrap_or_default());
        assert_eq!(local_day(late, Some("UTC-0500")), NaiveDate::from_ymd_opt(2026, 2, 9).unwrap_or_default());
        assert_eq!(account_in("Download/samsunghealth_alex.m_20260516123456").as_deref(), Some("alex.m"));
    }
}
