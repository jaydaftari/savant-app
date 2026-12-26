//! Calendars from .ics files (Google Calendar, Apple Calendar, Outlook, or Google Takeout's
//! "Calendar"): every event, filed by month under its calendar's name:
//!
//! ```text
//! /personal/calendar/me/Work/2026-05.md        events by day: time, title, place, people, notes
//! /personal/calendar/me/Family/2026-06.md
//! ```
//!
//! Events are kept by their id, so importing a newer export replaces an event that was renamed or
//! cancelled instead of listing it twice. Repeating events are listed once, at their first date,
//! with the rule in words; occurrences that were moved or cancelled are listed on their own.
//!
//! Without an account given, a Google export is filed under its Google account when it says which
//! (see `account_in`), so it shares one history with that account's live sync.
//!
//! The line format here (`NAME;PARAM=value:VALUE`, folded lines, `\n` escapes) is shared with
//! vCard, so `contacts` reads its files with the same helpers.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, TimeZone, Utc, Weekday};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{one_line, unescape_html};
use crate::ingest::ledger::Ledger;
use crate::ingest::{Report, safe_name, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "calendar",
    name: "Calendar (.ics)",
    category: Category::Notes,
    service: "calendar",
    brings: "Events from Google, Apple or Outlook calendars.",
    steps: &[
        "Export your calendar as .ics: Google Calendar → Settings → Import & export → Export; Apple Calendar → File → Export; Outlook → Save calendar.",
        "Pick the .ics file (or the .zip with one per calendar) and import it.",
    ],
    url: None,
    accepts: &["ics", "zip"],
    live: Some("google"),
    default_vault: "personal",
    unit: ("event", "events"),
};

/// The most people listed for one event; the rest are counted.
const MAX_PEOPLE: usize = 15;

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut report = Report::default();
    let mut parsed: Vec<(String, Calendar)> = Vec::new();
    for name in export.matching(|n| n.ends_with(".ics") || n.ends_with(".ical")) {
        let file = archive::file_name(name);
        let calendar = parse_calendar(&export.read(name)?);
        if !calendar.recognised {
            report.warnings.push(format!("{file}: not a calendar file"));
            continue;
        }
        let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
        parsed.push((stem.to_owned(), calendar));
    }
    if parsed.is_empty() {
        return Err(Error::Import(
            "this doesn't look like a calendar export: pick the .ics file (or the .zip of them) your calendar app exported"
                .into(),
        ));
    }
    // Not told whose it is: the Google account it's from, when that's clear, so it shares one
    // history with that account's live Calendar sync.
    let found = if target.account.is_some_and(|a| !a.trim().is_empty()) {
        None
    } else {
        account_in(drive, target.vault, &parsed)?
    };
    let account = target.account(found);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut calendars: BTreeMap<String, Ledger> = BTreeMap::new();

    for (stem, calendar) in &parsed {
        let title = calendar.name.clone().unwrap_or_else(|| one_line(stem));
        let ledger = calendars
            .entry(title.clone())
            // Keyed by the calendar's folder, like live Google Calendar sync, so the two share one history.
            .or_insert_with(|| history(target.vault, &account, &safe_name(&title)));
        // Changed occurrences after the events they belong to: one that changed a repeating event's
        // first date takes the series' place there (see `event_entry`), even in another month.
        let mut events: Vec<&Vec<Line>> = calendar.events.iter().collect();
        events.sort_by_key(|lines| lines.iter().any(|l| l.name == "RECURRENCE-ID"));
        let mut entries: Vec<(String, DateTime<Utc>, Option<NaiveDate>, String)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut skipped = 0;
        for event in events {
            let Some((at, id, line)) = event_entry(event, &calendar.zones) else {
                skipped += 1;
                continue;
            };
            let entry = (id.clone(), at, whole_day(event, &calendar.zones), line);
            match index.get(&id) {
                Some(&i) => entries[i] = entry,
                None => {
                    index.insert(id, entries.len());
                    entries.push(entry);
                }
            }
        }
        for (id, at, day, line) in entries {
            match day {
                Some(day) => ledger.add_day(day, id, line),
                None => ledger.add(at, id, line),
            }
        }
        if skipped > 0 {
            report.warnings.push(format!("{title}: {skipped} events without a start date were skipped"));
        }
    }

    for (title, ledger) in calendars {
        ledger.write(drive, &base.join(&safe_name(&title))?, &title, "Calendar", &mut report)?;
    }
    Ok(report)
}

/// The name of a calendar's history (its saved entries), shared by this import and live Google
/// Calendar sync so both file into one: the vault, the account and the calendar's folder, joined
/// with a character no name contains, so different names never make the same key.
pub fn history_key(vault: &str, account: &str, folder: &str) -> String {
    ["calendar", vault, account, folder].join("\u{1f}")
}

/// A calendar's history (see [`history_key`]). Before that key, the names were joined with spaces:
/// what was saved then joins it.
pub fn history(vault: &str, account: &str, folder: &str) -> Ledger {
    Ledger::new(history_key(vault, account, folder))
        .formerly(format!("calendar {vault} {account} {folder}"))
        .with_moves()
}

/// Whose calendars these are, when the import isn't told: the Google account they came from, so
/// they join that account's live Calendar sync (`calendar/<email>/…`) instead of `calendar/me/…`.
/// Only when the export says so plainly, in this order:
///
/// 1. A calendar named after an email address: Google names your main calendar after your address
///    (its `X-WR-CALNAME`, and its file in Google's export, `alex@gmail.com.ics`). Only when the
///    export names one address that way.
/// 2. For an export from Google, the Google connection with Calendar in the vault it's imported
///    into, when there's exactly one — unless the events say they're someone else's (step 3).
/// 3. The one address that's on every event naming people (as organizer or guest) and that
///    answered someone else's invitation — only a calendar's owner does both. Ids that are
///    calendars, not people (`…@group.calendar.google.com`), never count.
fn account_in(drive: &Drive, vault: &str, calendars: &[(String, Calendar)]) -> Result<Option<String>> {
    let mut named: Vec<String> = calendars
        .iter()
        .flat_map(|(stem, calendar)| [calendar.name.as_deref(), Some(stem.as_str())])
        .flatten()
        .filter_map(person_address)
        .collect();
    named.sort();
    named.dedup();
    if let [only] = named.as_slice() {
        return Ok(Some(only.clone()));
    }
    let owner = owner_of(calendars);
    let google = calendars.iter().any(|(stem, calendar)| calendar.google || is_calendar_id(stem));
    if google {
        let config = drive.config()?;
        let mut connected = config
            .connections
            .iter()
            .filter(|c| c.provider == "google" && c.vault == vault && c.services.iter().any(|s| s == "calendar"));
        if let (Some(only), None) = (connected.next(), connected.next())
            && owner.as_ref().is_none_or(|o| o.eq_ignore_ascii_case(&only.account))
        {
            return Ok(Some(only.account.clone()));
        }
    }
    Ok(owner)
}

/// The address every event with people has, that answered someone else's invitation (see
/// [`account_in`]); `None` unless exactly one does, over at least two such events.
fn owner_of(calendars: &[(String, Calendar)]) -> Option<String> {
    let mut with_people = 0;
    let mut on: HashMap<String, usize> = HashMap::new();
    let mut answered: Vec<String> = Vec::new();
    for lines in calendars.iter().flat_map(|(_, c)| &c.events) {
        let address = |line: &Line| {
            let value = line.value.trim();
            value.get(..7).filter(|p| p.eq_ignore_ascii_case("mailto:")).and_then(|_| person_address(&value[7..]))
        };
        let organizer = lines.iter().find(|l| l.name == "ORGANIZER").and_then(address);
        let mut here: Vec<String> = organizer.iter().cloned().collect();
        for attendee in lines.iter().filter(|l| l.name == "ATTENDEE") {
            let Some(who) = address(attendee) else { continue };
            let replied = attendee
                .param("PARTSTAT")
                .is_some_and(|p| ["ACCEPTED", "TENTATIVE", "DECLINED"].iter().any(|r| p.eq_ignore_ascii_case(r)));
            if replied && organizer.as_ref().is_some_and(|o| *o != who) && !answered.contains(&who) {
                answered.push(who.clone());
            }
            here.push(who);
        }
        here.sort();
        here.dedup();
        if here.is_empty() {
            continue;
        }
        with_people += 1;
        for who in here {
            *on.entry(who).or_default() += 1;
        }
    }
    let mut owners = on.into_iter().filter(|(who, n)| *n == with_people && answered.contains(who)).map(|(who, _)| who);
    match (owners.next(), owners.next()) {
        (Some(owner), None) if with_people >= 2 => Some(owner),
        _ => None,
    }
}

/// `text` as a person's email address (lowercased), if it is one — not a calendar's own id.
fn person_address(text: &str) -> Option<String> {
    let text = text.trim().to_lowercase();
    let (local, domain) = text.split_once('@')?;
    let plain = |s: &str| !s.is_empty() && !s.contains(['@', '/', '\\', ' ', ':', '<', '>', '"', '(', ')', ',', ';']);
    (plain(local) && plain(domain) && domain.contains('.') && !domain.ends_with('.') && !is_calendar_id(&text))
        .then_some(text)
}

/// A Google calendar's own id rather than a person's (`…@group.calendar.google.com`, rooms,
/// holidays), or a file named after one in Google's export (`Work_abc@group.calendar.google.com`).
fn is_calendar_id(text: &str) -> bool {
    text.to_lowercase().ends_with("calendar.google.com")
}

// ---- The line format shared by .ics and .vcf ----

/// One line of an .ics or .vcf file, `NAME;PARAM=value:VALUE`, e.g.
/// `DTSTART;TZID=Europe/Paris:20260512T090000`. vCard names can have a group (`item1.EMAIL`).
pub(crate) struct Line {
    /// Lowercased, "" when there's none.
    pub group: String,
    /// Uppercased.
    pub name: String,
    /// (name uppercased, value without quotes). A bare vCard 2.1 parameter (`TEL;HOME:`) is a TYPE.
    pub params: Vec<(String, String)>,
    /// As written (still escaped).
    pub value: String,
}

impl Line {
    /// The first value of a parameter.
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Every value of a parameter, split on commas (`TYPE=work,voice;TYPE=pref` → work, voice, pref).
    pub fn param_values(&self, name: &str) -> Vec<String> {
        self.params
            .iter()
            .filter(|(n, _)| n == name)
            .flat_map(|(_, v)| v.split(',').map(|s| s.trim().to_owned()))
            .filter(|s| !s.is_empty())
            .collect()
    }
}

/// Joins folded lines: a line break followed by a space or tab continues the line. Done on bytes,
/// because a fold can fall in the middle of a character.
pub(crate) fn unfold(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let folded = match bytes[i] {
            b'\r' if bytes.get(i + 1) == Some(&b'\n') && matches!(bytes.get(i + 2), Some(b' ' | b'\t')) => 3,
            b'\n' if matches!(bytes.get(i + 1), Some(b' ' | b'\t')) => 2,
            _ => 0,
        };
        if folded > 0 {
            i += folded;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// Text in UTF-8, or in Latin-1 when it isn't valid UTF-8 (older phones and Outlook write that).
pub(crate) fn decode(bytes: &[u8]) -> String {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    };
    text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text)
}

/// Reads one line. `None` for anything that isn't `NAME[;params]:value`.
pub(crate) fn parse_line(line: &str) -> Option<Line> {
    let end = line.find([';', ':'])?;
    let full = line[..end].trim();
    let (group, name) = match full.rsplit_once('.') {
        Some((group, name)) => (group.to_lowercase(), name.to_uppercase()),
        None => (String::new(), full.to_uppercase()),
    };
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let mut params = Vec::new();
    let mut rest = &line[end..];
    while let Some(after) = rest.strip_prefix(';') {
        let stop = after.find(['=', ';', ':']).unwrap_or(after.len());
        let param = after[..stop].trim().to_uppercase();
        let tail = &after[stop..];
        match tail.strip_prefix('=') {
            Some(raw) => {
                // A value runs to the next `;` or `:` outside quotes.
                let mut value = String::new();
                let mut quoted = false;
                let mut used = raw.len();
                for (i, c) in raw.char_indices() {
                    match c {
                        '"' => quoted = !quoted,
                        ';' | ':' if !quoted => {
                            used = i;
                            break;
                        }
                        c => value.push(c),
                    }
                }
                params.push((param, value));
                rest = &raw[used..];
            }
            None => {
                if !param.is_empty() {
                    params.push(("TYPE".to_owned(), param));
                }
                rest = tail;
            }
        }
    }
    let value = rest.strip_prefix(':')?;
    Some(Line { group, name, params, value: value.to_owned() })
}

/// Undoes text escapes: `\n` is a line break, and `\,` `\;` `\\` (and Google's `\:`) the
/// character itself.
pub(crate) fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// Splits a value on a separator that isn't escaped (the `;` between an address's parts), and
/// unescapes each part.
pub(crate) fn split_unescaped(value: &str, separator: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            current.push(c);
            if let Some(next) = chars.next() {
                current.push(next);
            }
        } else if c == separator {
            parts.push(unescape(&std::mem::take(&mut current)));
        } else {
            current.push(c);
        }
    }
    parts.push(unescape(&current));
    parts
}

// ---- Calendars ----

#[derive(Default)]
struct Calendar {
    /// It had a VCALENDAR or an event in it.
    recognised: bool,
    /// X-WR-CALNAME, the name the calendar app shows.
    name: Option<String>,
    /// Google Calendar made it (its PRODID).
    google: bool,
    zones: HashMap<String, Zone>,
    /// Each event's lines (not those of its reminders).
    events: Vec<Vec<Line>>,
}

fn parse_calendar(bytes: &[u8]) -> Calendar {
    let text = decode(&unfold(bytes));
    let mut calendar = Calendar::default();
    let mut stack: Vec<String> = Vec::new();
    let mut event = Vec::new();
    let mut observance = Vec::new();
    let mut zone = Zone::default();
    let mut zone_id: Option<String> = None;
    for raw in text.lines() {
        let Some(line) = parse_line(raw.trim_end_matches('\r')) else { continue };
        match line.name.as_str() {
            "BEGIN" => {
                let what = line.value.trim().to_uppercase();
                match what.as_str() {
                    "VCALENDAR" => calendar.recognised = true,
                    "VEVENT" => {
                        calendar.recognised = true;
                        event.clear();
                    }
                    "VTIMEZONE" => (zone, zone_id) = (Zone::default(), None),
                    "STANDARD" | "DAYLIGHT" => observance.clear(),
                    _ => {}
                }
                stack.push(what);
            }
            "END" => {
                let what = line.value.trim().to_uppercase();
                // Back to the matching BEGIN, so a missing END doesn't swallow the rest of the file.
                let Some(at) = stack.iter().rposition(|s| *s == what) else { continue };
                stack.truncate(at);
                match what.as_str() {
                    "VEVENT" => calendar.events.push(std::mem::take(&mut event)),
                    "STANDARD" | "DAYLIGHT" => zone.observances.extend(Observance::read(&observance)),
                    "VTIMEZONE" => {
                        if let Some(id) = zone_id.take() {
                            calendar.zones.insert(id, std::mem::take(&mut zone));
                        }
                    }
                    _ => {}
                }
            }
            _ => match stack.last().map(String::as_str) {
                Some("VEVENT") => event.push(line),
                Some("STANDARD" | "DAYLIGHT") => observance.push(line),
                Some("VTIMEZONE") if line.name == "TZID" => zone_id = Some(line.value.trim().to_owned()),
                Some("VCALENDAR") if line.name == "X-WR-CALNAME" && calendar.name.is_none() => {
                    calendar.name = Some(one_line(&unescape(&line.value))).filter(|n| !n.is_empty());
                }
                Some("VCALENDAR") if line.name == "PRODID" => {
                    calendar.google |= line.value.contains("Google Calendar") || line.value.contains("Google Inc");
                }
                _ => {}
            },
        }
    }
    calendar
}

/// When an event starts or ends: a day (all-day events) or a moment.
#[derive(Clone, Copy, Debug, PartialEq)]
enum When {
    Day(NaiveDate),
    At(DateTime<Utc>),
}

impl When {
    fn instant(self) -> DateTime<Utc> {
        match self {
            Self::Day(day) => {
                let midnight = day.and_hms_opt(0, 0, 0).unwrap_or_default();
                Local.from_local_datetime(&midnight).earliest().map_or_else(|| midnight.and_utc(), |t| t.to_utc())
            }
            Self::At(at) => at,
        }
    }
}

/// A DTSTART-style value: `20260512` (a day), `20260512T163000Z` (UTC), or a local time in the
/// line's TZID (or this computer's zone when there's none, or it can't be worked out).
fn when(line: &Line, zones: &HashMap<String, Zone>) -> Option<When> {
    let value = line.value.trim();
    let is_day = line.param("VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE"))
        || (value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit()));
    if is_day {
        return NaiveDate::parse_from_str(value.get(..8)?, "%Y%m%d").ok().map(When::Day);
    }
    let (text, utc) = match value.strip_suffix(['Z', 'z']) {
        Some(text) => (text, true),
        None => (value, false),
    };
    let naive = NaiveDateTime::parse_from_str(text, "%Y%m%dT%H%M%S")
        .or_else(|_| NaiveDateTime::parse_from_str(text, "%Y%m%dT%H%M"))
        .ok()?;
    Some(When::At(if utc { naive.and_utc() } else { in_zone(zones, line.param("TZID"), naive) }))
}

/// A local time in a named zone, as a moment. Zones come from the file's own VTIMEZONE blocks;
/// a name with no block (other than UTC) is taken as this computer's zone.
fn in_zone(zones: &HashMap<String, Zone>, tzid: Option<&str>, naive: NaiveDateTime) -> DateTime<Utc> {
    if let Some(id) = tzid.map(|t| t.trim().trim_matches('"')) {
        if let Some(offset) = zones.get(id).and_then(|z| z.offset_at(naive))
            && let Some(utc) = naive.checked_sub_signed(Duration::seconds(i64::from(offset)))
        {
            return utc.and_utc();
        }
        let utc = ["UTC", "GMT", "Z", "Etc/UTC", "Etc/GMT", "Universal", "Zulu", "Coordinated Universal Time"];
        if utc.iter().any(|u| u.eq_ignore_ascii_case(id)) {
            return naive.and_utc();
        }
    }
    Local.from_local_datetime(&naive).earliest().map_or_else(|| naive.and_utc(), |t| t.to_utc())
}

/// A time zone as a VTIMEZONE block describes it: standard and daylight time, and when each starts.
#[derive(Default)]
struct Zone {
    observances: Vec<Observance>,
}

impl Zone {
    /// Seconds ahead of UTC at a local time: the offset of whichever observance started last.
    fn offset_at(&self, local: NaiveDateTime) -> Option<i32> {
        let mut latest: Option<(NaiveDateTime, i32)> = None;
        for o in &self.observances {
            for onset in o.onsets(local.year()) {
                if onset <= local && latest.is_none_or(|(at, _)| onset > at) {
                    latest = Some((onset, o.to));
                }
            }
        }
        latest.map(|(_, to)| to).or_else(|| self.observances.iter().min_by_key(|o| o.start).map(|o| o.from))
    }
}

/// STANDARD or DAYLIGHT: from `start` (and every year, by `rule`) clocks are `to` seconds ahead of UTC.
struct Observance {
    start: NaiveDateTime,
    from: i32,
    to: i32,
    rule: Option<YearlyRule>,
    dates: Vec<NaiveDateTime>,
}

impl Observance {
    fn read(lines: &[Line]) -> Option<Self> {
        let get = |name: &str| lines.iter().find(|l| l.name == name).map(|l| l.value.trim());
        let start = NaiveDateTime::parse_from_str(get("DTSTART")?.trim_end_matches('Z'), "%Y%m%dT%H%M%S").ok()?;
        let to = offset_seconds(get("TZOFFSETTO")?)?;
        let dates = lines
            .iter()
            .filter(|l| l.name == "RDATE")
            .flat_map(|l| l.value.split(',').map(str::to_owned).collect::<Vec<_>>())
            .filter_map(|d| NaiveDateTime::parse_from_str(d.trim().trim_end_matches('Z'), "%Y%m%dT%H%M%S").ok())
            .collect();
        Some(Self {
            start,
            from: get("TZOFFSETFROM").and_then(offset_seconds).unwrap_or(to),
            to,
            rule: get("RRULE").and_then(YearlyRule::read),
            dates,
        })
    }

    /// When it started, around `year`: its first start, extra dates, and this and last year's.
    fn onsets(&self, year: i32) -> Vec<NaiveDateTime> {
        let mut out = vec![self.start];
        out.extend(&self.dates);
        if let Some(rule) = &self.rule {
            for y in [year - 1, year] {
                if let Some(day) = rule.day_in(y) {
                    let at = day.and_time(self.start.time());
                    if at >= self.start && rule.until.is_none_or(|until| at <= until) {
                        out.push(at);
                    }
                }
            }
        }
        out
    }
}

/// `FREQ=YEARLY;BYMONTH=3;BYDAY=2SU`: the day a zone changes its clocks each year.
struct YearlyRule {
    month: u32,
    /// (which one: 1 = first, -1 = last, 0 = any; the weekday). Old rules give a weekday and the
    /// days of the month it falls on instead (`BYDAY=SU;BYMONTHDAY=8,9,10,11,12,13,14`).
    nth: Option<(i32, Weekday)>,
    month_days: Vec<i32>,
    until: Option<NaiveDateTime>,
}

impl YearlyRule {
    fn read(rule: &str) -> Option<Self> {
        let parts = rule_parts(rule);
        if parts.get("FREQ").map(String::as_str) != Some("YEARLY") {
            return None;
        }
        let month = parts.get("BYMONTH")?.split(',').next()?.trim().parse().ok()?;
        let nth = parts.get("BYDAY").and_then(|d| ordinal_weekday(d.split(',').next()?));
        let month_days: Vec<i32> = parts
            .get("BYMONTHDAY")
            .map(|d| d.split(',').filter_map(|n| n.trim().parse().ok()).collect())
            .unwrap_or_default();
        let until = parts.get("UNTIL").and_then(|u| {
            let u = u.trim_end_matches('Z');
            NaiveDateTime::parse_from_str(u, "%Y%m%dT%H%M%S")
                .ok()
                .or_else(|| NaiveDate::parse_from_str(u, "%Y%m%d").ok().and_then(|d| d.and_hms_opt(23, 59, 59)))
        });
        (nth.is_some() || !month_days.is_empty()).then_some(Self { month, nth, month_days, until })
    }

    fn day_in(&self, year: i32) -> Option<NaiveDate> {
        let first = NaiveDate::from_ymd_opt(year, self.month, 1)?;
        let last = first.checked_add_months(chrono::Months::new(1))?.pred_opt()?;
        // Day `d` of the month; negative counts from the end (-1 = the last day).
        let in_month = |d: i32| {
            if d > 0 {
                NaiveDate::from_ymd_opt(year, self.month, d.unsigned_abs())
            } else if d < 0 {
                last.checked_sub_days(chrono::Days::new(u64::from((d + 1).unsigned_abs())))
            } else {
                None
            }
        };
        match self.nth {
            Some((0, weekday)) => self.month_days.iter().filter_map(|&d| in_month(d)).find(|d| d.weekday() == weekday),
            Some((n, weekday)) => {
                let mut day = if n > 0 { first } else { last };
                while day.weekday() != weekday {
                    day = if n > 0 { day.succ_opt()? } else { day.pred_opt()? };
                }
                // In i64, so even BYDAY=-2147483648SU can't overflow (it just isn't in the month).
                let weeks = (i64::from(n).abs() - 1) * if n > 0 { 7 } else { -7 };
                let day = day.checked_add_signed(Duration::try_days(weeks)?)?;
                (day.month() == self.month).then_some(day)
            }
            None => self.month_days.first().and_then(|&d| in_month(d)),
        }
    }
}

/// `+0100` or `-0700` (or with seconds) as seconds ahead of UTC.
fn offset_seconds(text: &str) -> Option<i32> {
    let text = text.trim();
    let (sign, rest) = match text.as_bytes().first()? {
        b'-' => (-1, &text[1..]),
        b'+' => (1, &text[1..]),
        _ => (1, text),
    };
    let digits: Vec<i32> = rest.chars().filter_map(|c| c.to_digit(10)).map(|d| d as i32).collect();
    if digits.len() < 4 {
        return None;
    }
    let pair = |i: usize| digits.get(i).zip(digits.get(i + 1)).map_or(0, |(a, b)| a * 10 + b);
    Some(sign * (pair(0) * 3600 + pair(2) * 60 + pair(4)))
}

/// `FREQ=WEEKLY;BYDAY=MO` → FREQ → WEEKLY, BYDAY → MO.
fn rule_parts(rule: &str) -> HashMap<String, String> {
    rule.split(';')
        .filter_map(|part| part.split_once('='))
        .map(|(k, v)| (k.trim().to_uppercase(), v.trim().to_uppercase()))
        .collect()
}

/// `2SU` → (2, Sunday), `-1FR` → (-1, Friday), `MO` → (0, Monday).
fn ordinal_weekday(text: &str) -> Option<(i32, Weekday)> {
    let text = text.trim();
    let split = text.len().checked_sub(2)?;
    let weekday = match text.get(split..)? {
        "MO" => Weekday::Mon,
        "TU" => Weekday::Tue,
        "WE" => Weekday::Wed,
        "TH" => Weekday::Thu,
        "FR" => Weekday::Fri,
        "SA" => Weekday::Sat,
        "SU" => Weekday::Sun,
        _ => return None,
    };
    let n = match text[..split].trim_start_matches('+') {
        "" => 0,
        n => n.parse().ok()?,
    };
    Some((n, weekday))
}

fn weekday_name(day: Weekday) -> &'static str {
    match day {
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
        Weekday::Sun => "Sunday",
    }
}

/// A repeat rule in words: `FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE;COUNT=6` → "repeats every 2 weeks on
/// Monday and Wednesday, 6 times". Rules this can't put in words are shown as written.
fn rule_in_words(rule: &str) -> String {
    let parts = rule_parts(rule);
    let interval: u32 = parts.get("INTERVAL").and_then(|i| i.parse().ok()).filter(|i| *i > 1).unwrap_or(1);
    let unit = match parts.get("FREQ").map(String::as_str) {
        Some("DAILY") => "day",
        Some("WEEKLY") => "week",
        Some("MONTHLY") => "month",
        Some("YEARLY") => "year",
        _ => return format!("repeats ({})", one_line(rule)),
    };
    let mut words = match (interval, unit) {
        (1, "day") => "repeats daily".to_owned(),
        (1, unit) => format!("repeats {unit}ly"),
        (n, unit) => format!("repeats every {n} {unit}s"),
    };
    if let Some(days) = parts.get("BYDAY") {
        let names: Vec<String> = days
            .split(',')
            .filter_map(ordinal_weekday)
            .map(|(n, day)| {
                let which = match n {
                    1 => "the first ",
                    2 => "the second ",
                    3 => "the third ",
                    4 => "the fourth ",
                    5 => "the fifth ",
                    -1 => "the last ",
                    -2 => "the second to last ",
                    _ => "",
                };
                format!("{which}{}", weekday_name(day))
            })
            .collect();
        if let Some((last, rest)) = names.split_last() {
            let list = if rest.is_empty() { last.clone() } else { format!("{} and {last}", rest.join(", ")) };
            words.push_str(&format!(" on {list}"));
        }
    } else if let Some(days) = parts.get("BYMONTHDAY") {
        words.push_str(&format!(" on day {}", days.replace(',', ", ")));
    }
    if let Some(count) = parts.get("COUNT") {
        words.push_str(&format!(", {count} times"));
    }
    if let Some(until) = parts.get("UNTIL") {
        let line = Line { group: String::new(), name: "UNTIL".into(), params: Vec::new(), value: until.clone() };
        if let Some(end) = when(&line, &HashMap::new()) {
            let day = match end {
                When::Day(day) => day,
                When::At(at) => at.with_timezone(&Local).date_naive(),
            };
            words.push_str(&format!(" until {}", day.format("%-d %B %Y")));
        }
    }
    words
}

/// `PT1H30M`, `P1D`, `P2W` as a length of time. `None` for anything else, including lengths too
/// long to be real (`P9999999999999W`).
fn duration(text: &str) -> Option<Duration> {
    let rest = text.trim().trim_start_matches('+').strip_prefix('P')?;
    let mut total = Duration::zero();
    let mut number = String::new();
    for c in rest.chars() {
        match c {
            '0'..='9' => number.push(c),
            'T' => {}
            unit => {
                let n: i64 = number.parse().ok()?;
                number.clear();
                let part = match unit {
                    'W' => Duration::try_weeks(n),
                    'D' => Duration::try_days(n),
                    'H' => Duration::try_hours(n),
                    'M' => Duration::try_minutes(n),
                    'S' => Duration::try_seconds(n),
                    _ => None,
                }?;
                total = total.checked_add(&part)?;
            }
        }
    }
    Some(total)
}

/// Descriptions are sometimes HTML (Google Calendar writes some that way): tags become spaces.
fn plain_text(text: &str) -> String {
    let lower = text.to_lowercase();
    if !(lower.contains("<br") || lower.contains("</") || lower.contains("<p>")) {
        return one_line(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    one_line(&unescape_html(&out))
}

/// A person on an invite: their name, or their address without `mailto:`.
fn person(line: &Line) -> Option<String> {
    let value = line.value.trim();
    let address = value.get(..7).filter(|p| p.eq_ignore_ascii_case("mailto:")).map_or(value, |_| &value[7..]);
    let name = line.param("CN").map(one_line).filter(|n| !n.is_empty());
    name.or_else(|| Some(address.to_owned()).filter(|a| !a.is_empty()))
}

/// One event as a ledger entry: (when it starts, its id, the line to show).
/// The day of an all-day event.
fn whole_day(lines: &[Line], zones: &HashMap<String, Zone>) -> Option<NaiveDate> {
    match when(lines.iter().find(|l| l.name == "DTSTART")?, zones)? {
        When::Day(day) => Some(day),
        When::At(_) => None,
    }
}

fn event_entry(lines: &[Line], zones: &HashMap<String, Zone>) -> Option<(DateTime<Utc>, String, String)> {
    let get = |name: &str| lines.iter().find(|l| l.name == name);
    let text = |name: &str| get(name).map(|l| one_line(&unescape(&l.value))).filter(|t| !t.is_empty());
    let start = when(get("DTSTART")?, zones)?;
    let end = get("DTEND").and_then(|l| when(l, zones)).or_else(|| {
        let length = duration(&get("DURATION")?.value)?;
        Some(match start {
            When::Day(day) => When::Day(day.checked_add_signed(length)?),
            // An end past the end of time is no end at all.
            When::At(at) => When::At(at.checked_add_signed(length)?),
        })
    });
    let title = text("SUMMARY").unwrap_or_else(|| "(no title)".to_owned());
    let mut line = format!("**{title}**");
    match (start, end) {
        (When::Day(first), end) => {
            line.push_str(" · all day");
            let last = match end {
                Some(When::Day(end)) => end.pred_opt(),
                _ => None,
            };
            if let Some(last) = last.filter(|l| *l > first) {
                line.push_str(&format!(", until {}", last.format("%A %-d %B")));
            }
        }
        (When::At(from), Some(When::At(to))) if to > from => {
            let (from, to) = (from.with_timezone(&Local), to.with_timezone(&Local));
            let until = if from.date_naive() == to.date_naive() {
                to.format("%H:%M").to_string()
            } else {
                to.format("%a %-d %b %H:%M").to_string()
            };
            line.push_str(&format!(" (until {until})"));
        }
        _ => {}
    }
    let status = get("STATUS").map(|s| s.value.trim().to_uppercase()).unwrap_or_default();
    let recurrence = get("RECURRENCE-ID");
    match (status.as_str(), recurrence.is_some()) {
        ("CANCELLED", true) => line.push_str(" · this occurrence cancelled"),
        ("CANCELLED", false) => line.push_str(" · cancelled"),
        ("TENTATIVE", _) => line.push_str(" · tentative"),
        (_, true) => line.push_str(" · changed occurrence"),
        _ => {}
    }
    if let Some(place) = text("LOCATION") {
        line.push_str(&format!(" · at {place}"));
    }
    let mut people: Vec<String> = Vec::new();
    for attendee in lines.iter().filter(|l| l.name == "ATTENDEE") {
        // Rooms are already the location.
        if attendee
            .param("CUTYPE")
            .is_some_and(|t| t.eq_ignore_ascii_case("ROOM") || t.eq_ignore_ascii_case("RESOURCE"))
        {
            continue;
        }
        let Some(mut who) = person(attendee) else { continue };
        if attendee.param("PARTSTAT").is_some_and(|p| p.eq_ignore_ascii_case("DECLINED")) {
            who.push_str(" (declined)");
        }
        if !people.contains(&who) {
            people.push(who);
        }
    }
    if !people.is_empty() {
        let more = people.len().saturating_sub(MAX_PEOPLE);
        people.truncate(MAX_PEOPLE);
        line.push_str(&format!(" · with {}", people.join(", ")));
        if more > 0 {
            line.push_str(&format!(" and {more} more"));
        }
        // Who sent the invite (a calendar's own address isn't a person).
        let organizer = get("ORGANIZER").filter(|o| !o.value.to_lowercase().ends_with("calendar.google.com"));
        if let Some(name) = organizer.and_then(person) {
            line.push_str(&format!(" · organised by {name}"));
        }
    }
    if let Some(rule) = get("RRULE").map(|r| r.value.trim()).filter(|r| !r.is_empty()) {
        line.push_str(&format!(" · {}", rule_in_words(rule)));
    }
    if let Some(description) = get("DESCRIPTION").map(|d| plain_text(&unescape(&d.value))).filter(|d| !d.is_empty()) {
        line.push_str(&format!(" — {description}"));
    }

    let at = start.instant();
    let uid = text("UID").unwrap_or_else(|| {
        format!("no id {:016x}", crate::naming::stable_hash(format!("{}|{title}", at.timestamp()).as_bytes()))
    });
    // Occurrences of a repeating event are keyed by the series' UID and the occurrence's original
    // start (`UID|<unix seconds>`), the way live Google Calendar sync keys each occurrence it gets
    // (from `originalStartTime`). So a changed occurrence (RECURRENCE-ID: its original start) is the
    // same entry here and there, and the series itself — listed once, at its first date — is keyed
    // as its first occurrence: that's the line live sync files for that date. (Keying live sync's
    // first occurrence by the bare UID instead would need the series' first date, which Google's
    // list of single occurrences doesn't give, and changed occurrences still wouldn't match.)
    let repeats = lines.iter().any(|l| matches!(l.name.as_str(), "RRULE" | "RDATE"));
    let id = match recurrence {
        Some(r) => match when(r, zones) {
            Some(occurrence) => format!("{uid}|{}", occurrence.instant().timestamp()),
            None => format!("{uid}|{}", r.value.trim()),
        },
        None if repeats => format!("{uid}|{}", at.timestamp()),
        None => uid,
    };
    Some((at, id, line))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<Line> {
        decode(&unfold(text.as_bytes())).lines().filter_map(parse_line).collect()
    }

    #[test]
    fn folded_lines_join_even_inside_a_character() {
        // "Café" folded between the two bytes of "é".
        let mut bytes = b"SUMMARY:Caf\xc3".to_vec();
        bytes.extend_from_slice(b"\r\n \xa9 with Sarah\r\nLOCATION:Here\r\n");
        assert_eq!(decode(&unfold(&bytes)), "SUMMARY:Café with Sarah\r\nLOCATION:Here\r\n");
        assert_eq!(decode(b"FN:Ren\xe9"), "FN:René", "not UTF-8: read as Latin-1");
    }

    #[test]
    fn parameters_quotes_and_escapes_are_read() {
        let line =
            parse_line(r#"ATTENDEE;CN="Chen, Sarah";PARTSTAT=ACCEPTED:mailto:sarah@northstar.vc"#).expect("line");
        assert_eq!((line.name.as_str(), line.param("CN")), ("ATTENDEE", Some("Chen, Sarah")));
        assert_eq!(line.value, "mailto:sarah@northstar.vc");
        let tel = parse_line("item1.TEL;HOME;type=VOICE,pref:+1 555").expect("line");
        assert_eq!(tel.group, "item1");
        assert_eq!(tel.param_values("TYPE"), ["HOME", "VOICE", "pref"]);
        assert_eq!(
            unescape(r"Line one\nLine two\, with a comma\; and \\ backslash"),
            "Line one\nLine two, with a comma; and \\ backslash"
        );
        assert_eq!(split_unescaped(r";;1 Market St\, Suite 2;SF", ';'), ["", "", "1 Market St, Suite 2", "SF"]);
        assert!(parse_line("not a property").is_none());
    }

    #[test]
    fn all_day_utc_and_zoned_times_are_read() {
        let zones = parse_calendar(
            b"BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nTZID:America/Los_Angeles\r\nBEGIN:DAYLIGHT\r\nTZOFFSETFROM:-0800\r\n\
TZOFFSETTO:-0700\r\nDTSTART:19700308T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU\r\nEND:DAYLIGHT\r\nBEGIN:STANDARD\r\n\
TZOFFSETFROM:-0700\r\nTZOFFSETTO:-0800\r\nDTSTART:19701101T020000\r\nRRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU\r\n\
END:STANDARD\r\nEND:VTIMEZONE\r\nEND:VCALENDAR\r\n",
        )
        .zones;
        let at = |s: &str| when(&lines(s)[0], &zones).expect(s);
        assert_eq!(at("DTSTART;VALUE=DATE:20260512"), When::Day(NaiveDate::from_ymd_opt(2026, 5, 12).expect("day")));
        let utc = Utc.with_ymd_and_hms(2026, 5, 12, 16, 30, 0).single().expect("time");
        assert_eq!(at("DTSTART:20260512T163000Z"), When::At(utc));
        // 09:30 in Los Angeles is 16:30 UTC in May (daylight time) and 17:30 in December.
        assert_eq!(at("DTSTART;TZID=America/Los_Angeles:20260512T093000"), When::At(utc));
        let winter = Utc.with_ymd_and_hms(2026, 12, 1, 17, 30, 0).single().expect("time");
        assert_eq!(at("DTSTART;TZID=America/Los_Angeles:20261201T093000"), When::At(winter));
        assert_eq!(at("DTSTART;TZID=UTC:20260512T163000"), When::At(utc));
    }

    #[test]
    fn zone_rules_find_the_days_clocks_change() {
        let rule = YearlyRule::read("FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU").expect("rule");
        assert_eq!(rule.day_in(2026), NaiveDate::from_ymd_opt(2026, 3, 29));
        let old = YearlyRule::read("FREQ=YEARLY;BYMONTH=4;BYDAY=SU;BYMONTHDAY=1,2,3,4,5,6,7").expect("rule");
        assert_eq!(old.day_in(2026), NaiveDate::from_ymd_opt(2026, 4, 5));
        assert_eq!(offset_seconds("-0700"), Some(-7 * 3600));
        assert_eq!(offset_seconds("+0530"), Some(5 * 3600 + 30 * 60));
    }

    #[test]
    fn repeat_rules_are_put_in_words() {
        assert_eq!(rule_in_words("FREQ=WEEKLY;BYDAY=MO,WE"), "repeats weekly on Monday and Wednesday");
        assert_eq!(rule_in_words("FREQ=MONTHLY;BYDAY=-1FR;COUNT=6"), "repeats monthly on the last Friday, 6 times");
        assert_eq!(rule_in_words("FREQ=DAILY;INTERVAL=2;UNTIL=20260801"), "repeats every 2 days until 1 August 2026");
        assert_eq!(rule_in_words("FREQ=SECONDLY"), "repeats (FREQ=SECONDLY)");
        assert_eq!(duration("PT1H30M"), Some(Duration::minutes(90)));
    }

    #[test]
    fn an_event_line_has_the_essentials() {
        let event = lines(
            "UID:abc@google.com\r\nDTSTART:20260512T163000Z\r\nDTEND:20260512T173000Z\r\nSUMMARY:Seed round coffee\r\n\
LOCATION:Blue Bottle\\, Hayes Valley\r\nORGANIZER;CN=Alex Morgan:mailto:alex@gmail.com\r\n\
ATTENDEE;CN=Sarah Chen;PARTSTAT=ACCEPTED:mailto:sarah@northstar.vc\r\nATTENDEE;PARTSTAT=DECLINED:mailto:kai@savant.ai\r\n\
DESCRIPTION:Bring the deck<br>and the <b>numbers</b>\r\nRRULE:FREQ=WEEKLY;BYDAY=TU\r\n",
        );
        let (at, id, line) = event_entry(&event, &HashMap::new()).expect("event");
        assert_eq!((at.timestamp(), id.as_str()), (1_778_603_400, "abc@google.com|1778603400"), "its first occurrence");
        assert!(line.starts_with("**Seed round coffee** (until "), "{line}");
        assert!(line.contains(" · at Blue Bottle, Hayes Valley · with Sarah Chen, kai@savant.ai (declined)"), "{line}");
        assert!(
            line.contains(" · organised by Alex Morgan · repeats weekly on Tuesday — Bring the deck and the numbers"),
            "{line}"
        );

        let moved = lines(
            "UID:abc@google.com\r\nRECURRENCE-ID:20260519T163000Z\r\nDTSTART:20260520T163000Z\r\nSTATUS:CANCELLED\r\nSUMMARY:Seed round coffee\r\n",
        );
        let (_, id, line) = event_entry(&moved, &HashMap::new()).expect("event");
        assert_eq!(id, "abc@google.com|1779208200");
        assert_eq!(line, "**Seed round coffee** · this occurrence cancelled");

        let offsite = lines("DTSTART;VALUE=DATE:20260515\r\nDTEND;VALUE=DATE:20260518\r\nSUMMARY:Offsite\r\n");
        let (_, _, line) = event_entry(&offsite, &HashMap::new()).expect("event");
        assert_eq!(line, "**Offsite** · all day, until Sunday 17 May");
    }

    #[test]
    fn absurd_lengths_and_rules_are_left_out_instead_of_stopping_the_import() {
        assert_eq!(duration("P9999999999999W"), None);
        for length in ["P9999999999999W", "P100000000D", "PT9223372036854775S"] {
            let event =
                lines(&format!("UID:x\r\nDTSTART:20260512T163000Z\r\nDURATION:{length}\r\nSUMMARY:Forever\r\n"));
            let (_, _, line) = event_entry(&event, &HashMap::new()).expect(length);
            assert_eq!(line, "**Forever**", "no end that far away: {length}");
            let day =
                lines(&format!("UID:x\r\nDTSTART;VALUE=DATE:20260512\r\nDURATION:{length}\r\nSUMMARY:Forever\r\n"));
            assert!(event_entry(&day, &HashMap::new()).is_some(), "{length}");
        }
        let rule = YearlyRule::read("FREQ=YEARLY;BYMONTH=3;BYDAY=-2147483648SU").expect("rule");
        assert_eq!(rule.day_in(2026), None);
        let rule = YearlyRule::read("FREQ=YEARLY;BYMONTH=3;BYDAY=2147483647SU").expect("rule");
        assert_eq!(rule.day_in(2026), None);
    }

    #[test]
    fn calendar_history_keys_never_run_names_together() {
        assert_ne!(history_key("personal", "me Work", "Events"), history_key("personal", "me", "Work Events"));
        assert_ne!(history_key("personal", "me", "Work"), history_key("personal me", "", "Work"));
        assert_eq!(
            history_key("personal", "alex@gmail.com", "Work"),
            "calendar\u{1f}personal\u{1f}alex@gmail.com\u{1f}Work"
        );
    }
}
