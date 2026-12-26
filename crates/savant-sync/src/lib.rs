//! Live sync: sign in once on this computer, then your accounts arrive in the drive on their own.
//!
//! - **Google** (one sign-in, read-only scopes): Gmail, Google Drive, Calendar, Contacts and YouTube
//!   (`/<vault>/gmail/<account>/…`, `drive/…`, `calendar/…`, `contacts/…`, `youtube/…`).
//! - **Spotify** (your own Spotify app's Client ID, PKCE): plays, library, playlists and top lists in
//!   the same files as the Spotify export (`/<vault>/spotify/<account>/…`).
//! - **GitHub** (a personal access token): repos, stars, issues and pull requests you opened, and
//!   gists (`/<vault>/github/<login>/…`).
//! - **Telegram** (your phone number, a code, and your two-step password if you have one): chats
//!   and groups in the same documents as Telegram's export (`/<vault>/telegram/<account>/…`).
//! - **Notion** and **Slack** (sign-in to their own MCP servers): never copied, read live through
//!   the service's search (`/<vault>/notion/<account>`, `/<vault>/slack/<workspace>`; see `live`).
//!
//! Sign-ins are Google's and Spotify's installed-app flows (PKCE + a one-time local redirect). The
//! long-lived sign-in (or GitHub token) is kept in the system keychain, never in the drive. Each run
//! only fetches what's new where the service can say (Gmail history, Drive changes, Calendar and
//! Contacts sync tokens, GitHub `since`, the newest Telegram message), and documents are only
//! rewritten when they changed.

pub mod account;
pub mod chatgpt;
pub mod gcalendar;
pub mod gcontacts;
pub mod gdrive;
pub mod github;
pub mod gmail;
pub mod google;
pub mod gyoutube;
pub mod live;
pub mod oauth;
pub mod s3;
pub mod secrets;
pub mod spotify;
pub mod telegram;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use savant_core::ingest::Report;
use savant_core::{Config, Connection, Drive, VPath};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::google::Google;
use crate::secrets::{SecretStore, google_key, secret_key};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Google sign-in isn't set up yet — add your Google OAuth client (Desktop app) in Settings")]
    NoGoogleApp,
    #[error("Spotify sign-in isn't set up yet — add your Spotify app's Client ID (savant spotify setup --client-id …)")]
    NoSpotifyApp,
    #[error("Slack sign-in isn't set up yet — add your Slack app's Client ID and secret in Settings")]
    NoSlackApp,
    #[error(
        "Telegram sign-in isn't set up yet — add your Telegram app's api_id and api_hash from my.telegram.org (savant telegram setup)"
    )]
    NoTelegramApp,
    #[error("{0} isn't connected")]
    NotConnected(String),
    #[error("{0} is connected more than once — say which one: {1}")]
    Ambiguous(String, String),
    #[error("Google sign-in didn't finish: {0}")]
    SignIn(String),
    #[error("{0} sign-in didn't finish: {1}")]
    SignInAt(&'static str, String),
    #[error("the Google sign-in has expired or was revoked — connect the account again")]
    SignInExpired,
    /// Spotify's sign-in or the GitHub token stopped working.
    #[error("the {0} sign-in has expired or was revoked — connect the account again")]
    Expired(&'static str),
    #[error("Google couldn't find it ({0})")]
    NotFound(String),
    /// Spotify or GitHub couldn't find it (the message says which).
    #[error("{0}")]
    Missing(String),
    #[error("Google said: {0}")]
    Api(String),
    /// What Spotify or GitHub said, in plain words (the message names the service).
    #[error("{0}")]
    Service(String),
    /// Google no longer has changes from that far back: list everything again.
    #[error("Google said the saved sync point is too old ({0})")]
    Gone(String),
    #[error("couldn't reach Google: {0}")]
    Network(#[from] reqwest::Error),
    #[error("couldn't reach {0}: {1}")]
    Unreachable(&'static str, String),
    /// The service wants Savant to wait (seconds) before asking for more.
    #[error("{0} asked Savant to slow down for {wait} — the rest comes in on the next sync", wait = wait_words(*.1))]
    SlowDown(&'static str, u64),
    #[error("keychain: {0}")]
    Keychain(String),
    #[error(transparent)]
    Drive(#[from] savant_core::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// A wait in words: "a minute", "12 minutes", "3 hours".
fn wait_words(seconds: u64) -> String {
    match seconds {
        0..=90 => "a minute".into(),
        91..=5400 => format!("{} minutes", seconds.div_ceil(60)),
        _ => format!("{} hours", seconds.div_ceil(3600)),
    }
}

impl Error {
    /// The sign-in (Google, Spotify) or token (GitHub) no longer works: connect again.
    pub fn is_expired(&self) -> bool {
        matches!(self, Error::SignInExpired | Error::Expired(_))
    }
}

/// The services' addresses — swappable so tests can point at a local fake.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub auth: String,
    pub token: String,
    pub gmail: String,
    pub drive: String,
    pub calendar: String,
    pub people: String,
    pub youtube: String,
    pub spotify_auth: String,
    pub spotify_token: String,
    pub spotify: String,
    /// The loopback port Spotify sends you back to: `http://127.0.0.1:<port>/callback` must be
    /// listed as a redirect URI in your Spotify app. 0 picks any free port (tests).
    pub spotify_port: u16,
    pub github: String,
    /// Notion's and Slack's MCP servers.
    pub notion_mcp: String,
    pub slack_mcp: String,
    /// The loopback ports Notion and Slack send you back to (0 picks any free port: tests). Slack's,
    /// `http://localhost:<port>/callback`, must be listed as a redirect URL in your Slack app.
    pub notion_port: u16,
    pub slack_port: u16,
}

/// The port in Savant's Notion redirect URI, `http://127.0.0.1:43822/callback` (it's registered
/// with Notion once, so it stays the same).
pub const NOTION_PORT: u16 = 43822;
/// The port in Savant's Slack redirect URL, `http://localhost:43823/callback`.
pub const SLACK_PORT: u16 = 43823;

/// The redirect URL to add to your Slack app (OAuth & Permissions → Redirect URLs).
/// The Google app this copy of Savant signs in with: the one in the settings, else the one it was
/// built with (`SAVANT_GOOGLE_CLIENT_ID` and `SAVANT_GOOGLE_CLIENT_SECRET` at build time), so people
/// connect Gmail and Drive without making a Google Cloud app of their own.
pub fn google_app(config: &Config) -> Option<savant_core::GoogleApp> {
    config.google.clone().or_else(|| {
        let client_id = option_env!("SAVANT_GOOGLE_CLIENT_ID")?.trim();
        let client_secret = option_env!("SAVANT_GOOGLE_CLIENT_SECRET")?.trim();
        (!client_id.is_empty() && !client_secret.is_empty()).then(|| savant_core::GoogleApp {
            client_id: client_id.to_owned(),
            client_secret: client_secret.to_owned(),
        })
    })
}

pub fn slack_redirect_uri(port: u16) -> String {
    format!("http://localhost:{port}/callback")
}

/// The port in Savant's Spotify redirect URI, `http://127.0.0.1:43821/callback`.
pub const SPOTIFY_PORT: u16 = 43821;

/// The redirect URI to add to your Spotify app.
pub fn spotify_redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}/callback")
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            auth: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            gmail: "https://gmail.googleapis.com".into(),
            drive: "https://www.googleapis.com".into(),
            calendar: "https://www.googleapis.com".into(),
            people: "https://people.googleapis.com".into(),
            youtube: "https://www.googleapis.com".into(),
            spotify_auth: "https://accounts.spotify.com/authorize".into(),
            spotify_token: "https://accounts.spotify.com/api/token".into(),
            spotify: "https://api.spotify.com".into(),
            spotify_port: SPOTIFY_PORT,
            github: "https://api.github.com".into(),
            notion_mcp: "https://mcp.notion.com/mcp".into(),
            slack_mcp: "https://mcp.slack.com/mcp".into(),
            notion_port: NOTION_PORT,
            slack_port: SLACK_PORT,
        }
    }
}

impl Endpoints {
    /// Everything at one base address (a local fake in tests).
    pub fn all_at(base: &str) -> Self {
        Self {
            auth: format!("{base}/o/oauth2/v2/auth"),
            token: format!("{base}/token"),
            gmail: base.to_owned(),
            drive: base.to_owned(),
            calendar: base.to_owned(),
            people: base.to_owned(),
            youtube: base.to_owned(),
            spotify_auth: format!("{base}/authorize"),
            spotify_token: format!("{base}/api/token"),
            spotify: base.to_owned(),
            spotify_port: 0,
            github: base.to_owned(),
            notion_mcp: format!("{base}/notion/mcp"),
            slack_mcp: format!("{base}/slack/mcp"),
            notion_port: 0,
            slack_port: 0,
        }
    }
}

/// How far along a sync is, for progress bars.
#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub account: String,
    /// "gmail", "drive", "calendar", "contacts", "youtube", "spotify", "github" or "telegram".
    pub service: &'static str,
    pub phase: String,
    pub done: usize,
    /// 0 while the total isn't known yet.
    pub total: usize,
}

/// Where progress goes (a progress bar, events to the app).
pub type ProgressFn<'a> = &'a (dyn Fn(Progress) + Send + Sync);

/// Reports progress for one account and service.
pub(crate) fn reporter<'a>(
    progress: ProgressFn<'a>,
    account: &'a str,
    service: &'static str,
) -> impl Fn(&str, usize, usize) + Send + Sync + 'a {
    move |phase: &str, done: usize, total: usize| {
        progress(Progress { account: account.to_owned(), service, phase: phase.to_owned(), done, total })
    }
}

#[derive(Debug, Clone)]
pub struct SyncOptions {
    /// Only email from this day on.
    pub since: Option<chrono::NaiveDate>,
    /// Stop after this many emails on a first sync (for trying it out).
    pub max_messages: Option<usize>,
    /// Skip Drive files larger than this.
    pub max_file_bytes: Option<u64>,
    /// Downloads in flight at once.
    pub concurrency: usize,
}

impl Default for SyncOptions {
    fn default() -> Self {
        Self { since: None, max_messages: None, max_file_bytes: Some(200 * 1000 * 1000), concurrency: 6 }
    }
}

/// What one sync run brought in, per service.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountReport {
    pub account: String,
    pub gmail: Option<ServiceOutcome>,
    pub drive: Option<ServiceOutcome>,
    /// Every other service that ran, in order: "calendar", "contacts", "youtube"; Spotify's
    /// "listening", "library", "playlists", "top"; GitHub's "repos", "starred", "issues", "gists".
    /// When one name is connected to several providers, a provider that couldn't sync at all is
    /// listed under its own name ("spotify").
    #[serde(default)]
    pub services: Vec<NamedOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceOutcome {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<Report>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NamedOutcome {
    pub service: String,
    #[serde(flatten)]
    pub outcome: ServiceOutcome,
}

impl ServiceOutcome {
    fn from_result(result: Result<Report>) -> Self {
        match result {
            Ok(r) => Self { report: Some(r), error: None },
            Err(e) => Self { report: None, error: Some(e.to_string()) },
        }
    }
}

/// How a service is named in summaries, and what it counts.
fn service_label(service: &str) -> (&str, &'static str, &'static str) {
    match service {
        "gmail" => ("Gmail", "email", "emails"),
        "drive" => ("Google Drive", "file", "files"),
        "calendar" => ("Google Calendar", "event", "events"),
        "contacts" => ("Google Contacts", "contact", "contacts"),
        "youtube" => ("YouTube", "list", "lists"),
        "listening" => ("Spotify plays", "play", "plays"),
        "library" => ("Spotify library", "list", "lists"),
        "playlists" => ("Spotify playlists", "playlist", "playlists"),
        "top" => ("Spotify top lists", "list", "lists"),
        "repos" => ("GitHub repos", "repo", "repos"),
        "starred" => ("GitHub stars", "list", "lists"),
        "issues" => ("GitHub issues and pull requests", "item", "items"),
        "gists" => ("GitHub gists", "file", "files"),
        "chats" => ("Telegram chats", "chat document", "chat documents"),
        "groups" => ("Telegram groups", "chat document", "chat documents"),
        "channels" => ("Telegram channels", "chat document", "chat documents"),
        "telegram" => ("Telegram", "item", "items"),
        "whatsapp" => ("WhatsApp", "chat document", "chat documents"),
        "google" => ("Google", "item", "items"),
        "spotify" => ("Spotify", "item", "items"),
        "github" => ("GitHub", "item", "items"),
        other => (other, "item", "items"),
    }
}

impl AccountReport {
    fn new(account: String) -> Self {
        Self { account, gmail: None, drive: None, services: Vec::new() }
    }

    /// What happened to one service ("gmail", "calendar", "listening", "repos"…).
    pub fn outcome(&self, service: &str) -> Option<&ServiceOutcome> {
        match service {
            "gmail" => self.gmail.as_ref(),
            "drive" => self.drive.as_ref(),
            _ => self.services.iter().find(|s| s.service == service).map(|s| &s.outcome),
        }
    }

    fn set(&mut self, service: &str, outcome: ServiceOutcome) {
        match service {
            "gmail" => self.gmail = Some(outcome),
            "drive" => self.drive = Some(outcome),
            _ => self.services.push(NamedOutcome { service: service.to_owned(), outcome }),
        }
    }

    pub fn summary(&self) -> String {
        let part = |service: &str, outcome: &ServiceOutcome| -> String {
            let (name, one, many) = service_label(service);
            match (&outcome.report, &outcome.error) {
                (_, Some(error)) => format!("{name}: {error}"),
                (Some(r), None) => {
                    let n = r.added;
                    let mut s = format!("{name}: {n} new {}", if n == 1 { one } else { many });
                    if r.updated > 0 {
                        s.push_str(&format!(", {} updated", r.updated));
                    }
                    s
                }
                (None, None) => format!("{name}: nothing to do"),
            }
        };
        let parts: Vec<String> = [("gmail", &self.gmail), ("drive", &self.drive)]
            .into_iter()
            .filter_map(|(service, outcome)| outcome.as_ref().map(|o| part(service, o)))
            .chain(self.services.iter().map(|s| part(&s.service, &s.outcome)))
            .collect();
        format!("{} — {}", self.account, parts.join(" · "))
    }
}

/// Records how a service went; a sign-in that stopped working ends the account's sync.
fn record(report: &mut AccountReport, service: &str, result: Result<Report>) -> Result<()> {
    match result {
        Err(e) if e.is_expired() => Err(e),
        other => {
            report.set(service, ServiceOutcome::from_result(other));
            Ok(())
        }
    }
}

/// The connections a name stands for: `provider:account` names one; a bare account means every
/// provider it's connected to.
fn resolve(config: &Config, name: &str) -> Result<Vec<Connection>> {
    if let Some((provider, account)) = name.split_once(':')
        && savant_core::config::services_for(provider).is_some()
    {
        return config
            .connection_for(provider, account)
            .cloned()
            .map(|c| vec![c])
            .ok_or_else(|| Error::NotConnected(name.to_owned()));
    }
    let found: Vec<Connection> =
        config.connections.iter().filter(|c| c.account.eq_ignore_ascii_case(name)).cloned().collect();
    if found.is_empty() {
        return Err(Error::NotConnected(name.to_owned()));
    }
    Ok(found)
}

pub struct Syncer<'a> {
    drive: &'a Drive,
    http: reqwest::Client,
    endpoints: Endpoints,
    secrets: &'a dyn SecretStore,
}

impl<'a> Syncer<'a> {
    pub fn new(drive: &'a Drive, secrets: &'a dyn SecretStore) -> Self {
        Self::with_endpoints(drive, secrets, Endpoints::default())
    }

    pub fn with_endpoints(drive: &'a Drive, secrets: &'a dyn SecretStore, endpoints: Endpoints) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(concat!("Savant/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(std::time::Duration::from_secs(20))
            // No overall limit (big files on slow links take time), but a stalled connection gives up.
            .read_timeout(std::time::Duration::from_secs(120))
            .build()
            .unwrap_or_default();
        Self { drive, http, endpoints, secrets }
    }

    /// Signs in to a Google account in the browser and remembers it as a connection. `services` are
    /// any of "gmail", "drive", "calendar", "contacts", "youtube"; only those whose permission was
    /// allowed on Google's consent page are kept.
    pub async fn connect_google(
        &self,
        vault: &str,
        services: &[String],
        since: Option<chrono::NaiveDate>,
        open: impl FnOnce(&str) -> std::io::Result<()>,
    ) -> Result<Connection> {
        let config = self.drive.config()?;
        let app = google_app(&config).ok_or(Error::NoGoogleApp)?;
        if config.vault(vault).is_none() {
            return Err(savant_core::Error::UnknownVault(vault.to_owned()).into());
        }
        let mut wanted: Vec<(String, &'static str)> = Vec::new();
        for service in services {
            let scope = oauth::google_scope(service).ok_or_else(|| {
                Error::SignIn(format!(
                    "Google can bring in {} — not {service:?}",
                    savant_core::config::GOOGLE_SERVICES.join(", ")
                ))
            })?;
            if !wanted.iter().any(|(s, _)| s == service) {
                wanted.push((service.clone(), scope));
            }
        }
        if wanted.is_empty() {
            return Err(Error::SignIn(
                "choose what to bring in: Gmail, Google Drive, Calendar, Contacts or YouTube".into(),
            ));
        }
        let scopes: Vec<&str> = wanted.iter().map(|(_, scope)| *scope).collect();
        let signed_in = oauth::sign_in(&self.http, &app, &self.endpoints, &scopes, open).await?;
        // People can untick permissions on Google's consent page; only sync what was allowed.
        let granted: Vec<String> = wanted
            .into_iter()
            .filter(|(_, scope)| signed_in.scopes.is_empty() || signed_in.scopes.iter().any(|g| g == scope))
            .map(|(service, _)| service)
            .collect();
        if granted.is_empty() {
            return Err(Error::SignIn(
                "Google didn't allow reading any of it — tick the boxes on the consent page".into(),
            ));
        }
        self.secrets.set(&google_key(&signed_in.account), &signed_in.refresh_token)?;
        // A new account reads Gmail and Drive live (with recent mail copied); one connected before
        // keeps reading what it did.
        let live: Vec<String> = match config.connection_for("google", &signed_in.account) {
            Some(earlier) => earlier.live.iter().filter(|s| granted.contains(s)).cloned().collect(),
            None => savant_core::config::GOOGLE_LIVE_DEFAULT
                .iter()
                .map(|s| (*s).to_owned())
                .filter(|s| granted.contains(s))
                .collect(),
        };
        let recent_days = live.iter().any(|s| s == "gmail").then(|| {
            config
                .connection_for("google", &signed_in.account)
                .and_then(|c| c.recent_days)
                .unwrap_or(savant_core::config::RECENT_DAYS_DEFAULT)
        });
        self.remember(Connection {
            provider: "google".into(),
            account: signed_in.account.clone(),
            vault: vault.to_owned(),
            services: granted,
            since: since.map(|d| d.format("%Y-%m-%d").to_string()),
            last_sync: None,
            live,
            recent_days,
        })
    }

    /// Signs in to Spotify in the browser (with this drive's Spotify app) and remembers the account.
    /// `services` are any of "listening", "library", "playlists", "top" (all when empty). The
    /// account is `account` when given; otherwise the one an earlier connection of this Spotify user
    /// had, or the folder of a Spotify export already in the vault (so live plays join it), else the
    /// Spotify email (what the export is filed by) or user id (with the user id added when another
    /// Spotify user has that name).
    pub async fn connect_spotify(
        &self,
        vault: &str,
        services: &[String],
        account: Option<&str>,
        open: impl FnOnce(&str) -> std::io::Result<()>,
    ) -> Result<Connection> {
        let config = self.drive.config()?;
        let app = config.spotify.clone().ok_or(Error::NoSpotifyApp)?;
        if config.vault(vault).is_none() {
            return Err(savant_core::Error::UnknownVault(vault.to_owned()).into());
        }
        let services = chosen(services, savant_core::config::SPOTIFY_SERVICES, "Spotify")?;
        let mut scopes: Vec<&str> = Vec::new();
        for service in &services {
            for scope in spotify::scopes_for(service) {
                if !scopes.contains(scope) {
                    scopes.push(scope);
                }
            }
        }
        scopes.push(spotify::EMAIL_SCOPE);
        let signed_in = spotify::sign_in(&self.http, &app.client_id, &self.endpoints, &scopes, open).await?;
        let granted: Vec<String> = services
            .into_iter()
            .filter(|s| {
                signed_in.scopes.is_empty()
                    || spotify::scopes_for(s).first().is_some_and(|scope| signed_in.scopes.iter().any(|g| g == scope))
            })
            .collect();
        if granted.is_empty() {
            return Err(Error::SignInAt("Spotify", "Spotify didn't allow reading any of it".into()));
        }
        let me = spotify::me(&self.http, &self.endpoints, &signed_in.access_token).await?;
        let account = match account.map(str::trim).filter(|a| !a.is_empty()) {
            Some(given) => given.to_owned(),
            None => match spotify::known_account(self.drive, &config, vault, &me.id)? {
                Some(earlier) => earlier,
                None => match spotify::export_folder(self.drive, &config, vault, &me.id)? {
                    Some(folder) => folder,
                    None => spotify::unused_account(self.drive, &config, vault, &me.account, &me.id)?,
                },
            },
        };
        spotify::remember_user(self.drive, vault, &account, &me.id)?;
        self.secrets.set(&secret_key("spotify", &account), &signed_in.refresh_token)?;
        self.remember(Connection {
            provider: "spotify".into(),
            account,
            vault: vault.to_owned(),
            services: granted,
            since: None,
            last_sync: None,
            live: Vec::new(),
            recent_days: None,
        })
    }

    /// Checks a GitHub personal access token, keeps it in the keychain and remembers the account
    /// (its login). `services` are any of "repos", "starred", "issues", "gists" (all when empty).
    pub async fn connect_github(&self, vault: &str, token: &str, services: &[String]) -> Result<Connection> {
        let config = self.drive.config()?;
        if config.vault(vault).is_none() {
            return Err(savant_core::Error::UnknownVault(vault.to_owned()).into());
        }
        let services = chosen(services, savant_core::config::GITHUB_SERVICES, "GitHub")?;
        let token = token.trim();
        if token.is_empty() {
            return Err(Error::SignInAt("GitHub", "no token given".into()));
        }
        let github = github::GitHub::new(self.http.clone(), &self.endpoints.github, token.to_owned());
        let login = match github.login().await {
            Ok(login) => login,
            Err(e) if e.is_expired() => {
                return Err(Error::SignInAt("GitHub", "GitHub didn't accept that token".into()));
            }
            Err(e) => return Err(e),
        };
        self.secrets.set(&secret_key("github", &login), token)?;
        self.remember(Connection {
            provider: "github".into(),
            account: login,
            vault: vault.to_owned(),
            services,
            since: None,
            last_sync: None,
            live: Vec::new(),
            recent_days: None,
        })
    }

    /// Starts signing in to Telegram: Telegram sends a login code for the account with this phone
    /// number to its Telegram app (or by text message). Give it with [`telegram::SignIn::code`],
    /// then the two-step password if asked, then finish with [`Syncer::connect_telegram`].
    pub async fn telegram_sign_in(&self, phone: &str) -> Result<telegram::SignIn> {
        let app = telegram::app(&self.drive.config()?)?;
        telegram::SignIn::start(&app, phone).await
    }

    /// Finishes a Telegram sign-in: keeps the session in the keychain and remembers the account.
    /// `services` are any of "chats", "groups", "channels" (default: chats and groups). The
    /// account is `account` when given, else the Telegram username (as an export names it, so
    /// live chats join an export's), else the name or number.
    pub fn connect_telegram(
        &self,
        vault: &str,
        services: &[String],
        account: Option<&str>,
        sign_in: telegram::SignIn,
    ) -> Result<Connection> {
        let config = self.drive.config()?;
        if config.vault(vault).is_none() {
            return Err(savant_core::Error::UnknownVault(vault.to_owned()).into());
        }
        let services = if services.is_empty() {
            savant_core::config::TELEGRAM_DEFAULT.iter().map(|s| (*s).to_owned()).collect()
        } else {
            chosen(services, savant_core::config::TELEGRAM_SERVICES, "Telegram")?
        };
        let (found, session) = sign_in.finish()?;
        let account = account.map(str::trim).filter(|a| !a.is_empty()).map_or(found, str::to_owned);
        self.secrets.set(&secret_key("telegram", &account), &session)?;
        self.remember(Connection {
            provider: "telegram".into(),
            account,
            vault: vault.to_owned(),
            services,
            since: None,
            last_sync: None,
            live: Vec::new(),
            recent_days: None,
        })
    }

    /// Remembers WhatsApp for Mac on this computer as an account that syncs on its own. There's no
    /// sign-in: its chats are read where WhatsApp keeps them (see
    /// [`savant_core::ingest::whatsapp_mac`]), and nothing talks to WhatsApp. `services` are any
    /// of "chats", "groups" and "background" (default: chats and groups). It's filed under the
    /// account "me", as an export of a chat is, so both land in the same folders.
    pub fn connect_whatsapp(&self, vault: &str, services: &[String]) -> Result<Connection> {
        use savant_core::ingest::whatsapp_mac;
        let config = self.drive.config()?;
        if config.vault(vault).is_none() {
            return Err(savant_core::Error::UnknownVault(vault.to_owned()).into());
        }
        let services = if services.is_empty() {
            savant_core::config::WHATSAPP_DEFAULT.iter().map(|s| (*s).to_owned()).collect()
        } else {
            chosen(services, savant_core::config::WHATSAPP_SERVICES, "WhatsApp")?
        };
        let found = match whatsapp_mac::folder() {
            Some(folder) => whatsapp_mac::look(&folder)?,
            None => None,
        };
        if found.is_none() {
            return Err(Error::Service(whatsapp_mac::NOT_INSTALLED.into()));
        }
        self.remember(Connection {
            provider: "whatsapp".into(),
            account: whatsapp_mac::ACCOUNT.into(),
            vault: vault.to_owned(),
            services,
            since: None,
            last_sync: None,
            live: Vec::new(),
            recent_days: None,
        })
    }

    /// Signs in to Notion in the browser (through Notion's MCP server; there's nothing to set up
    /// first) and remembers the workspace. Notion is always read live: nothing is copied.
    pub async fn connect_notion(
        &self,
        vault: &str,
        open_browser: impl FnOnce(&str) -> std::io::Result<()>,
    ) -> Result<Connection> {
        self.connect_mcp(live::mcp::Service::Notion, vault, open_browser).await
    }

    /// Signs in to Slack in the browser (with this drive's Slack app, through Slack's MCP server)
    /// and remembers the workspace. Slack is always read live: its terms don't let other apps copy
    /// messages.
    pub async fn connect_slack(
        &self,
        vault: &str,
        open_browser: impl FnOnce(&str) -> std::io::Result<()>,
    ) -> Result<Connection> {
        self.connect_mcp(live::mcp::Service::Slack, vault, open_browser).await
    }

    async fn connect_mcp(
        &self,
        service: live::mcp::Service,
        vault: &str,
        open_browser: impl FnOnce(&str) -> std::io::Result<()>,
    ) -> Result<Connection> {
        let config = self.drive.config()?;
        if config.vault(vault).is_none() {
            return Err(savant_core::Error::UnknownVault(vault.to_owned()).into());
        }
        let account =
            live::mcp::connect(&self.http, &self.endpoints, self.secrets, &config, service, open_browser).await?;
        let services = vec![service.services().to_owned()];
        self.remember(Connection {
            provider: service.provider().into(),
            account,
            vault: vault.to_owned(),
            services: services.clone(),
            since: None,
            last_sync: None,
            live: services,
            recent_days: None,
        })
    }

    /// Saves a connection, replacing an earlier one for the same provider and account.
    fn remember(&self, connection: Connection) -> Result<Connection> {
        let mut config = self.drive.config()?;
        if let Some(existing) = config.connection_for(&connection.provider, &connection.account)
            && existing.vault != connection.vault
        {
            return Err(Error::Service(format!(
                "This account is already connected in {}. Use Move to vault in Connections to move its data first.",
                existing.vault
            )));
        }
        config
            .connections
            .retain(|c| !(c.provider == connection.provider && c.account.eq_ignore_ascii_case(&connection.account)));
        config.connections.push(connection.clone());
        self.drive.save_config(&config)?;
        self.set_paused(&connection.key(), false)?;
        Ok(connection)
    }

    /// Pause is separate from credentials and service choices, so resuming keeps both.
    pub fn set_paused(&self, name: &str, paused: bool) -> Result<()> {
        let connection = self.connection(name)?;
        save_state(self.drive, &format!("paused {}", connection.key().to_lowercase()), &paused)
    }

    pub fn is_paused(&self, name: &str) -> Result<bool> {
        let connection = self.connection(name)?;
        load_state(self.drive, &format!("paused {}", connection.key().to_lowercase()))
    }

    /// Resolve exactly one account, including the provider when the name is shared.
    pub fn connection(&self, name: &str) -> Result<Connection> {
        let found = resolve(&self.drive.config()?, name)?;
        if found.len() != 1 {
            return Err(Error::Ambiguous(
                name.into(),
                found.iter().map(Connection::key).collect::<Vec<_>>().join(" or "),
            ));
        }
        Ok(found[0].clone())
    }

    /// Account folders, including copied data for services that are now read live.
    pub fn account_folders(&self, name: &str) -> Result<Vec<VPath>> {
        let c = self.connection(name)?;
        let services: Vec<&str> = if c.provider == "google" {
            vec!["gmail", "drive", "calendar", "contacts", "youtube"]
        } else {
            vec![&c.provider]
        };
        services
            .into_iter()
            .map(|service| Ok(savant_core::ingest::source_folder(self.drive, &c.vault, service, &c.account)?))
            .collect()
    }

    /// After the owner moves the folders, keep cursors and saved item paths with the new vault.
    /// The caller holds the desktop sync lock across the folder move and this update.
    pub fn move_vault(&self, name: &str, vault: &str) -> Result<()> {
        let c = self.connection(name)?;
        let mut config = self.drive.config()?;
        if config.vault(vault).is_none() {
            return Err(savant_core::Error::UnknownVault(vault.into()).into());
        }
        VPath::root().join(vault)?;
        if c.vault == vault {
            return Ok(());
        }
        let folders = self.account_folders(name)?;
        let replacements: Vec<(String, String)> = folders
            .iter()
            .map(|from| {
                let to = VPath::root().join(vault)?.join(&from.parts()[1])?.join(&from.parts()[2])?;
                Ok((from.to_string(), to.to_string()))
            })
            .collect::<Result<_>>()?;
        for folder in &folders {
            let service = &folder.parts()[1];
            let old = format!("sync {service} {} {}", c.vault, c.account);
            let new = format!("sync {service} {vault} {}", c.account);
            let mut state: serde_json::Value = load_state(self.drive, &old)?;
            if !state.is_null() {
                rebase_state(&mut state, &replacements);
                save_state(self.drive, &new, &state)?;
            }
        }
        // These providers also keep an append-only import journal.
        let keys = match c.provider.as_str() {
            "google" => {
                vec![(format!("contacts {} {}", c.vault, c.account), format!("contacts {vault} {}", c.account))]
            }
            "github" => vec![(
                format!("github {} {} issues", c.vault, c.account),
                format!("github {vault} {} issues", c.account),
            )],
            "telegram" => {
                vec![(format!("telegram {} {}", c.vault, c.account), format!("telegram {vault} {}", c.account))]
            }
            "whatsapp" => {
                vec![(format!("whatsapp {} {}", c.vault, c.account), format!("whatsapp {vault} {}", c.account))]
            }
            "linkedin" => vec![(
                format!("linkedin {} {} messages", c.vault, c.account),
                format!("linkedin {vault} {} messages", c.account),
            )],
            _ => vec![],
        };
        for (old, new) in keys {
            let mut state = savant_core::state::SourceState::load(self.drive, &old)?;
            for (id, item) in &mut state.items {
                item.path = rebased_path(&item.path, &replacements);
                if c.provider == "telegram" || c.provider == "linkedin" || c.provider == "whatsapp" {
                    copy_history_state(
                        self.drive,
                        &format!("{old} {id}"),
                        &format!("{new} {id}"),
                        if c.provider == "linkedin" { "conversation" } else { "chat" },
                    )?;
                }
            }
            state.save(self.drive, &new)?;
        }
        if c.provider == "google" {
            let state: serde_json::Value = load_state(self.drive, &format!("sync calendar {} {}", c.vault, c.account))?;
            if let Some(calendars) = state.get("calendars").and_then(serde_json::Value::as_object) {
                for cal in calendars.values() {
                    if let Some(folder) = cal.get("folder").and_then(serde_json::Value::as_str) {
                        copy_history_state(
                            self.drive,
                            &savant_core::ingest::calendar::history_key(&c.vault, &c.account, folder),
                            &savant_core::ingest::calendar::history_key(vault, &c.account, folder),
                            "ledger",
                        )?;
                    }
                }
            }
        }
        if c.provider == "spotify" {
            copy_history_state(
                self.drive,
                &format!("spotify {} {} plays", c.vault, c.account),
                &format!("spotify {vault} {} plays", c.account),
                "ledger",
            )?;
            let state: serde_json::Value = load_state(self.drive, &format!("sync spotify {vault} {}", c.account))?;
            if let Some(id) = state.get("user_id").and_then(serde_json::Value::as_str) {
                spotify::remember_user(self.drive, vault, &c.account, id)?;
            }
        }
        if let Some(connection) = config.connection_for_mut(&c.provider, &c.account) {
            connection.vault = vault.into();
        }
        self.drive.save_config(&config)?;
        Ok(())
    }

    /// Brings one connected account up to date: `name` is an account ("alex@gmail.com": every
    /// provider it's connected to) or `provider:account` ("spotify:alex").
    pub async fn sync_account(&self, name: &str, progress: ProgressFn<'_>) -> Result<AccountReport> {
        self.sync_account_with(name, SyncOptions::default(), progress).await
    }

    pub async fn sync_account_with(
        &self,
        name: &str,
        opts: SyncOptions,
        progress: ProgressFn<'_>,
    ) -> Result<AccountReport> {
        let config = self.drive.config()?;
        let connections = resolve(&config, name)?;
        let mut report = AccountReport::new(connections[0].account.clone());
        let only = connections.len() == 1;
        for connection in &connections {
            if self.is_paused(&connection.key())? {
                continue;
            }
            let result = match connection.provider.as_str() {
                "google" => self.sync_google(&config, connection, opts.clone(), progress, &mut report).await,
                "spotify" => self.sync_spotify(&config, connection, progress, &mut report).await,
                "github" => self.sync_github(connection, progress, &mut report).await,
                "telegram" => self.sync_telegram(&config, connection, &opts, progress, &mut report).await,
                "whatsapp" => self.sync_whatsapp(connection, progress, &mut report),
                // Read through LinkedIn's own site, in a window only the app has.
                "linkedin" => Err(Error::Service("LinkedIn syncs in the Savant app, while it's open".into())),
                _ => continue,
            };
            match result {
                // Stopped by a pause: not up to date, so not marked as synced.
                Ok(()) if self.is_paused(&connection.key()).unwrap_or(false) => {}
                Ok(()) => self.mark_synced(connection)?,
                Err(e) if only => return Err(e),
                // Several providers under one name: the others still sync.
                Err(e) => report.set(&connection.provider, ServiceOutcome::from_result(Err(e))),
            }
        }
        Ok(report)
    }

    async fn sync_google(
        &self,
        config: &Config,
        connection: &Connection,
        mut opts: SyncOptions,
        progress: ProgressFn<'_>,
        report: &mut AccountReport,
    ) -> Result<()> {
        let app = google_app(config).ok_or(Error::NoGoogleApp)?;
        let refresh_token = self.secrets.get(&google_key(&connection.account))?.ok_or(Error::SignInExpired)?;
        let google = Google::new(self.http.clone(), self.endpoints.clone(), app, refresh_token);
        if opts.since.is_none() {
            opts.since =
                connection.since.as_deref().and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
        }
        let (drive, vault, account) = (self.drive, connection.vault.as_str(), connection.account.as_str());
        // What's read live isn't copied. Gmail still gets its turn: it may keep some recent mail
        // (`recent_days`), and copies an earlier sync made are cleared away.
        let recent_days = connection.is_live("gmail").then(|| recent_days(connection));
        for service in connection.services.iter().filter(|s| *s == "gmail" || !connection.is_live(s)) {
            // Paused part-way: the services not reached yet wait for the next sync.
            if crate::paused(drive, "google", account) {
                break;
            }
            let result = match service.as_str() {
                // Read live with nothing kept, there's no email to bring in, so Gmail has no line of
                // its own in the summary unless clearing the earlier copies failed.
                "gmail" if recent_days == Some(0) => {
                    match gmail::clear_copies(&google, drive, vault, account, progress).await {
                        Ok(_) => continue,
                        Err(e) => Err(e),
                    }
                }
                "gmail" => gmail::sync_gmail(&google, drive, vault, account, &opts, recent_days, progress).await,
                "drive" => gdrive::sync_drive(&google, drive, vault, account, &opts, progress).await,
                "calendar" => gcalendar::sync_calendar(&google, drive, vault, account, progress).await,
                "contacts" => gcontacts::sync_contacts(&google, drive, vault, account, progress).await,
                "youtube" => gyoutube::sync_youtube(&google, drive, vault, account, progress).await,
                _ => continue,
            };
            record(report, service, result)?;
        }
        Ok(())
    }

    async fn sync_spotify(
        &self,
        config: &Config,
        connection: &Connection,
        progress: ProgressFn<'_>,
        report: &mut AccountReport,
    ) -> Result<()> {
        let app = config.spotify.clone().ok_or(Error::NoSpotifyApp)?;
        let key = secret_key("spotify", &connection.account);
        let refresh_token = self.secrets.get(&key)?.ok_or(Error::Expired("Spotify"))?;
        let client = spotify::Spotify::new(
            self.http.clone(),
            &self.endpoints,
            app.client_id,
            self.secrets,
            self.drive,
            &connection.account,
            refresh_token,
        );
        let mut session =
            spotify::Session::open(&client, self.drive, &connection.vault, &connection.account, progress)?;
        for service in &connection.services {
            let result = session.sync(service).await;
            record(report, service, result)?;
        }
        session.finish()
    }

    async fn sync_github(
        &self,
        connection: &Connection,
        progress: ProgressFn<'_>,
        report: &mut AccountReport,
    ) -> Result<()> {
        let token = self.secrets.get(&secret_key("github", &connection.account))?.ok_or(Error::Expired("GitHub"))?;
        let client = github::GitHub::new(self.http.clone(), &self.endpoints.github, token);
        let mut session = github::Session::open(&client, self.drive, &connection.vault, &connection.account, progress)?;
        // Code is searched on GitHub, never copied.
        for service in connection.services.iter().filter(|s| !connection.is_live(s)) {
            let result = session.sync(service).await;
            record(report, service, result)?;
        }
        session.finish()
    }

    async fn sync_telegram(
        &self,
        config: &Config,
        connection: &Connection,
        opts: &SyncOptions,
        progress: ProgressFn<'_>,
        report: &mut AccountReport,
    ) -> Result<()> {
        let app = telegram::app(config)?;
        let key = secret_key("telegram", &connection.account);
        let saved = self.secrets.get(&key)?.ok_or(Error::Expired("Telegram"))?;
        let source = telegram::Telegram::open(&app, &saved).await?;
        let since = opts.since.or_else(|| {
            connection.since.as_deref().and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
        });
        let run = telegram::Run {
            drive: self.drive,
            vault: &connection.vault,
            account: &connection.account,
            services: &connection.services,
            since,
            max_messages: opts.max_messages,
        };
        for (service, result) in telegram::sync(&source, &run, progress).await? {
            record(report, &service, result)?;
        }
        Ok(())
    }

    /// Reads what WhatsApp for Mac has that isn't in the drive yet. Only what WhatsApp has
    /// written since the last read is looked at, so a sync with nothing new costs nothing.
    fn sync_whatsapp(
        &self,
        connection: &Connection,
        progress: ProgressFn<'_>,
        report: &mut AccountReport,
    ) -> Result<()> {
        use savant_core::ingest::whatsapp_mac;
        let folder = whatsapp_mac::folder().ok_or_else(|| Error::Service(whatsapp_mac::NOT_INSTALLED.into()))?;
        let tell = reporter(progress, &connection.account, "whatsapp");
        let result = whatsapp_mac::sync(
            self.drive,
            &connection.vault,
            &connection.account,
            &connection.services,
            &folder,
            &mut |done, total| tell("chats", done, total),
        );
        record(report, "whatsapp", result.map(|synced| synced.report).map_err(Error::from))
    }

    fn mark_synced(&self, connection: &Connection) -> Result<()> {
        let mut config = self.drive.config()?;
        if let Some(c) = config.connection_for_mut(&connection.provider, &connection.account) {
            c.last_sync = Some(chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false));
            self.drive.save_config(&config)?;
        }
        Ok(())
    }

    /// Brings every connection up to date, one after another. Each result is named
    /// `provider:account`.
    pub async fn sync_all(&self, progress: ProgressFn<'_>) -> Result<Vec<(String, Result<AccountReport>)>> {
        let keys: Vec<String> = self.drive.config()?.connections.iter().map(Connection::key).collect();
        let mut out = Vec::new();
        for key in keys {
            let result = self.sync_account(&key, progress).await;
            out.push((key, result));
        }
        Ok(out)
    }

    /// Chooses which of a connection's services are read live instead of copied (see
    /// `savant_core::live`): any of [`savant_core::config::LIVE_CAPABLE`] it syncs. With Gmail live,
    /// the last `recent_days` of mail are still copied (`None`: as before, or
    /// [`savant_core::config::RECENT_DAYS_DEFAULT`], which is none at all). With `remove_copy`, what
    /// was copied of the live services goes from the drive at once (for Gmail, mail older than those
    /// days; otherwise the next sync clears the email an earlier sync copied) — but only what
    /// the service verifiably still has: mail deleted in Gmail, Takeout mail Gmail never had (or
    /// that has no Message-ID to look it up by) and files deleted in Drive stay, as the copy is the
    /// only one left. That asks Google first, so it needs the sign-in and the network; when Google
    /// can't be asked, nothing changes (not even the setting) and the error says why. A service
    /// that stops being live is copied again on the next sync. `key` is an account, or
    /// `provider:account`.
    pub fn set_live(
        &self,
        key: &str,
        live: Vec<String>,
        recent_days: Option<u32>,
        remove_copy: bool,
    ) -> Result<Connection> {
        let mut config = self.drive.config()?;
        let found = resolve(&config, key)?;
        if found.len() > 1 {
            let keys: Vec<String> = found.iter().map(Connection::key).collect();
            return Err(Error::Ambiguous(key.to_owned(), keys.join(" or ")));
        }
        let earlier = &found[0];
        let mut chosen: Vec<String> = Vec::new();
        for service in live {
            if !savant_core::config::LIVE_CAPABLE.contains(&service.as_str()) || !earlier.services.contains(&service) {
                let can: Vec<&str> = earlier
                    .services
                    .iter()
                    .map(String::as_str)
                    .filter(|s| savant_core::config::LIVE_CAPABLE.contains(s))
                    .collect();
                return Err(savant_core::Error::Config(format!(
                    "{} can't read {service:?} live — only {}",
                    earlier.key(),
                    if can.is_empty() { "nothing".to_owned() } else { can.join(", ") }
                ))
                .into());
            }
            if !chosen.contains(&service) {
                chosen.push(service);
            }
        }
        let gmail_live = chosen.iter().any(|s| s == "gmail");
        let Some(connection) = config.connection_for_mut(&earlier.provider, &earlier.account) else {
            return Err(Error::NotConnected(key.to_owned()));
        };
        connection.recent_days = gmail_live
            .then(|| recent_days.or(connection.recent_days).unwrap_or(savant_core::config::RECENT_DAYS_DEFAULT));
        connection.live = chosen;
        let connection = connection.clone();
        // The copy goes first: if that can't be done, the setting stays as it was.
        let removed = if remove_copy { self.remove_live_copies(&config, &connection) } else { Ok(()) };
        // What was kept in memory may hide what's no longer copied (even if removing stopped part-way).
        savant_core::live::clear_cache();
        removed?;
        self.drive.save_config(&config)?;
        Ok(connection)
    }

    /// Removes what was copied of a connection's live services, where Google still has it.
    fn remove_live_copies(&self, config: &Config, connection: &Connection) -> Result<()> {
        let syncs = |service: &str| connection.is_live(service) && connection.services.iter().any(|s| s == service);
        let (gmail_live, drive_live) = (syncs("gmail"), syncs("drive"));
        if connection.provider != "google" || !(gmail_live || drive_live) {
            return Ok(());
        }
        let app = google_app(config).ok_or(Error::NoGoogleApp)?;
        let refresh_token = self.secrets.get(&google_key(&connection.account))?.ok_or(Error::SignInExpired)?;
        let google = Google::new(live::http(), self.endpoints.clone(), app, refresh_token);
        let (drive, vault, account) = (self.drive.clone(), connection.vault.clone(), connection.account.clone());
        let before = gmail_live.then(|| gmail::window_start(recent_days(connection)));
        // Checking with Google is async; this isn't (the app and `savant` call it from anywhere).
        live::block_on(async move {
            if let Some(before) = before {
                gmail::remove_copies_before(&google, &drive, &vault, &account, before).await?;
            }
            if drive_live {
                gdrive::remove_copy(&google, &drive, &vault, &account).await?;
            }
            Ok(())
        })
    }

    /// Stops syncing an account and forgets its sign-in. Files already in the drive stay. `name` is
    /// an account, or `provider:account` when the same name is connected to several.
    pub fn disconnect(&self, name: &str) -> Result<()> {
        let mut config = self.drive.config()?;
        let found = resolve(&config, name)?;
        if found.len() > 1 {
            let keys: Vec<String> = found.iter().map(Connection::key).collect();
            return Err(Error::Ambiguous(name.to_owned(), keys.join(" or ")));
        }
        let connection = &found[0];
        let key = secret_key(&connection.provider, &connection.account);
        if connection.provider == "telegram"
            && let (Ok(app), Ok(Some(saved))) = (telegram::app(&config), self.secrets.get(&key))
        {
            // Ends the session on Telegram's side too (it leaves Settings → Devices). Best effort:
            // offline, the session stays listed there until it's ended from the Telegram app.
            let wait = std::time::Duration::from_secs(10);
            let _ = live::block_on(async move { tokio::time::timeout(wait, telegram::sign_out(&app, &saved)).await });
        }
        config
            .connections
            .retain(|c| !(c.provider == connection.provider && c.account.eq_ignore_ascii_case(&connection.account)));
        self.drive.save_config(&config)?;
        // WhatsApp is read on this computer: there was never a sign-in to forget.
        if connection.provider == "whatsapp" {
            return Ok(());
        }
        self.secrets.delete(&key)
    }
}

/// Core's monthly histories and chat logs use a readable prefix plus an FNV fingerprint.
/// Copy their bookkeeping (not the originals) so the next incremental write can merge the full
/// history. Keep the old state as well, allowing the caller to roll back a failed folder move.
fn copy_history_state(drive: &Drive, old: &str, new: &str, kind: &str) -> Result<()> {
    fn hash(key: &str) -> u64 {
        key.as_bytes().iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
    }
    fn short_name(key: &str, limit: usize) -> String {
        let mut name = savant_core::ingest::safe_name(key);
        if name.len() > limit {
            let ext = name
                .rsplit_once('.')
                .map(|(_, e)| e)
                .filter(|e| !e.is_empty() && e.len() <= 10 && e.chars().all(char::is_alphanumeric))
                .map(|e| format!(".{e}"))
                .unwrap_or_default();
            let mut cut = limit - ext.len();
            while !name.is_char_boundary(cut) {
                cut -= 1;
            }
            name.truncate(cut);
            name = format!("{}{ext}", name.trim_end_matches(['.', ' ']));
        }
        name
    }
    let prefix = |key: &str| match kind {
        "ledger" => format!("ledger {} {:016x} ", short_name(key, 60), hash(key)),
        "chat" => format!("chat {} {:016x} ", short_name(key, 80), hash(key)),
        _ => format!("{} {:016x}", short_name(key, 80), hash(key)),
    };
    let (old_prefix, new_prefix) = (prefix(old), prefix(new));
    let entries = match std::fs::read_dir(drive.state_dir()) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(suffix) = name.strip_prefix(&old_prefix) else { continue };
        if !entry.file_type()?.is_file() || !suffix.ends_with(".json") {
            continue;
        }
        let name = VPath::root().join(&format!("{new_prefix}{suffix}"))?;
        std::fs::copy(entry.path(), drive.state_dir().join(name.name().unwrap_or_default()))?;
    }
    Ok(())
}

fn rebased_path(path: &str, replacements: &[(String, String)]) -> String {
    for (from, to) in replacements {
        if path == from {
            return to.clone();
        }
        if let Some(rest) = path.strip_prefix(&format!("{from}/")) {
            return format!("{to}/{rest}");
        }
    }
    path.into()
}

fn rebase_state(value: &mut serde_json::Value, replacements: &[(String, String)]) {
    match value {
        serde_json::Value::String(path) => *path = rebased_path(path, replacements),
        serde_json::Value::Array(values) => values.iter_mut().for_each(|v| rebase_state(v, replacements)),
        serde_json::Value::Object(values) => values.values_mut().for_each(|v| rebase_state(v, replacements)),
        _ => {}
    }
}

/// The days of recent mail a connection with Gmail live still copies.
fn recent_days(connection: &Connection) -> u32 {
    connection.recent_days.unwrap_or(savant_core::config::RECENT_DAYS_DEFAULT)
}

/// The services asked for, checked against what the provider offers (all of them when none).
fn chosen(services: &[String], known: &[&str], provider: &'static str) -> Result<Vec<String>> {
    if services.is_empty() {
        return Ok(known.iter().map(|s| (*s).to_owned()).collect());
    }
    let mut out: Vec<String> = Vec::new();
    for service in services {
        if !known.contains(&service.as_str()) {
            return Err(Error::SignInAt(
                provider,
                format!("{provider} can bring in {} — not {service:?}", known.join(", ")),
            ));
        }
        if !out.contains(service) {
            out.push(service.clone());
        }
    }
    Ok(out)
}

/// The first few words of `text`, at most `max` characters, on one line.
pub(crate) fn excerpt(text: &str, max: usize) -> String {
    let line = savant_core::ingest::doc::one_line(text);
    if line.chars().count() <= max {
        return line;
    }
    let cut: String = line.chars().take(max).collect();
    format!("{}…", cut.trim_end())
}

/// A short, stable fingerprint of some text (for "did this change since last time").
pub(crate) fn fingerprint(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// Whether `url` is on a service's API: the same scheme, host and port as `api`, and a path under
/// the API's. Tokens are only ever sent there — not to `api.github.com.example.net`, and not to
/// another path on a shared host.
pub(crate) fn under_api(api: &str, url: &str) -> bool {
    let (Ok(api), Ok(url)) = (url::Url::parse(api), url::Url::parse(url)) else { return false };
    if !matches!(api.scheme(), "http" | "https") || api.origin() != url.origin() {
        return false;
    }
    let base = api.path().trim_end_matches('/');
    let path = url.path();
    base.is_empty() || path == base || path.strip_prefix(base).is_some_and(|rest| rest.starts_with('/'))
}

pub(crate) use savant_core::ingest::doc::numbered;

/// Like [`numbered`], with the number before the extension: `notes (2).txt`.
pub(crate) fn numbered_file(name: &str, n: usize) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if n > 1 && !stem.is_empty() && !ext.is_empty() && !ext.contains(' ') => {
            format!("{}.{ext}", numbered(stem, n))
        }
        _ => numbered(name, n),
    }
}

/// Stable, unique paths for things with ids (playlists, repos, a gist's files). Each keeps the path
/// it was given before; a new one gets the first of its candidate paths that no other id has.
/// Paths are compared as the file names they clean up to, ignoring case, so "Road/trip" and
/// "Road:trip", or ".env" and "env", never share a file — and nothing flips between syncs.
pub(crate) struct UniquePaths {
    /// id → path, as remembered.
    known: BTreeMap<String, String>,
    /// Lowercased path → the id that has it.
    taken: HashMap<String, String>,
}

impl UniquePaths {
    /// Starts from what was remembered (id → path). Should two ids have the same path, the first by
    /// id keeps it.
    pub(crate) fn new(known: impl IntoIterator<Item = (String, String)>) -> Self {
        let known: BTreeMap<String, String> = known.into_iter().filter(|(_, path)| !path.is_empty()).collect();
        let mut taken = HashMap::new();
        for (id, path) in &known {
            taken.entry(path.to_lowercase()).or_insert_with(|| id.clone());
        }
        Self { known, taken }
    }

    /// The path for `id`: the one it had, or else the first of `candidate(1)`, `candidate(2)`…
    /// that's free (see [`numbered`]).
    pub(crate) fn path_for(&mut self, id: &str, candidate: impl Fn(usize) -> Result<VPath>) -> Result<VPath> {
        if let Some(path) = self.known.get(id)
            && self.taken.get(&path.to_lowercase()).is_some_and(|owner| owner == id)
        {
            return Ok(VPath::parse(path)?);
        }
        for n in 1..=10_000 {
            let path = candidate(n)?;
            let lower = path.to_string().to_lowercase();
            if self.taken.get(&lower).is_none_or(|owner| owner == id) {
                self.taken.insert(lower, id.to_owned());
                self.known.insert(id.to_owned(), path.to_string());
                return Ok(path);
            }
        }
        Err(Error::Service(format!("too many things share the name of {}", candidate(1)?)))
    }

    /// Lets `id` go of the path it had (it was renamed): it's given one anew, and the old one is
    /// free for others.
    pub(crate) fn forget(&mut self, id: &str) {
        if let Some(path) = self.known.remove(id)
            && self.taken.get(&path.to_lowercase()).is_some_and(|owner| owner == id)
        {
            self.taken.remove(&path.to_lowercase());
        }
    }

    /// id → path, to remember for next time.
    pub(crate) fn into_known(self) -> BTreeMap<String, String> {
        self.known
    }
}

/// The name sync state was kept under before: every character other than ASCII letters, digits
/// and `@.-_` became `_`, so different names could share a file.
fn readable(key: &str) -> String {
    key.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '-' | '_') { c } else { '_' }).collect()
}

/// Where a sync state is kept: a readable name plus a short fingerprint of the whole key, so two
/// keys that read the same once cleaned up ("Zoë" and "Zoé") never share a file.
fn state_file(drive: &Drive, key: &str) -> PathBuf {
    let name: String = readable(key).chars().take(80).collect();
    drive.state_dir().join(format!("{name}-{}.json", fingerprint(key)))
}

/// Where older versions kept it (see [`readable`]).
fn old_state_file(drive: &Drive, key: &str) -> PathBuf {
    drive.state_dir().join(format!("{}.json", readable(key)))
}

/// Whether the owner paused this account's sync: a long sync checks as it goes and stops
/// cleanly, keeping what it already filed.
pub(crate) fn paused(drive: &Drive, provider: &str, account: &str) -> bool {
    load_state::<bool>(drive, &format!("paused {provider}:{}", account.to_lowercase())).unwrap_or(false)
}

pub(crate) fn load_state<T: DeserializeOwned + Default>(drive: &Drive, key: &str) -> Result<T> {
    // A file under the old name is from before the move to the new name (or from an older version
    // run since), so it's the latest; saving moves it to the new name.
    for path in [old_state_file(drive, key), state_file(drive, key)] {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                return serde_json::from_str(&text)
                    .map_err(|e| Error::Api(format!("sync state {key} is damaged: {e}")));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(T::default())
}

pub(crate) fn save_state<T: Serialize>(drive: &Drive, key: &str, value: &T) -> Result<()> {
    drive.ensure_open()?;
    let path = state_file(drive, key);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(value).map_err(|e| Error::Api(e.to_string()))?)?;
    std::fs::rename(tmp, path)?;
    match std::fs::remove_file(old_state_file(drive, key)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connection_fixture() -> (tempfile::TempDir, Drive, secrets::MemoryStore) {
        let dir = tempfile::tempdir().expect("folder");
        let drive = Drive::init(dir.path()).expect("drive");
        let mut config = drive.config().expect("config");
        config.connections.push(Connection {
            provider: "github".into(),
            account: "me".into(),
            vault: "personal".into(),
            services: vec!["issues".into()],
            live: vec![],
            since: None,
            last_sync: None,
            recent_days: None,
        });
        drive.save_config(&config).expect("save");
        (dir, drive, secrets::MemoryStore::default())
    }

    #[tokio::test]
    async fn paused_accounts_do_not_read_credentials_or_sync_until_resumed() {
        let (_dir, drive, secrets) = connection_fixture();
        let syncer = Syncer::new(&drive, &secrets);
        assert!(!syncer.is_paused("github:me").expect("default"));
        syncer.set_paused("github:me", true).expect("pause");
        let reopened = Syncer::new(&drive, &secrets);
        assert!(reopened.is_paused("github:ME").expect("persisted"));
        let reports =
            reopened.sync_all(&|_| panic!("paused accounts cannot report sync progress")).await.expect("sync");
        assert!(reports.into_iter().all(|(_, report)| report.is_ok()));
        assert!(reopened.connection("github:me").expect("connection").last_sync.is_none());
        reopened.set_paused("github:me", false).expect("resume");
        assert!(matches!(reopened.sync_account("github:me", &|_| {}).await, Err(Error::Expired("GitHub"))));
    }

    #[test]
    fn moving_a_connection_keeps_its_choices_secrets_and_sync_cursor() {
        let (_dir, drive, secrets) = connection_fixture();
        drive.add_vault("Work").expect("vault");
        secrets.set("github:me", "test-token").expect("secret");
        let syncer = Syncer::new(&drive, &secrets);
        syncer.set_paused("github:me", true).expect("pause");
        let state = serde_json::json!({"since": "2026-01-01", "paths": {"42": "/personal/github/me/issues/42.md"}});
        save_state(&drive, "sync github personal me", &state).expect("cursor");
        syncer.move_vault("github:me", "work").expect("move");
        let c = syncer.connection("github:me").expect("connection");
        assert_eq!(c.vault, "work");
        assert_eq!(c.services, ["issues"]);
        assert!(syncer.is_paused("github:me").expect("paused"));
        // What a long sync checks as it goes is the same setting.
        assert!(crate::paused(&drive, "github", "ME"));
        assert_eq!(secrets.get("github:me").expect("secret").as_deref(), Some("test-token"));
        let moved: serde_json::Value = load_state(&drive, "sync github work me").expect("moved cursor");
        assert_eq!(moved["since"], "2026-01-01");
        assert_eq!(moved["paths"]["42"], "/work/github/me/issues/42.md");
        assert!(syncer.move_vault("github:me", "../elsewhere").is_err());
        assert_eq!(syncer.connection("github:me").expect("connection").vault, "work");
    }

    #[test]
    fn moving_spotify_keeps_old_plays_when_the_next_sync_adds_one() {
        use chrono::TimeZone;
        use savant_core::ingest::{doc::put_text, spotify};
        let (_dir, drive, secrets) = connection_fixture();
        drive.add_vault("Work").expect("vault");
        let mut config = drive.config().expect("config");
        config.connections[0].provider = "spotify".into();
        config.connections[0].services = vec!["listening".into()];
        drive.save_config(&config).expect("save");
        let at = chrono::Utc.with_ymd_and_hms(2026, 5, 12, 9, 0, 0).single().expect("date");
        let mut plays = spotify::plays_ledger("personal", "me");
        plays.add(at, "old", "Old play");
        let old = VPath::parse("/personal/spotify/me").expect("path");
        spotify::write_plays(&drive, &old, plays, &mut Report::default()).expect("write");
        let syncer = Syncer::new(&drive, &secrets);
        syncer.move_vault("spotify:me", "work").expect("move state");
        let new = VPath::parse("/work/spotify/me").expect("path");
        let mut plays = spotify::plays_ledger("work", "me");
        plays.add(at, "new", "New play");
        spotify::write_plays(&drive, &new, plays, &mut Report::default()).expect("next sync");
        let file = new.join("listening").expect("path").join("2026-05.md").expect("path");
        let text = std::fs::read_to_string(drive.os_path(&file)).expect("read");
        assert!(text.contains("Old play") && text.contains("New play"), "{text}");
        savant_core::removed::mark(&drive, &new).expect("delete");
        std::fs::remove_dir_all(drive.os_path(&new)).expect("remove");
        put_text(&drive, &file, "must not return", None, &mut Report::default()).expect("skip");
        assert!(!drive.os_path(&file).exists());
    }

    #[test]
    fn moving_chats_keeps_the_whole_conversation_on_the_next_sync() {
        use chrono::TimeZone;
        use savant_core::ingest::{linkedin, telegram};
        for provider in ["telegram", "linkedin"] {
            let (_dir, drive, secrets) = connection_fixture();
            drive.add_vault("Work").expect("vault");
            let mut config = drive.config().expect("config");
            config.connections[0].provider = provider.into();
            config.connections[0].services = vec![if provider == "telegram" { "chats" } else { "messages" }.into()];
            drive.save_config(&config).expect("save");
            let at = chrono::Utc.with_ymd_and_hms(2026, 5, 12, 9, 0, 0).single().expect("date");
            let file = |vault: &str, id: i64, text: &str| {
                if provider == "telegram" {
                    telegram::file_live(
                        &drive,
                        vault,
                        "me",
                        &telegram::LiveChat { id: 42, name: "Sarah", kind: "personal_chat" },
                        &[telegram::LiveMessage {
                            id,
                            at: at.with_timezone(&chrono::Local),
                            who: "Sarah".into(),
                            text: text.into(),
                            partial: false,
                        }],
                        &mut Report::default(),
                    )
                    .expect("file chat");
                } else {
                    linkedin::file_live(
                        &drive,
                        vault,
                        "me",
                        "Me",
                        vec![linkedin::LiveConversation {
                            id: "42".into(),
                            title: "Sarah".into(),
                            participants: vec!["Sarah".into()],
                            messages: vec![linkedin::LiveMessage { at, from: "Sarah".into(), text: text.into() }],
                        }],
                        &mut Report::default(),
                    )
                    .expect("file conversation");
                }
            };
            file("personal", 1, "Earlier message");
            Syncer::new(&drive, &secrets).move_vault(&format!("{provider}:me"), "work").expect("move state");
            file("work", 2, "Later message");
            let base =
                VPath::root().join("work").expect("path").join(provider).expect("path").join("me").expect("path");
            let contents: String = savant_core::tools::walk(&drive, &savant_core::Access::Owner, &base)
                .filter(|(_, _, m)| m.is_file())
                .map(|(_, os, _)| std::fs::read_to_string(os).expect("file"))
                .collect();
            assert!(
                contents.contains("Earlier message") && contents.contains("Later message"),
                "{provider}: {contents}"
            );
        }
    }

    #[test]
    fn moving_calendar_history_keeps_old_events_when_one_event_changes() {
        use chrono::TimeZone;
        use savant_core::ingest::calendar;
        let (_dir, drive, secrets) = connection_fixture();
        drive.add_vault("Work").expect("vault");
        let mut config = drive.config().expect("config");
        config.connections[0].provider = "google".into();
        config.connections[0].services = vec!["calendar".into()];
        drive.save_config(&config).expect("save");
        save_state(
            &drive,
            "sync calendar personal me",
            &serde_json::json!({"calendars": {"id": {"folder": "Work calendar"}}}),
        )
        .expect("cursor");
        let at = chrono::Utc.with_ymd_and_hms(2026, 5, 12, 9, 0, 0).single().expect("date");
        let mut history = calendar::history("personal", "me", "Work calendar");
        history.add(at, "old", "Earlier event");
        history
            .write(
                &drive,
                &VPath::parse("/personal/calendar/me/Work calendar").expect("path"),
                "Work calendar",
                "Calendar",
                &mut Report::default(),
            )
            .expect("write");
        Syncer::new(&drive, &secrets).move_vault("google:me", "work").expect("move state");
        let mut history = calendar::history("work", "me", "Work calendar");
        history.add(at, "new", "New event");
        let folder = VPath::parse("/work/calendar/me/Work calendar").expect("path");
        history.write(&drive, &folder, "Work calendar", "Calendar", &mut Report::default()).expect("next sync");
        let text = std::fs::read_to_string(drive.os_path(&folder.join("2026-05.md").expect("path"))).expect("read");
        assert!(text.contains("Earlier event") && text.contains("New event"), "{text}");
    }

    #[test]
    fn reconnecting_cannot_silently_switch_the_vault_of_existing_data() {
        let (_dir, drive, secrets) = connection_fixture();
        drive.add_vault("Work").expect("vault");
        let syncer = Syncer::new(&drive, &secrets);
        let mut c = syncer.connection("github:me").expect("connection");
        c.vault = "work".into();
        assert!(syncer.remember(c).is_err());
        assert_eq!(syncer.connection("github:me").expect("connection").vault, "personal");
    }

    #[test]
    fn tokens_only_go_to_addresses_under_the_api() {
        let api = "https://api.github.com";
        assert!(under_api(api, "https://api.github.com/user/repos?page=2"));
        assert!(under_api(api, "https://API.github.com:443/user"), "the same host and port, written differently");
        assert!(!under_api(api, "https://api.github.com.example.net/user"), "a longer host");
        assert!(!under_api(api, "https://api.github.com@example.net/user"), "a host hidden after a user name");
        assert!(!under_api(api, "http://api.github.com/user"), "another scheme");
        assert!(!under_api(api, "https://api.github.com:8443/user"), "another port");
        assert!(!under_api(api, "not a url"));
        let enterprise = "https://git.example.com/api/v3";
        assert!(under_api(enterprise, "https://git.example.com/api/v3/user"));
        assert!(under_api(enterprise, "https://git.example.com/api/v3"));
        assert!(!under_api(enterprise, "https://git.example.com/api/v3x/user"), "a path that only starts the same");
        assert!(!under_api(enterprise, "https://git.example.com/api/v3/../../uploads/x"), "a path that climbs out");
        assert!(!under_api(enterprise, "https://git.example.com/raw/file"));
    }

    #[test]
    fn names_that_clean_up_the_same_get_their_own_paths_and_keep_them() {
        let folder = VPath::parse("/personal/spotify/me/playlists").expect("path");
        let md = |title: &str| {
            let (folder, title) = (folder.clone(), title.to_owned());
            move |n: usize| Ok(savant_core::ingest::doc::md_path(&folder, &numbered(&title, n))?)
        };
        let mut paths = UniquePaths::new([]);
        let names = [("a", "Road/trip"), ("b", "Road:trip"), ("c", "road trip (2)"), ("d", "ROAD TRIP")];
        let got: Vec<String> =
            names.iter().map(|(id, title)| paths.path_for(id, md(title)).expect("path").to_string()).collect();
        assert_eq!(
            got,
            [
                "/personal/spotify/me/playlists/Road trip.md",
                "/personal/spotify/me/playlists/Road trip (2).md",
                "/personal/spotify/me/playlists/road trip (2) (2).md",
                "/personal/spotify/me/playlists/ROAD TRIP (3).md",
            ]
        );

        // Next time, in another order and with a new one: everyone keeps their path.
        let mut again = UniquePaths::new(paths.into_known());
        assert_eq!(again.path_for("d", md("ROAD TRIP")).expect("path").to_string(), got[3]);
        assert_eq!(again.path_for("b", md("Road:trip")).expect("path").to_string(), got[1]);
        assert_eq!(
            again.path_for("e", md("Road trip")).expect("path").to_string(),
            "/personal/spotify/me/playlists/Road trip (4).md"
        );

        // Dot files: ".env" and "env" clean up to the same name.
        let gist = VPath::parse("/work/github/octocat/gists/Config").expect("path");
        let file = |name: &str| {
            let (gist, name) = (gist.clone(), savant_core::ingest::safe_name(name));
            move |n: usize| Ok(gist.join(&numbered_file(&name, n))?)
        };
        let mut files = UniquePaths::new([]);
        assert_eq!(
            files.path_for(".env", file(".env")).expect("path").to_string(),
            "/work/github/octocat/gists/Config/env"
        );
        assert_eq!(
            files.path_for("env", file("env")).expect("path").to_string(),
            "/work/github/octocat/gists/Config/env (2)"
        );
        assert_eq!(numbered_file("backup.sh", 2), "backup (2).sh");
        let long = numbered(&"x".repeat(300), 2);
        assert!(long.ends_with("x (2)") && long.len() < 120, "{long}");
    }

    #[test]
    fn names_that_differ_only_outside_ascii_keep_separate_state() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        let (zoe, zoe_acute) = ("sync spotify personal Zoë", "sync spotify personal Zoé");
        assert_ne!(state_file(&drive, zoe), state_file(&drive, zoe_acute));
        save_state(&drive, zoe, &vec![1]).expect("save");
        save_state(&drive, zoe_acute, &vec![2]).expect("save");
        assert_eq!(load_state::<Vec<i32>>(&drive, zoe).expect("load"), [1]);
        assert_eq!(load_state::<Vec<i32>>(&drive, zoe_acute).expect("load"), [2]);
        let name = state_file(&drive, zoe).file_name().and_then(|n| n.to_str()).map(str::to_owned);
        assert!(name.as_deref().is_some_and(|n| n.starts_with("sync_spotify_personal_Zo_-")), "{name:?}");

        // State an older version saved is read, and moves to the new name when saved again.
        let key = "sync github work octocat";
        std::fs::write(old_state_file(&drive, key), "[7]").expect("write");
        assert_eq!(load_state::<Vec<i32>>(&drive, key).expect("load"), [7]);
        save_state(&drive, key, &vec![8]).expect("save");
        assert!(!old_state_file(&drive, key).exists());
        assert_eq!(load_state::<Vec<i32>>(&drive, key).expect("load"), [8]);
    }
}
