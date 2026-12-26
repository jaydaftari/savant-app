//! Histories — what you watched, played, searched or visited — filed as one document per month:
//!
//! ```text
//! /personal/youtube/me/watch history/2026-05.md
//! ```
//!
//! Exports overlap (Spotify's covers the last year, Takeout whatever you ask for) and live syncs
//! only see the most recent items, so entries are kept in `.savant/state/` and merged on every
//! import: re-importing, or importing an older or partial export, never loses anything.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::Path;

use chrono::{DateTime, Datelike, Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::drive::write_atomic;
use crate::ingest::Report;
use crate::ingest::doc::{Doc, put_doc};
use crate::{Drive, Error, Result, VPath, naming};

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    /// Unix seconds.
    at: i64,
    /// One line of Markdown (without the time), e.g. "**Song** — Artist".
    line: String,
    /// A whole day (an all-day event, a film watched that day): shown without a time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    day: bool,
}

pub struct Ledger {
    /// Names this history's saved entries, e.g. "youtube personal me watch".
    key: String,
    /// Keys the same history was saved under before (see [`Ledger::formerly`]).
    former: Vec<String>,
    months: BTreeMap<String, BTreeMap<String, Entry>>,
    moves: bool,
    /// Entries to add only if the history doesn't have them yet (see [`Ledger::add_if_new`]).
    if_new: Vec<IfNew>,
    /// Saved entries that entries added now take the place of (see [`Ledger::add_replacing`]).
    replaces: Vec<Replaces>,
}

struct IfNew {
    month: String,
    id: String,
    entry: Entry,
    /// (month, how the id starts) of other ids the same thing may already be saved under.
    same: Vec<(String, String)>,
}

/// Saved ids in `month` that start with `prefix` (other than `id`) are the entry `id` added now.
struct Replaces {
    month: String,
    prefix: String,
    id: String,
}

fn month_of(at: &DateTime<Local>) -> String {
    format!("{:04}-{:02}", at.year(), at.month())
}

impl Ledger {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            former: Vec::new(),
            months: BTreeMap::new(),
            moves: false,
            if_new: Vec::new(),
            replaces: Vec::new(),
        }
    }

    /// Each id lives in one month: an entry added in another month than before leaves its old
    /// month (a rescheduled event). Costs a look at every saved month on each write, so it's only
    /// for histories whose entries can move.
    pub fn with_moves(mut self) -> Self {
        self.moves = true;
        self
    }

    /// Also known as `key` before: what was saved under that key joins this history (merged with
    /// what's saved under the new one), so changing a history's key never loses what it had.
    pub fn formerly(mut self, key: impl Into<String>) -> Self {
        self.former.push(key.into());
        self
    }

    /// Adds an entry for a whole day (no time of day).
    pub fn add_day(&mut self, day: chrono::NaiveDate, id: impl Into<String>, line: impl Into<String>) {
        let at = day.and_hms_opt(0, 0, 0).and_then(|t| Local.from_local_datetime(&t).earliest());
        let at =
            at.map_or_else(|| day.and_hms_opt(0, 0, 0).unwrap_or_default().and_utc().timestamp(), |t| t.timestamp());
        let month = format!("{:04}-{:02}", day.year(), day.month());
        self.months.entry(month).or_default().insert(id.into(), Entry { at, line: line.into(), day: true });
    }

    /// Adds an entry. `id` makes it unique (the same id again replaces it), e.g. the time and the
    /// thing played.
    pub fn add(&mut self, at: DateTime<impl TimeZone>, id: impl Into<String>, line: impl Into<String>) {
        let local = at.with_timezone(&Local);
        let month = format!("{:04}-{:02}", local.year(), local.month());
        self.months
            .entry(month)
            .or_default()
            .insert(id.into(), Entry { at: local.timestamp(), line: line.into(), day: false });
    }

    /// Adds an entry unless the history already has it — saved under `id`, or under an id starting
    /// with one of `same` (each with when it was filed): how else the same thing may have been
    /// filed, e.g. a play an export filed a minute apart, or by another artist. What's there is
    /// kept as it is, so a live play never replaces the export's fuller line for it. `same` is
    /// checked against what's saved and what this write adds with [`Ledger::add`] or
    /// [`Ledger::add_replacing`] (two entries added this way now are both kept).
    pub fn add_if_new<Tz: TimeZone>(
        &mut self,
        at: DateTime<Tz>,
        id: impl Into<String>,
        line: impl Into<String>,
        same: Vec<(DateTime<Utc>, String)>,
    ) {
        let local = at.with_timezone(&Local);
        self.if_new.push(IfNew {
            month: month_of(&local),
            id: id.into(),
            entry: Entry { at: local.timestamp(), line: line.into(), day: false },
            same: same.into_iter().map(|(at, id)| (month_of(&at.with_timezone(&Local)), id)).collect(),
        });
    }

    /// Adds the fullest record of something, in place of what the history has saved for it under
    /// an id starting with one of `same` (each with when it was filed) — e.g. extended streaming
    /// history's play, with the album and the minutes played, in place of the line a live sync
    /// filed for it a minute apart. Only what's saved is replaced: entries added now all stay.
    pub fn add_replacing<Tz: TimeZone>(
        &mut self,
        at: DateTime<Tz>,
        id: impl Into<String>,
        line: impl Into<String>,
        same: Vec<(DateTime<Utc>, String)>,
    ) {
        let id = id.into();
        for (at, prefix) in same {
            self.replaces.push(Replaces { month: month_of(&at.with_timezone(&Local)), prefix, id: id.clone() });
        }
        self.add(at, id, line);
    }

    pub fn is_empty(&self) -> bool {
        self.months.is_empty() && self.if_new.is_empty()
    }

    pub fn len(&self) -> usize {
        self.months.values().map(BTreeMap::len).sum::<usize>() + self.if_new.len()
    }

    /// Merges with what earlier imports saved and writes each month touched to `folder/YYYY-MM.md`,
    /// titled e.g. "Watch history — May 2026". Returns how many entries the history didn't have.
    pub fn write(
        mut self,
        drive: &Drive,
        folder: &VPath,
        title: &str,
        service: &str,
        report: &mut Report,
    ) -> Result<usize> {
        // One write at a time, also from another Savant (the app's sync and `savant sync` in a
        // terminal): each reads what's saved, adds to it and writes it back, so two at once could
        // lose what the other added.
        let _lock = lock(drive)?;
        let prefix = file_prefix(&self.key);
        let file_for = |month: &str| drive.state_dir().join(format!("{prefix}{month}.json"));
        let load = |month: &str| read_entries(&file_for(month));
        // Histories saved under older names move to this one's: from before keys were hashed, and
        // under keys it had before (see `formerly`). A month already saved under the new name keeps
        // what it has: an old-named file next to it was written by an older Savant since, with ids
        // from before (merging them would bring back events filed differently or moved since), so
        // it goes, and the month's document — which that Savant rewrote too — is written again.
        let mut old_prefixes: Vec<String> =
            std::iter::once(&self.key).chain(&self.former).map(|key| unhashed_prefix(key)).collect();
        old_prefixes.extend(self.former.iter().map(|key| file_prefix(key)));
        let names: Vec<String> = std::fs::read_dir(drive.state_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        let mut done = BTreeSet::new();
        for old in old_prefixes.iter().filter(|p| **p != prefix) {
            if !done.insert(old) {
                continue;
            }
            for name in &names {
                let Some(month) = month_in(name, old) else { continue };
                let from = drive.state_dir().join(name);
                if file_for(month).exists() {
                    std::fs::remove_file(&from)?;
                    self.months.entry(month.to_owned()).or_default();
                } else {
                    std::fs::rename(&from, file_for(month))?;
                }
            }
        }

        // Months read so far, as saved (less what entries added now replace).
        let mut saved: BTreeMap<String, BTreeMap<String, Entry>> = BTreeMap::new();
        let mut replaced: BTreeSet<(String, String)> = BTreeSet::new();
        for r in std::mem::take(&mut self.replaces) {
            let entries = saved.entry(r.month.clone()).or_insert_with(|| load(&r.month));
            let gone: Vec<String> = starting_with(entries, &r.prefix).filter(|id| **id != r.id).cloned().collect();
            for id in gone {
                entries.remove(&id);
                replaced.insert((r.month.clone(), id));
            }
        }
        // Entries added only if new (they don't count against each other).
        let mut only_if_new: BTreeSet<(String, String)> = BTreeSet::new();
        for item in std::mem::take(&mut self.if_new) {
            let mut known = self.months.get(&item.month).is_some_and(|m| m.contains_key(&item.id))
                || saved.entry(item.month.clone()).or_insert_with(|| load(&item.month)).contains_key(&item.id);
            for (month, start) in &item.same {
                if known {
                    break;
                }
                let entries = saved.entry(month.clone()).or_insert_with(|| load(month));
                known = starting_with(entries, start).next().is_some()
                    || self.months.get(month).is_some_and(|m| {
                        starting_with(m, start).any(|id| !only_if_new.contains(&(month.clone(), id.clone())))
                    });
            }
            if !known {
                only_if_new.insert((item.month.clone(), item.id.clone()));
                self.months.entry(item.month).or_default().insert(item.id, item.entry);
            }
        }
        // Where each new entry now lives.
        let placed: std::collections::HashMap<String, String> = self
            .months
            .iter()
            .flat_map(|(month, entries)| entries.keys().map(move |id| (id.clone(), month.clone())))
            .collect();
        let mut new = 0;
        let mut changed: BTreeMap<String, BTreeMap<String, Entry>> = BTreeMap::new();
        for (month, entries) in self.months {
            let mut all = saved.remove(&month).unwrap_or_else(|| load(&month));
            new += entries
                .keys()
                .filter(|id| !all.contains_key(*id) && !replaced.contains(&(month.clone(), (*id).clone())))
                .count();
            all.extend(entries);
            changed.insert(month, all);
        }
        // Months that only lost entries (to the same thing added in a month next to them).
        for (month, _) in &replaced {
            if !changed.contains_key(month) {
                changed.insert(month.clone(), saved.remove(month).unwrap_or_else(|| load(month)));
            }
        }
        if self.moves {
            // Entries that moved leave the months they were in.
            let months: Vec<String> = std::fs::read_dir(drive.state_dir())
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| Some(month_in(&e.file_name().into_string().ok()?, &prefix)?.to_owned()))
                .collect();
            for month in months {
                let stays = |id: &String| placed.get(id).is_none_or(|m| *m == month);
                if let Some(all) = changed.get_mut(&month) {
                    all.retain(|id, _| stays(id));
                    continue;
                }
                let mut all = load(&month);
                let before = all.len();
                all.retain(|id, _| stays(id));
                if all.len() != before {
                    changed.insert(month, all);
                }
            }
        }

        for (month, all) in changed {
            drive.ensure_open()?;
            write_atomic(&file_for(&month), &to_json(&all)?)?;

            let mut sorted: Vec<&Entry> = all.values().collect();
            sorted.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| b.day.cmp(&a.day)).then_with(|| a.line.cmp(&b.line)));
            let mut body = String::new();
            let mut day = String::new();
            for entry in &sorted {
                let Some(at) = Local.timestamp_opt(entry.at, 0).single() else { continue };
                let this_day = at.format("%A %-d %B").to_string();
                if this_day != day {
                    body.push_str(&format!("{}## {this_day}\n\n", if day.is_empty() { "" } else { "\n" }));
                    day = this_day;
                }
                if entry.day {
                    body.push_str(&format!("- {}\n", entry.line));
                } else {
                    body.push_str(&format!("- {} · {}\n", at.format("%H:%M"), entry.line));
                }
            }
            let (year, month_number) = month.split_once('-').unwrap_or((&month, "01"));
            let month_name =
                chrono::NaiveDate::from_ymd_opt(year.parse().unwrap_or(1970), month_number.parse().unwrap_or(1), 1)
                    .map(|d| d.format("%B %Y").to_string())
                    .unwrap_or_else(|| month.clone());
            let doc = Doc {
                fields: vec![
                    ("service", Value::from(service)),
                    ("month", Value::from(month.clone())),
                    ("entries", json!(sorted.len())),
                ],
                title: format!("{title} — {month_name}"),
                body,
            };
            let last = sorted.last().map(|e| e.at);
            put_doc(drive, &folder.join(&format!("{month}.md"))?, &doc, last, report)?;
        }
        Ok(new)
    }
}

/// Saved entries are named by a hash of the whole key (readable too), so keys that only start
/// alike never share a history: `<prefix>2026-05.json`.
fn file_prefix(key: &str) -> String {
    format!("ledger {} {:016x} ", naming::sanitize(key, 60), naming::stable_hash(key.as_bytes()))
}

/// How saved entries were named before keys were hashed.
fn unhashed_prefix(key: &str) -> String {
    format!("ledger {} ", naming::sanitize(key, 150))
}

/// The month of a saved file named `<prefix>2026-05.json`.
fn month_in<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    let month = name.strip_prefix(prefix)?.strip_suffix(".json")?;
    (month.len() == 7 && month.as_bytes()[4] == b'-').then_some(month)
}

fn read_entries(path: &Path) -> BTreeMap<String, Entry> {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn to_json(entries: &BTreeMap<String, Entry>) -> Result<Vec<u8>> {
    serde_json::to_vec(entries).map_err(|e| Error::Import(e.to_string()))
}

/// The ids in `entries` that start with `start`. When `start` ends with a separator ("…|Ep 5|"),
/// not those where the separator comes again ("…|Ep 5|Bonus|Show"): that's a longer name that has
/// the separator in it.
fn starting_with<'a>(entries: &'a BTreeMap<String, Entry>, start: &'a str) -> impl Iterator<Item = &'a String> {
    let separator = start.chars().last().filter(|c| c.is_ascii_punctuation());
    entries
        .range::<str, _>((Bound::Included(start), Bound::Unbounded))
        .map(|(id, _)| id)
        .take_while(move |id| id.starts_with(start))
        .filter(move |id| separator.is_none_or(|sep| !id[start.len()..].contains(sep)))
}

/// Holds the drive's lock on its histories until it's dropped (see [`Ledger::write`]).
fn lock(drive: &Drive) -> Result<std::fs::File> {
    drive.ensure_open()?;
    std::fs::create_dir_all(drive.state_dir())?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(drive.state_dir().join("ledger.lock"))?;
    file.lock()?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_imports_merge_instead_of_replacing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        let folder = VPath::parse("/personal/spotify/me/listening").expect("path");
        let at = |d: u32, h: u32| Utc.with_ymd_and_hms(2026, 5, d, h, 0, 0).single().expect("time");

        let mut first = Ledger::new("spotify personal me");
        first.add(at(10, 9), "a", "**One** — A");
        first.add(at(12, 9), "b", "**Two** — B");
        first.write(&drive, &folder, "Listening", "Spotify", &mut Report::default()).expect("write");

        // A later export that starts mid-month: nothing earlier is lost, nothing doubles.
        let mut second = Ledger::new("spotify personal me");
        second.add(at(12, 9), "b", "**Two** — B");
        second.add(at(14, 9), "c", "**Three** — C");
        let mut report = Report::default();
        second.write(&drive, &folder, "Listening", "Spotify", &mut report).expect("write");

        let text = std::fs::read_to_string(drive.os_path(&folder.join("2026-05.md").expect("p"))).expect("read");
        assert!(text.contains("entries: 3") && text.contains("# Listening — May 2026"), "{text}");
        let order: Vec<_> = ["**One**", "**Two**", "**Three**"].iter().map(|s| text.find(s).expect(s)).collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{text}");
        assert_eq!(report.updated, 1);
    }

    #[test]
    fn whole_days_show_no_time_and_moved_entries_leave_their_old_month() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        let folder = VPath::parse("/personal/calendar/me/Work").expect("path");
        let day = |m: u32, d: u32| chrono::NaiveDate::from_ymd_opt(2026, m, d).expect("day");
        let at = |m: u32, d: u32| Utc.with_ymd_and_hms(2026, m, d, 14, 0, 0).single().expect("time");
        let read = |month: &str| {
            std::fs::read_to_string(drive.os_path(&folder.join(&format!("{month}.md")).expect("p"))).unwrap_or_default()
        };

        let mut first = Ledger::new("calendar personal me Work").with_moves();
        first.add_day(day(5, 25), "holiday", "**Holiday** · all day");
        first.add(at(5, 28), "review", "**Design review**");
        first.write(&drive, &folder, "Work", "Calendar", &mut Report::default()).expect("write");
        assert!(read("2026-05").contains("- **Holiday** · all day\n"), "{}", read("2026-05"));

        // The review is rescheduled into June: it leaves May.
        let mut second = Ledger::new("calendar personal me Work").with_moves();
        second.add(at(6, 2), "review", "**Design review**");
        second.write(&drive, &folder, "Work", "Calendar", &mut Report::default()).expect("write");
        assert!(
            !read("2026-05").contains("Design review") && read("2026-05").contains("entries: 1"),
            "{}",
            read("2026-05")
        );
        assert!(read("2026-06").contains("Design review"));

        // A history without moves never looks at other months (plays don't move).
        let mut plays = Ledger::new("calendar personal me Work");
        plays.add(at(7, 1), "holiday", "**Holiday** again");
        plays.write(&drive, &folder, "Work", "Calendar", &mut Report::default()).expect("write");
        assert!(read("2026-05").contains("Holiday"));
    }

    #[test]
    fn keys_that_start_alike_or_only_differ_in_spacing_keep_separate_histories() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        let at = Utc.with_ymd_and_hms(2026, 5, 12, 9, 0, 0).single().expect("time");
        let long = "x".repeat(200);
        let folder = |name: &str| VPath::parse(&format!("/personal/calendar/me/{name}")).expect("path");
        for (key, folder_name, line) in [
            (format!("calendar personal me {long} Work"), "a", "**Work thing**"),
            (format!("calendar personal me {long} Home"), "b", "**Home thing**"),
        ] {
            let mut ledger = Ledger::new(key);
            ledger.add(at, "event", line);
            ledger.write(&drive, &folder(folder_name), "Cal", "Calendar", &mut Report::default()).expect("write");
        }
        let a = std::fs::read_to_string(drive.os_path(&folder("a").join("2026-05.md").expect("p"))).expect("a");
        assert!(a.contains("Work thing") && !a.contains("Home thing"), "{a}");
    }

    #[test]
    fn entries_added_if_new_keep_what_is_there_under_any_of_their_ids() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        let folder = VPath::parse("/personal/spotify/me/listening").expect("path");
        let at = |h: u32, m: u32, s: u32| Utc.with_ymd_and_hms(2026, 5, 12, h, m, s).single().expect("time");
        let read = || std::fs::read_to_string(drive.os_path(&folder.join("2026-05.md").expect("p"))).expect("read");

        let mut export = Ledger::new("spotify personal me plays");
        export.add(at(16, 14, 59), "a@16:14|A", "**One** — A · Album (3:50)");
        assert_eq!(export.write(&drive, &folder, "Listening", "Spotify", &mut Report::default()).expect("write"), 1);

        let mut live = Ledger::new("spotify personal me plays");
        // The same play: under its own id it keeps the export's fuller line…
        live.add_if_new(at(16, 14, 59), "a@16:14|A", "**One** — A", Vec::new());
        // …and under the next minute's id, or another artist's, it's known by how the ids start.
        live.add_if_new(at(16, 15, 0), "a@16:15|A", "**One** — A", vec![(at(16, 14, 0), "a@16:14|".to_owned())]);
        live.add_if_new(at(16, 14, 30), "a@16:14|B", "**One** — B", vec![(at(16, 14, 0), "a@16:14|".to_owned())]);
        // Something new is added, even twice in a row a minute apart.
        live.add_if_new(at(17, 0, 0), "b@17:00", "**Two** — B", vec![(at(17, 1, 0), "b@17:01".to_owned())]);
        live.add_if_new(at(17, 1, 0), "b@17:01", "**Two** — B", vec![(at(17, 0, 0), "b@17:00".to_owned())]);
        // And what this write adds outright counts too.
        live.add(at(18, 0, 0), "c@18:00", "**Three** — C · Album");
        live.add_if_new(at(18, 1, 0), "c@18:01", "**Three** — C", vec![(at(18, 0, 0), "c@18:00".to_owned())]);
        let new = live.write(&drive, &folder, "Listening", "Spotify", &mut Report::default()).expect("write");
        let text = read();
        assert!(text.contains("**One** — A · Album (3:50)") && text.matches("**One**").count() == 1, "{text}");
        assert!(text.contains("entries: 4") && text.matches("**Two**").count() == 2, "{text}");
        assert!(text.contains("**Three** — C · Album") && text.matches("**Three**").count() == 1, "{text}");
        assert_eq!(new, 3, "only what it didn't have counts as new");
    }

    #[test]
    fn the_fullest_record_takes_the_place_of_what_was_saved_for_it_even_across_a_month() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        let folder = VPath::parse("/personal/spotify/me/listening").expect("path");
        let read = |month: &str| {
            std::fs::read_to_string(drive.os_path(&folder.join(&format!("{month}.md")).expect("p"))).unwrap_or_default()
        };
        // The last minute of a month, in this computer's time.
        let midnight = Local.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).single().expect("time").with_timezone(&Utc);
        let before = midnight - chrono::Duration::seconds(1);
        let key = |at: DateTime<Utc>, by: &str| format!("{}|One|{by}", at.timestamp() / 60);
        let start = |at: DateTime<Utc>| (at, format!("{}|One|", at.timestamp() / 60));

        let mut live = Ledger::new("spotify personal me plays");
        live.add_if_new(midnight, key(midnight, "A"), "**One** — A", Vec::new());
        live.add(midnight, "other", "**Other**");
        live.write(&drive, &folder, "Listening", "Spotify", &mut Report::default()).expect("write");
        assert!(read("2026-06").contains("**One** — A"));

        // The export says it ended a second earlier, in May, and by another artist.
        let mut export = Ledger::new("spotify personal me plays");
        export.add_replacing(
            before,
            key(before, "B"),
            "**One** — B · Album (3:50)",
            vec![start(before), start(midnight)],
        );
        // Entries added now never replace each other.
        export.add_replacing(before, key(before, "C"), "**One** — C · Album (0:20)", vec![start(before)]);
        let new = export.write(&drive, &folder, "Listening", "Spotify", &mut Report::default()).expect("write");
        assert_eq!(new, 2);
        let (may, june) = (read("2026-05"), read("2026-06"));
        assert!(may.contains("**One** — B · Album (3:50)") && may.contains("**One** — C"), "{may}");
        assert!(!june.contains("**One**") && june.contains("**Other**") && june.contains("entries: 1"), "{june}");
    }

    #[test]
    fn a_history_saved_under_a_former_key_joins_the_new_one_without_losing_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        let folder = VPath::parse("/personal/calendar/me/Work").expect("path");
        let at = |m: u32, d: u32| Utc.with_ymd_and_hms(2026, m, d, 12, 0, 0).single().expect("time");
        let read = |month: &str| {
            std::fs::read_to_string(drive.os_path(&folder.join(&format!("{month}.md")).expect("p"))).unwrap_or_default()
        };
        let mut old = Ledger::new("calendar personal me Work").with_moves();
        old.add(at(5, 4), "standup", "**Standup**");
        old.add(at(5, 20), "offsite", "**Offsite**");
        old.write(&drive, &folder, "Work", "Calendar", &mut Report::default()).expect("write");
        // A month saved before keys were hashed, too.
        let unhashed = drive.state_dir().join(format!("{}2026-04.json", unhashed_prefix("calendar personal me Work")));
        std::fs::write(&unhashed, r#"{"april":{"at":1775995200,"line":"**April thing**"}}"#).expect("april");

        let new_key = || Ledger::new("calendar\u{1f}personal\u{1f}me\u{1f}Work").formerly("calendar personal me Work");
        let mut next = new_key().with_moves();
        next.add(at(5, 12), "review", "**Design review**");
        next.write(&drive, &folder, "Work", "Calendar", &mut Report::default()).expect("write");
        let may = read("2026-05");
        assert!(
            may.contains("**Standup**") && may.contains("**Offsite**") && may.contains("**Design review**"),
            "{may}"
        );
        assert!(!unhashed.exists(), "the April month moved to the new name");

        // Saved under both names (the old one written meanwhile by an older Savant, with ids filed
        // differently): the new name's month keeps what it has, and is written again.
        let mut older = Ledger::new("calendar personal me Work");
        older.add(at(5, 12), "review", "**Old title**");
        older.add(at(5, 4), "standup-series", "**Standup**");
        older.write(&drive, &folder, "Work", "Calendar", &mut Report::default()).expect("write");
        new_key().with_moves().write(&drive, &folder, "Work", "Calendar", &mut Report::default()).expect("write");
        let may = read("2026-05");
        assert!(may.contains("**Design review**") && !may.contains("Old title"), "{may}");
        assert!(may.contains("entries: 3") && may.matches("**Standup**").count() == 1, "{may}");
        let mut april = new_key();
        april.add(at(4, 30), "later", "**Later**");
        april.write(&drive, &folder, "Work", "Calendar", &mut Report::default()).expect("write");
        assert!(read("2026-04").contains("**April thing**") && read("2026-04").contains("**Later**"));
    }

    #[test]
    fn histories_written_at_the_same_time_keep_every_entry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        let folder = VPath::parse("/personal/spotify/me/listening").expect("path");
        std::thread::scope(|scope| {
            for writer in 0..4 {
                let (drive, folder) = (&drive, &folder);
                scope.spawn(move || {
                    for n in 0..10 {
                        let at = Utc.with_ymd_and_hms(2026, 5, 12, writer, n, 0).single().expect("time");
                        let mut ledger = Ledger::new("spotify personal me plays");
                        ledger.add(at, format!("{writer}-{n}"), format!("**Song {writer}-{n}**"));
                        ledger.write(drive, folder, "Listening", "Spotify", &mut Report::default()).expect("write");
                    }
                });
            }
        });
        let text = std::fs::read_to_string(drive.os_path(&folder.join("2026-05.md").expect("p"))).expect("read");
        assert!(text.contains("entries: 40"), "{text}");
    }
}
