//! LinkedIn, read through LinkedIn's own site in a window of Savant's own. You sign in there
//! yourself (Savant never sees your password). Then Savant brings in LinkedIn's data archive when
//! it's ready ("archive": the whole history, which you ask LinkedIn for on its download page), and,
//! if you choose, reads new messages the way LinkedIn's site does ("messages").
//!
//! The window's page gets nothing from Savant: no commands, no events. Savant runs `linkedin.js` in
//! it and reads the script's answers back with `eval_with_callback`; nothing in the page can reach
//! into the app. Messages and archives are filed by `savant_core::ingest::linkedin`, into the same
//! documents an archive imported by hand makes.

use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use savant_core::ingest::Report;
use savant_core::ingest::linkedin::{self, LiveConversation, voyager};
use savant_core::{Connection, Drive};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::webview::DownloadEvent;
use tauri::{AppHandle, Emitter, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::{CmdResult, err};

const LABEL: &str = "linkedin";
const LOGIN: &str = "https://www.linkedin.com/login";
const MESSAGING: &str = "https://www.linkedin.com/messaging/";
const ARCHIVE: &str = "https://www.linkedin.com/mypreferences/d/download-my-data";
const LOGOUT: &str = "https://www.linkedin.com/m/logout/";
const SCRIPT: &str = include_str!("linkedin.js");
/// Safari's own, so LinkedIn treats the window as the Safari it is underneath.
#[cfg(target_os = "macos")]
const SAFARI: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
/// A first live sync reads conversations from this far back; the archive brings the rest.
const FIRST_DAYS: i64 = 30;
/// Pages of the conversation list one sync reads at most (LinkedIn shows about 20 a page).
const PAGES: u32 = 10;

/// LinkedIn's data archive as it downloads into Savant's folder.
#[derive(Default)]
struct Download {
    /// Set while Savant asked for the archive, so a download from the page goes to its folder.
    expecting: bool,
    path: Option<PathBuf>,
    finished: Option<bool>,
}

static DOWNLOAD: LazyLock<Mutex<Download>> = LazyLock::new(Mutex::default);

fn download() -> std::sync::MutexGuard<'static, Download> {
    DOWNLOAD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a file name is one of LinkedIn's data archives ("Basic_LinkedInDataExport_05-21-2026.zip").
fn is_archive(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("linkedindataexport") && lower.ends_with(".zip")
}

/// The LinkedIn window: the one open, or a new one (hidden unless `visible`).
fn window(app: &AppHandle, visible: bool) -> CmdResult<WebviewWindow> {
    if let Some(window) = app.get_webview_window(LABEL) {
        if visible {
            window.show().map_err(err)?;
            window.set_focus().map_err(err)?;
        }
        return Ok(window);
    }
    let folder = app.path().app_cache_dir().map_err(err)?.join("linkedin");
    std::fs::create_dir_all(&folder).map_err(err)?;
    let login: Url = LOGIN.parse().map_err(err)?;
    let builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::External(login))
        .title("LinkedIn — Savant")
        .inner_size(1040.0, 800.0)
        .visible(visible)
        .initialization_script(SCRIPT)
        .on_download(move |_webview, event| {
            match event {
                DownloadEvent::Requested { url, destination } => {
                    let name = destination
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_owned)
                        .or_else(|| url.path_segments().and_then(|mut s| s.next_back()).map(str::to_owned))
                        .unwrap_or_default();
                    let mut slot = download();
                    if slot.expecting || is_archive(&name) {
                        let mut name = savant_core::ingest::safe_name(&name);
                        if !is_archive(&name) {
                            name = "LinkedInDataExport.zip".to_owned();
                        }
                        let path = folder.join(name);
                        *destination = path.clone();
                        slot.path = Some(path);
                        slot.finished = None;
                    }
                }
                DownloadEvent::Finished { success, .. } => {
                    let mut slot = download();
                    if slot.path.is_some() {
                        slot.finished = Some(success);
                    }
                }
                _ => {}
            }
            true
        });
    #[cfg(target_os = "macos")]
    let builder = builder.user_agent(SAFARI);
    builder.build().map_err(err)
}

/// Runs `js` in the page and reads back what it gave (as JSON).
async fn eval<T: serde::de::DeserializeOwned>(window: &WebviewWindow, js: &str) -> CmdResult<T> {
    let (tx, rx) = tokio::sync::oneshot::channel::<String>();
    let tx = Mutex::new(Some(tx));
    window
        .eval_with_callback(js, move |answer| {
            if let Some(tx) = tx.lock().unwrap_or_else(PoisonError::into_inner).take() {
                let _ = tx.send(answer);
            }
        })
        .map_err(err)?;
    let answer = tokio::time::timeout(Duration::from_secs(15), rx)
        .await
        .map_err(|_| "LinkedIn's page didn't answer".to_owned())?
        .map_err(|_| "LinkedIn's window closed".to_owned())?;
    let answer = if answer.trim().is_empty() { "null" } else { answer.as_str() };
    serde_json::from_str(answer).map_err(|e| format!("LinkedIn's page answered something unexpected: {e}"))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    url: String,
    loaded: bool,
    signed_in: bool,
}

async fn page(window: &WebviewWindow) -> CmdResult<Option<Page>> {
    eval(window, "window.__savant ? window.__savant.state() : null").await
}

/// Goes to `url` and waits for the page (wherever LinkedIn sends it) to load.
async fn open(window: &WebviewWindow, url: &str) -> CmdResult<Page> {
    window.navigate(url.parse().map_err(err)?).map_err(err)?;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        if let Some(page) = page(window).await?
            && page.loaded
            && page.url.starts_with("https://www.linkedin.com/")
        {
            // Its scripts start the requests it makes for itself.
            tokio::time::sleep(Duration::from_secs(2)).await;
            return Ok(page);
        }
        if Instant::now() > deadline {
            return Err("LinkedIn didn't load: check your connection".into());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[derive(Deserialize)]
struct Taken {
    events: Vec<Value>,
    running: bool,
}

/// Starts one of the page's jobs (`start` is the call) and collects what it finds until it's done.
async fn job(
    window: &WebviewWindow,
    start: &str,
    longest: Duration,
    mut seen: impl FnMut(&[Value]),
) -> CmdResult<Vec<Value>> {
    if !eval::<bool>(window, &format!("window.__savant ? window.__savant.{start} : false")).await? {
        return Err("LinkedIn's window is busy: try again in a minute".into());
    }
    let deadline = Instant::now() + longest;
    let mut events: Vec<Value> = Vec::new();
    let mut idle = 0;
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let Some(taken) = eval::<Option<Taken>>(window, "window.__savant ? window.__savant.take() : null").await?
        else {
            return Err("LinkedIn's page reloaded part-way: try again".into());
        };
        seen(&taken.events);
        let done = taken.events.iter().any(|e| e["type"] == "done");
        events.extend(taken.events);
        if done {
            return Ok(events);
        }
        // A page that reloaded has forgotten the job.
        idle = if taken.running { 0 } else { idle + 1 };
        if idle > 4 {
            return Err("LinkedIn's page reloaded part-way: try again".into());
        }
        if Instant::now() > deadline {
            return Err("LinkedIn took too long: the rest comes in on the next sync".into());
        }
    }
}

/// What a job's error event says, in plain words.
fn job_error(events: &[Value]) -> Option<String> {
    let error = events.iter().find(|e| e["type"] == "error")?;
    Some(match error["kind"].as_str() {
        Some("signed_out") => SIGNED_OUT.to_owned(),
        Some("slow_down") => "LinkedIn asked Savant to slow down — the rest comes in on the next sync".to_owned(),
        _ => format!("LinkedIn said: {}", error["detail"].as_str().unwrap_or("something went wrong")),
    })
}

const SIGNED_OUT: &str = "LinkedIn signed you out — open LinkedIn from Connections in Savant and sign in again";

const SWITCHED_OFF: &str =
    "LinkedIn is switched off — turn the linkedin feature on in Settings (or savant features set linkedin live)";

/// What the `linkedin` feature toggle allows (see `savant_core::features`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The archive, and new messages for accounts that chose them.
    Live,
    /// Only the archive.
    Archive,
    Off,
}

fn mode(drive: &Drive) -> Mode {
    let value = drive.config().ok().and_then(|c| savant_core::features::value(&c, "linkedin").ok());
    match value.as_deref() {
        Some("live") => Mode::Live,
        Some("archive") => Mode::Archive,
        _ => Mode::Off,
    }
}

/// Who's signed in, asked of LinkedIn from its page.
async fn me(window: &WebviewWindow) -> CmdResult<voyager::Me> {
    let events = job(window, "me()", Duration::from_secs(30), |_| {}).await?;
    if let Some(error) = job_error(&events) {
        return Err(error);
    }
    events
        .iter()
        .find(|e| e["type"] == "me")
        .and_then(|e| voyager::me(&e["json"]))
        .ok_or_else(|| "LinkedIn didn't say who's signed in".to_owned())
}

/// The person signed in to LinkedIn in Savant's window.
#[derive(Debug, Clone, Serialize)]
pub struct SignedIn {
    pub name: String,
    pub public_id: Option<String>,
}

/// Opens the LinkedIn window to sign in (or to where it is, if signed in already).
pub fn open_sign_in(app: &AppHandle, drive: &Drive) -> CmdResult<()> {
    if mode(drive) == Mode::Off {
        return Err(SWITCHED_OFF.into());
    }
    window(app, true).map(|_| ())
}

/// Whoever is signed in in the window, once someone is.
pub async fn signed_in(app: &AppHandle) -> CmdResult<Option<SignedIn>> {
    let Some(window) = app.get_webview_window(LABEL) else { return Ok(None) };
    match page(&window).await? {
        Some(page) if page.loaded && page.signed_in => {}
        _ => return Ok(None),
    }
    let me = me(&window).await?;
    Ok(Some(SignedIn { name: me.name, public_id: me.public_id }))
}

/// Remembers the account signed in in the window and takes the window to LinkedIn's download
/// page, where you ask for your archive.
pub async fn connect(app: &AppHandle, drive: &Drive, vault: &str, live: bool) -> CmdResult<Connection> {
    let mode = mode(drive);
    if mode == Mode::Off {
        return Err(SWITCHED_OFF.into());
    }
    let window = window(app, true)?;
    let me = me(&window).await?;
    let mut services = vec!["archive".to_owned()];
    if live && mode == Mode::Live {
        services.push("messages".to_owned());
    }
    let connection = Connection {
        provider: "linkedin".into(),
        account: me.name.clone(),
        vault: vault.to_owned(),
        services,
        since: None,
        last_sync: None,
        live: Vec::new(),
        recent_days: None,
    };
    let mut config = drive.config().map_err(err)?;
    if config.vault(vault).is_none() {
        return Err(format!("there's no vault called {vault}"));
    }
    config.connections.retain(|c| !(c.provider == "linkedin" && c.account.eq_ignore_ascii_case(&connection.account)));
    config.connections.push(connection.clone());
    drive.save_config(&config).map_err(err)?;
    let mut state = State::load(drive, &connection.account);
    state.look_for_archive = true;
    state.save(drive, &connection.account)?;
    open(&window, ARCHIVE).await?;
    Ok(connection)
}

/// Shows LinkedIn's download page in the window (to ask for a new archive, or sign in again); the
/// next syncs look for the archive until it's in.
pub async fn show_archive(app: &AppHandle, drive: &Drive) -> CmdResult<()> {
    if mode(drive) == Mode::Off {
        return Err(SWITCHED_OFF.into());
    }
    let config = drive.config().map_err(err)?;
    for connection in config.connections.iter().filter(|c| c.provider == "linkedin") {
        let mut state = State::load(drive, &connection.account);
        state.look_for_archive = true;
        state.save(drive, &connection.account)?;
    }
    let window = window(app, true)?;
    open(&window, ARCHIVE).await.map(|_| ())
}

pub fn close(app: &AppHandle) -> CmdResult<()> {
    match app.get_webview_window(LABEL) {
        Some(window) => window.close().map_err(err),
        None => Ok(()),
    }
}

/// Signs out of LinkedIn in the window (LinkedIn's own sign-out), so nothing of the session stays.
pub async fn sign_out(app: &AppHandle) {
    if let Ok(window) = window(app, false) {
        let _ = open(&window, LOGOUT).await;
        let _ = window.close();
    }
}

/// What's kept between syncs of one account.
#[derive(Default, Serialize, Deserialize)]
struct State {
    /// The newest conversation activity filed, in milliseconds.
    #[serde(default)]
    last_activity: i64,
    /// When an archive last came in (Unix seconds).
    #[serde(default)]
    archive_at: Option<i64>,
    /// Look at the download page on each sync until an archive comes in.
    #[serde(default)]
    look_for_archive: bool,
}

impl State {
    fn path(drive: &Drive, account: &str) -> PathBuf {
        drive.state_dir().join(format!("linkedin window {}.json", savant_core::ingest::safe_name(account)))
    }

    fn load(drive: &Drive, account: &str) -> Self {
        std::fs::read_to_string(Self::path(drive, account))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn save(&self, drive: &Drive, account: &str) -> CmdResult<()> {
        let path = Self::path(drive, account);
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(self).map_err(err)?).map_err(err)?;
        std::fs::rename(tmp, path).map_err(err)
    }
}

/// Brings one LinkedIn connection up to date in a hidden window. Says whether it finished, and how
/// it went in one line.
pub async fn sync(app: &AppHandle, drive: &Drive, connection: &Connection) -> (bool, String) {
    let account = &connection.account;
    match sync_parts(app, drive, connection).await {
        Ok(parts) if parts.is_empty() => (true, format!("{account} — LinkedIn: nothing to do")),
        Ok(parts) => (true, format!("{account} — {}", parts.join(" · "))),
        Err(e) => (false, format!("{account} — LinkedIn: {e}")),
    }
}

async fn sync_parts(app: &AppHandle, drive: &Drive, connection: &Connection) -> CmdResult<Vec<String>> {
    let mode = mode(drive);
    if mode == Mode::Off {
        return Err(SWITCHED_OFF.into());
    }
    if let Some(window) = app.get_webview_window(LABEL)
        && window.is_visible().unwrap_or(false)
    {
        return Err("its window is open — Savant syncs LinkedIn once you close it".into());
    }
    let window = window(app, false)?;
    let result = sync_in(app, drive, connection, &window, mode).await;
    let _ = window.close();
    let parts = result?;
    let mut config = drive.config().map_err(err)?;
    if let Some(c) = config.connection_for_mut("linkedin", &connection.account) {
        c.last_sync = Some(chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false));
        drive.save_config(&config).map_err(err)?;
    }
    Ok(parts)
}

async fn sync_in(
    app: &AppHandle,
    drive: &Drive,
    connection: &Connection,
    window: &WebviewWindow,
    mode: Mode,
) -> CmdResult<Vec<String>> {
    let account = connection.account.clone();
    let mut state = State::load(drive, &account);
    let mut parts = Vec::new();
    // With the toggle at "archive", accounts that chose new messages only get the archive.
    let wants = |service: &str| {
        connection.services.iter().any(|s| s == service) && (service != "messages" || mode == Mode::Live)
    };
    if wants("archive") && (state.look_for_archive || state.archive_at.is_none()) {
        progress(app, &account, "LinkedIn archive", 0, 0);
        parts.push(archive(drive, connection, window, &mut state).await?);
        state.save(drive, &account)?;
    }
    if wants("messages") {
        progress(app, &account, "LinkedIn messages", 0, 0);
        parts.push(messages(app, drive, connection, window, &mut state).await?);
        state.save(drive, &account)?;
    }
    Ok(parts)
}

fn progress(app: &AppHandle, account: &str, phase: &str, done: usize, total: usize) {
    let _ = app.emit(
        "sync-progress",
        savant_sync::Progress {
            account: account.to_owned(),
            service: "linkedin",
            phase: phase.to_owned(),
            done,
            total,
        },
    );
}

#[derive(Deserialize)]
struct ArchivePage {
    state: String,
}

/// Looks at LinkedIn's download page: brings the archive in when it's ready.
async fn archive(
    drive: &Drive,
    connection: &Connection,
    window: &WebviewWindow,
    state: &mut State,
) -> CmdResult<String> {
    if !open(window, ARCHIVE).await?.signed_in {
        return Err(SIGNED_OUT.into());
    }
    *download() = Download { expecting: true, ..Download::default() };
    let found: ArchivePage =
        eval(window, "window.__savant ? window.__savant.archive(true) : { state: 'unknown' }").await?;
    let outcome = match found.state.as_str() {
        "ready" => bring_in_archive(drive, connection, state).await,
        "preparing" => Ok("LinkedIn archive: LinkedIn is still preparing it".to_owned()),
        "can_request" if state.archive_at.is_none() => {
            Ok("LinkedIn archive: ask LinkedIn for it — open LinkedIn from Connections and choose Request archive"
                .to_owned())
        }
        "can_request" => {
            state.look_for_archive = false;
            Ok("LinkedIn archive: up to date".to_owned())
        }
        _ => Ok("LinkedIn archive: Savant couldn't read LinkedIn's download page — open LinkedIn from Connections"
            .to_owned()),
    };
    download().expecting = false;
    outcome
}

/// Waits for the archive to download, then files it like an archive imported by hand.
async fn bring_in_archive(drive: &Drive, connection: &Connection, state: &mut State) -> CmdResult<String> {
    let deadline = Instant::now() + Duration::from_secs(10 * 60);
    let path = loop {
        {
            let slot = download();
            match (slot.finished, &slot.path) {
                (Some(true), Some(path)) => break path.clone(),
                (Some(false), _) => return Err("LinkedIn's archive didn't download — the next sync tries again".into()),
                _ => {}
            }
        }
        if Instant::now() > deadline {
            return Err("LinkedIn's archive is taking long to download — the next sync tries again".into());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    let (drive, vault, account, zip) =
        (drive.clone(), connection.vault.clone(), connection.account.clone(), path.clone());
    let report: Report = tauri::async_runtime::spawn_blocking(move || {
        savant_core::connectors::import(&drive, "linkedin", &zip, &vault, Some(&account))
    })
    .await
    .map_err(err)?
    .map_err(err)?;
    let _ = std::fs::remove_file(&path);
    *download() = Download::default();
    state.archive_at = Some(chrono::Utc::now().timestamp());
    state.look_for_archive = false;
    Ok(format!("LinkedIn archive: {} new, {} updated", report.added, report.updated))
}

/// New messages, from the conversations that changed since last time.
async fn messages(
    app: &AppHandle,
    drive: &Drive,
    connection: &Connection,
    window: &WebviewWindow,
    state: &mut State,
) -> CmdResult<String> {
    if !open(window, MESSAGING).await?.signed_in {
        return Err(SIGNED_OUT.into());
    }
    let me = me(window).await?;
    let since = if state.last_activity > 0 {
        state.last_activity
    } else {
        (chrono::Utc::now() - chrono::Duration::days(FIRST_DAYS)).timestamp_millis()
    };
    let args = json!({ "mailbox": me.urn, "since": since, "pages": PAGES });
    let account = connection.account.clone();
    let mut read = 0;
    let events = job(window, &format!("messages({args})"), Duration::from_secs(20 * 60), |batch| {
        read += batch.iter().filter(|e| e["type"] == "messages").count();
        progress(app, &account, "LinkedIn messages", read, 0);
    })
    .await?;
    let (conversations, newest) = gather(&events);
    let (drive, vault, account, name) = (drive.clone(), connection.vault.clone(), connection.account.clone(), me.name);
    let filed = tauri::async_runtime::spawn_blocking(move || {
        let mut report = Report::default();
        linkedin::file_live(&drive, &vault, &account, &name, conversations, &mut report).map(|()| report)
    })
    .await
    .map_err(err)?
    .map_err(err)?;
    if let Some(error) = job_error(&events) {
        // What came in before LinkedIn stopped is kept; the cursor stays, so the rest comes next time.
        return Err(error);
    }
    state.last_activity = state.last_activity.max(newest);
    Ok(format!("LinkedIn messages: {} new conversations, {} updated", filed.added, filed.updated))
}

/// The conversations a messages job read, with their messages, and the newest activity among them.
fn gather(events: &[Value]) -> (Vec<LiveConversation>, i64) {
    let mut known: Vec<voyager::Conversation> = Vec::new();
    for e in events.iter().filter(|e| e["type"] == "conversations") {
        known.extend(voyager::conversations(&e["json"]));
    }
    let mut out: Vec<LiveConversation> = Vec::new();
    let mut newest = 0;
    for e in events.iter().filter(|e| e["type"] == "messages") {
        let urn = e["conversation"].as_str().unwrap_or_default();
        let Some(conversation) = known.iter().find(|c| c.urn == urn) else { continue };
        newest = newest.max(conversation.last_activity);
        out.push(LiveConversation {
            id: conversation.thread.clone(),
            title: conversation.title.clone(),
            participants: conversation.people.clone(),
            messages: voyager::messages(&e["json"]),
        });
    }
    (out, newest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_linkedin_archives_count_as_archives() {
        assert!(is_archive("Basic_LinkedInDataExport_05-21-2026.zip"));
        assert!(is_archive("Complete_LinkedInDataExport_05-23-2026.ZIP"));
        assert!(!is_archive("resume.pdf"));
        assert!(!is_archive("LinkedInDataExport.csv"));
    }

    #[test]
    fn a_messages_job_becomes_conversations_with_their_messages() {
        let events = vec![
            json!({ "type": "conversations", "json": { "data": { "messengerConversationsBySyncToken": { "elements": [
                { "entityUrn": "urn:li:msg_conversation:(urn:li:fsd_profile:ME,2-abc==)", "lastActivityAt": 1_778_602_440_000_i64,
                  "conversationParticipants": [ { "participantType": { "member": { "firstName": "Sarah", "lastName": "Chen" } } } ] },
                { "entityUrn": "urn:li:msg_conversation:(urn:li:fsd_profile:ME,2-old==)", "lastActivityAt": 1_700_000_000_000_i64,
                  "conversationParticipants": [] } ] } } } }),
            json!({ "type": "messages", "conversation": "urn:li:msg_conversation:(urn:li:fsd_profile:ME,2-abc==)",
                    "json": { "data": { "messengerMessagesByConversation": { "elements": [
                        { "deliveredAt": 1_778_602_440_000_i64, "body": { "text": "Thursday works." },
                          "sender": { "participantType": { "member": { "firstName": "Sarah", "lastName": "Chen" } } } } ] } } } }),
            json!({ "type": "messages", "conversation": "urn:li:msg_conversation:unknown", "json": {} }),
            json!({ "type": "done" }),
        ];
        let (conversations, newest) = gather(&events);
        assert_eq!(newest, 1_778_602_440_000);
        assert_eq!(conversations.len(), 1, "only conversations whose messages were read");
        assert_eq!(conversations[0].id, "2-abc==");
        assert_eq!(conversations[0].participants, ["Sarah Chen"]);
        assert_eq!(conversations[0].messages[0].text, "Thursday works.");
        assert_eq!(job_error(&events), None);
        let stopped = [json!({ "type": "error", "kind": "slow_down" })];
        assert!(job_error(&stopped).is_some_and(|e| e.contains("slow down")));
    }
}
