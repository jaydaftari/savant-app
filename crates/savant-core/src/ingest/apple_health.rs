//! Apple Health, from Health → your picture → Export All Health Data (`export.zip`, holding
//! `apple_health_export/export.xml`):
//!
//! ```text
//! /personal/apple-health/me/days/2026-05.md        steps, distance, energy, exercise, sleep, heart
//! /personal/apple-health/me/workouts/2026-05.md    every workout
//! ```
//!
//! The XML is often several gigabytes, so it's read as it streams and only each day's totals are
//! kept. Its name follows the phone's language (`export.xml`, `exportar.xml`, `Export.xml`,
//! `导出.xml`…), so it's found by what it starts with. iPhone and Apple Watch both count steps;
//! adding both would double them, so each day takes the source that counted the most (as Health
//! itself shows one source per minute). Records inside a workout or a correlation are written at
//! the top level too, and counted there only. Sleep is counted on the day you woke up. Times carry
//! the phone's offset at export, so a day is the day as written then.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufReader, Read};

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate};
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::health::{self, Day, Workout, activity_name};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "apple-health",
    name: "Apple Health",
    category: Category::Health,
    service: "apple-health",
    brings: "Steps, distance, energy, sleep, heart rate and weight by day, and every workout.",
    steps: &[
        "On your iPhone open Health, tap your picture, and choose Export All Health Data.",
        "Send the export.zip to this computer (AirDrop works), and import it.",
    ],
    url: None,
    accepts: &["zip", "xml"],
    live: None,
    default_vault: "personal",
    unit: ("day", "days"),
};

/// What each source counted on one day, for the measures that add up.
#[derive(Default)]
struct Sums {
    steps: f64,
    distance_m: f64,
    active_kcal: f64,
    exercise_min: f64,
    floors: f64,
}

#[derive(Default)]
struct Totals {
    /// (day, source) → sums.
    sums: HashMap<(NaiveDate, String), Sums>,
    /// Per day: sleep, heart, resting heart, weight.
    days: BTreeMap<NaiveDate, Day>,
    workouts: Vec<Workout>,
    records: u64,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let Some(name) = main_file(export) else {
        return Err(Error::Import(
            "this doesn't look like an Apple Health export: pick the export.zip from Health → Export All Health Data"
                .into(),
        ));
    };
    let mut totals = Totals::default();
    export.stream(name, |reader| read_export(reader, &mut totals))?;
    if totals.records == 0 && totals.workouts.is_empty() {
        return Err(Error::Import("this Apple Health export has no health records in it".into()));
    }

    // Each day: the source that counted the most of each measure.
    let mut days = std::mem::take(&mut totals.days);
    for ((day, _), sums) in &totals.sums {
        let d = days.entry(*day).or_default();
        d.steps = d.steps.max(sums.steps);
        d.distance_m = d.distance_m.max(sums.distance_m);
        d.active_kcal = d.active_kcal.max(sums.active_kcal);
        d.exercise_min = d.exercise_min.max(sums.exercise_min);
        d.floors = d.floors.max(sums.floors);
    }
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    let key = format!("apple-health {} {account}", target.vault);
    let (day_count, workout_count) =
        health::write(drive, &base, &key, INFO.name, &days, &totals.workouts, &mut report)?;
    report.info.push(format!("Read {day_count} days and {workout_count} workouts."));
    Ok(report)
}

/// The export's main file: the XML that starts a `HealthData` document (not the clinical
/// `export_cda.xml`).
fn main_file(export: &Archive) -> Option<&str> {
    export.matching(|n| n.ends_with(".xml") && archive::file_name(n) != "export_cda.xml").into_iter().find(|name| {
        export
            .stream(name, |reader| {
                let mut head = Vec::new();
                reader.take(4096).read_to_end(&mut head)?;
                let head = String::from_utf8_lossy(&head);
                Ok(head.contains("<!DOCTYPE HealthData") || head.contains("<HealthData"))
            })
            .unwrap_or(false)
    })
}

fn read_export(reader: &mut dyn std::io::Read, totals: &mut Totals) -> Result<()> {
    let mut xml = Reader::from_reader(BufReader::new(reader));
    let mut buf = Vec::new();
    // The workout being read (its statistics come as child elements).
    let mut workout: Option<Workout> = None;
    // Inside a correlation (blood pressure, food): its records are written at the top level too.
    let mut correlation = 0usize;
    loop {
        let event =
            xml.read_event_into(&mut buf).map_err(|e| Error::Import(format!("export.xml can't be read: {e}")))?;
        match event {
            Event::Start(e) | Event::Empty(e)
                if e.name().as_ref() == "Record" && workout.is_none() && correlation == 0 =>
            {
                record(&e, totals);
            }
            Event::Start(e) if e.name().as_ref() == "Correlation" => correlation += 1,
            Event::End(e) if e.name().as_ref() == "Correlation" => correlation = correlation.saturating_sub(1),
            Event::Empty(e) if e.name().as_ref() == "ActivitySummary" => summary(&e, totals),
            Event::Start(e) if e.name().as_ref() == "Workout" => workout = Some(start_workout(&e)),
            Event::Empty(e) if e.name().as_ref() == "Workout" => totals.workouts.push(start_workout(&e)),
            Event::Start(e) | Event::Empty(e) if e.name().as_ref() == "WorkoutStatistics" => {
                if let Some(w) = workout.as_mut() {
                    statistics(&e, w);
                }
            }
            Event::End(e) if e.name().as_ref() == "Workout" => {
                if let Some(w) = workout.take() {
                    totals.workouts.push(w);
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(())
}

fn attrs(e: &BytesStart<'_>) -> HashMap<String, String> {
    // iOS 16.0 wrote some attributes twice; the first is kept.
    e.attributes()
        .with_checks(false)
        .flatten()
        .filter_map(|a| {
            let key = a.key.as_ref().to_owned();
            let value = a.normalized_value(XmlVersion::Implicit1_0).ok()?.into_owned();
            Some((key, value))
        })
        .fold(HashMap::new(), |mut all, (key, value)| {
            all.entry(key).or_insert(value);
            all
        })
}

/// A day's Activity rings: its exercise minutes, when no record gave them.
fn summary(e: &BytesStart<'_>, totals: &mut Totals) {
    let a = attrs(e);
    let Some(day) = a.get("dateComponents").and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()) else {
        return;
    };
    if let Some(minutes) = number(&a, "appleExerciseTime").filter(|m| *m > 0.0) {
        let sums = totals.sums.entry((day, "Activity".to_owned())).or_default();
        sums.exercise_min = sums.exercise_min.max(minutes);
    }
}

/// "2026-05-12 08:30:00 -0700".
fn time(text: &str) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_str(text.trim(), "%Y-%m-%d %H:%M:%S %z").ok()
}

fn number(a: &HashMap<String, String>, key: &str) -> Option<f64> {
    a.get(key)?.trim().parse().ok()
}

/// A distance in metres, from the unit Health used.
fn metres(value: f64, unit: &str) -> f64 {
    match unit {
        "km" => value * 1000.0,
        "mi" => value * 1609.344,
        "m" => value,
        "ft" => value * 0.3048,
        "yd" => value * 0.9144,
        "cm" => value / 100.0,
        _ => value,
    }
}

/// Energy in kilocalories ("Cal" is a kilocalorie).
fn kcal(value: f64, unit: &str) -> f64 {
    match unit {
        "kJ" => value / 4.184,
        "cal" => value / 1000.0,
        _ => value,
    }
}

fn record(e: &BytesStart<'_>, totals: &mut Totals) {
    let a = attrs(e);
    let Some(kind) = a.get("type") else { return };
    let (Some(start), Some(end)) = (a.get("startDate").and_then(|t| time(t)), a.get("endDate").and_then(|t| time(t)))
    else {
        return;
    };
    // Placeholder dates (1969, 1970) aren't readings.
    if start.year() < 2000 {
        return;
    }
    totals.records += 1;
    let day = start.date_naive();
    let unit = a.get("unit").map(String::as_str).unwrap_or_default();
    let source = a.get("sourceName").cloned().unwrap_or_default();
    let value = number(&a, "value");
    let mut sums = |f: &dyn Fn(&mut Sums, f64)| {
        if let Some(v) = value {
            f(totals.sums.entry((day, source.clone())).or_default(), v);
        }
    };
    match kind.as_str() {
        "HKQuantityTypeIdentifierStepCount" => sums(&|s, v| s.steps += v),
        "HKQuantityTypeIdentifierDistanceWalkingRunning" => sums(&|s, v| s.distance_m += metres(v, unit)),
        "HKQuantityTypeIdentifierActiveEnergyBurned" => sums(&|s, v| s.active_kcal += kcal(v, unit)),
        "HKQuantityTypeIdentifierAppleExerciseTime" => sums(&|s, v| s.exercise_min += v),
        "HKQuantityTypeIdentifierFlightsClimbed" => sums(&|s, v| s.floors += v),
        "HKQuantityTypeIdentifierHeartRate" => {
            if let Some(v) = value {
                totals.days.entry(day).or_default().add_heart(v);
            }
        }
        "HKQuantityTypeIdentifierRestingHeartRate" => {
            if let Some(v) = value {
                totals.days.entry(day).or_default().resting_hr = Some(v);
            }
        }
        "HKQuantityTypeIdentifierBodyMass" => {
            if let Some(v) = value {
                let kg = if unit == "lb" { v * 0.453_592_37 } else { v };
                totals.days.entry(day).or_default().weight_kg = Some(kg);
            }
        }
        "HKCategoryTypeIdentifierSleepAnalysis" => {
            let asleep = a.get("value").is_some_and(|v| v.starts_with("HKCategoryValueSleepAnalysisAsleep"));
            if asleep {
                let minutes = (end - start).num_seconds() as f64 / 60.0;
                // Counted on the day you woke up.
                totals.days.entry(end.date_naive()).or_default().asleep_min += minutes.max(0.0);
            }
        }
        _ => {}
    }
}

fn start_workout(e: &BytesStart<'_>) -> Workout {
    let a = attrs(e);
    let start = a.get("startDate").and_then(|t| time(t));
    let duration_s = number(&a, "duration").map(|d| match a.get("durationUnit").map(String::as_str) {
        Some("s") => d,
        Some("hr" | "h") => d * 3600.0,
        _ => d * 60.0,
    });
    Workout {
        at: start.map(|t| t.to_utc()),
        kind: activity_name(a.get("workoutActivityType").map(String::as_str).unwrap_or("Workout")),
        duration_s,
        distance_m: number(&a, "totalDistance")
            .map(|d| metres(d, a.get("totalDistanceUnit").map(String::as_str).unwrap_or("km"))),
        kcal: number(&a, "totalEnergyBurned")
            .map(|k| kcal(k, a.get("totalEnergyBurnedUnit").map(String::as_str).unwrap_or("kcal"))),
        id: start.map(|t| format!("{}|{}", t.timestamp(), a.get("workoutActivityType").cloned().unwrap_or_default())),
        ..Workout::default()
    }
}

/// Newer exports give a workout's distance, energy and heart rate as statistics inside it.
fn statistics(e: &BytesStart<'_>, w: &mut Workout) {
    let a = attrs(e);
    let unit = a.get("unit").map(String::as_str).unwrap_or_default();
    match a.get("type").map(String::as_str).unwrap_or_default() {
        t if t.starts_with("HKQuantityTypeIdentifierDistance") && w.distance_m.is_none() => {
            w.distance_m = number(&a, "sum").map(|d| metres(d, unit));
        }
        "HKQuantityTypeIdentifierActiveEnergyBurned" if w.kcal.is_none() => {
            w.kcal = number(&a, "sum").map(|k| kcal(k, unit));
        }
        "HKQuantityTypeIdentifierHeartRate" => w.average_hr = number(&a, "average"),
        _ => {}
    }
}
