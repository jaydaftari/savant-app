//! Gmail sync. The first run lists the mailbox (optionally only since a date) and downloads each
//! email; later runs ask Gmail's history for what arrived since last time. Every email goes through
//! the same importer as Google Takeout files, so nothing is ever filed twice, and labels and thread
//! ids are kept as headers.
//!
//! When Gmail is read live (see `live::google`), no email is downloaded: Gmail's own search
//! answers, and the copies an earlier sync made are removed ([`clear_copies`]). A connection can
//! ask to keep its recent mail copied instead (the last `recent_days`); older copies are then
//! removed as they age. A copy is only ever removed while Gmail still has the email: mail deleted
//! in Gmail since it was copied (or imported from a Takeout) stays, since the copy is the only one
//! left.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures::StreamExt;
use savant_core::Drive;
use savant_core::ingest::Report;
use savant_core::ingest::mbox::{self, EmailImporter};
use serde::{Deserialize, Serialize};

use crate::google::Google;
use crate::{Error, Progress, Result, SyncOptions, load_state, save_state};

#[derive(Default, Serialize, Deserialize)]
struct GmailState {
    /// Where to ask Gmail's history from next time.
    history_id: Option<String>,
    /// Gmail ids already downloaded.
    #[serde(default)]
    fetched: BTreeSet<String>,
    /// Emails that didn't arrive yet (a download or save failed, or the sync stopped first): tried
    /// again on every sync until they do, so new mail never waits for them.
    #[serde(default)]
    retry: BTreeSet<String>,
    /// Where each email was filed (Gmail id → its folder), so copies can be removed as they age.
    #[serde(default)]
    paths: BTreeMap<String, String>,
    /// Only recent mail was copied (Gmail is read live): copying all of it again means listing the
    /// whole mailbox again.
    #[serde(default)]
    recent_only: bool,
}

#[derive(Deserialize)]
struct Label {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct MessageRef {
    id: String,
    #[serde(default, rename = "labelIds")]
    label_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawMessage {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) thread_id: String,
    #[serde(default)]
    pub(crate) label_ids: Vec<String>,
    /// When Gmail got it (milliseconds since 1970).
    #[serde(default)]
    pub(crate) internal_date: Option<String>,
    pub(crate) raw: String,
}

/// Copies Gmail didn't list that one clearing asks it about, one by one (the rest wait for the
/// next sync). Asking about every copy that way used up the account's allowance of requests, which
/// every live search of the account draws on too: Gmail answered 403, nothing was cleared, and
/// searches failed.
const CLEAR_ASKS: usize = 100;

/// Gmail read live with nothing kept: no email is downloaded, and the copies an earlier sync made
/// go from the drive, as far as Gmail still has the mail (it's read from Gmail instead). Mail
/// deleted in Gmail since it was copied stays, as the copy is the only one left; so does anything
/// imported by hand from a Takeout. Gmail is asked what it has in one listing (a request per 500
/// emails, back to the oldest copy), not about each copy. Returns how many copies went.
pub async fn clear_copies(
    google: &Google,
    drive: &Drive,
    vault: &str,
    account: &str,
    progress: &(dyn Fn(Progress) + Send + Sync),
) -> Result<usize> {
    let api = format!("{}/gmail/v1/users/me", google.endpoints.gmail);
    let key = format!("sync gmail {vault} {account}");
    let mut state: GmailState = load_state(drive, &key)?;
    // Copying everything again later means listing the whole mailbox again (see `sync_gmail`).
    if !state.recent_only {
        state.recent_only = true;
        save_state(drive, &key, &state)?;
    }
    if state.paths.is_empty() {
        return Ok(0);
    }
    let everything = window_start(0);
    let by_folder: HashMap<&String, &String> = state.paths.iter().map(|(id, path)| (path, id)).collect();
    // Each copy's folder, and its Gmail id.
    let copied: Vec<(String, String)> = mbox::filed_before(drive, "gmail", vault, account, everything)?
        .into_iter()
        .filter_map(|(_, path)| {
            let id = (*by_folder.get(&path)?).clone();
            Some((path, id))
        })
        .collect();
    if copied.is_empty() {
        return Ok(0);
    }
    progress(Progress {
        account: account.to_owned(),
        service: "gmail",
        phase: "Removing copied email (it's read live now)".to_owned(),
        done: 0,
        total: copied.len(),
    });
    // What Gmail has now outside Spam and Trash, from a little before the oldest copy.
    let mut query = String::from("-in:drafts");
    if let Some(oldest) = copied.iter().filter_map(|(path, _)| filed_day_of(path)).min() {
        query.push_str(&format!(" after:{}", (oldest - chrono::Days::new(2)).format("%Y/%m/%d")));
    }
    let listed = listed_ids(google, &api, &query).await?;
    let (has, unsure): (Vec<_>, Vec<_>) = copied.into_iter().partition(|(_, id)| listed.contains(id));
    let mut still: HashSet<String> = has.into_iter().map(|(path, _)| path).collect();
    // The few it didn't list are in Spam or Trash for now (the copy stays, and is asked about
    // again), deleted for good (the copy stays, and isn't), or dated oddly (they go).
    let asks = unsure.into_iter().take(CLEAR_ASKS).map(|(path, id)| (path, Check::Id(id))).collect();
    let InGmail { still: found, deleted } = in_gmail(google, &api, asks).await?;
    still.extend(found);
    state.paths.retain(|_, path| !deleted.contains(path));
    let gone = mbox::remove_before(drive, "gmail", vault, account, everything, &still)?;
    state.forget(&gone);
    save_state(drive, &key, &state)?;
    // What's no longer copied is shown live now: what was kept in memory is out of date.
    if !gone.is_empty() {
        savant_core::live::clear_cache();
    }
    Ok(gone.len())
}

/// The day a copied email is filed under, from its folder (".../2026/08/22 Subject – Sender").
fn filed_day_of(folder: &str) -> Option<chrono::NaiveDate> {
    let mut parts = folder.rsplit('/');
    let day: u32 = parts.next()?.get(..2)?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let year: i32 = parts.next()?.parse().ok()?;
    chrono::NaiveDate::from_ymd_opt(year, month, day)
}

/// Gmail ids of the mail a search finds (never Spam or Trash), 500 to a request.
async fn listed_ids(google: &Google, api: &str, query: &str) -> Result<HashSet<String>> {
    let mut ids = HashSet::new();
    let mut page: Option<String> = None;
    loop {
        let mut params = vec![("maxResults", "500".to_owned()), ("q", query.to_owned())];
        if let Some(token) = &page {
            params.push(("pageToken", token.clone()));
        }
        let list: serde_json::Value = google.get_json(&format!("{api}/messages"), &params).await?;
        if let Some(messages) = list.get("messages").and_then(|m| m.as_array()) {
            ids.extend(messages.iter().filter_map(|m| m.get("id")?.as_str().map(str::to_owned)));
        }
        match list.get("nextPageToken").and_then(|t| t.as_str()) {
            Some(token) => page = Some(token.to_owned()),
            None => break,
        }
    }
    Ok(ids)
}

/// Copies the mailbox into the drive. With `recent_days` (Gmail is read live), only mail of those
/// last days is copied, and copies older than that are removed; with none of them, nothing is
/// copied at all ([`clear_copies`]).
pub async fn sync_gmail(
    google: &Google,
    drive: &Drive,
    vault: &str,
    account: &str,
    opts: &SyncOptions,
    recent_days: Option<u32>,
    progress: &(dyn Fn(Progress) + Send + Sync),
) -> Result<Report> {
    if recent_days == Some(0) {
        clear_copies(google, drive, vault, account, progress).await?;
        return Ok(Report::default());
    }
    let api = format!("{}/gmail/v1/users/me", google.endpoints.gmail);
    let key = format!("sync gmail {vault} {account}");
    let mut state: GmailState = load_state(drive, &key)?;
    let report_progress = |phase: &str, done: usize, total: usize| {
        progress(Progress { account: account.to_owned(), service: "gmail", phase: phase.to_owned(), done, total })
    };
    report_progress("Checking for new email", 0, 0);

    let mut opts = opts.clone();
    let cutoff = recent_days.map(window_start);
    match cutoff {
        Some(cutoff) => {
            opts.since = Some(opts.since.map_or(cutoff, |since| since.max(cutoff)));
            state.recent_only = true;
        }
        // Read live until now: everything is copied again, so the whole mailbox is listed (what's
        // still copied isn't downloaded again).
        None if state.recent_only => {
            state.history_id = None;
            let paths = &state.paths;
            state.fetched.retain(|id| paths.contains_key(id));
            state.recent_only = false;
        }
        None => {}
    }
    let opts = &opts;

    let labels = labels(google, &api).await?;

    // What to download: new mail since last time, or everything on the first run (or when Gmail
    // no longer has history that old).
    let (ids, next_history, complete) = match &state.history_id {
        Some(history_id) => match history(google, &api, history_id).await {
            Ok((ids, next)) => (ids, next, true),
            Err(Error::NotFound(_)) => full_list(google, &api, opts, &report_progress).await?,
            Err(e) => return Err(e),
        },
        None => full_list(google, &api, opts, &report_progress).await?,
    };
    let mut ids: Vec<String> = ids.into_iter().filter(|id| !state.fetched.contains(id)).collect();
    let listed: HashSet<String> = ids.iter().cloned().collect();
    ids.extend(state.retry.iter().filter(|id| !listed.contains(*id) && !state.fetched.contains(*id)).cloned());
    let attempted = ids.clone();
    let total = ids.len();

    // Emails are filed on a blocking thread (file writes, PDF text) while downloads continue. The
    // writer sends back each Gmail id it's done with; only those count as done.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(String, Vec<u8>)>(32);
    let (filed_tx, filed_rx) = std::sync::mpsc::channel::<(String, Option<String>)>();
    let (writer_drive, writer_vault, writer_account) = (drive.clone(), vault.to_owned(), account.to_owned());
    let writer = tokio::task::spawn_blocking(move || -> savant_core::Result<(Report, Vec<String>)> {
        let mut importer = EmailImporter::open(&writer_drive, &writer_vault, &writer_account)?;
        let mut report = Report::default();
        let mut failed = Vec::new();
        while let Some((id, raw)) = rx.blocking_recv() {
            let path = match importer.import_into(&raw, &mut report) {
                Ok(path) => Some(path),
                // Couldn't be saved (disk full, no permission, drive locked): tried again next time.
                Err(e @ (savant_core::Error::Io(_) | savant_core::Error::Closed)) => {
                    failed.push(format!("an email couldn't be saved: {e} (will try again next time)"));
                    continue;
                }
                // An unreadable email won't read better next time, so it counts as done.
                Err(e) => {
                    report.warnings.push(e.to_string());
                    None
                }
            };
            let _ = filed_tx.send((id, path));
        }
        importer.finish()?;
        Ok((report, failed))
    });

    let mut downloads = futures::stream::iter(ids.into_iter().map(|id| {
        let url = format!("{api}/messages/{id}");
        async move {
            let result = google.get_json::<RawMessage>(&url, &[("format", "raw".to_owned())]).await;
            (id, result)
        }
    }))
    .buffer_unordered(opts.concurrency.max(1));

    let mut done = 0;
    let mut failures = Vec::new();
    let mut warnings = Vec::new();
    // Deleted since they were listed, or impossible to read: done, nothing more to fetch.
    let mut settled = Vec::new();
    let mut expired = false;
    while let Some((id, result)) = downloads.next().await {
        done += 1;
        match result {
            // Moved to Spam or Trash (or a draft) since it was listed: not filed.
            Ok(message) if message.label_ids.iter().any(|l| matches!(l.as_str(), "SPAM" | "TRASH" | "DRAFT")) => {
                settled.push(id);
            }
            Ok(message) => match with_gmail_headers(&message, &labels) {
                Ok(raw) => {
                    if tx.send((id, raw)).await.is_err() {
                        break; // the writer stopped; its error is reported below
                    }
                }
                Err(e) => {
                    warnings.push(e.to_string());
                    settled.push(id);
                }
            },
            Err(Error::SignInExpired) => {
                expired = true;
                break;
            }
            Err(Error::NotFound(_)) => settled.push(id),
            Err(e) => failures.push(format!("{e} (will try again next time)")),
        }
        if done % 25 == 0 || done == total {
            report_progress("Downloading email", done, total);
        }
        // Keep track through a long first sync, so stopping it part-way doesn't start over.
        if done % 200 == 0 {
            state.note_filed(filed_rx.try_iter());
            save_state(drive, &key, &state)?;
        }
        // Paused: stop here. What was downloaded is still filed below; the rest comes next time.
        if done % 25 == 0 && crate::paused(drive, "google", account) {
            break;
        }
    }
    drop(downloads);
    drop(tx);
    // Whatever was filed is kept, even if the sync stops here.
    let (mut report, write_failures) = writer.await.map_err(|e| Error::Api(e.to_string()))??;
    state.note_filed(filed_rx.try_iter());
    state.fetched.extend(settled);
    failures.extend(write_failures);
    report.warnings.extend(warnings);
    // Anything that didn't arrive — it failed, or the sync stopped first — is tried again next
    // time, so the history point can move on without it.
    let missing = attempted.into_iter().chain(std::mem::take(&mut state.retry));
    state.retry = missing.filter(|id| !state.fetched.contains(id)).collect();
    if !expired && complete {
        state.history_id = next_history.or(state.history_id);
    }
    save_state(drive, &key, &state)?;
    if expired {
        return Err(Error::SignInExpired);
    }
    // Copies that aged out of the window: that mail is read live now (if Gmail still has it).
    let mut removed = 0;
    if let Some(cutoff) = cutoff {
        let by_folder: HashMap<&String, &String> = state.paths.iter().map(|(id, path)| (path, id)).collect();
        let aged: Vec<(String, Check)> = mbox::filed_before(drive, "gmail", vault, account, cutoff)?
            .into_iter()
            .filter_map(|(_, path)| {
                let id = by_folder.get(&path)?;
                Some((path, Check::Id((*id).clone())))
            })
            .collect();
        match in_gmail(google, &api, aged).await {
            Ok(InGmail { still, deleted }) => {
                // Deleted in Gmail for good: the copy stays, and isn't asked about again.
                state.paths.retain(|_, path| !deleted.contains(path));
                let gone = mbox::remove_before(drive, "gmail", vault, account, cutoff, &still)?;
                state.forget(&gone);
                if !gone.is_empty() || !deleted.is_empty() {
                    save_state(drive, &key, &state)?;
                }
                if !gone.is_empty() {
                    report.info.push(format!(
                        "{} email{} older than {} days removed from the copy (read from Gmail instead)",
                        gone.len(),
                        if gone.len() == 1 { "" } else { "s" },
                        recent_days.unwrap_or_default()
                    ));
                }
                removed = gone.len();
            }
            Err(e) if e.is_expired() => return Err(e),
            // Kept until Gmail can say it still has them: tried again next time.
            Err(e) => report.info.push(format!("older copies kept for now: couldn't check Gmail still has them ({e})")),
        }
    }
    // What's copied is shown from disk now, not live: what was kept in memory is out of date.
    if report.added > 0 || removed > 0 {
        savant_core::live::clear_cache();
    }
    report.warnings.extend(failures);
    report_progress("Up to date", total, total);
    Ok(report)
}

impl GmailState {
    /// Notes emails the writer is done with, and where they were filed.
    fn note_filed(&mut self, filed: impl Iterator<Item = (String, Option<String>)>) {
        for (id, path) in filed {
            if let Some(path) = path {
                self.paths.insert(id.clone(), path);
            }
            self.fetched.insert(id);
        }
    }

    /// Forgets emails whose copies were removed (by folder), so they could be copied again.
    fn forget(&mut self, removed: &[String]) {
        let removed: HashSet<&String> = removed.iter().collect();
        let gone: Vec<String> =
            self.paths.iter().filter(|(_, p)| removed.contains(p)).map(|(id, _)| id.clone()).collect();
        for id in gone {
            self.paths.remove(&id);
            self.fetched.remove(&id);
        }
    }
}

/// The first day of mail still copied when the last `days` are: mail from this day on. With no
/// days kept, every email is older than that.
pub(crate) fn window_start(days: u32) -> chrono::NaiveDate {
    if days == 0 {
        return chrono::NaiveDate::MAX;
    }
    chrono::Local::now().date_naive() - chrono::Days::new(u64::from(days))
}

/// Gmail ids of the emails sync copied into the drive (shown from disk, so never read live).
pub(crate) fn copied_ids(drive: &Drive, vault: &str, account: &str) -> Result<HashSet<String>> {
    let state: GmailState = load_state(drive, &format!("sync gmail {vault} {account}"))?;
    Ok(state.paths.into_keys().collect())
}

/// How to ask Gmail whether it still has a copied email.
enum Check {
    /// By its Gmail id (copied by sync).
    Id(String),
    /// By its Message-ID, without the angle brackets (imported from a Takeout).
    MessageId(String),
}

/// What Gmail said of copied emails (by folder).
struct InGmail {
    /// Gmail has them, outside Spam and Trash: their copies can go without losing anything.
    still: HashSet<String>,
    /// Gmail no longer has them at all (by Gmail id): their copies are the only ones left.
    deleted: HashSet<String>,
}

/// Asks Gmail which of these copied emails it still has. An error when Gmail can't be asked
/// (nothing is removed then).
async fn in_gmail(google: &Google, api: &str, copies: Vec<(String, Check)>) -> Result<InGmail> {
    let mut checks = futures::stream::iter(copies.into_iter().map(|(path, check)| async move {
        let found = match &check {
            Check::Id(id) => {
                let query = [("format", "minimal".to_owned()), ("fields", "id,labelIds".to_owned())];
                match google.get_json::<serde_json::Value>(&format!("{api}/messages/{id}"), &query).await {
                    Ok(message) => {
                        let labels = message.get("labelIds").and_then(|l| l.as_array()).into_iter().flatten();
                        let binned = labels.filter_map(|l| l.as_str()).any(|l| matches!(l, "SPAM" | "TRASH"));
                        Ok(Some(!binned))
                    }
                    Err(Error::NotFound(_)) => Ok(None),
                    Err(e) => Err(e),
                }
            }
            Check::MessageId(message_id) => {
                let query = [("q", format!("rfc822msgid:{message_id}")), ("maxResults", "1".to_owned())];
                google
                    .get_json::<serde_json::Value>(&format!("{api}/messages"), &query)
                    .await
                    .map(|list| Some(list.get("messages").and_then(|m| m.as_array()).is_some_and(|m| !m.is_empty())))
            }
        };
        (path, found)
    }))
    .buffer_unordered(CHECKS_AT_ONCE);
    let mut answer = InGmail { still: HashSet::new(), deleted: HashSet::new() };
    while let Some((path, found)) = checks.next().await {
        match found? {
            Some(true) => answer.still.insert(path),
            Some(false) => false,
            None => answer.deleted.insert(path),
        };
    }
    Ok(answer)
}

/// Requests in flight at once while checking Gmail still has copied emails.
const CHECKS_AT_ONCE: usize = 10;

/// Removes the copied emails sent before `before` that Gmail still has (however they came in:
/// sync, by Gmail id, or a Takeout import, by Message-ID), when Gmail starts being read live.
/// Mail Gmail no longer has, or that can't be checked (a Takeout email without a Message-ID),
/// stays. Returns how many were removed.
pub(crate) async fn remove_copies_before(
    google: &Google,
    drive: &Drive,
    vault: &str,
    account: &str,
    before: chrono::NaiveDate,
) -> Result<usize> {
    let api = format!("{}/gmail/v1/users/me", google.endpoints.gmail);
    let key = format!("sync gmail {vault} {account}");
    let mut state: GmailState = load_state(drive, &key)?;
    let by_folder: HashMap<&String, &String> = state.paths.iter().map(|(id, path)| (path, id)).collect();
    let old: Vec<(String, Check)> = mbox::filed_before(drive, "gmail", vault, account, before)?
        .into_iter()
        .filter_map(|(message_id, path)| {
            let check = match by_folder.get(&path) {
                Some(id) => Check::Id((*id).clone()),
                None => Check::MessageId(message_id.strip_prefix('<')?.strip_suffix('>')?.to_owned()),
            };
            Some((path, check))
        })
        .collect();
    let still = in_gmail(google, &api, old).await?.still;
    let removed = mbox::remove_before(drive, "gmail", vault, account, before, &still)?;
    state.forget(&removed);
    // Emails copied before folders were remembered can't be told apart any more: the next full
    // copy lists the whole mailbox again.
    state.recent_only = true;
    save_state(drive, &key, &state)?;
    Ok(removed.len())
}

/// Gmail's labels, by id, with friendly names for the system ones.
pub(crate) async fn labels(google: &Google, api: &str) -> Result<HashMap<String, String>> {
    Ok(google
        .get_json::<serde_json::Value>(&format!("{api}/labels"), &[])
        .await?
        .get("labels")
        .and_then(|l| serde_json::from_value::<Vec<Label>>(l.clone()).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|l| {
            let name = friendly_label(&l.id).map_or(l.name, str::to_owned);
            (l.id, name)
        })
        .collect())
}

/// Everything in the mailbox (minus drafts, spam and trash), optionally only since a date.
async fn full_list(
    google: &Google,
    api: &str,
    opts: &SyncOptions,
    report_progress: &(dyn Fn(&str, usize, usize) + Send + Sync),
) -> Result<(Vec<String>, Option<String>, bool)> {
    // Note where history starts before listing, so mail arriving meanwhile is caught next time.
    let profile: serde_json::Value = google.get_json(&format!("{api}/profile"), &[]).await?;
    let history_id =
        profile.get("historyId").and_then(|h| h.as_str().map(str::to_owned).or(h.as_u64().map(|n| n.to_string())));
    let mut query = String::from("-in:drafts");
    if let Some(since) = opts.since {
        query.push_str(&format!(" after:{}", since.format("%Y/%m/%d")));
    }
    let mut ids = Vec::new();
    let mut complete = true;
    let mut page: Option<String> = None;
    loop {
        let mut params = vec![("maxResults", "500".to_owned()), ("q", query.clone())];
        if let Some(token) = &page {
            params.push(("pageToken", token.clone()));
        }
        let list: serde_json::Value = google.get_json(&format!("{api}/messages"), &params).await?;
        if let Some(messages) = list.get("messages").and_then(|m| m.as_array()) {
            ids.extend(messages.iter().filter_map(|m| m.get("id")?.as_str().map(str::to_owned)));
        }
        report_progress("Listing your mailbox", ids.len(), 0);
        if let Some(max) = opts.max_messages
            && ids.len() >= max
        {
            // A trial run: the rest of the mailbox comes on a later full sync.
            complete = ids.len() == max && list.get("nextPageToken").is_none();
            ids.truncate(max);
            break;
        }
        match list.get("nextPageToken").and_then(|t| t.as_str()) {
            Some(token) => page = Some(token.to_owned()),
            None => break,
        }
    }
    Ok((ids, history_id, complete))
}

/// Messages added since `history_id`. `Error::NotFound` when Gmail no longer keeps history that old.
async fn history(google: &Google, api: &str, history_id: &str) -> Result<(Vec<String>, Option<String>)> {
    let mut ids = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut latest = None;
    let mut page: Option<String> = None;
    loop {
        let mut params = vec![
            ("startHistoryId", history_id.to_owned()),
            ("historyTypes", "messageAdded".to_owned()),
            ("maxResults", "500".to_owned()),
        ];
        if let Some(token) = &page {
            params.push(("pageToken", token.clone()));
        }
        let response: serde_json::Value = google.get_json(&format!("{api}/history"), &params).await?;
        for record in response.get("history").and_then(|h| h.as_array()).into_iter().flatten() {
            for added in record.get("messagesAdded").and_then(|a| a.as_array()).into_iter().flatten() {
                let Some(message) =
                    added.get("message").and_then(|m| serde_json::from_value::<MessageRef>(m.clone()).ok())
                else {
                    continue;
                };
                let skip = message.label_ids.iter().any(|l| matches!(l.as_str(), "DRAFT" | "SPAM" | "TRASH"));
                if !skip && seen.insert(message.id.clone()) {
                    ids.push(message.id);
                }
            }
        }
        if let Some(h) = response.get("historyId").and_then(|h| h.as_str()) {
            latest = Some(h.to_owned());
        }
        match response.get("nextPageToken").and_then(|t| t.as_str()) {
            Some(token) => page = Some(token.to_owned()),
            None => break,
        }
    }
    Ok((ids, latest.or_else(|| Some(history_id.to_owned()))))
}

/// The raw email with Gmail's labels and thread id added as headers, the way Takeout writes them.
pub(crate) fn with_gmail_headers(message: &RawMessage, labels: &HashMap<String, String>) -> Result<Vec<u8>> {
    let raw = URL_SAFE_NO_PAD
        .decode(message.raw.trim_end_matches('=').replace('+', "-").replace('/', "_"))
        .map_err(|e| Error::Api(format!("email {} couldn't be read: {e}", message.id)))?;
    let names: Vec<&str> = message
        .label_ids
        .iter()
        .map(|id| labels.get(id).map(String::as_str).unwrap_or(id.as_str()))
        .filter(|name| !name.starts_with("CATEGORY_") && *name != "UNREAD")
        .collect();
    let mut out = format!("X-Gmail-Labels: {}\r\nX-GM-THRID: {}\r\n", names.join(","), message.thread_id).into_bytes();
    out.extend_from_slice(&raw);
    Ok(out)
}

fn friendly_label(id: &str) -> Option<&'static str> {
    Some(match id {
        "INBOX" => "Inbox",
        "SENT" => "Sent",
        "IMPORTANT" => "Important",
        "STARRED" => "Starred",
        "UNREAD" => "UNREAD",
        "DRAFT" => "Draft",
        "CHAT" => "Chat",
        "SPAM" => "Spam",
        "TRASH" => "Trash",
        "CATEGORY_PERSONAL" => "Personal",
        "CATEGORY_SOCIAL" => "Social",
        "CATEGORY_PROMOTIONS" => "Promotions",
        "CATEGORY_UPDATES" => "Updates",
        "CATEGORY_FORUMS" => "Forums",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_thread_become_headers() {
        let message = RawMessage {
            id: "m1".into(),
            thread_id: "t1".into(),
            label_ids: vec!["INBOX".into(), "UNREAD".into(), "Label_7".into()],
            internal_date: None,
            raw: URL_SAFE_NO_PAD.encode(b"Subject: hi\r\n\r\nbody"),
        };
        let labels: HashMap<String, String> = [
            ("INBOX".into(), "Inbox".into()),
            ("UNREAD".into(), "UNREAD".into()),
            ("Label_7".into(), "Fundraising".into()),
        ]
        .into();
        let raw = String::from_utf8(with_gmail_headers(&message, &labels).expect("decodes")).expect("utf8");
        assert!(raw.starts_with("X-Gmail-Labels: Inbox,Fundraising\r\nX-GM-THRID: t1\r\nSubject: hi"), "{raw}");
    }
}
