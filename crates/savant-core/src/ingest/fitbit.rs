//! Fitbit, now Google Health, from Google Takeout ("Google Health", formerly "Fitbit"), on its own
//! or as part of a full Takeout:
//!
//! ```text
//! /personal/fitbit/alex@gmail.com/days/2026-05.md        steps, distance, active minutes, floors, sleep, heart, weight
//! /personal/fitbit/alex@gmail.com/workouts/2026-05.md    every exercise
//! ```
//!
//! Read from `Physical Activity_GoogleData/` (`steps_<date>.csv`, `heart_rate_…`, metric, UTC),
//! `Health Fitness Data_GoogleData/` (`UserSleeps_….csv`, `UserExercises_….csv`, UTC with the
//! offset beside), or, for older exports, `Global Export Data/` (`steps-<date>.json`,
//! `sleep-…`, `exercise-…`). Both cover the same things, so for each the newer files are used when
//! there are any. A day takes the most any one source (tracker, phone) counted. Days after the
//! export (older files pad their last month) are left out.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, FixedOffset, Local, NaiveDate, NaiveDateTime, Utc};
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::health::{self, BySource, Day, Workout};
use crate::ingest::money::{Row, field, table};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "fitbit",
    name: "Fitbit (Google Health)",
    category: Category::Health,
    service: "fitbit",
    brings: "Steps, distance, active minutes, sleep, heart rate and weight by day, and every exercise.",
    steps: &[
        "Go to takeout.google.com, choose Google Health (called Fitbit before 2026), and download it.",
        "Download every part into one folder, and import that folder (or the .zip if there's only one part).",
    ],
    url: Some("https://takeout.google.com/"),
    accepts: &["zip"],
    live: None,
    default_vault: "personal",
    unit: ("day", "days"),
};

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let named = |prefix: &str, ext: &str| -> Vec<&str> {
        export.matching(|n| {
            let file = archive::file_name(n);
            file.starts_with(prefix) && file.ends_with(ext) && n.contains("googledata")
        })
    };
    let legacy = |prefix: &str| -> Vec<&str> {
        export.matching(|n| {
            let file = archive::file_name(n);
            file.starts_with(prefix) && file.ends_with(".json") && n.contains("global export data")
        })
    };
    let today = Local::now().date_naive();
    let mut sources = BySource::default();
    let mut days: BTreeMap<NaiveDate, Day> = BTreeMap::new();
    let mut workouts: Vec<Workout> = Vec::new();
    let mut found = false;

    // Steps, distance, active minutes, floors, heart rate.
    let steps_csv = named("steps_", ".csv");
    found |= !steps_csv.is_empty();
    for (prefix, columns) in [
        ("steps_", &["steps"][..]),
        ("distance_", &["distance"]),
        ("active_minutes_", &["moderate", "very"]),
        ("floors_", &["floors"]),
        ("heart_rate_", &["beats per minute"]),
    ] {
        for name in named(prefix, ".csv") {
            // heart_rate_variability_…, heart_rate_zone…: other measures.
            if prefix == "heart_rate_"
                && !archive::file_name(name).trim_start_matches("heart_rate_").starts_with(char::is_numeric)
            {
                continue;
            }
            for row in table(&export.read_text(name)?, &["timestamp"]) {
                let Some(at) = field(&row, &["timestamp"]).and_then(rfc3339) else { continue };
                let day = at.with_timezone(&Local).date_naive();
                let source = field(&row, &["data source"]).unwrap_or_default().to_owned();
                let value = |c: &str| field(&row, &[c]).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
                let d = sources.day(day, &source);
                match prefix {
                    "steps_" => d.steps += value("steps"),
                    "distance_" => d.distance_m += value("distance"),
                    "active_minutes_" => d.exercise_min += value("moderate") + value("very"),
                    "floors_" => d.floors += value("floors"),
                    _ => d.add_heart(value(columns[0])),
                }
            }
        }
    }
    for name in named("daily_resting_heart_rate", ".csv") {
        for row in table(&export.read_text(name)?, &["timestamp", "beats per minute"]) {
            let (Some(day), Some(bpm)) = (
                field(&row, &["timestamp"]).and_then(calendar_day),
                field(&row, &["beats per minute"]).and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0),
            ) else {
                continue;
            };
            days.entry(day).or_default().resting_hr = Some(bpm);
        }
    }
    for name in named("weight", ".csv") {
        for row in table(&export.read_text(name)?, &["timestamp", "weight grams"]) {
            let (Some(at), Some(grams)) = (
                field(&row, &["timestamp"]).and_then(rfc3339),
                field(&row, &["weight grams"]).and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0),
            ) else {
                continue;
            };
            days.entry(at.with_timezone(&Local).date_naive()).or_default().weight_kg = Some(grams / 1000.0);
        }
    }

    // Sleep and exercises, newer files.
    let sleeps = named("usersleeps", ".csv");
    for name in &sleeps {
        found = true;
        for row in table(&export.read_text(name)?, &["sleep_end", "minutes_asleep"]) {
            let Some(end) = field(&row, &["sleep_end"]).and_then(with_offset) else { continue };
            let offset = field(&row, &["end_utc_offset"]).and_then(offset_of);
            let day =
                offset.map_or_else(|| end.with_timezone(&Local).date_naive(), |o| end.with_timezone(&o).date_naive());
            let minutes = field(&row, &["minutes_asleep"]).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
            days.entry(day).or_default().asleep_min += minutes;
        }
    }
    let exercises = named("userexercises", ".csv");
    for name in &exercises {
        found = true;
        for row in table(&export.read_text(name)?, &["exercise_id", "exercise_start"]) {
            workouts.extend(exercise_row(&row));
        }
    }

    // Older exports: Global Export Data.
    let mut seen_logs: HashSet<String> = HashSet::new();
    if steps_csv.is_empty() {
        for (prefix, measure) in [("steps-", "steps"), ("heart_rate-", "heart")] {
            for name in legacy(prefix) {
                found = true;
                let Ok(Value::Array(items)) = export.read_json(name) else { continue };
                for item in items {
                    let Some(at) = item.get("dateTime").and_then(Value::as_str).and_then(legacy_time) else { continue };
                    let day = at.with_timezone(&Local).date_naive();
                    let d = sources.day(day, "Fitbit");
                    match measure {
                        "steps" => d.steps += number(item.get("value")),
                        _ => d.add_heart(number(item.get("value").and_then(|v| v.get("bpm")))),
                    }
                }
            }
        }
        for name in legacy("resting_heart_rate-") {
            let Ok(Value::Array(items)) = export.read_json(name) else { continue };
            for item in items {
                let value = item.get("value");
                let day = value
                    .and_then(|v| v.get("date"))
                    .and_then(Value::as_str)
                    .and_then(|d| NaiveDate::parse_from_str(d, "%m/%d/%y").ok());
                let bpm = number(value.and_then(|v| v.get("value")));
                if let (Some(day), true) = (day, bpm > 0.0) {
                    days.entry(day).or_default().resting_hr = Some(bpm.round());
                }
            }
        }
    }
    if sleeps.is_empty() {
        for name in legacy("sleep-") {
            found = true;
            let Ok(Value::Array(items)) = export.read_json(name) else { continue };
            for item in items {
                let id = item.get("logId").map(ToString::to_string).unwrap_or_default();
                let day = item
                    .get("dateOfSleep")
                    .and_then(Value::as_str)
                    .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
                // Sleep logs repeat across the 30-day files.
                if let Some(day) = day.filter(|_| seen_logs.insert(format!("sleep {id}"))) {
                    days.entry(day).or_default().asleep_min += number(item.get("minutesAsleep"));
                }
            }
        }
    }
    if exercises.is_empty() {
        for name in legacy("exercise-") {
            found = true;
            let Ok(Value::Array(items)) = export.read_json(name) else { continue };
            for item in items {
                let id = item.get("logId").map(ToString::to_string).unwrap_or_default();
                if !seen_logs.insert(format!("exercise {id}")) {
                    continue;
                }
                let distance_m = item.get("distance").and_then(Value::as_f64).map(|d| {
                    match item.get("distanceUnit").and_then(Value::as_str).unwrap_or("Kilometer") {
                        "Mile" => d * 1609.344,
                        "Meter" => d,
                        _ => d * 1000.0,
                    }
                });
                workouts.push(Workout {
                    at: item.get("startTime").and_then(Value::as_str).and_then(legacy_time),
                    kind: item.get("activityName").and_then(Value::as_str).unwrap_or("Exercise").to_owned(),
                    duration_s: item.get("duration").and_then(Value::as_f64).map(|ms| ms / 1000.0),
                    distance_m: distance_m.filter(|d| *d > 0.0),
                    kcal: item.get("calories").and_then(Value::as_f64),
                    average_hr: item.get("averageHeartRate").and_then(Value::as_f64),
                    id: Some(format!("fitbit {id}")),
                    ..Workout::default()
                });
            }
        }
    }

    if !found {
        return Err(Error::Import(
            "this doesn't look like Google Health (Fitbit) data: choose Google Health on takeout.google.com and pick the .zip".into(),
        ));
    }
    sources.merge_into(&mut days);
    days.retain(|day, _| *day <= today);
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    let key = format!("fitbit {} {account}", target.vault);
    health::write(drive, &base, &key, "Fitbit", &days, &workouts, &mut report)?;
    Ok(report)
}

fn exercise_row(row: &Row) -> Option<Workout> {
    let at = field(row, &["exercise_start"]).and_then(with_offset)?;
    let end = field(row, &["exercise_end"]).and_then(with_offset);
    let value = |names: &[&str]| field(row, names).and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0);
    Some(Workout {
        at: Some(at),
        kind: field(row, &["activity_name"]).unwrap_or("Exercise").to_owned(),
        duration_s: end.map(|e| (e - at).num_seconds() as f64).filter(|s| *s > 0.0),
        distance_m: value(&["tracker_total_distance_mm", "manually_logged_total_distance_mm"]).map(|mm| mm / 1000.0),
        kcal: value(&["tracker_total_calories", "manually_logged_total_calories"]),
        average_hr: value(&["tracker_avg_heart_rate"]),
        id: field(row, &["exercise_id"]).map(|id| format!("fitbit {id}")),
        ..Workout::default()
    })
}

fn number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// "2024-10-27T00:00:04Z", with or without fractions.
fn rfc3339(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text.trim()).ok().map(|t| t.to_utc())
}

/// A daily figure's day: stamped at UTC midnight, it is that calendar day.
fn calendar_day(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.get(..10)?, "%Y-%m-%d").ok()
}

/// "2025-06-12 14:54:00+0000".
fn with_offset(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_str(text.trim(), "%Y-%m-%d %H:%M:%S%z").ok().map(|t| t.to_utc())
}

/// "-04:00" → that offset.
fn offset_of(text: &str) -> Option<FixedOffset> {
    let text = text.trim();
    let sign = if text.starts_with('-') { -1 } else { 1 };
    let (h, m) = text.trim_start_matches(['+', '-']).split_once(':')?;
    FixedOffset::east_opt(sign * (h.parse::<i32>().ok()? * 3600 + m.parse::<i32>().ok()? * 60))
}

/// "07/21/25 19:53:00" (UTC).
fn legacy_time(text: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(text.trim(), "%m/%d/%y %H:%M:%S").ok().map(|t| t.and_utc())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_in_each_files_own_way() {
        assert!(rfc3339("2024-10-27T00:00:04.123456Z").is_some());
        assert_eq!(calendar_day("2026-05-12T00:00:00Z"), NaiveDate::from_ymd_opt(2026, 5, 12));
        assert!(with_offset("2025-06-12 14:54:00+0000").is_some());
        assert_eq!(offset_of("-04:00").map(|o| o.local_minus_utc()), Some(-4 * 3600));
        assert!(legacy_time("07/21/25 19:53:00").is_some());
    }
}
