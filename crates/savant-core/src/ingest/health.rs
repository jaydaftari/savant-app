//! What health and fitness apps share, filed the same way whichever app it came from:
//!
//! ```text
//! /personal/apple-health/me/days/2026-05.md        a line per day: steps, distance, energy, sleep, heart
//! /personal/apple-health/me/workouts/2026-05.md    a line per workout
//!
//! - **8,412 steps** · 6.1 km · 412 kcal active · 31 min exercise · slept 7 h 12 min · resting heart rate 58
//! - 07:01 · **Running** · 5.21 km · 28 min · 312 kcal · Morning run
//! ```
//!
//! Numbers come first and with their units, so they can be counted and added up (`tally --sum`).

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};

use crate::ingest::Report;
use crate::ingest::doc::one_line;
use crate::ingest::ledger::Ledger;
use crate::{Drive, Result, VPath};

/// One day's totals. Sums for what adds up, the day's figure for what doesn't.
#[derive(Debug, Clone, Default)]
pub struct Day {
    pub steps: f64,
    pub distance_m: f64,
    pub active_kcal: f64,
    pub exercise_min: f64,
    pub floors: f64,
    pub asleep_min: f64,
    /// Heart rate readings, for the day's average (bpm).
    pub heart_sum: f64,
    pub heart_n: u32,
    pub resting_hr: Option<f64>,
    pub weight_kg: Option<f64>,
}

impl Day {
    pub fn add_heart(&mut self, bpm: f64) {
        if bpm > 0.0 {
            self.heart_sum += bpm;
            self.heart_n += 1;
        }
    }

    fn is_empty(&self) -> bool {
        self.steps <= 0.0
            && self.distance_m <= 0.0
            && self.active_kcal <= 0.0
            && self.exercise_min <= 0.0
            && self.floors <= 0.0
            && self.asleep_min <= 0.0
            && self.heart_n == 0
            && self.resting_hr.is_none()
            && self.weight_kg.is_none()
    }

    fn line(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.steps > 0.0 {
            parts.push(format!("**{} steps**", thousands(self.steps.round() as u64)));
        }
        if self.distance_m > 0.0 {
            parts.push(format!("{:.1} km", self.distance_m / 1000.0));
        }
        if self.active_kcal > 0.0 {
            parts.push(format!("{} kcal active", self.active_kcal.round()));
        }
        if self.exercise_min > 0.0 {
            parts.push(format!("{} min exercise", self.exercise_min.round()));
        }
        if self.floors > 0.0 {
            parts.push(format!("{} floors", self.floors.round()));
        }
        if self.asleep_min > 0.0 {
            parts.push(format!("slept {}", minutes(self.asleep_min)));
        }
        if let Some(hr) = self.resting_hr {
            parts.push(format!("resting heart rate {}", hr.round()));
        }
        if self.heart_n > 0 {
            parts.push(format!("average heart rate {}", (self.heart_sum / f64::from(self.heart_n)).round()));
        }
        if let Some(kg) = self.weight_kg {
            parts.push(format!("weight {kg:.1} kg"));
        }
        parts.join(" · ")
    }
}

/// What each source (phone, watch, an app) counted, per day: devices count the same steps, so a
/// day takes the most any one source counted, never the sum.
#[derive(Default)]
pub struct BySource {
    days: std::collections::HashMap<(NaiveDate, String), Day>,
}

impl BySource {
    pub fn day(&mut self, day: NaiveDate, source: &str) -> &mut Day {
        self.days.entry((day, source.to_owned())).or_default()
    }

    /// Adds each day's figures to `days`: for steps, distance, energy, exercise and floors the
    /// biggest any source counted; heart readings all count toward the average.
    pub fn merge_into(self, days: &mut BTreeMap<NaiveDate, Day>) {
        for ((day, _), d) in self.days {
            let into = days.entry(day).or_default();
            into.steps = into.steps.max(d.steps);
            into.distance_m = into.distance_m.max(d.distance_m);
            into.active_kcal = into.active_kcal.max(d.active_kcal);
            into.exercise_min = into.exercise_min.max(d.exercise_min);
            into.floors = into.floors.max(d.floors);
            into.asleep_min = into.asleep_min.max(d.asleep_min);
            into.heart_sum += d.heart_sum;
            into.heart_n += d.heart_n;
            into.resting_hr = d.resting_hr.or(into.resting_hr);
            into.weight_kg = d.weight_kg.or(into.weight_kg);
        }
    }
}

/// One workout or activity.
#[derive(Debug, Clone, Default)]
pub struct Workout {
    pub at: Option<DateTime<Utc>>,
    /// "Running", "Cycling", "Yoga"…
    pub kind: String,
    /// The name the person gave it ("Morning run").
    pub name: Option<String>,
    pub duration_s: Option<f64>,
    pub distance_m: Option<f64>,
    pub kcal: Option<f64>,
    pub elevation_m: Option<f64>,
    pub average_hr: Option<f64>,
    pub note: Option<String>,
    /// The export's id for it, which keeps re-imports from filing it twice.
    pub id: Option<String>,
}

impl Workout {
    fn line(&self) -> String {
        let kind = one_line(&self.kind);
        let mut line = format!("**{}**", if kind.is_empty() { "Workout".to_owned() } else { kind.replace('*', "") });
        if let Some(m) = self.distance_m.filter(|m| *m > 0.0) {
            line.push_str(&format!(" · {:.2} km", m / 1000.0));
        }
        if let Some(s) = self.duration_s.filter(|s| *s > 0.0) {
            line.push_str(&format!(" · {}", minutes(s / 60.0)));
        }
        if let Some(kcal) = self.kcal.filter(|k| *k > 0.0) {
            line.push_str(&format!(" · {} kcal", kcal.round()));
        }
        if let Some(m) = self.elevation_m.filter(|m| *m > 0.0) {
            line.push_str(&format!(" · {} m climbed", m.round()));
        }
        if let Some(hr) = self.average_hr.filter(|h| *h > 0.0) {
            line.push_str(&format!(" · average heart rate {}", hr.round()));
        }
        if let Some(name) =
            self.name.as_deref().map(one_line).filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(&kind))
        {
            line.push_str(&format!(" · {name}"));
        }
        if let Some(note) = self.note.as_deref().map(one_line).filter(|n| !n.is_empty()) {
            line.push_str(&format!(" · {note}"));
        }
        line
    }
}

/// Files days and workouts under `base` (`days/`, `workouts/`), merged with earlier imports.
/// Returns how many days and workouts were read.
pub fn write(
    drive: &Drive,
    base: &VPath,
    key: &str,
    service: &str,
    days: &BTreeMap<NaiveDate, Day>,
    workouts: &[Workout],
    report: &mut Report,
) -> Result<(usize, usize)> {
    let mut by_day = Ledger::new(format!("{key} days"));
    for (day, totals) in days {
        if !totals.is_empty() {
            by_day.add_day(*day, day.to_string(), totals.line());
        }
    }
    let day_count = by_day.len();
    by_day.write(drive, &base.join("days")?, "Daily activity", service, report)?;

    let mut ledger = Ledger::new(format!("{key} workouts"));
    for w in workouts {
        let Some(at) = w.at else { continue };
        let id = w.id.clone().unwrap_or_else(|| format!("{}|{}", at.timestamp(), w.kind));
        ledger.add(at, id, w.line());
    }
    let workout_count = ledger.len();
    ledger.write(drive, &base.join("workouts")?, "Workouts", service, report)?;
    Ok((day_count, workout_count))
}

/// 95 → "1 h 35 min", 42 → "42 min".
pub fn minutes(total: f64) -> String {
    let total = total.round() as u64;
    match total {
        m if m < 60 => format!("{m} min"),
        m if m % 60 == 0 => format!("{} h", m / 60),
        m => format!("{} h {} min", m / 60, m % 60),
    }
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "HKWorkoutActivityTypeTraditionalStrengthTraining" → "Traditional Strength Training";
/// "WALKING" or "alpine_skiing" → "Walking", "Alpine Skiing".
pub fn activity_name(raw: &str) -> String {
    let raw = raw.trim().trim_start_matches("HKWorkoutActivityType");
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = raw.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let boundary = c == '_' || c == ' ' || c == '-';
        let camel = i > 0 && c.is_uppercase() && chars[i - 1].is_lowercase();
        if boundary || camel {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            if boundary {
                continue;
            }
        }
        current.push(c);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
        .iter()
        .map(|w| {
            let lower = w.to_lowercase();
            let mut chars = lower.chars();
            chars.next().map(|f| f.to_uppercase().chain(chars).collect()).unwrap_or_default()
        })
        .collect::<Vec<String>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_reads_as_numbers_with_units() {
        let mut day =
            Day { steps: 8412.0, distance_m: 6123.0, active_kcal: 411.6, asleep_min: 432.0, ..Day::default() };
        day.resting_hr = Some(58.0);
        assert_eq!(day.line(), "**8,412 steps** · 6.1 km · 412 kcal active · slept 7 h 12 min · resting heart rate 58");
    }

    #[test]
    fn a_workout_reads_kind_distance_time_and_name() {
        let w = Workout {
            kind: "Running".into(),
            name: Some("Morning run".into()),
            duration_s: Some(1680.0),
            distance_m: Some(5210.0),
            kcal: Some(312.0),
            ..Workout::default()
        };
        assert_eq!(w.line(), "**Running** · 5.21 km · 28 min · 312 kcal · Morning run");
    }

    #[test]
    fn activity_names_read_like_words() {
        assert_eq!(activity_name("HKWorkoutActivityTypeTraditionalStrengthTraining"), "Traditional Strength Training");
        assert_eq!(activity_name("WALKING"), "Walking");
        assert_eq!(activity_name("alpine_skiing"), "Alpine Skiing");
        assert_eq!(activity_name("Run"), "Run");
    }
}
