//! Spotify live sync, into the same files as the Spotify export ("Download your data"):
//!
//! ```text
//! /personal/spotify/<account>/listening/2026-05.md    recently played, merged with the export's plays
//! /personal/spotify/<account>/library.md              saved songs, albums, followed artists, podcasts
//! /personal/spotify/<account>/playlists/Road trip.md
//! /personal/spotify/<account>/top.md                  top artists and songs, 4 weeks / 6 months / a year
//! ```
//!
//! Sign-in is Spotify's Authorization Code flow with PKCE, using your own Spotify app's Client ID
//! (no secret): the browser comes back to `http://127.0.0.1:43821/callback`, which must be listed as
//! a redirect URI in the app. Plays use the export's keys (the minute it ended, the song, the
//! album's artist), so a play seen live and again in an export is one line — even a minute apart —
//! and the export's fuller line is the one kept. Spotify only gives the last 50 plays, so sync
//! often (or import the export) for a complete history.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use savant_core::ingest::doc::{Doc, md_path, one_line, put_doc, unescape_html};
use savant_core::ingest::spotify::{
    self as export, library_doc, play_key, play_text, playlist_doc, plays_ledger, same_play, write_plays,
};
use savant_core::ingest::{self, Report};
use savant_core::{Config, Drive, VPath};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use url::Url;

use crate::oauth::{self, TokenResponse, error_text};
use crate::secrets::{SecretStore, secret_key};
use crate::{Endpoints, Error, ProgressFn, Result, UniquePaths, load_state, numbered, reporter, save_state, under_api};

const MAX_ATTEMPTS: u32 = 5;
/// The longest Savant waits when Spotify says to slow down; asked to wait longer, it stops for
/// this run.
const MAX_WAIT: Duration = Duration::from_secs(60);
/// Stops a runaway list (Spotify caps libraries well below this).
const MAX_ITEMS: usize = 50_000;

/// Asked for whatever is synced: the email names the account, as the export's Userdata.json does.
pub const EMAIL_SCOPE: &str = "user-read-email";

/// The permissions each service needs (the first is the one that decides whether it syncs).
pub fn scopes_for(service: &str) -> &'static [&'static str] {
    match service {
        "listening" => &["user-read-recently-played"],
        "library" => &["user-library-read", "user-follow-read"],
        "playlists" => &["playlist-read-private", "playlist-read-collaborative"],
        "top" => &["user-top-read"],
        _ => &[],
    }
}

pub struct SignIn {
    pub refresh_token: String,
    pub access_token: String,
    pub scopes: Vec<String>,
}

/// Runs Spotify's sign-in: `open` is called with the consent page URL (open it in the browser).
pub async fn sign_in(
    http: &reqwest::Client,
    client_id: &str,
    endpoints: &Endpoints,
    scopes: &[&str],
    open: impl FnOnce(&str) -> std::io::Result<()>,
) -> Result<SignIn> {
    let failed = |reason: String| Error::SignInAt("Spotify", reason);
    let listener = TcpListener::bind(("127.0.0.1", endpoints.spotify_port)).await.map_err(|e| {
        failed(format!(
            "Savant waits for Spotify's answer at 127.0.0.1:{}, but couldn't listen there ({e}) — close whatever uses that port and try again",
            endpoints.spotify_port
        ))
    })?;
    let redirect = crate::spotify_redirect_uri(listener.local_addr()?.port());
    let (verifier, challenge) = oauth::pkce();
    let state = oauth::random_token(16);
    let mut url = Url::parse(&endpoints.spotify_auth).map_err(|e| failed(e.to_string()))?;
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", &redirect)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", &challenge)
        .append_pair("scope", &scopes.join(" "))
        .append_pair("state", &state)
        // Spotify always shows who is signing in (with "Not you?"), so a second account can be
        // added: without it an account approved before is used again without asking.
        .append_pair("show_dialog", "true");
    open(url.as_str()).map_err(|e| failed(format!("couldn't open the browser: {e}")))?;

    let code = tokio::time::timeout(oauth::SIGN_IN_TIMEOUT, oauth::wait_for_code(&listener, &state, "/callback"))
        .await
        .map_err(|_| failed("no answer from the browser within 5 minutes".into()))??
        .map_err(failed)?;
    let response = http
        .post(&endpoints.spotify_token)
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("client_id", client_id),
            ("code_verifier", verifier.as_str()),
        ])
        .send()
        .await
        .map_err(unreachable)?;
    let status = response.status();
    let body = response.text().await.map_err(unreachable)?;
    if !status.is_success() {
        return Err(failed(error_text(status, &body)));
    }
    let tokens: TokenResponse =
        serde_json::from_str(&body).map_err(|e| failed(format!("Spotify's answer couldn't be read: {e}")))?;
    let refresh_token =
        tokens.refresh_token.ok_or_else(|| failed("Spotify didn't return a long-lived sign-in; try again".into()))?;
    let scopes = tokens.scope.unwrap_or_default().split_whitespace().map(str::to_owned).collect();
    Ok(SignIn { refresh_token, access_token: tokens.access_token, scopes })
}

pub struct Me {
    pub id: String,
    /// The email (what the export is filed by) when Spotify shares it, else the user id, else the
    /// display name.
    pub account: String,
}

/// Who signed in.
pub async fn me(http: &reqwest::Client, endpoints: &Endpoints, access_token: &str) -> Result<Me> {
    let response =
        http.get(format!("{}/v1/me", endpoints.spotify)).bearer_auth(access_token).send().await.map_err(unreachable)?;
    let status = response.status();
    let body = response.text().await.map_err(unreachable)?;
    if !status.is_success() {
        return Err(Error::SignInAt(
            "Spotify",
            format!("Spotify didn't say who signed in ({})", error_text(status, &body)),
        ));
    }
    let me: Value =
        serde_json::from_str(&body).map_err(|e| Error::Service(format!("Spotify said something unreadable: {e}")))?;
    let text = |k: &str| me.get(k).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty());
    let id = text("id").unwrap_or_default();
    let account = text("email")
        .or_else(|| (!id.is_empty()).then(|| id.clone()))
        .or_else(|| text("display_name"))
        .ok_or_else(|| Error::SignInAt("Spotify", "Spotify didn't say who signed in".into()))?;
    Ok(Me { id, account })
}

/// The account an earlier connection in this vault used for the same Spotify user (connecting again
/// after the sign-in expired keeps filing in the same place).
pub fn known_account(drive: &Drive, config: &Config, vault: &str, user_id: &str) -> Result<Option<String>> {
    if user_id.is_empty() {
        return Ok(None);
    }
    for c in config.connections.iter().filter(|c| c.provider == "spotify" && c.vault == vault) {
        let state: SpotifyState = load_state(drive, &state_key(vault, &c.account))?;
        if state.user_id == user_id {
            return Ok(Some(c.account.clone()));
        }
    }
    Ok(None)
}

/// Remembers which Spotify user an account is, for [`known_account`], and whose its folder is, for
/// [`export_folder`], [`unused_account`] and imports of the same user's export.
pub fn remember_user(drive: &Drive, vault: &str, account: &str, user_id: &str) -> Result<()> {
    let key = state_key(vault, account);
    let mut state: SpotifyState = load_state(drive, &key)?;
    if state.user_id != user_id {
        state.user_id = user_id.to_owned();
        save_state(drive, &key, &state)?;
    }
    export::remember_folder_user(drive, vault, account, user_id, true)?;
    Ok(())
}

fn state_key(vault: &str, account: &str) -> String {
    format!("sync spotify {vault} {account}")
}

fn folders_key(vault: &str) -> String {
    format!("sync spotify folders {vault}")
}

/// Which Spotify user each account folder in a vault was live-synced for (lowercased folder name →
/// user id), as older versions kept it; now it's kept with the export's (see
/// [`export::folder_user`]).
#[derive(Default, Serialize, Deserialize)]
struct FolderUsers {
    #[serde(default)]
    users: BTreeMap<String, String>,
}

/// The Spotify user whose plays a folder in the vault holds (live-synced, or from an export's
/// Userdata.json), if known.
fn folder_user(drive: &Drive, vault: &str, folder: &str) -> Result<Option<String>> {
    if let Some(user) = export::folder_user(drive, vault, folder)? {
        return Ok(Some(user));
    }
    let folders: FolderUsers = load_state(drive, &folders_key(vault))?;
    if let Some(user) = folders.users.get(&ingest::safe_name(folder).to_lowercase()) {
        return Ok(Some(user.clone()));
    }
    // Connected before folders were remembered: the account's own state, when its name is the folder's.
    let state: SpotifyState = load_state(drive, &state_key(vault, folder))?;
    Ok(Some(state.user_id).filter(|u| !u.is_empty()))
}

/// The account folder of a Spotify export already in the vault, so live plays join the export's
/// history instead of starting a new one: a folder this same Spotify user (`user_id`) had before, or
/// else the only Spotify folder there that isn't another live connection — and only when nobody is
/// known for it (an export from before exports were remembered by their Spotify user). A folder of
/// another Spotify user, synced or exported, is never taken.
pub fn export_folder(drive: &Drive, config: &Config, vault: &str, user_id: &str) -> Result<Option<String>> {
    let folder = drive.os_path(&VPath::root().join(vault)?.join("spotify")?);
    let Ok(entries) = std::fs::read_dir(folder) else { return Ok(None) };
    let live: Vec<String> = config
        .connections
        .iter()
        .filter(|c| c.provider == "spotify" && c.vault == vault)
        .map(|c| ingest::safe_name(&c.account).to_lowercase())
        .collect();
    let mut found: Vec<String> = entries
        .filter_map(std::result::Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.') && !live.contains(&name.to_lowercase()))
        .collect();
    found.sort();
    let mut export_only = Vec::new();
    for name in &found {
        match folder_user(drive, vault, name)? {
            Some(user) if !user_id.is_empty() && user == user_id => return Ok(Some(name.clone())),
            Some(_) => {}
            None => export_only.push(name.clone()),
        }
    }
    Ok(if found.len() == 1 && export_only.len() == 1 { export_only.pop() } else { None })
}

/// `name` for a new Spotify connection — unless another Spotify user already has it (a connection
/// under that name in any vault, since sign-ins are kept by name, or a folder in this vault another
/// user synced). Then it's `name (user id)`, so two people with the same display name (Spotify's
/// development mode doesn't share emails) never share a sign-in or a folder.
pub fn unused_account(drive: &Drive, config: &Config, vault: &str, name: &str, user_id: &str) -> Result<String> {
    if user_id.is_empty() {
        return Ok(name.to_owned());
    }
    let mut taken = folder_user(drive, vault, name)?.is_some_and(|other| other != user_id);
    for c in config.connections.iter().filter(|c| c.provider == "spotify" && c.account.eq_ignore_ascii_case(name)) {
        let state: SpotifyState = load_state(drive, &state_key(&c.vault, &c.account))?;
        taken |= state.user_id != user_id;
    }
    Ok(if taken { format!("{name} ({user_id})") } else { name.to_owned() })
}

fn unreachable(e: reqwest::Error) -> Error {
    Error::Unreachable("Spotify", e.to_string())
}

struct Auth {
    refresh_token: String,
    access: Option<(String, Instant)>,
}

/// Calling Spotify's Web API for one account: keeps a fresh access token (saving a new refresh
/// token when Spotify hands one out), waits when told to slow down, and follows pages.
pub struct Spotify<'a> {
    http: reqwest::Client,
    base: String,
    token_url: String,
    client_id: String,
    secrets: &'a dyn SecretStore,
    drive: &'a Drive,
    account: String,
    key: String,
    auth: Mutex<Auth>,
    /// Set once Spotify asks to wait longer than Savant waits: the rest of this run stops at once.
    held_off: OnceLock<String>,
}

impl<'a> Spotify<'a> {
    /// The client for the connection `account` in `drive` (its sign-in is kept in `secrets`).
    pub fn new(
        http: reqwest::Client,
        endpoints: &Endpoints,
        client_id: String,
        secrets: &'a dyn SecretStore,
        drive: &'a Drive,
        account: &str,
        refresh_token: String,
    ) -> Self {
        Self {
            http,
            base: endpoints.spotify.clone(),
            token_url: endpoints.spotify_token.clone(),
            client_id,
            secrets,
            drive,
            account: account.to_owned(),
            key: secret_key("spotify", account),
            auth: Mutex::new(Auth { refresh_token, access: None }),
            held_off: OnceLock::new(),
        }
    }

    fn api(&self) -> String {
        format!("{}/v1", self.base)
    }

    fn still_connected(&self) -> Result<bool> {
        Ok(self.drive.config()?.connection_for("spotify", &self.account).is_some())
    }

    /// Keeps a refresh token Spotify handed out — only while the account is still connected, so
    /// one disconnected during the sync doesn't get its sign-in back in the keychain.
    fn keep_refresh_token(&self, token: &str) -> Result<()> {
        if self.still_connected()? {
            self.secrets.set(&self.key, token)?;
            if self.still_connected()? {
                return Ok(());
            }
        }
        self.secrets.delete(&self.key)
    }

    async fn token(&self, force_refresh: bool) -> Result<String> {
        let mut auth = self.auth.lock().await;
        if !force_refresh
            && let Some((token, expires)) = auth.access.as_ref()
            && Instant::now() < *expires
        {
            return Ok(token.clone());
        }
        let response = self
            .http
            .post(&self.token_url)
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", auth.refresh_token.as_str()),
                ("client_id", self.client_id.as_str()),
            ])
            .send()
            .await
            .map_err(unreachable)?;
        let status = response.status();
        let body = response.text().await.map_err(unreachable)?;
        if !status.is_success() {
            if body.contains("invalid_grant") || body.contains("invalid_client") {
                return Err(Error::Expired("Spotify"));
            }
            return Err(Error::Service(format!("Spotify said: {}", error_text(status, &body))));
        }
        let fresh: TokenResponse = serde_json::from_str(&body)
            .map_err(|e| Error::Service(format!("Spotify's sign-in answer couldn't be read: {e}")))?;
        // Spotify may hand out a new refresh token; the old one may stop working.
        if let Some(new) = fresh.refresh_token.filter(|t| !t.is_empty() && *t != auth.refresh_token) {
            self.keep_refresh_token(&new)?;
            auth.refresh_token = new;
        }
        let lifetime = Duration::from_secs(fresh.expires_in.unwrap_or(3600).saturating_sub(60));
        auth.access = Some((fresh.access_token.clone(), Instant::now() + lifetime));
        Ok(fresh.access_token)
    }

    pub async fn get(&self, url: &str, query: &[(&str, String)]) -> Result<Value> {
        let mut refreshed = false;
        for attempt in 0..MAX_ATTEMPTS {
            if let Some(message) = self.held_off.get() {
                return Err(Error::Service(message.clone()));
            }
            let token = self.token(false).await?;
            let response = self.http.get(url).query(query).bearer_auth(&token).send().await.map_err(unreachable)?;
            let status = response.status();
            if status.is_success() {
                let body = response.text().await.map_err(unreachable)?;
                if body.trim().is_empty() {
                    return Ok(Value::Null);
                }
                return serde_json::from_str(&body)
                    .map_err(|e| Error::Service(format!("Spotify sent something unreadable: {e}")));
            }
            if status == reqwest::StatusCode::UNAUTHORIZED && !refreshed {
                refreshed = true;
                self.token(true).await?;
                continue;
            }
            let wait = retry_after(&response);
            let message = error_text(status, &response.text().await.unwrap_or_default());
            let slow_down = status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            if slow_down && let Some(wait) = wait.filter(|w| *w > MAX_WAIT) {
                // Retrying sooner only gets refused again (while holding up every other sync), so
                // nothing more is asked of Spotify in this run.
                let message =
                    format!("Spotify asked to wait {} minutes — it'll sync next time", wait.as_secs().div_ceil(60));
                return Err(Error::Service(self.held_off.get_or_init(|| message).clone()));
            }
            if slow_down && attempt + 1 < MAX_ATTEMPTS {
                tokio::time::sleep(wait.unwrap_or(Duration::from_millis(500 << attempt))).await;
                continue;
            }
            return Err(match status {
                reqwest::StatusCode::UNAUTHORIZED => Error::Expired("Spotify"),
                reqwest::StatusCode::NOT_FOUND => Error::Missing(format!("Spotify couldn't find it ({message})")),
                reqwest::StatusCode::FORBIDDEN => Error::Service(format!(
                    "Spotify didn't allow it ({message}) — in development mode, your Spotify account must be added under Users in the app's dashboard"
                )),
                _ => Error::Service(format!("Spotify said: {message}")),
            });
        }
        Err(Error::Service("Spotify kept saying to slow down; try again later".into()))
    }

    /// Every item of a paged list. `field` is where the page is (`artists` for followed artists).
    async fn pages(&self, url: &str, query: &[(&str, String)], field: Option<&str>) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        let mut next: Option<(String, Vec<(&str, String)>)> = Some((url.to_owned(), query.to_vec()));
        while let Some((url, query)) = next.take() {
            let response = self.get(&url, &query).await?;
            let page = match field {
                Some(f) => response.get(f).cloned().unwrap_or_default(),
                None => response,
            };
            items.extend(
                page.get("items").and_then(Value::as_array).into_iter().flatten().filter(|v| !v.is_null()).cloned(),
            );
            // Only ever follow links back to Spotify's API (the token goes with them).
            if let Some(link) = page.get("next").and_then(Value::as_str)
                && under_api(&self.base, link)
                && items.len() < MAX_ITEMS
            {
                next = Some((link.to_owned(), Vec::new()));
            }
        }
        Ok(items)
    }
}

fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    let seconds = response.headers().get("retry-after")?.to_str().ok()?.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(seconds))
}

#[derive(Default, Serialize, Deserialize)]
struct SpotifyState {
    /// The Spotify user this account is.
    #[serde(default)]
    user_id: String,
    /// When the newest play filed ended (unix milliseconds).
    #[serde(default)]
    last_played: i64,
    /// Playlists filed: Spotify id → the version (snapshot) filed and where.
    #[serde(default)]
    playlists: BTreeMap<String, PlaylistInfo>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct PlaylistInfo {
    snapshot: String,
    path: String,
}

/// One sync of one Spotify account.
pub struct Session<'s> {
    client: &'s Spotify<'s>,
    drive: &'s Drive,
    vault: &'s str,
    account: &'s str,
    base: VPath,
    key: String,
    state: SpotifyState,
    progress: ProgressFn<'s>,
    me: Option<String>,
}

impl<'s> Session<'s> {
    pub fn open(
        client: &'s Spotify<'s>,
        drive: &'s Drive,
        vault: &'s str,
        account: &'s str,
        progress: ProgressFn<'s>,
    ) -> Result<Self> {
        let base = ingest::source_folder(drive, vault, "spotify", account)?;
        let key = state_key(vault, account);
        let state = load_state(drive, &key)?;
        Ok(Self { client, drive, vault, account, base, key, state, progress, me: None })
    }

    /// Syncs one service: "listening", "library", "playlists" or "top".
    pub async fn sync(&mut self, service: &str) -> Result<Report> {
        let result = match service {
            "listening" => self.listening().await,
            "library" => self.library().await,
            "playlists" => self.playlists().await,
            "top" => self.top().await,
            other => Err(Error::Service(format!("Spotify has nothing called {other:?}"))),
        };
        save_state(self.drive, &self.key, &self.state)?;
        result
    }

    pub fn finish(self) -> Result<()> {
        save_state(self.drive, &self.key, &self.state)?;
        // Connected before folders were remembered with exports': an export of this user joins it.
        export::remember_folder_user(self.drive, self.vault, self.account, &self.state.user_id, true)?;
        Ok(())
    }

    fn say(&self, phase: &str, done: usize, total: usize) {
        reporter(self.progress, self.account, "spotify")(phase, done, total);
    }

    /// The last 50 plays, into the export's listening history.
    async fn listening(&mut self) -> Result<Report> {
        self.say("Reading recently played", 0, 0);
        let api = self.client.api();
        let recent = self.client.get(&format!("{api}/me/player/recently-played"), &[("limit", "50".into())]).await?;
        let mut plays = plays_ledger(self.vault, self.account);
        let mut seen: usize = 0;
        let mut newest = self.state.last_played;
        for item in recent.get("items").and_then(Value::as_array).into_iter().flatten() {
            let Some(track) = item.get("track").filter(|t| !t.is_null()) else { continue };
            let Some(ended) = item
                .get("played_at")
                .and_then(Value::as_str)
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.with_timezone(&Utc))
            else {
                continue;
            };
            let name = text(track, "/name");
            if name.is_empty() {
                continue;
            }
            let episode = track.get("type").and_then(Value::as_str) == Some("episode");
            // Who it's by: the show for podcasts; for songs the line names the song's own artist, and
            // the key the album's artist, as the export does (`master_metadata_album_artist_name`).
            let (by, key_by) = if episode {
                let show = text(track, "/show/name");
                (show.clone(), show)
            } else {
                let artist = text(track, "/artists/0/name");
                let album_artist = Some(text(track, "/album/artists/0/name")).filter(|a| !a.is_empty());
                (artist.clone(), album_artist.unwrap_or(artist))
            };
            let (by, key_by) = ((!by.is_empty()).then_some(by), (!key_by.is_empty()).then_some(key_by));
            let album = Some(text(track, "/album/name")).filter(|a| !a.is_empty() && !episode);
            let kind = if episode { " (podcast)" } else { "" };
            let line = play_text(&name, by.as_deref(), album.as_deref(), kind, 0, false);
            let key = play_key(ended, &name, key_by.as_deref());
            // The same play may be filed already under another key: the export keys a play by the
            // minute it ended, and a second's difference puts it in the next minute (the song's
            // length says whether a neighbouring minute can be the same play); and account data and
            // older syncs key it by the song's own artist. Any of those is this play, and what's
            // filed stays (the export's line has the minutes played).
            let length = track.get("duration_ms").and_then(Value::as_u64).unwrap_or(0);
            plays.add_if_new(ended, key, line, same_play(ended, &name, length));
            seen += 1;
            newest = newest.max(ended.timestamp_millis());
        }
        // Months are documents; the report counts plays, so only the bytes and warnings are kept.
        let mut written = Report::default();
        let added = write_plays(self.drive, &self.base, plays, &mut written)?;
        let report = Report {
            added,
            unchanged: seen.saturating_sub(added),
            bytes_written: written.bytes_written,
            warnings: written.warnings,
            ..Report::default()
        };
        self.state.last_played = newest;
        Ok(report)
    }

    /// Saved songs, albums, followed artists and podcasts, as the export's `library.md`.
    async fn library(&mut self) -> Result<Report> {
        let api = self.client.api();
        let limit = [("limit", "50".to_owned())];
        let mut failures: Vec<Error> = Vec::new();
        let mut part = |result: Result<Vec<Value>>| match result {
            Ok(items) => items,
            Err(e) => {
                failures.push(e);
                Vec::new()
            }
        };
        self.say("Reading saved songs", 0, 4);
        let tracks = part(self.client.pages(&format!("{api}/me/tracks"), &limit, None).await);
        self.say("Reading saved albums", 1, 4);
        let albums = part(self.client.pages(&format!("{api}/me/albums"), &limit, None).await);
        self.say("Reading followed artists", 2, 4);
        let artists = part(
            self.client
                .pages(
                    &format!("{api}/me/following"),
                    &[("type", "artist".into()), ("limit", "50".into())],
                    Some("artists"),
                )
                .await,
        );
        self.say("Reading saved podcasts", 3, 4);
        let shows = part(self.client.pages(&format!("{api}/me/shows"), &limit, None).await);
        if let Some(i) = failures.iter().position(Error::is_expired) {
            return Err(failures.swap_remove(i));
        }
        let path = self.base.join("library.md")?;
        // Part of it couldn't be read: keep the library as it was rather than file it with gaps
        // (unless there's none yet).
        if !failures.is_empty() && (failures.len() == 4 || self.drive.os_path(&path).exists()) {
            return Err(failures.swap_remove(0));
        }
        // The export's YourLibrary.json shape, so both write the same document.
        let library = json!({
            "tracks": tracks.iter().filter_map(|i| i.get("track")).map(|t| json!({
                "track": text(t, "/name"), "artist": text(t, "/artists/0/name"), "album": text(t, "/album/name"),
            })).collect::<Vec<_>>(),
            "albums": albums.iter().filter_map(|i| i.get("album")).map(|a| json!({
                "album": text(a, "/name"), "artist": text(a, "/artists/0/name"),
            })).collect::<Vec<_>>(),
            "artists": artists.iter().map(|a| json!({ "name": text(a, "/name") })).collect::<Vec<_>>(),
            "shows": shows.iter().filter_map(|i| i.get("show")).map(|s| json!({
                "name": text(s, "/name"), "publisher": text(s, "/publisher"),
            })).collect::<Vec<_>>(),
        });
        let mut doc = library_doc(&library);
        // Spotify's API doesn't list what only the export has (saved episodes): keep those sections
        // as the document has them.
        if let Ok(existing) = std::fs::read_to_string(self.drive.os_path(&path)) {
            for title in EXPORT_ONLY_SECTIONS {
                if let Some(kept) = section(&existing, title) {
                    doc.body.push_str(&format!("{kept}\n\n"));
                }
            }
        }
        let mut report = Report::default();
        put_doc(self.drive, &path, &doc, None, &mut report)?;
        report.warnings.extend(failures.iter().map(ToString::to_string));
        Ok(report)
    }

    async fn me(&mut self) -> Result<String> {
        if let Some(id) = &self.me {
            return Ok(id.clone());
        }
        let me = self.client.get(&format!("{}/me", self.client.api()), &[]).await?;
        let id = text(&me, "/id");
        if !id.is_empty() {
            self.state.user_id = id.clone();
        }
        self.me = Some(id.clone());
        Ok(id)
    }

    /// Each playlist as the export's `playlists/<name>.md`.
    async fn playlists(&mut self) -> Result<Report> {
        let api = self.client.api();
        let me = self.me().await?;
        self.say("Reading playlists", 0, 0);
        let mut lists = self.client.pages(&format!("{api}/me/playlists"), &[("limit", "50".into())], None).await?;
        // Same-named playlists each get a file, in a stable order, and keep it from then on.
        lists.sort_by_key(|p| text(p, "/id"));
        let folder = self.base.join("playlists")?;
        let mut paths = UniquePaths::new(self.state.playlists.iter().map(|(id, p)| (id.clone(), p.path.clone())));
        let mut report = Report::default();
        let total = lists.len();
        for (done, playlist) in lists.iter().enumerate() {
            let id = text(playlist, "/id");
            if id.is_empty() {
                continue;
            }
            let mut title = text(playlist, "/name");
            if title.is_empty() {
                title = "Untitled playlist".into();
            }
            let path = paths.path_for(&id, |n| Ok(md_path(&folder, &numbered(&title, n))?))?;
            let info = PlaylistInfo { snapshot: text(playlist, "/snapshot_id"), path: path.to_string() };
            if !info.snapshot.is_empty()
                && self.state.playlists.get(&id) == Some(&info)
                && self.drive.os_path(&path).exists()
            {
                report.unchanged += 1;
                continue;
            }
            self.say(&format!("Reading {title}"), done, total);
            let mine = text(playlist, "/owner/id") == me
                || playlist.get("collaborative").and_then(Value::as_bool) == Some(true);
            let size = playlist
                .pointer("/items/total")
                .or_else(|| playlist.pointer("/tracks/total"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            // Spotify only shares the songs of playlists you own or collaborate on.
            let (items, note) = if mine {
                match self.client.pages(&format!("{api}/playlists/{id}/items"), &[("limit", "50".into())], None).await {
                    Ok(items) => (items, None),
                    Err(e) if e.is_expired() => return Err(e),
                    // Kept as it was, and asked for again next time (at the same place).
                    Err(e) => {
                        report.warnings.push(format!("{title}: {e}"));
                        self.state.playlists.insert(id, PlaylistInfo { snapshot: String::new(), path: info.path });
                        continue;
                    }
                }
            } else {
                let note = format!(
                    "Spotify only shares the songs of playlists you own or collaborate on (this one has {size})."
                );
                (Vec::new(), Some(note))
            };
            let mut description = unescape_html(&text(playlist, "/description"));
            if let Some(note) = note {
                description = if description.is_empty() { note } else { format!("{description}\n\n{note}") };
            }
            // The export's playlist shape, so both write the same document.
            let shape = json!({
                "name": title,
                "description": description,
                "items": items.iter().filter_map(export_item).collect::<Vec<_>>(),
            });
            put_doc(self.drive, &path, &playlist_doc(&title, &shape), None, &mut report)?;
            self.state.playlists.insert(id, info);
        }
        Ok(report)
    }

    /// Top artists and songs over the last 4 weeks, 6 months and year, as `top.md`.
    async fn top(&mut self) -> Result<Report> {
        let api = self.client.api();
        let ranges = [("short_term", "last 4 weeks"), ("medium_term", "last 6 months"), ("long_term", "last year")];
        let mut body = String::new();
        for (done, (range, label)) in ranges.iter().enumerate() {
            self.say("Reading top artists and songs", done, ranges.len());
            let query = [("time_range", (*range).to_owned()), ("limit", "50".to_owned())];
            let artists = self.client.get(&format!("{api}/me/top/artists"), &query).await?;
            let tracks = self.client.get(&format!("{api}/me/top/tracks"), &query).await?;
            let items = |v: &Value| v.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
            let artist_lines: Vec<String> =
                items(&artists).iter().enumerate().map(|(i, a)| format!("{}. {}", i + 1, text(a, "/name"))).collect();
            let track_lines: Vec<String> = items(&tracks)
                .iter()
                .enumerate()
                .map(|(i, t)| format!("{}. **{}** — {}", i + 1, text(t, "/name"), text(t, "/artists/0/name")))
                .collect();
            if !artist_lines.is_empty() {
                body.push_str(&format!("## Top artists — {label}\n\n{}\n\n", artist_lines.join("\n")));
            }
            if !track_lines.is_empty() {
                body.push_str(&format!("## Top songs — {label}\n\n{}\n\n", track_lines.join("\n")));
            }
        }
        let doc =
            Doc { fields: vec![("service", json!("Spotify"))], title: "Spotify top artists and songs".into(), body };
        let mut report = Report::default();
        put_doc(self.drive, &self.base.join("top.md")?, &doc, None, &mut report)?;
        Ok(report)
    }
}

fn text(v: &Value, pointer: &str) -> String {
    v.pointer(pointer).and_then(Value::as_str).map(one_line).unwrap_or_default()
}

/// Sections of `library.md` only the export can fill.
const EXPORT_ONLY_SECTIONS: &[&str] = &["Saved episodes"];

/// A `## Title (n)` section of a document as written, up to the next section.
fn section(text: &str, title: &str) -> Option<String> {
    let heading = format!("## {title} (");
    let start = if text.starts_with(&heading) { 0 } else { text.find(&format!("\n{heading}"))? + 1 };
    let rest = &text[start..];
    let end = rest[heading.len()..].find("\n## ").map_or(rest.len(), |i| i + heading.len());
    Some(rest[..end].trim_end().to_owned())
}

/// A playlist entry in the export's shape (`track`, `episode` or `localTrack`, with `addedDate`).
fn export_item(entry: &Value) -> Option<Value> {
    // Spotify renamed `track` to `item` in 2026; read either.
    let thing = entry.get("item").filter(|i| !i.is_null()).or_else(|| entry.get("track").filter(|t| !t.is_null()))?;
    let added: String = text(entry, "/added_at").chars().take(10).collect();
    let local = entry.get("is_local").and_then(Value::as_bool) == Some(true)
        || thing.get("is_local").and_then(Value::as_bool) == Some(true);
    Some(if local {
        let uri = Some(text(thing, "/uri")).filter(|u| !u.is_empty()).unwrap_or_else(|| text(thing, "/name"));
        json!({ "localTrack": { "uri": uri }, "addedDate": added })
    } else if thing.get("type").and_then(Value::as_str) == Some("episode") {
        json!({ "episode": { "episodeName": text(thing, "/name"), "showName": text(thing, "/show/name") }, "addedDate": added })
    } else {
        json!({
            "track": { "trackName": text(thing, "/name"), "artistName": text(thing, "/artists/0/name"), "albumName": text(thing, "/album/name") },
            "addedDate": added,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_entries_read_both_names_spotify_has_used() {
        let new = json!({ "added_at": "2026-05-12T10:00:00Z", "item": { "type": "track", "name": "Motion Sickness",
            "artists": [{ "name": "Phoebe Bridgers" }], "album": { "name": "Stranger in the Alps" } } });
        let old = json!({ "added_at": "2026-05-12T10:00:00Z", "track": { "type": "track", "name": "Motion Sickness",
            "artists": [{ "name": "Phoebe Bridgers" }], "album": { "name": "Stranger in the Alps" } } });
        assert_eq!(export_item(&new), export_item(&old));
        assert_eq!(export_item(&new).expect("item")["addedDate"], "2026-05-12");
        let local = json!({ "is_local": true, "track": { "uri": "spotify:local:a:b:c:1", "name": "c" } });
        assert_eq!(export_item(&local).expect("local")["localTrack"]["uri"], "spotify:local:a:b:c:1");
    }
}
