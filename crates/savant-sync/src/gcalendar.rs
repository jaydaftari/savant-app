//! Google Calendar sync: every calendar in your list, one history per calendar —
//!
//! ```text
//! /personal/calendar/alex@gmail.com/Work/2026-05.md      a line per event, by day
//! ```
//!
//! A line reads `- 09:00 · **Design review** · until 10:30 · Room 4 · with Sarah Chen — agenda…`;
//! all-day events have no time (`- **Holiday** · all day`, or `all day, until Sun 5 Jul`).
//! Lines are keyed like the .ics import's (the event's iCalendar UID, plus the original start of a
//! repeating event's occurrence) in the same history, so importing an .ics export of the same
//! calendar never doubles an event. A changed event replaces its line, one moved to another month
//! moves, and a cancelled one is struck through (`~~**Title**~~ · cancelled`). Repeating events are
//! filed one occurrence at a time.
//!
//! The first run lists each calendar; later runs ask only for what changed (sync tokens). Every 30
//! days a full listing catches occurrences that came within reach and anything deleted meanwhile.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Local, NaiveDate, TimeZone, Utc};
use savant_core::Drive;
use savant_core::ingest::doc::one_line;
use savant_core::ingest::ledger::Ledger;
use savant_core::ingest::{self, Report};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::google::Google;
use crate::{Error, ProgressFn, Result, excerpt, fingerprint, load_state, reporter, save_state};

/// Occurrences of repeating events further ahead than this are filed once they come within reach.
const HORIZON_DAYS: i64 = 400;
/// How often a calendar is listed in full instead of asking only for changes.
const RELIST_DAYS: i64 = 30;
/// Attendees named on a line.
const MAX_PEOPLE: usize = 8;

#[derive(Default, Serialize, Deserialize)]
struct CalendarState {
    #[serde(default)]
    calendars: BTreeMap<String, CalState>,
}

#[derive(Default, Serialize, Deserialize)]
struct CalState {
    /// The folder its months are filed in (kept when the calendar is renamed, so history stays together).
    folder: String,
    /// Where to ask for changes from next time.
    sync_token: Option<String>,
    /// When it was last listed in full (unix seconds).
    #[serde(default)]
    listed_at: i64,
    /// Events filed, by id.
    #[serde(default)]
    events: BTreeMap<String, Filed>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Filed {
    /// Its key in the calendar's history (see `history_key`); empty for events filed before keys
    /// were shared with the .ics import, which used the event id.
    #[serde(default)]
    key: String,
    /// Where the line is (unix seconds of its start).
    at: i64,
    /// An all-day event, filed as a whole day (without a time).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    day: bool,
    title: String,
    /// Fingerprint of the line, to tell when it changed.
    line: String,
}

struct CalendarInfo {
    id: String,
    name: String,
}

pub async fn sync_calendar(
    google: &Google,
    drive: &Drive,
    vault: &str,
    account: &str,
    progress: ProgressFn<'_>,
) -> Result<Report> {
    let api = format!("{}/calendar/v3", google.endpoints.calendar);
    let base = ingest::source_folder(drive, vault, "calendar", account)?;
    let key = format!("sync calendar {vault} {account}");
    let mut state: CalendarState = load_state(drive, &key)?;
    let report_progress = reporter(progress, account, "calendar");
    report_progress("Checking your calendars", 0, 0);

    let calendars = list_calendars(google, &api).await?;
    let mut report = Report::default();
    let total = calendars.len();
    for (done, calendar) in calendars.iter().enumerate() {
        report_progress(&format!("Reading {}", calendar.name), done, total);
        let folder = folder_for(&mut state, calendar);
        let result =
            sync_one(google, drive, &api, &base.join(&folder)?, vault, account, calendar, &mut state, &mut report)
                .await;
        // Kept after each calendar, so stopping part-way doesn't start over. A calendar that
        // couldn't be filed is left as it was, so its events are filed again next time.
        save_state(drive, &key, &state)?;
        match result {
            Ok(()) => {}
            Err(Error::SignInExpired) => return Err(Error::SignInExpired),
            // One calendar that can't be read doesn't hold up the others.
            Err(e) => report.warnings.push(format!("{}: {e}", calendar.name)),
        }
    }
    report_progress("Up to date", total, total);
    Ok(report)
}

/// The calendars in your list.
async fn list_calendars(google: &Google, api: &str) -> Result<Vec<CalendarInfo>> {
    let mut out = Vec::new();
    let mut page: Option<String> = None;
    loop {
        let mut params = vec![("maxResults", "250".to_owned())];
        if let Some(token) = &page {
            params.push(("pageToken", token.clone()));
        }
        let list: Value = google.get_json(&format!("{api}/users/me/calendarList"), &params).await?;
        for item in list.get("items").and_then(Value::as_array).into_iter().flatten() {
            let text = |k: &str| item.get(k).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty());
            let (Some(id), false) = (text("id"), item.get("deleted").and_then(Value::as_bool) == Some(true)) else {
                continue;
            };
            let name = text("summaryOverride").or_else(|| text("summary")).unwrap_or_else(|| id.clone());
            out.push(CalendarInfo { id, name });
        }
        match list.get("nextPageToken").and_then(Value::as_str) {
            Some(token) => page = Some(token.to_owned()),
            None => break,
        }
    }
    Ok(out)
}

/// The calendar's folder: its name, made unique among your calendars, and kept from then on.
fn folder_for(state: &mut CalendarState, calendar: &CalendarInfo) -> String {
    if let Some(known) = state.calendars.get(&calendar.id).filter(|c| !c.folder.is_empty()) {
        return known.folder.clone();
    }
    let taken: BTreeSet<String> = state.calendars.values().map(|c| c.folder.to_lowercase()).collect();
    let wanted = ingest::safe_name(&calendar.name);
    let folder = std::iter::once(wanted.clone())
        .chain((2..).map(|n| format!("{wanted} ({n})")))
        .find(|f| !taken.contains(&f.to_lowercase()))
        .unwrap_or(wanted);
    state.calendars.entry(calendar.id.clone()).or_default().folder = folder.clone();
    folder
}

#[allow(clippy::too_many_arguments)]
async fn sync_one(
    google: &Google,
    drive: &Drive,
    api: &str,
    folder: &savant_core::VPath,
    vault: &str,
    account: &str,
    calendar: &CalendarInfo,
    state: &mut CalendarState,
    report: &mut Report,
) -> Result<()> {
    let mut url = url::Url::parse(api).map_err(|e| Error::Api(e.to_string()))?;
    url.path_segments_mut().map_err(|_| Error::Api("bad Calendar address".into()))?.extend([
        "calendars",
        calendar.id.as_str(),
        "events",
    ]);
    let now = Utc::now().timestamp();
    let cal = state.calendars.entry(calendar.id.clone()).or_default();
    let token = cal.sync_token.clone().filter(|_| now - cal.listed_at < RELIST_DAYS * 86_400);
    let (events, next_token, full) = match token {
        Some(token) => match list_events(google, url.as_str(), Some(&token)).await {
            Ok((events, next)) => (events, next, false),
            // Google no longer has changes from that far back: list everything again.
            Err(Error::Gone(_)) => {
                let (events, next) = list_events(google, url.as_str(), None).await?;
                (events, next, true)
            }
            Err(e) => return Err(e),
        },
        None => {
            let (events, next) = list_events(google, url.as_str(), None).await?;
            (events, next, true)
        }
    };

    let horizon = now + HORIZON_DAYS * 86_400;
    // The same history as an .ics import of this calendar: keyed by its folder.
    let folder_name = folder.name().unwrap_or(&calendar.name).to_owned();
    let mut ledger = savant_core::ingest::calendar::history(vault, account, &folder_name);
    // What's filed changes only once the months are written: a month that can't be written leaves
    // every event as it was, to be filed again next time (with the same sync point).
    let mut filed = cal.events.clone();
    let mut counts = Report::default();
    let mut seen = BTreeSet::new();
    for event in &events {
        let Some(id) = event.get("id").and_then(Value::as_str).map(str::to_owned) else { continue };
        seen.insert(id.clone());
        let known = filed.get(&id).cloned();
        let key = history_key(event, &id);
        let status = event.get("status").and_then(Value::as_str).unwrap_or("confirmed");
        // Daily "working from home / office" markers aren't events.
        let skip = event.get("eventType").and_then(Value::as_str) == Some("workingLocation");
        let start = event.get("start").and_then(when);
        let at = start.as_ref().and_then(When::local);
        let (Some(start), Some(at), false, false) = (start, at, status == "cancelled", skip) else {
            // Cancelled (or no longer something we file): strike through the line that's there.
            if let Some(known) = known {
                strike(&mut ledger, &known, &id);
                filed.remove(&id);
                counts.updated += 1;
            }
            continue;
        };
        // Occurrences far ahead are filed once they come within reach (an event already filed is
        // simply moved there).
        if at.timestamp() > horizon && known.is_none() {
            continue;
        }
        let title = title(event);
        let line = event_line(event, &title, &start, event.get("end").and_then(when).as_ref());
        let print = fingerprint(&line);
        match &known {
            Some(k) if k.at == at.timestamp() && k.line == print && !k.key.is_empty() => counts.unchanged += 1,
            Some(_) => {
                add(&mut ledger, &start, at, key.clone(), line);
                counts.updated += 1;
            }
            None => {
                add(&mut ledger, &start, at, key.clone(), line);
                counts.added += 1;
            }
        }
        let day = matches!(start, When::Day(_));
        filed.insert(id, Filed { key, at: at.timestamp(), day, title, line: print });
    }
    if full {
        // A full listing has every event: anything filed before that it no longer has was deleted.
        let gone: Vec<(String, Filed)> =
            filed.iter().filter(|(id, _)| !seen.contains(*id)).map(|(id, f)| (id.clone(), f.clone())).collect();
        for (id, gone) in gone {
            strike(&mut ledger, &gone, &id);
            filed.remove(&id);
            counts.updated += 1;
        }
    }
    // Months are documents; the report counts events, so only the bytes and warnings are kept.
    let mut written = Report::default();
    ledger.write(drive, folder, &calendar.name, "Google Calendar", &mut written)?;
    report.added += counts.added;
    report.updated += counts.updated;
    report.unchanged += counts.unchanged;
    report.bytes_written += written.bytes_written;
    report.warnings.extend(written.warnings);
    // Only now that it's filed do the events and the sync point move on (none means "list in
    // full next time").
    cal.events = filed;
    cal.sync_token = next_token;
    if full {
        cal.listed_at = now;
    }
    Ok(())
}

/// Every event (one occurrence at a time for repeating ones), or what changed since `sync_token`;
/// and the token to ask from next time, when Google gives one.
async fn list_events(google: &Google, url: &str, sync_token: Option<&str>) -> Result<(Vec<Value>, Option<String>)> {
    let mut events = Vec::new();
    let mut page: Option<String> = None;
    loop {
        // The same parameters every time: Google requires it for sync tokens.
        let mut params = vec![("singleEvents", "true".to_owned()), ("maxResults", "2500".to_owned())];
        if let Some(token) = sync_token {
            params.push(("syncToken", token.to_owned()));
        }
        if let Some(token) = &page {
            params.push(("pageToken", token.clone()));
        }
        let response: Value = google.get_json(url, &params).await?;
        events.extend(response.get("items").and_then(Value::as_array).into_iter().flatten().cloned());
        match response.get("nextPageToken").and_then(Value::as_str) {
            Some(token) => page = Some(token.to_owned()),
            None => {
                let next = response.get("nextSyncToken").and_then(Value::as_str).map(str::to_owned);
                return Ok((events, next));
            }
        }
    }
}

/// When an event starts or ends: a day (all-day events) or a moment.
#[derive(Clone)]
enum When {
    Day(NaiveDate),
    At(DateTime<Local>),
}

impl When {
    /// The moment it's filed at: all-day events at the start of their day, here.
    fn local(&self) -> Option<DateTime<Local>> {
        match self {
            When::Day(day) => Local.from_local_datetime(&day.and_hms_opt(0, 0, 0)?).earliest(),
            When::At(at) => Some(*at),
        }
    }
}

fn when(time: &Value) -> Option<When> {
    if let Some(at) = time.get("dateTime").and_then(Value::as_str) {
        return DateTime::parse_from_rfc3339(at).ok().map(|t| When::At(t.with_timezone(&Local)));
    }
    let day = time.get("date").and_then(Value::as_str)?;
    NaiveDate::parse_from_str(day, "%Y-%m-%d").ok().map(When::Day)
}

/// An event's key in its calendar's history, the way an .ics export names it: the iCalendar UID,
/// and for a changed or expanded occurrence of a repeating event, `UID|<its original start>`.
fn history_key(event: &Value, id: &str) -> String {
    let uid = event.get("iCalUID").and_then(Value::as_str).filter(|u| !u.is_empty()).unwrap_or(id);
    if event.get("recurringEventId").is_none() {
        return uid.to_owned();
    }
    match event.get("originalStartTime").and_then(when).and_then(|w| w.local()) {
        Some(original) => format!("{uid}|{}", original.timestamp()),
        None => format!("{uid}|{id}"),
    }
}

/// Files a line at its start: all-day events as a whole day, without a time.
fn add(ledger: &mut Ledger, start: &When, at: DateTime<Local>, key: String, line: String) {
    match start {
        When::Day(day) => ledger.add_day(*day, key, line),
        When::At(_) => ledger.add(at, key, line),
    }
}

/// Strikes through a filed event that was cancelled or deleted, where it is (an all-day one still
/// as a whole day, without a time).
fn strike(ledger: &mut Ledger, filed: &Filed, id: &str) {
    let key = if filed.key.is_empty() { id.to_owned() } else { filed.key.clone() };
    let line = format!("~~**{}**~~ · cancelled", filed.title);
    if filed.day {
        ledger.add_day(local(filed.at).date_naive(), key, line);
    } else {
        ledger.add(local(filed.at), key, line);
    }
}

fn local(at: i64) -> DateTime<Local> {
    Local.timestamp_opt(at, 0).earliest().unwrap_or_else(|| DateTime::<Utc>::default().with_timezone(&Local))
}

fn title(event: &Value) -> String {
    let summary = event.get("summary").and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty());
    // Calendars shared as "free/busy only" give times without titles.
    summary
        .unwrap_or_else(|| if event.get("visibility").is_some() { "Busy".into() } else { "(no title)".into() })
        .replace("**", "")
}

/// One event's line (the start time is added by the ledger):
/// `**Title** · until 10:30 · tentative · you declined · Room 4 · with Sarah Chen, Bob — description`.
fn event_line(event: &Value, title: &str, start: &When, end: Option<&When>) -> String {
    let mut parts = vec![format!("**{title}**")];
    match (start, end) {
        (When::Day(first), Some(When::Day(after))) => {
            // Google's end date is the day after the last.
            let last = after.pred_opt().unwrap_or(*first);
            if last > *first {
                parts.push(format!("all day, until {}", last.format("%a %-d %b")));
            } else {
                parts.push("all day".into());
            }
        }
        (When::Day(_), _) => parts.push("all day".into()),
        (When::At(from), Some(When::At(to))) if to > from => {
            if from.date_naive() == to.date_naive() {
                parts.push(format!("until {}", to.format("%H:%M")));
            } else {
                parts.push(format!("until {}", to.format("%a %-d %b %H:%M")));
            }
        }
        _ => {}
    }
    if event.get("status").and_then(Value::as_str) == Some("tentative") {
        parts.push("tentative".into());
    }
    let attendees: Vec<&Value> = event.get("attendees").and_then(Value::as_array).into_iter().flatten().collect();
    let me = attendees.iter().find(|a| a.get("self").and_then(Value::as_bool) == Some(true));
    match me.and_then(|a| a.get("responseStatus")).and_then(Value::as_str) {
        Some("declined") => parts.push("you declined".into()),
        Some("tentative") => parts.push("you said maybe".into()),
        _ => {}
    }
    if let Some(location) = event.get("location").and_then(Value::as_str).map(one_line).filter(|l| !l.is_empty()) {
        parts.push(location);
    }
    let people: Vec<String> = attendees
        .iter()
        .filter(|a| {
            a.get("self").and_then(Value::as_bool) != Some(true)
                && a.get("resource").and_then(Value::as_bool) != Some(true)
        })
        .filter_map(|a| {
            let name = a.get("displayName").and_then(Value::as_str).map(one_line).filter(|n| !n.is_empty());
            name.or_else(|| a.get("email").and_then(Value::as_str).map(str::to_owned))
        })
        .collect();
    if !people.is_empty() {
        let mut with = people.iter().take(MAX_PEOPLE).cloned().collect::<Vec<_>>().join(", ");
        if people.len() > MAX_PEOPLE {
            with.push_str(&format!(" and {} more", people.len() - MAX_PEOPLE));
        }
        parts.push(format!("with {with}"));
    }
    let mut line = parts.join(" · ");
    if let Some(description) = event.get("description").and_then(Value::as_str).filter(|d| !d.trim().is_empty()) {
        // Descriptions can be HTML (links, bold): keep the words.
        let text = if description.contains('<') {
            savant_core::extract::extract(description.as_bytes(), savant_core::extract::Format::Html)
                .unwrap_or_else(|_| description.to_owned())
        } else {
            description.to_owned()
        };
        let text = excerpt(&text, 300);
        if !text.is_empty() {
            line.push_str(&format!(" — {text}"));
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn event_lines_say_how_long_where_and_with_whom() {
        let event = json!({
            "summary": "Design review", "location": "Room 4", "status": "confirmed",
            "description": "<p>Agenda: <b>pricing</b></p>",
            "attendees": [
                { "email": "alex@gmail.com", "self": true, "responseStatus": "accepted" },
                { "email": "sarah@northstar.vc", "displayName": "Sarah Chen" },
                { "email": "room4@resource.calendar.google.com", "resource": true },
                { "email": "bob@example.com" }
            ]
        });
        let start = when(&json!({ "dateTime": "2026-05-12T09:00:00Z" })).expect("start");
        let end = when(&json!({ "dateTime": "2026-05-12T09:30:00Z" })).expect("end");
        let line = event_line(&event, &title(&event), &start, Some(&end));
        assert!(line.starts_with("**Design review** · until "), "{line}");
        assert!(line.contains(" · Room 4 · with Sarah Chen, bob@example.com — Agenda: **pricing**"), "{line}");
    }

    #[test]
    fn all_day_events_end_the_day_before_google_says() {
        let event = json!({ "summary": "Offsite" });
        let start = when(&json!({ "date": "2026-07-03" })).expect("start");
        let one = when(&json!({ "date": "2026-07-04" })).expect("end");
        let three = when(&json!({ "date": "2026-07-06" })).expect("end");
        assert_eq!(event_line(&event, "Offsite", &start, Some(&one)), "**Offsite** · all day");
        assert_eq!(event_line(&event, "Offsite", &start, Some(&three)), "**Offsite** · all day, until Sun 5 Jul");
        assert_eq!(start.local().map(|t| t.format("%H:%M").to_string()).as_deref(), Some("00:00"));
    }
}
