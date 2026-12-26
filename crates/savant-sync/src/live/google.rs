//! Gmail and Google Drive read live, when the connection says so (the default for new Google
//! connections):
//!
//! ```text
//! /personal/gmail/alex@gmail.com/2019/03/04 Term sheet – Sarah Chen #18f3a2b4c53f9a1c/message.md
//! /personal/drive/alex@gmail.com/Startup/Plan.docx
//! ```
//!
//! Both have the same layout as their copies, so copied and live items sit side by side (and what's
//! on disk wins). Gmail never shows mail that's copied (the copy is shown from disk); a live email's
//! folder is named like a copied one's plus its Gmail id, so the name always leads straight back to
//! the same email, in any process. An email goes by the day in its Date header, like its copy,
//! unless that's more than a day from when Gmail got it (mail fetched or imported long after it was
//! sent): then by the day Gmail got it, so its month always lists it. A month lists its newest 500
//! emails (and says so when there are more); searches are Gmail's and Drive's own and find any.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{Datelike, NaiveDate};
use futures::StreamExt;
use savant_core::extract::{self, TextKind};
use savant_core::ingest::mbox::{self, EmailView, view_email};
use savant_core::ingest::safe_name;
use savant_core::live::{LiveDoc, LiveEntry, LiveHit, LiveQuery, LiveSource, Mount, Terms};
use savant_core::state::SourceState;
use savant_core::tools::Kind;
use savant_core::{Config, Connection, Drive, GoogleApp, VPath};
use serde_json::Value;

use super::{LiveProvider, block_on, http, live_error};
use crate::gdrive::{self, FolderInfo};
use crate::gmail::{self, RawMessage};
use crate::google::Google;
use crate::secrets::{SecretStore, google_key};
use crate::{Endpoints, Error};

type LiveResult<T> = savant_core::Result<T>;

/// Emails listed at most per month (the newest; search finds any).
const MONTH_CAP: usize = 500;
/// What a month with more emails than that shows beside them.
const MORE: &str = "More emails in Gmail.md";
/// How long a folder's listing is used to find what's in it, before Drive is asked again.
const LISTING_FOR: Duration = Duration::from_secs(5 * 60);
/// Requests in flight at once for one listing or search.
const AT_ONCE: usize = 10;
/// Gmail's first year: older mail (imported) is still found by search and by its path.
const FIRST_YEAR: i32 = 2004;
/// Drive files larger than this aren't downloaded to be read (their text is in Drive's search).
const MAX_DOWNLOAD: u64 = 32 * 1024 * 1024;
/// Plain text files larger than this aren't read whole.
const MAX_TEXT: u64 = 10 * 1024 * 1024;
const SHARED: &str = "Shared with me";

pub(crate) fn mounts(provider: &LiveProvider, drive: &Drive, config: &Config, connection: &Connection) -> Vec<Mount> {
    let Some(app) = crate::google_app(config) else {
        return Vec::new();
    };
    let account = Arc::new(Account {
        secrets: provider.secrets.clone(),
        endpoints: provider.endpoints.clone(),
        app,
        email: connection.account.clone(),
        google: Mutex::new(None),
    });
    let live = |service: &str| connection.services.iter().any(|s| s == service) && connection.is_live(service);
    let at =
        |service: &str| VPath::root().join(&connection.vault)?.join(service)?.join(&safe_name(&connection.account));
    let mut mounts = Vec::new();
    if live("gmail")
        && let Ok(at) = at("gmail")
    {
        let inner = GmailInner {
            account: account.clone(),
            drive: drive.clone(),
            vault: connection.vault.clone(),
            months: Mutex::default(),
            labels: Mutex::default(),
            fingerprints: Mutex::default(),
        };
        mounts.push(Mount { at, source: Arc::new(Gmail(Arc::new(inner))) });
    }
    if live("drive")
        && let Ok(at) = at("drive")
    {
        let inner = DriveInner {
            account,
            root: Mutex::default(),
            items: Mutex::default(),
            listed: Mutex::default(),
            folders: Mutex::default(),
        };
        mounts.push(Mount { at, source: Arc::new(GoogleDrive(Arc::new(inner))) });
    }
    mounts
}

/// One Google account's sign-in, shared by its live sources. The client is made on first use.
struct Account {
    secrets: Arc<dyn SecretStore>,
    endpoints: Endpoints,
    app: GoogleApp,
    email: String,
    google: Mutex<Option<Arc<Google>>>,
}

impl Account {
    fn google(&self) -> LiveResult<Arc<Google>> {
        let mut google = lock(&self.google);
        if let Some(google) = google.as_ref() {
            return Ok(google.clone());
        }
        let token = self.secrets.get(&google_key(&self.email)).map_err(live_error)?;
        let token = token.ok_or_else(|| live_error(Error::SignInExpired))?;
        let fresh = Arc::new(Google::new(http(), self.endpoints.clone(), self.app.clone(), token));
        *google = Some(fresh.clone());
        Ok(fresh)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A Google error for `savant_core`: "not found" stays that, for the path asked about.
fn core_error(e: Error, rel: &[String]) -> savant_core::Error {
    match e {
        Error::NotFound(_) => savant_core::Error::NotFound(rel.join("/")),
        e => live_error(e),
    }
}

fn not_found(rel: &[String]) -> savant_core::Error {
    savant_core::Error::NotFound(rel.join("/"))
}

// ---------------------------------------------------------------------------------------------
// Gmail

struct Gmail(Arc<GmailInner>);

struct GmailInner {
    account: Arc<Account>,
    drive: Drive,
    vault: String,
    /// Emails seen per month (by listing it, a search, or a path), by folder name. Only to save
    /// asking again: a month is listed afresh every time (`savant_core` keeps listings a while).
    months: Mutex<HashMap<(i32, u32), BTreeMap<String, Meta>>>,
    labels: Mutex<Option<Arc<HashMap<String, String>>>>,
    /// Copied emails without a Message-ID (by folder): what they're recognised by.
    fingerprints: Mutex<HashMap<String, Option<String>>>,
}

#[derive(Clone)]
struct Meta {
    id: String,
    size: Option<u64>,
    modified: Option<String>,
}

/// An email placed in the drive: its day (its month's folder), its folder's name, what's known of it,
/// and what the import remembers it by (its Message-ID, or else its fingerprint).
struct Placed {
    day: NaiveDate,
    name: String,
    meta: Meta,
    message_id: String,
    fingerprint: Option<String>,
}

/// What of the mailbox is copied, so it isn't shown live too.
struct Copied {
    /// Gmail ids (copied by sync).
    ids: HashSet<String>,
    /// Message-IDs, in angle brackets (copied by sync, or a Takeout import).
    messages: HashSet<String>,
    /// Fingerprints of copies without a Message-ID (see [`mbox::fingerprint`]).
    fingerprints: HashSet<String>,
}

impl Copied {
    fn has(&self, placed: &Placed) -> bool {
        self.messages.contains(&placed.message_id)
            || placed.fingerprint.as_ref().is_some_and(|f| self.fingerprints.contains(f))
    }
}

impl LiveSource for Gmail {
    fn name(&self) -> String {
        format!("gmail {}", self.0.account.email)
    }

    fn list(&self, rel: &[String]) -> LiveResult<Vec<LiveEntry>> {
        let (inner, rel) = (self.0.clone(), rel.to_vec());
        block_on(async move { inner.list(&rel).await })
    }

    fn read(&self, rel: &[String]) -> LiveResult<LiveDoc> {
        let (inner, rel) = (self.0.clone(), rel.to_vec());
        block_on(async move { inner.read(&rel).await })
    }

    fn search(&self, query: &LiveQuery) -> LiveResult<Vec<LiveHit>> {
        let (inner, query) = (self.0.clone(), query.clone());
        block_on(async move { inner.search(&query).await })
    }

    fn stat(&self, rel: &[String]) -> LiveResult<LiveEntry> {
        let (inner, rel) = (self.0.clone(), rel.to_vec());
        block_on(async move { inner.stat(&rel).await })
    }

    fn newest(&self, rel: &[String], limit: usize) -> Option<LiveResult<Vec<savant_core::live::Newest>>> {
        let (inner, rel) = (self.0.clone(), rel.to_vec());
        Some(block_on(async move { inner.newest(&rel, limit).await }))
    }
}

/// The newest emails one `find` asks Gmail for at most.
const NEWEST_CAP: usize = 50;

impl GmailInner {
    fn api(&self) -> String {
        format!("{}/gmail/v1/users/me", self.account.endpoints.gmail)
    }

    /// The newest emails that aren't copied, newest first (of a year or a month when `rel` names
    /// one). Gmail lists mail newest first, so this is one request, and one more per email for
    /// its headers: "the latest email" is answered by Gmail's own dates, not by a word search.
    async fn newest(&self, rel: &[String], limit: usize) -> LiveResult<Vec<savant_core::live::Newest>> {
        let google = self.account.google()?;
        let mut q = String::from("-in:drafts");
        let (mut within_year, mut within_month) = (None, None);
        match rel {
            [] => {}
            [year] => {
                let y = parse_year(year).ok_or_else(|| not_found(rel))?;
                q.push_str(&format!(" {}", between(year_start(y) - days(1), year_start(y + 1) + days(1))));
                within_year = Some(y);
            }
            [year, month] => {
                let (y, m) = parse_month(year, month).ok_or_else(|| not_found(rel))?;
                let start = NaiveDate::from_ymd_opt(y, m, 1).ok_or_else(|| not_found(rel))?;
                let end = month_end(y, m).ok_or_else(|| not_found(rel))?;
                q.push_str(&format!(" {}", between(start - days(1), end + days(1))));
                within_month = Some((y, m));
            }
            // One email's own folder: there's nothing to put in order.
            _ => return Ok(Vec::new()),
        }
        let want = limit.clamp(1, NEWEST_CAP);
        // Some may be copied already (shown from disk): ask for a few more.
        let ids = self.ids(&google, &q, (want * 2).min(100)).await.map_err(live_error)?;
        let copied = self.copied();
        // In the order Gmail gave them: newest first.
        let mut metas = futures::stream::iter(ids.into_iter().filter(|id| !copied.ids.contains(id)).map(|id| {
            let google = google.clone();
            async move { self.meta(&google, &id).await }
        }))
        .buffered(AT_ONCE);
        let mut out = Vec::new();
        while let Some(result) = metas.next().await {
            let placed = match result {
                Ok(Some(placed)) => placed,
                Ok(None) | Err(Error::NotFound(_)) => continue, // spam, or deleted since it was listed
                Err(e) => return Err(live_error(e)),
            };
            let (y, m) = (placed.day.year(), placed.day.month());
            if copied.has(&placed)
                || within_year.is_some_and(|wy| wy != y)
                || within_month.is_some_and(|wm| wm != (y, m))
            {
                continue;
            }
            self.remember(y, m, &placed);
            out.push((
                vec![format!("{y:04}"), format!("{m:02}"), placed.name.clone(), "message.md".to_owned()],
                LiveEntry::file("message.md", placed.meta.size, placed.meta.modified.clone()),
            ));
            if out.len() >= want {
                break;
            }
        }
        Ok(out)
    }

    async fn list(&self, rel: &[String]) -> LiveResult<Vec<LiveEntry>> {
        let google = self.account.google()?;
        match rel {
            [] => {
                let this_year = chrono::Local::now().year();
                let years = (FIRST_YEAR..=this_year).rev().map(|y| (y, year_start(y), year_start(y + 1)));
                Ok(self
                    .probe(&google, years)
                    .await?
                    .into_iter()
                    .map(|y| LiveEntry::folder(format!("{y:04}")))
                    .collect())
            }
            [year] => {
                let year = parse_year(year).ok_or_else(|| not_found(rel))?;
                let months = (1..=12)
                    .filter_map(|m| Some((m, NaiveDate::from_ymd_opt(year, m, 1)?, month_end(year, m)?)))
                    .filter(|(_, start, _)| *start <= chrono::Local::now().date_naive());
                let found = self.probe(&google, months).await?;
                if found.is_empty() {
                    return Err(not_found(rel));
                }
                Ok(found.into_iter().map(|m| LiveEntry::folder(format!("{m:02}"))).collect())
            }
            [year, month] => {
                let (y, m) = parse_month(year, month).ok_or_else(|| not_found(rel))?;
                let listed = self.month(&google, y, m).await.map_err(|e| core_error(e, rel))?;
                let Some((messages, more)) = listed else {
                    return Err(not_found(rel));
                };
                let mut out: Vec<LiveEntry> = messages
                    .into_iter()
                    .map(|(name, meta)| LiveEntry { name, kind: Kind::Folder, size: None, modified: meta.modified })
                    .collect();
                if more {
                    out.push(LiveEntry::file(MORE, Some(more_text().len() as u64), None));
                }
                Ok(out)
            }
            [_, _, name] if name == MORE => Err(savant_core::Error::NotAFolder(rel.join("/"))),
            [year, month, name] => {
                let meta = self.resolve(&google, year, month, name).await?;
                Ok(vec![LiveEntry::file("message.md", meta.size, meta.modified)])
            }
            [_, _, _, file] if file == "message.md" => Err(savant_core::Error::NotAFolder(rel.join("/"))),
            _ => Err(not_found(rel)),
        }
    }

    async fn stat(&self, rel: &[String]) -> LiveResult<LiveEntry> {
        let google = self.account.google()?;
        let folder = |name: &str| LiveEntry::folder(name);
        match rel {
            [] => Ok(folder("")),
            [year] => {
                let y = parse_year(year).ok_or_else(|| not_found(rel))?;
                let found = self.probe(&google, [(y, year_start(y), year_start(y + 1))]).await?;
                if found.is_empty() { Err(not_found(rel)) } else { Ok(folder(year)) }
            }
            [year, month] => {
                let (y, m) = parse_month(year, month).ok_or_else(|| not_found(rel))?;
                let start = NaiveDate::from_ymd_opt(y, m, 1).ok_or_else(|| not_found(rel))?;
                let end = month_end(y, m).ok_or_else(|| not_found(rel))?;
                let found = self.probe(&google, [(m, start, end)]).await?;
                if found.is_empty() { Err(not_found(rel)) } else { Ok(folder(month)) }
            }
            [year, month, name] if name == MORE => {
                parse_month(year, month).ok_or_else(|| not_found(rel))?;
                Ok(LiveEntry::file(MORE, Some(more_text().len() as u64), None))
            }
            [year, month, name] => {
                let meta = self.resolve(&google, year, month, name).await?;
                Ok(LiveEntry { name: name.clone(), kind: Kind::Folder, size: None, modified: meta.modified })
            }
            [year, month, name, file] if file == "message.md" => {
                let meta = self.resolve(&google, year, month, name).await?;
                Ok(LiveEntry::file("message.md", meta.size, meta.modified))
            }
            _ => Err(not_found(rel)),
        }
    }

    async fn read(&self, rel: &[String]) -> LiveResult<LiveDoc> {
        if let [year, month, name] = rel
            && name == MORE
            && parse_month(year, month).is_some()
        {
            let text = more_text();
            return Ok(LiveDoc { size: Some(text.len() as u64), text, ..Default::default() });
        }
        let google = self.account.google()?;
        let [year, month, name, file] = rel else {
            return Err(if rel.len() < 4 { savant_core::Error::IsAFolder(rel.join("/")) } else { not_found(rel) });
        };
        if file != "message.md" {
            return Err(not_found(rel));
        }
        let meta = self.resolve(&google, year, month, name).await?;
        let (view, _) = self.full(&google, &meta.id).await.map_err(|e| core_error(e, rel))?;
        Ok(LiveDoc {
            size: Some(view.text.len() as u64),
            modified: meta.modified,
            file_type: Some("text/markdown".to_owned()),
            link: Some(self.link(&meta.id)),
            headers: view.headers,
            text: view.text,
        })
    }

    async fn search(&self, query: &LiveQuery) -> LiveResult<Vec<LiveHit>> {
        let google = self.account.google()?;
        let mut q = gmail_terms(&query.terms);
        // Only within a year, a month, or one email.
        let mut only_id = None;
        let mut within_month = None;
        match query.within.as_slice() {
            [] => {}
            [year, rest @ ..] => {
                let y = parse_year(year).ok_or_else(|| not_found(&query.within))?;
                match rest {
                    [] => q.push_str(&format!(" {}", between(year_start(y) - days(1), year_start(y + 1) + days(1)))),
                    [month, more @ ..] => {
                        let (y, m) = parse_month(year, month).ok_or_else(|| not_found(&query.within))?;
                        within_month = Some((y, m));
                        match more {
                            [] => {
                                let start = NaiveDate::from_ymd_opt(y, m, 1).ok_or_else(|| not_found(&query.within))?;
                                let end = month_end(y, m).ok_or_else(|| not_found(&query.within))?;
                                q.push_str(&format!(" {}", between(start - days(1), end + days(1))));
                            }
                            [name, ..] => {
                                let meta = self.resolve(&google, year, month, name).await?;
                                let day = name_day(y, m, name).ok_or_else(|| not_found(&query.within))?;
                                q.push_str(&format!(" {}", between(day - days(1), day + days(2))));
                                only_id = Some(meta.id);
                            }
                        }
                    }
                }
            }
        }
        let within_year = query.within.first().and_then(|y| parse_year(y));
        if !q.contains("-in:drafts") {
            q.push_str(" -in:drafts");
        }
        // Some of what's found may be copied already (shown from disk): ask for a few more.
        let want = query.limit.max(1);
        let ids = self.ids(&google, &q, (want * 2).min(100)).await.map_err(live_error)?;
        let ids: Vec<String> = ids.into_iter().filter(|id| only_id.as_ref().is_none_or(|only| only == id)).collect();
        let copied = self.copied();
        let ids: Vec<String> = ids.into_iter().filter(|id| !copied.ids.contains(id)).collect();
        let mut fetched = futures::stream::iter(ids.into_iter().map(|id| {
            let google = google.clone();
            async move { self.full(&google, &id).await.map(|found| (id, found)) }
        }))
        .buffered(AT_ONCE);
        let mut hits = Vec::new();
        while let Some(result) = fetched.next().await {
            let (id, (view, received)) = match result {
                Ok(found) => found,
                Err(Error::NotFound(_)) => continue, // deleted since it was found
                Err(e) => return Err(live_error(e)),
            };
            let Some(placed) = place(&view, &id, received, Some(view.text.len() as u64)) else { continue };
            if copied.has(&placed) {
                continue;
            }
            let (y, m) = (placed.day.year(), placed.day.month());
            if within_year.is_some_and(|wy| wy != y) || within_month.is_some_and(|wm| wm != (y, m)) {
                continue;
            }
            self.remember(y, m, &placed);
            hits.push(LiveHit {
                rel: vec![format!("{y:04}"), format!("{m:02}"), placed.name, "message.md".to_owned()],
                text: Some(view.text),
            });
            if hits.len() >= want {
                break;
            }
        }
        Ok(hits)
    }

    /// Which of these (key, from, to) have mail, most recent first.
    async fn probe<K: Copy + Ord>(
        &self,
        google: &Google,
        ranges: impl IntoIterator<Item = (K, NaiveDate, NaiveDate)>,
    ) -> LiveResult<Vec<K>> {
        let mut checks = futures::stream::iter(ranges.into_iter().map(|(key, from, to)| async move {
            self.ids(google, &between(from, to), 1).await.map(|ids| (key, !ids.is_empty()))
        }))
        .buffer_unordered(AT_ONCE);
        let mut found = Vec::new();
        while let Some(check) = checks.next().await {
            let (key, any) = check.map_err(live_error)?;
            if any {
                found.push(key);
            }
        }
        found.sort();
        Ok(found)
    }

    /// Gmail ids of mail matching `q`, newest first, at most `max`.
    async fn ids(&self, google: &Google, q: &str, max: usize) -> Result<Vec<String>, Error> {
        let mut ids = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut params = vec![("q", q.to_owned()), ("maxResults", max.clamp(1, 500).to_string())];
            if let Some(token) = &page {
                params.push(("pageToken", token.clone()));
            }
            let list: Value = google.get_json(&format!("{}/messages", self.api()), &params).await?;
            for message in list.get("messages").and_then(Value::as_array).into_iter().flatten() {
                if let Some(id) = message.get("id").and_then(Value::as_str) {
                    ids.push(id.to_owned());
                }
            }
            if ids.len() >= max {
                ids.truncate(max);
                break;
            }
            match list.get("nextPageToken").and_then(Value::as_str) {
                Some(token) => page = Some(token.to_owned()),
                None => break,
            }
        }
        Ok(ids)
    }

    /// The emails of a month that aren't copied, by folder name, and whether it has more than are
    /// listed; `None` when it has no mail at all. Asked afresh every time, so new mail shows.
    async fn month(&self, google: &Google, y: i32, m: u32) -> Result<Option<(Vec<(String, Meta)>, bool)>, Error> {
        let (Some(start), Some(end)) = (NaiveDate::from_ymd_opt(y, m, 1), month_end(y, m)) else {
            return Ok(None);
        };
        // A day either side: an email goes by its Date header's day when that's within a day of
        // when Gmail got it (which is what Gmail's search goes by), else by the day Gmail got it.
        let mut ids = self.ids(google, &between(start - days(1), end + days(1)), MONTH_CAP + 1).await?;
        if ids.is_empty() {
            return Ok(None);
        }
        let more = ids.len() > MONTH_CAP;
        ids.truncate(MONTH_CAP);
        let copied = self.copied();
        let mut metas = futures::stream::iter(
            ids.into_iter().filter(|id| !copied.ids.contains(id)).map(|id| async move { self.meta(google, &id).await }),
        )
        .buffer_unordered(AT_ONCE);
        let mut messages = BTreeMap::new();
        while let Some(result) = metas.next().await {
            match result {
                Ok(Some(placed)) if (placed.day.year(), placed.day.month()) == (y, m) && !copied.has(&placed) => {
                    messages.insert(placed.name, placed.meta);
                }
                Ok(_) | Err(Error::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let out = messages.iter().map(|(n, meta)| (n.clone(), meta.clone())).collect();
        lock(&self.months).entry((y, m)).or_default().extend(messages);
        Ok(Some((out, more)))
    }

    /// An email's headers, placed. `None` for spam, trash and drafts.
    async fn meta(&self, google: &Google, id: &str) -> Result<Option<Placed>, Error> {
        let mut params = vec![("format", "metadata".to_owned())];
        for header in ["From", "Subject", "Date", "Message-ID"] {
            params.push(("metadataHeaders", header.to_owned()));
        }
        let message: Value = google.get_json(&format!("{}/messages/{id}", self.api()), &params).await?;
        let labels = message.get("labelIds").and_then(Value::as_array).into_iter().flatten();
        if labels.filter_map(Value::as_str).any(|l| matches!(l, "SPAM" | "TRASH" | "DRAFT")) {
            return Ok(None);
        }
        // The headers as a raw email, so the import's own rules name it.
        let mut raw = String::new();
        for header in message.pointer("/payload/headers").and_then(Value::as_array).into_iter().flatten() {
            let (Some(name), Some(value)) =
                (header.get("name").and_then(Value::as_str), header.get("value").and_then(Value::as_str))
            else {
                continue;
            };
            raw.push_str(&format!("{name}: {}\r\n", value.replace(['\r', '\n'], " ")));
        }
        raw.push_str("\r\n");
        let Ok(view) = view_email(raw.as_bytes()) else { return Ok(None) };
        let received = message.get("internalDate").and_then(Value::as_str).and_then(|t| t.parse().ok());
        let size = message.get("sizeEstimate").and_then(Value::as_u64);
        Ok(place(&view, id, received, size))
    }

    /// The whole email as message.md, and when Gmail got it.
    async fn full(&self, google: &Google, id: &str) -> Result<(EmailView, Option<i64>), Error> {
        let labels = self.labels(google).await?;
        let url = format!("{}/messages/{id}", self.api());
        let message: RawMessage = google.get_json(&url, &[("format", "raw".to_owned())]).await?;
        let raw = gmail::with_gmail_headers(&message, &labels)?;
        let view = view_email(&raw)?;
        Ok((view, message.internal_date.as_deref().and_then(|t| t.parse().ok())))
    }

    async fn labels(&self, google: &Google) -> Result<Arc<HashMap<String, String>>, Error> {
        if let Some(labels) = lock(&self.labels).clone() {
            return Ok(labels);
        }
        let labels = Arc::new(gmail::labels(google, &self.api()).await?);
        *lock(&self.labels) = Some(labels.clone());
        Ok(labels)
    }

    /// The email a folder name stands for: one seen already, or else asked of Gmail by the id at
    /// the end of its name (wherever and whenever it was filed), as long as it's still placed there.
    async fn resolve(&self, google: &Google, year: &str, month: &str, name: &str) -> LiveResult<Meta> {
        let rel = || vec![year.to_owned(), month.to_owned(), name.to_owned()];
        let (y, m) = parse_month(year, month).ok_or_else(|| not_found(&rel()))?;
        if let Some(meta) = lock(&self.months).get(&(y, m)).and_then(|month| month.get(name)) {
            return Ok(meta.clone());
        }
        let id = live_id(name).ok_or_else(|| not_found(&rel()))?;
        let placed =
            self.meta(google, id).await.map_err(|e| core_error(e, &rel()))?.ok_or_else(|| not_found(&rel()))?;
        let wanted = savant_core::vpath::fold(name);
        if (placed.day.year(), placed.day.month()) != (y, m) || savant_core::vpath::fold(&placed.name) != wanted {
            return Err(not_found(&rel()));
        }
        let meta = placed.meta.clone();
        self.remember(y, m, &placed);
        Ok(meta)
    }

    fn remember(&self, y: i32, m: u32, placed: &Placed) {
        lock(&self.months).entry((y, m)).or_default().insert(placed.name.clone(), placed.meta.clone());
    }

    /// What's copied: by Gmail id (copied by sync), by Message-ID (sync or a Takeout import), and
    /// by fingerprint (a Takeout email without a Message-ID).
    fn copied(&self) -> Copied {
        let email = &self.account.email;
        let ids = gmail::copied_ids(&self.drive, &self.vault, email).unwrap_or_default();
        let items = SourceState::load(&self.drive, &format!("gmail {} {email}", self.vault))
            .map(|state| state.items)
            .unwrap_or_default();
        // Read from each such copy's message.md once.
        let mut known = lock(&self.fingerprints);
        let mut fingerprints = HashSet::new();
        for (key, item) in &items {
            if !key.starts_with("hash:") {
                continue;
            }
            let found = known.entry(item.path.clone()).or_insert_with(|| mbox::fingerprint_of(&self.drive, &item.path));
            fingerprints.extend(found.clone());
        }
        drop(known);
        Copied { ids, messages: items.into_keys().collect(), fingerprints }
    }

    fn link(&self, id: &str) -> String {
        format!("https://mail.google.com/mail/?authuser={}#all/{id}", self.account.email)
    }
}

/// Where an email goes: the copy's folder name plus its Gmail id. It goes by the day its Date
/// header says, as its copy does, unless that's more than a day from when Gmail got it; then (and
/// when it's undated) by the day Gmail got it, so listing a month (which asks Gmail by when it got
/// mail) always finds it.
fn place(view: &EmailView, id: &str, received_ms: Option<i64>, size: Option<u64>) -> Option<Placed> {
    let received = received_ms.and_then(chrono::DateTime::from_timestamp_millis);
    let got = received.map(|r| r.date_naive());
    let (day, folder) = match (view.day, got) {
        (Some(day), Some(got)) if (day - got).num_days().abs() > 1 => {
            // The copy's name starts with the Date header's day: this one starts with Gmail's.
            let rest = view.folder.get(2..).unwrap_or_default();
            (got, safe_name(&format!("{:02}{rest}", got.day())))
        }
        (Some(day), _) => (day, view.folder.clone()),
        (None, Some(got)) => (got, safe_name(&format!("{:02} {}", got.day(), view.folder))),
        (None, None) => return None,
    };
    let modified = view
        .headers
        .get("date")
        .and_then(Value::as_str)
        .filter(|d| !d.is_empty())
        .map(str::to_owned)
        .or_else(|| received.map(|r| r.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)));
    // Without a Message-ID, what the import remembers it by is a hash of all of it: a copy is
    // recognised by its fingerprint instead.
    let fingerprint = view.id.starts_with("hash:").then(|| mbox::fingerprint(&view.headers)).flatten();
    Some(Placed {
        day,
        name: live_name(&folder, id),
        meta: Meta { id: id.to_owned(), size, modified },
        message_id: view.id.clone(),
        fingerprint,
    })
}

/// "12 Re Seed timing – Sarah Chen #18f3a2b4c53f9a1c": the copy's name (within its 120 bytes) and
/// the Gmail id, so every email has its own name, the same every time, that leads back to it.
fn live_name(folder: &str, id: &str) -> String {
    let mut name = folder.to_owned();
    let room = 120usize.saturating_sub(id.len() + 2);
    if name.len() > room {
        let mut cut = room;
        while !name.is_char_boundary(cut) {
            cut -= 1;
        }
        name.truncate(cut);
        name = name.trim_end().to_owned();
    }
    format!("{name} #{id}")
}

/// The Gmail id at the end of a live email's folder name.
fn live_id(name: &str) -> Option<&str> {
    let (_, id) = name.rsplit_once(" #")?;
    (!id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric())).then_some(id)
}

/// What [`MORE`] says.
fn more_text() -> String {
    format!(
        "This month has more than {MONTH_CAP} emails: only the newest {MONTH_CAP} are listed here. \
         grep finds any of them (it asks Gmail's search), and each email's path reads it.\n"
    )
}

/// Gmail search words: each one quoted (so `$2.5M` or a phrase is taken as it is); any of them in
/// braces.
fn gmail_terms(terms: &Terms) -> String {
    let quoted: Vec<String> = terms.words().iter().map(|w| format!("\"{}\"", w.replace('"', " "))).collect();
    match terms {
        Terms::All(_) => quoted.join(" "),
        Terms::Any(_) => format!("{{{}}}", quoted.join(" ")),
    }
}

/// Mail from the start of `from` to the start of `to` (UTC), minus drafts.
fn between(from: NaiveDate, to: NaiveDate) -> String {
    let at = |d: NaiveDate| d.and_hms_opt(0, 0, 0).map_or(0, |t| t.and_utc().timestamp());
    format!("-in:drafts after:{} before:{}", at(from), at(to))
}

fn days(n: u64) -> chrono::Days {
    chrono::Days::new(n)
}

fn year_start(y: i32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, 1, 1).unwrap_or_default()
}

/// The first day of the next month.
fn month_end(y: i32, m: u32) -> Option<NaiveDate> {
    if m == 12 { NaiveDate::from_ymd_opt(y + 1, 1, 1) } else { NaiveDate::from_ymd_opt(y, m + 1, 1) }
}

fn parse_year(year: &str) -> Option<i32> {
    let y: i32 = year.parse().ok().filter(|_| year.len() == 4)?;
    (1970..=2100).contains(&y).then_some(y)
}

fn parse_month(year: &str, month: &str) -> Option<(i32, u32)> {
    let m: u32 = month.parse().ok().filter(|_| month.len() == 2)?;
    let y = parse_year(year)?;
    (1..=12).contains(&m).then_some((y, m))
}

/// The day in an email folder's name ("12 Re Seed timing…" in 2026/05).
fn name_day(y: i32, m: u32, name: &str) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(y, m, name.get(..2)?.parse().ok()?)
}

// ---------------------------------------------------------------------------------------------
// Google Drive

struct GoogleDrive(Arc<DriveInner>);

struct DriveInner {
    account: Arc<Account>,
    /// My Drive's id.
    root: Mutex<Option<String>>,
    /// Items seen, by path (relative to the mount), as their folders were last listed.
    items: Mutex<HashMap<Vec<String>, Item>>,
    /// Folders listed, by path (used for [`LISTING_FOR`]).
    listed: Mutex<HashMap<Vec<String>, Listed>>,
    /// Folders by id: name and parent, to work out where a search hit is.
    folders: Mutex<BTreeMap<String, FolderInfo>>,
}

/// A folder's listing: when, and its items' names.
type Listed = (Instant, Vec<String>);

#[derive(Clone)]
struct Item {
    id: String,
    mime: String,
    size: Option<u64>,
    modified: Option<String>,
    link: Option<String>,
}

impl Item {
    fn is_folder(&self) -> bool {
        self.mime == gdrive::FOLDER
    }
}

const DRIVE_FIELDS: &str = "id,name,mimeType,parents,modifiedTime,size,webViewLink";

impl LiveSource for GoogleDrive {
    fn name(&self) -> String {
        format!("drive {}", self.0.account.email)
    }

    fn list(&self, rel: &[String]) -> LiveResult<Vec<LiveEntry>> {
        let (inner, rel) = (self.0.clone(), rel.to_vec());
        block_on(async move { inner.list(&rel).await })
    }

    fn read(&self, rel: &[String]) -> LiveResult<LiveDoc> {
        let (inner, rel) = (self.0.clone(), rel.to_vec());
        block_on(async move { inner.read(&rel).await })
    }

    fn search(&self, query: &LiveQuery) -> LiveResult<Vec<LiveHit>> {
        let (inner, query) = (self.0.clone(), query.clone());
        block_on(async move { inner.search(&query).await })
    }

    fn stat(&self, rel: &[String]) -> LiveResult<LiveEntry> {
        let (inner, rel) = (self.0.clone(), rel.to_vec());
        block_on(async move {
            let Some(name) = rel.last() else {
                return Ok(LiveEntry::folder(""));
            };
            if rel.as_slice() == [SHARED] {
                return Ok(LiveEntry::folder(SHARED));
            }
            let google = inner.account.google()?;
            let item = inner.item(&google, &rel).await?;
            Ok(LiveEntry {
                name: name.clone(),
                kind: if item.is_folder() { Kind::Folder } else { Kind::File },
                size: item.size,
                modified: item.modified,
            })
        })
    }
}

impl DriveInner {
    fn api(&self) -> String {
        format!("{}/drive/v3", self.account.endpoints.drive)
    }

    async fn root_id(&self, google: &Google) -> Result<String, Error> {
        if let Some(root) = lock(&self.root).clone() {
            return Ok(root);
        }
        let root: Value = google.get_json(&format!("{}/files/root", self.api()), &[("fields", "id".into())]).await?;
        let id = root.get("id").and_then(Value::as_str).unwrap_or("root").to_owned();
        *lock(&self.root) = Some(id.clone());
        Ok(id)
    }

    async fn list(&self, rel: &[String]) -> LiveResult<Vec<LiveEntry>> {
        let google = self.account.google()?;
        // Asked afresh (`savant_core` keeps listings a while), so new files show.
        let names = self.listing(&google, rel, true).await?;
        let items = lock(&self.items);
        let mut out: Vec<LiveEntry> = names
            .iter()
            .filter_map(|name| {
                let mut path = rel.to_vec();
                path.push(name.clone());
                let item = items.get(&path)?;
                Some(if item.is_folder() {
                    LiveEntry { name: name.clone(), kind: Kind::Folder, size: None, modified: item.modified.clone() }
                } else {
                    LiveEntry::file(name.clone(), item.size, item.modified.clone())
                })
            })
            .collect();
        if rel.is_empty() {
            out.push(LiveEntry::folder(SHARED));
        }
        Ok(out)
    }

    /// The names in a folder: as listed lately, or listed now (always, when `fresh`).
    async fn listing(&self, google: &Google, rel: &[String], fresh: bool) -> LiveResult<Vec<String>> {
        if !fresh
            && let Some((at, names)) = lock(&self.listed).get(rel)
            && at.elapsed() < LISTING_FOR
        {
            return Ok(names.clone());
        }
        let q = match rel {
            [] => format!("'{}' in parents and trashed = false", self.root_id(google).await.map_err(live_error)?),
            [shared] if shared == SHARED => "sharedWithMe = true and trashed = false".to_owned(),
            _ => {
                let folder = Box::pin(self.item(google, rel)).await?;
                if !folder.is_folder() {
                    return Err(savant_core::Error::NotAFolder(rel.join("/")));
                }
                format!("'{}' in parents and trashed = false", folder.id)
            }
        };
        let files = self.files(google, &q, 5000).await.map_err(|e| core_error(e, rel))?;
        let parent = match rel {
            [] => self.root_id(google).await.ok(),
            [shared] if shared == SHARED => None,
            _ => lock(&self.items).get(rel).map(|i| i.id.clone()),
        };
        // Same names get " (2)", " (3)"… in a steady order.
        let mut named: Vec<(String, Value)> = files.into_iter().filter_map(|f| Some((drive_name(&f)?, f))).collect();
        named.sort_by(|(a, fa), (b, fb)| {
            (a.to_lowercase(), fa.get("id").and_then(Value::as_str))
                .cmp(&(b.to_lowercase(), fb.get("id").and_then(Value::as_str)))
        });
        let mut taken: HashSet<String> = HashSet::new();
        let mut names = Vec::new();
        let mut items = lock(&self.items);
        let mut folders = lock(&self.folders);
        for (name, file) in named {
            let name = (1..)
                .map(|n| if n == 1 { name.clone() } else { crate::numbered_file(&name, n) })
                .find(|n| taken.insert(savant_core::vpath::fold(n)))
                .unwrap_or(name);
            let item = item_of(&file);
            if item.is_folder() {
                let info = FolderInfo {
                    name: file.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    parent: parent.clone(),
                };
                folders.insert(item.id.clone(), info);
            }
            let mut path = rel.to_vec();
            path.push(name.clone());
            items.insert(path, item);
            names.push(name);
        }
        drop((items, folders));
        lock(&self.listed).insert(rel.to_vec(), (Instant::now(), names.clone()));
        Ok(names)
    }

    /// The item at a path, from its folder's listing (listing the folders on the way if needed).
    async fn item(&self, google: &Google, rel: &[String]) -> LiveResult<Item> {
        let Some((name, parent)) = rel.split_last() else {
            return Err(savant_core::Error::IsAFolder(String::new()));
        };
        let names = Box::pin(self.listing(google, parent, false)).await?;
        let wanted = savant_core::vpath::fold(name);
        let found = names.iter().find(|n| savant_core::vpath::fold(n) == wanted).cloned();
        let mut path = parent.to_vec();
        path.push(found.ok_or_else(|| not_found(rel))?);
        lock(&self.items).get(&path).cloned().ok_or_else(|| not_found(rel))
    }

    async fn files(&self, google: &Google, q: &str, max: usize) -> Result<Vec<Value>, Error> {
        let mut all = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut params = vec![
                ("q", q.to_owned()),
                ("fields", format!("nextPageToken,files({DRIVE_FIELDS})")),
                ("pageSize", max.clamp(1, 1000).to_string()),
                ("spaces", "drive".to_owned()),
            ];
            if let Some(token) = &page {
                params.push(("pageToken", token.clone()));
            }
            let list: Value = google.get_json(&format!("{}/files", self.api()), &params).await?;
            all.extend(list.get("files").and_then(Value::as_array).into_iter().flatten().cloned());
            if all.len() >= max {
                all.truncate(max);
                break;
            }
            match list.get("nextPageToken").and_then(Value::as_str) {
                Some(token) => page = Some(token.to_owned()),
                None => break,
            }
        }
        Ok(all)
    }

    async fn read(&self, rel: &[String]) -> LiveResult<LiveDoc> {
        let google = self.account.google()?;
        let item = self.item(&google, rel).await?;
        if item.is_folder() {
            return Err(savant_core::Error::IsAFolder(rel.join("/")));
        }
        let name = rel.last().cloned().unwrap_or_default();
        self.text_of(&google, &item, &name).await.map_err(|e| core_error(e, rel))
    }

    /// A file's text: Google Docs exported as text, PDFs and Office files downloaded and read,
    /// anything else described.
    async fn text_of(&self, google: &Google, item: &Item, name: &str) -> Result<LiveDoc, Error> {
        let api = self.api();
        let export = |mime: &str| {
            let url = format!("{api}/files/{}/export", item.id);
            let query = [("mimeType", mime.to_owned())];
            async move { google.get_bytes(&url, &query).await }
        };
        let download =
            || async { google.get_bytes(&format!("{api}/files/{}", item.id), &[("alt", "media".into())]).await };
        let (text, file_type) = match item.mime.as_str() {
            "application/vnd.google-apps.document" | "application/vnd.google-apps.presentation" => {
                (String::from_utf8_lossy(&export("text/plain").await?).into_owned(), "text/plain")
            }
            "application/vnd.google-apps.spreadsheet" => {
                (String::from_utf8_lossy(&export("text/csv").await?).into_owned(), "text/csv")
            }
            "application/vnd.google-apps.drawing" => {
                let pdf = export("application/pdf").await?;
                (extract::extract(&pdf, extract::Format::Pdf).unwrap_or_default(), "text/plain")
            }
            mime => match extract::classify(std::path::Path::new(name)) {
                TextKind::Plain if item.size.is_none_or(|s| s <= MAX_TEXT) => {
                    (String::from_utf8_lossy(&download().await?).into_owned(), "text/plain")
                }
                TextKind::Extractable(format) if item.size.is_none_or(|s| s <= MAX_DOWNLOAD) => {
                    let text = extract::extract(&download().await?, format)
                        .unwrap_or_else(|reason| format!("({reason} — open it in Drive)"));
                    (text, "text/plain")
                }
                _ => (describe(mime, item.size), "text/plain"),
            },
        };
        Ok(LiveDoc {
            size: item.size.or(Some(text.len() as u64)),
            modified: item.modified.clone(),
            file_type: Some(file_type.to_owned()),
            link: item.link.clone(),
            headers: BTreeMap::new(),
            text,
        })
    }

    async fn search(&self, query: &LiveQuery) -> LiveResult<Vec<LiveHit>> {
        let google = self.account.google()?;
        let joiner = match query.terms {
            Terms::All(_) => " and ",
            Terms::Any(_) => " or ",
        };
        let words: Vec<String> =
            query.terms.words().iter().map(|w| format!("fullText contains '{}'", drive_quote(w))).collect();
        let base = format!("trashed = false and ({})", words.join(joiner));
        let want = query.limit.max(1);
        let page = (want * 2).min(100);
        let mut found = self.files(&google, &base, page).await.map_err(live_error)?;
        // Inside a folder, its own files first (a search over all of Drive may not reach them).
        if !query.within.is_empty() && query.within.as_slice() != [SHARED] {
            let folder = self.item(&google, &query.within).await?;
            let mut inside = self
                .files(&google, &format!("{base} and '{}' in parents", folder.id), page)
                .await
                .map_err(live_error)?;
            inside.extend(found);
            found = inside;
        }
        let mut seen = HashSet::new();
        let mut placed = Vec::new();
        for file in found {
            let item = item_of(&file);
            if item.is_folder() || !seen.insert(item.id.clone()) {
                continue;
            }
            let Some(rel) = self.path_of(&google, &file).await else { continue };
            if !rel.starts_with(&query.within) {
                continue;
            }
            placed.push((rel, item));
            if placed.len() >= want {
                break;
            }
        }
        // Read what was found, a few at a time, so core needn't read each again.
        let google = &google;
        let mut reads = futures::stream::iter(placed.into_iter().map(|(rel, item)| async move {
            let name = rel.last().cloned().unwrap_or_default();
            let doc = self.text_of(google, &item, &name).await;
            (rel, doc)
        }))
        .buffered(4);
        let mut hits = Vec::new();
        while let Some((rel, doc)) = reads.next().await {
            hits.push(LiveHit { rel, text: doc.ok().map(|d| d.text) });
        }
        Ok(hits)
    }

    /// Where a file is, relative to the mount: its folders up to My Drive (or "Shared with me"
    /// when they can't be seen), as the copy places it, each under the name its folder lists it by
    /// (" (2)" when it shares one), so the path always reads this file. `None` when it can't be
    /// found that way.
    async fn path_of(&self, google: &Google, file: &Value) -> Option<Vec<String>> {
        let id = file.get("id").and_then(Value::as_str)?;
        let root = self.root_id(google).await.ok();
        let parent = file.get("parents").and_then(Value::as_array).and_then(|p| p.first()).and_then(Value::as_str);
        let mut current = parent.map(str::to_owned);
        // Learn the folders on the way up that aren't known yet.
        for _ in 0..64 {
            let Some(id) = current.filter(|id| Some(id) != root.as_ref()) else { break };
            if let Some(known) = lock(&self.folders).get(&id) {
                current = known.parent.clone();
                continue;
            }
            let url = format!("{}/files/{id}", self.api());
            let Ok(folder) = google.get_json::<Value>(&url, &[("fields", "id,name,parents".into())]).await else {
                break; // not ours to see: "Shared with me"
            };
            let info = FolderInfo {
                name: folder.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
                parent: folder.pointer("/parents/0").and_then(Value::as_str).map(str::to_owned),
            };
            current = info.parent.clone();
            lock(&self.folders).insert(id, info);
        }
        // Its folders' ids from the top, as `gdrive::folder_names` goes.
        let mut chain = Vec::new();
        let mut reached_root = false;
        let mut current = parent.map(str::to_owned);
        {
            let folders = lock(&self.folders);
            while let Some(folder) = current {
                if Some(&folder) == root.as_ref() {
                    reached_root = true;
                    break;
                }
                let Some(info) = folders.get(&folder) else { break };
                current = info.parent.clone();
                chain.push(folder);
                if chain.len() > 64 {
                    return None; // a cycle in malformed data
                }
            }
        }
        chain.reverse();
        let mut rel: Vec<String> = if reached_root { Vec::new() } else { vec![SHARED.to_owned()] };
        for folder in chain.iter().map(String::as_str).chain([id]) {
            let name = self.listed_name(google, &rel, folder).await?;
            rel.push(name);
        }
        Some(rel)
    }

    /// The name an item (by id) is listed under in a folder.
    async fn listed_name(&self, google: &Google, rel: &[String], id: &str) -> Option<String> {
        let names = self.listing(google, rel, false).await.ok()?;
        let items = lock(&self.items);
        names.into_iter().find(|name| {
            let mut path = rel.to_vec();
            path.push(name.clone());
            items.get(&path).is_some_and(|item| item.id == id)
        })
    }
}

fn item_of(file: &Value) -> Item {
    let text = |key: &str| file.get(key).and_then(Value::as_str).map(str::to_owned);
    Item {
        id: text("id").unwrap_or_default(),
        mime: text("mimeType").unwrap_or_default(),
        size: text("size").and_then(|s| s.parse().ok()),
        modified: text("modifiedTime"),
        link: text("webViewLink"),
    }
}

/// A file's name as the copy saves it ("Plan.docx" for a Google Doc), or `None` for what the copy
/// leaves out (forms, maps, shortcuts…).
fn drive_name(file: &Value) -> Option<String> {
    let name = file.get("name").and_then(Value::as_str)?;
    let mime = file.get("mimeType").and_then(Value::as_str).unwrap_or_default();
    if mime == gdrive::FOLDER {
        return Some(safe_name(name));
    }
    Some(safe_name(&gdrive::saved_name(name, &gdrive::fetch_kind(mime)?)))
}

/// A term inside Drive's single quotes.
fn drive_quote(term: &str) -> String {
    term.replace('\\', "\\\\").replace('\'', "\\'")
}

/// What stands in for a file whose text can't be read here: "(video, 1.2 GB — open it in Drive)".
fn describe(mime: &str, size: Option<u64>) -> String {
    let kind = match mime.split('/').next().unwrap_or_default() {
        "video" => "video",
        "audio" => "audio",
        "image" => "image",
        _ if mime.contains("zip") || mime.contains("compressed") || mime.contains("tar") => "archive",
        _ => "file",
    };
    match size {
        Some(size) => format!("({kind}, {} — open it in Drive)", savant_core::format::bytes(size)),
        None => format!("({kind} — open it in Drive)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_email_names_are_the_copys_plus_the_gmail_id() {
        let name = live_name("12 Re Seed timing – Sarah Chen", "18f3a2b4c53f9a1c");
        assert_eq!(name, "12 Re Seed timing – Sarah Chen #18f3a2b4c53f9a1c");
        assert_eq!(live_id(&name), Some("18f3a2b4c53f9a1c"));
        let long = live_name(&"é".repeat(60), "18f3a2b4c53f9a1c");
        assert!(long.len() <= 120 && long.ends_with(" #18f3a2b4c53f9a1c"), "{long}");
        assert_eq!(live_id(&long), Some("18f3a2b4c53f9a1c"));
        assert_eq!(live_id("12 Lunch"), None);
        assert_eq!(live_id("12 Lunch #../x"), None);
    }

    #[test]
    fn emails_go_by_their_date_unless_gmail_got_them_much_later() {
        let raw = "Message-ID: <a@x>\r\nFrom: Vendor <v@x.com>\r\nDate: Sun, 10 Mar 2019 23:30:00 -0800\r\nSubject: Invoice\r\n\r\n";
        let view = view_email(raw.as_bytes()).unwrap_or_else(|e| panic!("{e}"));
        let ms = |y, m, d, h| {
            NaiveDate::from_ymd_opt(y, m, d)
                .and_then(|d| d.and_hms_opt(h, 0, 0))
                .map(|t| t.and_utc().timestamp_millis())
        };
        // Arrived the next day by UTC: still the Date header's day, like its copy.
        let placed = place(&view, "18a", ms(2019, 3, 11, 7), None).unwrap_or_else(|| panic!("placed"));
        assert_eq!((placed.day.to_string(), placed.name.as_str()), ("2019-03-10".into(), "10 Invoice – Vendor #18a"));
        // Fetched two years later: by the day Gmail got it.
        let placed = place(&view, "18b", ms(2021, 6, 15, 12), None).unwrap_or_else(|| panic!("placed"));
        assert_eq!((placed.day.to_string(), placed.name.as_str()), ("2021-06-15".into(), "15 Invoice – Vendor #18b"));
    }

    #[test]
    fn grep_words_become_gmail_and_drive_searches() {
        assert_eq!(gmail_terms(&Terms::All(vec!["seed round".into()])), "\"seed round\"");
        assert_eq!(gmail_terms(&Terms::Any(vec!["investor".into(), "sarah".into()])), "{\"investor\" \"sarah\"}");
        assert_eq!(drive_quote("Alex's plan"), "Alex\\'s plan");
        assert_eq!(
            describe("video/mp4", Some(1_200_000_000)),
            format!("(video, {} — open it in Drive)", savant_core::format::bytes(1_200_000_000))
        );
    }
}
