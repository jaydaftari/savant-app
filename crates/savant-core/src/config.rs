//! The drive's settings file, `.savant/config.toml`: which vaults exist and, for each AI app,
//! which folders it may read (`allow`) and which it may never read (`deny`, which always wins).

use serde::{Deserialize, Serialize};

use crate::{Error, Result, VPath};

const HEADER: &str = "\
# Savant drive settings.
#
# [[vault]]  top-level folders of the drive: Personal to start with, plus any you add (Work, Startup…).
# retired_vaults  ids of vaults you deleted, never given to a new vault (so nothing left of an old
#            one can turn up in a new one).
# [[client]] an AI app that can use this drive through MCP. It sees only folders listed in
#            `allow`, minus anything under `deny`. Everything else does not exist for it.
#            `write`: vaults it may also add notes and files to, in folders it picks (it can never
#            change or delete anything). `notes`: one folder for that instead, set with the command.
#            `key_sha256`: the fingerprint of its key for `savant serve` (the key itself isn't kept).
#            Changes apply to the next request — no restart needed.
# [google]   the Google sign-in this copy of Savant uses for live sync (a 'Desktop app' OAuth client).
# [[connection]] an account that syncs on its own (sign-in tokens live in the system keychain, not here).
# [ai]       who writes answers in the app: Claude with your Anthropic API key, or ChatGPT with your
#            ChatGPT plan (Sign in with ChatGPT), and which model. Keys and sign-ins live in the keychain.
# [spotify]  the Spotify app (its Client ID) this copy of Savant signs in to Spotify with.
# [slack]    the Slack app (its Client ID, and secret) this copy of Savant signs in to Slack with.
# [telegram] the Telegram app (api_id and api_hash from my.telegram.org) this copy of Savant signs in
#            to Telegram with, when it wasn't built with one.
# [web]      enabled: whether AI apps on the web (Claude, ChatGPT) may reach this Savant while it's open.
# [storage] location: \"mac\" or \"cloud\" (an encrypted copy, with local files for search).
#           provider: \"stand-in\" or \"s3\". Keys live in the keychain.
# [features] feature toggles: switch a feature on, off or between its ways without a new build.
#            `savant features` lists them with their defaults and choices.

";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub reading: crate::whole_mac::Settings,
    #[serde(default, skip_serializing_if = "StorageSettings::is_default")]
    pub storage: StorageSettings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retired_vaults: Vec<String>,
    #[serde(default, rename = "vault")]
    pub vaults: Vec<VaultDef>,
    #[serde(default, rename = "client")]
    pub clients: Vec<ClientDef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub google: Option<GoogleApp>,
    #[serde(default, rename = "connection")]
    pub connections: Vec<Connection>,
    #[serde(default, rename = "link", skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spotify: Option<SpotifyApp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slack: Option<SlackApp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram: Option<TelegramApp>,
    /// Web access: whether AI apps on the web may reach this Savant while it's open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<WebSettings>,
    /// Feature toggles (see [`crate::features`]): name → value.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub features: std::collections::BTreeMap<String, String>,
}

/// Where the owner keeps the drive. The working files always stay on this computer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StorageSettings {
    #[serde(default)]
    pub location: StorageLocation,
    #[serde(default)]
    pub provider: StorageProvider,
    /// Stable bucket/keychain identity; created on the first cloud move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive_id: Option<String>,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub bucket: String,
    #[serde(default)]
    pub addressing: StorageAddressing,
}

impl StorageSettings {
    /// Nothing chosen yet: kept on this Mac, never moved (left out of the settings file).
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StorageLocation {
    #[default]
    Mac,
    Cloud,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StorageProvider {
    #[default]
    #[serde(rename = "stand-in")]
    StandIn,
    #[serde(rename = "s3")]
    S3,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StorageAddressing {
    #[default]
    Path,
    VirtualHost,
}

/// Web access: AI apps on the web (Claude, ChatGPT) reaching this Savant through a tunnel, which way
/// being the `web_access` feature. The ngrok token and each AI app's link live in the keychain.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WebSettings {
    /// Switched on: opened whenever Savant is open, until switched off.
    #[serde(default)]
    pub enabled: bool,
}

/// Answers inside the app. The API key and the ChatGPT sign-in live in the system keychain, not here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiSettings {
    /// The Claude model.
    pub model: String,
    #[serde(default, skip_serializing_if = "AiProvider::is_anthropic")]
    pub provider: AiProvider,
    /// The ChatGPT model (an id from OpenAI's list for the signed-in account) and its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_model_name: Option<String>,
    /// Optional catalog JSON address. No request is made when this is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatible_model: Option<String>,
    /// The model answered with the person's Claude plan, through Claude Code (a catalog id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_code_model: Option<String>,
    /// Named service addresses only. Keys live in the system keychain.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub endpoints: std::collections::BTreeMap<String, String>,
    /// Models the person added on a service themselves, beyond the catalog's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_models: Vec<CustomModel>,
}

/// A model the person added on one of their services: any id that service offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomModel {
    /// The service it is on: a built-in name, or one in `endpoints`.
    pub endpoint: String,
    /// The model's id on that service.
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// How much it reads at once, in tokens, when the service says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<usize>,
    /// Set when the service says the model can't call tools, so it can't search the drive.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_tools: bool,
}

impl AiSettings {
    pub fn claude(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            provider: AiProvider::Anthropic,
            chatgpt_model: None,
            chatgpt_model_name: None,
            catalog_url: None,
            compatible_model: None,
            claude_code_model: None,
            endpoints: Default::default(),
            custom_models: Vec::new(),
        }
    }
}

/// Who answers: Claude with an Anthropic API key, or ChatGPT with the person's ChatGPT plan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiProvider {
    #[default]
    Anthropic,
    Chatgpt,
    Compatible,
    /// The person's Claude plan, through their own Claude Code.
    ClaudeCode,
}

impl AiProvider {
    pub fn is_anthropic(&self) -> bool {
        *self == Self::Anthropic
    }
}

/// A Google Cloud OAuth client of type "Desktop app". Google treats its secret as not confidential
/// for installed apps; sign-in is protected by PKCE and a one-time loopback redirect instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GoogleApp {
    pub client_id: String,
    pub client_secret: String,
}

/// A Spotify app from developer.spotify.com, used with Authorization Code + PKCE: only its Client
/// ID is needed (there's no secret to keep).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpotifyApp {
    pub client_id: String,
}

/// A Slack app from api.slack.com/apps. Slack's MCP server only signs in apps it knows (one made
/// for your own workspace, or one from the Slack Marketplace), so Savant signs in with yours. The
/// secret is kept here like Google's (an installed app can't keep it secret anyway); with PKCE
/// turned on in the app it can be left out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlackApp {
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
}

impl SlackApp {
    /// Slack Client IDs are two numbers with a dot between: `1234567890.1234567890`.
    pub fn validate(&self) -> Result<()> {
        let numbers = self.client_id.split('.').collect::<Vec<_>>();
        if numbers.len() != 2 || numbers.iter().any(|n| n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit())) {
            return Err(Error::Config(format!(
                "the Slack Client ID looks like 1234567890.1234567890, not {:?}",
                self.client_id
            )));
        }
        if self.client_secret.as_deref().is_some_and(|s| s.is_empty() || s.chars().any(char::is_whitespace)) {
            return Err(Error::Config("the Slack Client Secret is one word of letters and digits".into()));
        }
        Ok(())
    }
}

/// A Telegram app from my.telegram.org (API development tools): Telegram signs in apps by their
/// `api_id` and `api_hash`. Like Google's secret, the hash can't be kept secret by an installed app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelegramApp {
    pub api_id: i32,
    pub api_hash: String,
}

impl TelegramApp {
    /// The api_id is a positive number; the api_hash is 32 hex digits.
    pub fn validate(&self) -> Result<()> {
        if self.api_id <= 0 {
            return Err(Error::Config(format!("the Telegram api_id is a positive number, not {}", self.api_id)));
        }
        if self.api_hash.len() != 32 || !self.api_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Config("the Telegram api_hash is 32 letters and digits (0-9, a-f)".into()));
        }
        Ok(())
    }
}

/// What each kind of connection can bring in.
pub const GOOGLE_SERVICES: &[&str] = &["gmail", "drive", "calendar", "contacts", "youtube"];
pub const SPOTIFY_SERVICES: &[&str] = &["listening", "library", "playlists", "top"];
/// GitHub's "code" is the code in your repos, searched with GitHub's code search (never copied).
pub const GITHUB_SERVICES: &[&str] = &["repos", "starred", "issues", "gists", "code"];
/// Notion and Slack are only ever read live, through their own MCP servers (Slack's terms don't
/// let other apps copy its messages).
pub const NOTION_SERVICES: &[&str] = &["pages"];
pub const SLACK_SERVICES: &[&str] = &["messages"];
/// Telegram: "chats" are one-to-one chats, bots and Saved Messages; "groups" private groups;
/// "channels" channels and public groups (often huge, so only when asked for).
pub const TELEGRAM_SERVICES: &[&str] = &["chats", "groups", "channels"];
/// What a new Telegram connection brings in: what Telegram's own export ticks by default.
pub const TELEGRAM_DEFAULT: &[&str] = &["chats", "groups"];
/// LinkedIn, read through LinkedIn's own site in the Savant app's LinkedIn window: "archive" is
/// LinkedIn's data export, brought in when it's ready; "messages" reads new messages live.
pub const LINKEDIN_SERVICES: &[&str] = &["archive", "messages"];
/// WhatsApp, read from WhatsApp for Mac on this computer (see `ingest::whatsapp_mac`): "chats"
/// are one-to-one chats, "groups" groups. There's no sign-in: nothing talks to WhatsApp.
/// "background" brings nothing in itself: with it, the app opens WhatsApp in the background when
/// it's closed, so WhatsApp keeps receiving messages for Savant to read.
pub const WHATSAPP_SERVICES: &[&str] = &["chats", "groups", "background"];
/// What a new WhatsApp connection brings in.
pub const WHATSAPP_DEFAULT: &[&str] = &["chats", "groups"];

/// Services that can be read live instead of copied: big, with a good search of their own.
pub const LIVE_CAPABLE: &[&str] = &["gmail", "drive", "pages", "messages", "code"];
/// Read live whatever the connection says (there's no copying them).
pub const ALWAYS_LIVE: &[&str] = &["pages", "messages", "code"];
/// A new Google connection reads these live and copies the rest (Calendar, Contacts and YouTube
/// lists are small, asked about often, and cheap to keep up to date).
pub const GOOGLE_LIVE_DEFAULT: &[&str] = &["gmail", "drive"];
/// With Gmail read live, the days of recent mail still copied. None: live means Gmail's own search
/// answers, and no email is downloaded. (A connection can still ask for some, e.g. `savant mode
/// --recent-days 30`.)
pub const RECENT_DAYS_DEFAULT: u32 = 0;

/// The services a provider ("google", "spotify", "github") offers, or `None` for an unknown one.
pub fn services_for(provider: &str) -> Option<&'static [&'static str]> {
    match provider {
        "google" => Some(GOOGLE_SERVICES),
        "spotify" => Some(SPOTIFY_SERVICES),
        "notion" => Some(NOTION_SERVICES),
        "slack" => Some(SLACK_SERVICES),
        "github" => Some(GITHUB_SERVICES),
        "telegram" => Some(TELEGRAM_SERVICES),
        "linkedin" => Some(LINKEDIN_SERVICES),
        "whatsapp" => Some(WHATSAPP_SERVICES),
        _ => None,
    }
}

/// An account that syncs on its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Connection {
    /// "google", "spotify", "github", "notion", "slack", "telegram" or "linkedin".
    pub provider: String,
    /// The account: an email address for Google, the Spotify name, the GitHub login. It's also the
    /// folder its files go in: `/<vault>/<service>/<account>`.
    pub account: String,
    pub vault: String,
    /// What comes in: see [`services_for`] (e.g. "gmail", "drive", "calendar").
    pub services: Vec<String>,
    /// Only email from this day on (YYYY-MM-DD), to keep the first sync small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync: Option<String>,
    /// Services read live from the account instead of copied (see `savant_core::live`): its
    /// own search and storage do the work, and nothing of it is kept on disk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub live: Vec<String>,
    /// With Gmail read live: the days of recent mail still copied, if any (see
    /// [`RECENT_DAYS_DEFAULT`]). Zero copies none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_days: Option<u32>,
}

impl Connection {
    /// Whether `service` is read live rather than copied.
    pub fn is_live(&self, service: &str) -> bool {
        ALWAYS_LIVE.contains(&service) || self.live.iter().any(|s| s == service)
    }
}

/// A folder or browser on this computer, read where it is instead of copied into the drive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub kind: LinkKind,
    pub vault: String,
    /// The name it shows up under: `/<vault>/local/<name>` for a folder, `/<vault>/<browser>/<name>`
    /// for a browser's history and bookmarks.
    pub name: String,
    /// The folder, or for a browser its profile folder (empty for the usual one).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// For a browser: "chrome", "arc", "brave", "edge" or "safari".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkKind {
    Folder,
    Browser,
}

/// Browsers whose history and bookmarks can be read in place.
pub const BROWSERS: &[&str] = &["chrome", "arc", "brave", "edge", "safari"];

impl Link {
    /// Where it shows up in the drive.
    pub fn mount_path(&self) -> Result<VPath> {
        let service = match self.kind {
            LinkKind::Folder => "local",
            LinkKind::Browser => self.browser.as_deref().unwrap_or("browser"),
        };
        VPath::root().join(&self.vault)?.join(service)?.join(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub id: String,
    pub name: String,
    /// Kept out of everyday searches unless asked for.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub isolated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClientDef {
    /// Saved by the owner when revoking access; never consulted by AI tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_allow: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revoked_deny: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revoked_write: Vec<String>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
    /// One folder this app may add notes to (see [`crate::notes`]), set with `savant client notes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Vaults this app may add notes and files to, in folders it picks: "read and write" in the
    /// app. Each is also in `allow`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write: Vec<String>,
    /// SHA-256 (hex) of the key this app uses to reach `savant serve` over the network. The key
    /// itself is shown once and never kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_sha256: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        let vault = |id: &str, name: &str, isolated| VaultDef {
            id: id.to_owned(),
            name: name.to_owned(),
            isolated,
            icon: None,
            description: String::new(),
        };
        Self {
            version: 1,
            reading: Default::default(),
            storage: StorageSettings::default(),
            retired_vaults: Vec::new(),
            // One to start with; people add the others they want (Work, Startup…).
            vaults: vec![vault("personal", "Personal", false)],
            clients: Vec::new(),
            google: None,
            connections: Vec::new(),
            links: Vec::new(),
            ai: None,
            spotify: None,
            slack: None,
            telegram: None,
            web: None,
            features: Default::default(),
        }
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let config: Self = toml::from_str(text).map_err(|e| Error::Config(e.to_string()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn to_toml(&self) -> Result<String> {
        let body = toml::to_string_pretty(self).map_err(|e| Error::Config(e.to_string()))?;
        Ok(format!("{HEADER}{body}"))
    }

    pub fn validate(&self) -> Result<()> {
        for pattern in &self.reading.exclusions {
            crate::tools::compile_glob(pattern)?;
        }
        if self.version != 1 {
            return Err(Error::Config(format!("unsupported version {}", self.version)));
        }
        if self
            .storage
            .drive_id
            .as_deref()
            .is_some_and(|id| id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(Error::Config("the cloud drive id must be 32 hex digits".into()));
        }
        let mut seen = std::collections::HashSet::new();
        for vault in &self.vaults {
            let path = VPath::parse(&vault.id)?;
            if path.parts().len() != 1 || !seen.insert(vault.id.as_str()) {
                return Err(Error::Config(format!("vault id {:?} must be a unique single name", vault.id)));
            }
        }
        let mut seen = std::collections::HashSet::new();
        for client in &self.clients {
            if !is_valid_client_id(&client.id) || !seen.insert(client.id.as_str()) {
                return Err(Error::Config(format!(
                    "AI app id {:?} must be unique and use only a-z, 0-9, - and _",
                    client.id
                )));
            }
            for path in client.allow.iter().chain(&client.deny) {
                VPath::parse(path)?;
            }
            for place in client.notes.iter().chain(&client.write) {
                let folder = VPath::parse(place)?;
                if folder.is_root() || self.vault(&folder.parts()[0]).is_none() {
                    return Err(Error::Config(format!(
                        "{} can add notes inside a vault, like /personal/notes, not {place:?}",
                        client.name
                    )));
                }
            }
            if client.key_sha256.as_deref().is_some_and(|k| k.len() != 64 || !k.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err(Error::Config(format!("{}'s key fingerprint isn't a SHA-256", client.name)));
            }
        }
        let mut seen = std::collections::HashSet::new();
        for c in &self.connections {
            let (Some(known), Some(_)) = (services_for(&c.provider), self.vault(&c.vault)) else {
                return Err(Error::Config(format!(
                    "connection {:?} needs provider \"google\", \"spotify\", \"github\", \"notion\", \"slack\", \"telegram\" or \"linkedin\" and an existing vault",
                    c.account
                )));
            };
            if c.services.is_empty() || c.services.iter().any(|s| !known.contains(&s.as_str())) {
                return Err(Error::Config(format!(
                    "connection {:?}: {} services are {}",
                    c.account,
                    c.provider,
                    known.join(", ")
                )));
            }
            if !seen.insert(c.key().to_lowercase()) {
                return Err(Error::Config(format!("{} is listed twice", c.key())));
            }
            if c.since.as_deref().is_some_and(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").is_err()) {
                return Err(Error::Config(format!("connection {:?}: since looks like 2026-01-31", c.account)));
            }
            if c.live.iter().any(|s| !c.services.contains(s) || !LIVE_CAPABLE.contains(&s.as_str())) {
                return Err(Error::Config(format!(
                    "connection {:?}: only {} can be read live, and only when synced",
                    c.account,
                    LIVE_CAPABLE.join(", ")
                )));
            }
        }
        if let Some(slack) = &self.slack {
            slack.validate()?;
        }
        if let Some(telegram) = &self.telegram {
            telegram.validate()?;
        }
        let mut seen = std::collections::HashSet::new();
        for link in &self.links {
            if self.vault(&link.vault).is_none() {
                return Err(Error::UnknownVault(link.vault.clone()));
            }
            let at = link.mount_path()?;
            if at.parts().len() != 3 || !seen.insert(crate::vpath::fold(&at.to_string())) {
                return Err(Error::Config(format!("{at} is linked twice")));
            }
            match link.kind {
                LinkKind::Folder if link.path.trim().is_empty() => {
                    return Err(Error::Config(format!("{at}: which folder?")));
                }
                LinkKind::Browser if !link.browser.as_deref().is_some_and(|b| BROWSERS.contains(&b)) => {
                    return Err(Error::Config(format!("{at}: the browser is one of {}", BROWSERS.join(", "))));
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn vault(&self, id: &str) -> Option<&VaultDef> {
        self.vaults.iter().find(|v| v.id == id)
    }

    /// The vault to file something in when none is chosen: `preferred` (a connector's usual one,
    /// e.g. "work" for Slack) when the drive has it, else the first.
    pub fn default_vault<'a>(&'a self, preferred: &'a str) -> Option<&'a str> {
        // Never the persona: it holds who the owner is, not their data.
        self.vault(preferred)
            .filter(|v| v.id != crate::persona::ID)
            .or(self.vaults.iter().find(|v| v.id != crate::persona::ID))
            .map(|v| v.id.as_str())
    }

    /// Adds a vault called `name` and returns it. Its id — its folder's name — comes from the name
    /// ("Side projects" → "side-projects"), and is never one a vault has had before.
    pub fn add_vault(&mut self, name: &str) -> Result<VaultDef> {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
            return Err(Error::Config("a vault needs a name of up to 40 characters".into()));
        }
        if self.vaults.iter().any(|v| crate::vpath::fold(&v.name) == crate::vpath::fold(&name)) {
            return Err(Error::Config(format!("there's already a vault called {name}")));
        }
        let mut slug = String::new();
        for c in name.chars().flat_map(char::to_lowercase) {
            if c.is_alphanumeric() {
                slug.push(c);
            } else if !slug.is_empty() && !slug.ends_with('-') {
                slug.push('-');
            }
        }
        let slug = slug.trim_end_matches('-');
        let slug = if slug.is_empty() { "vault".to_owned() } else { crate::naming::sanitize(slug, 40) };
        let taken = |id: &str| {
            let id = crate::vpath::fold(id);
            self.vaults.iter().map(|v| &v.id).chain(&self.retired_vaults).any(|t| crate::vpath::fold(t) == id)
        };
        let id = (1..)
            .map(|n| if n == 1 { slug.clone() } else { format!("{slug}-{n}") })
            .find(|id| !taken(id))
            .unwrap_or(slug);
        VPath::parse(&id)?;
        let vault = VaultDef { id, name, isolated: false, icon: None, description: String::new() };
        self.vaults.push(vault.clone());
        Ok(vault)
    }

    /// Takes a vault out of the settings, with every AI app's access to it. Its accounts must be
    /// disconnected first (their sign-ins are in the keychain), and one vault always stays.
    pub fn remove_vault(&mut self, id: &str) -> Result<VaultDef> {
        let at = self.vaults.iter().position(|v| v.id == id).ok_or_else(|| Error::UnknownVault(id.to_owned()))?;
        if self.vaults.len() == 1 {
            return Err(Error::Config("a drive keeps at least one vault".into()));
        }
        if let Some(c) = self.connections.iter().find(|c| c.vault == id) {
            return Err(Error::Config(format!(
                "{} ({}) still syncs into this vault: disconnect it first",
                c.account, c.provider
            )));
        }
        let top = VPath::root().join(id)?;
        let outside = |path: &String| VPath::parse(path).map_or(true, |p| !p.starts_with_folded(&top));
        for client in &mut self.clients {
            client.allow.retain(outside);
            client.deny.retain(outside);
            client.write.retain(outside);
            client.revoked_write.retain(outside);
            client.notes = client.notes.take().filter(outside);
            client.revoked_notes = client.revoked_notes.take().filter(outside);
        }
        self.links.retain(|link| link.vault != id);
        if !self.retired_vaults.iter().any(|r| r == id) {
            self.retired_vaults.push(id.to_owned());
        }
        Ok(self.vaults.remove(at))
    }

    pub fn client(&self, id: &str) -> Option<&ClientDef> {
        self.clients.iter().find(|c| c.id == id)
    }

    pub fn client_mut(&mut self, id: &str) -> Option<&mut ClientDef> {
        self.clients.iter_mut().find(|c| c.id == id)
    }

    pub fn connection(&self, account: &str) -> Option<&Connection> {
        self.connections.iter().find(|c| c.account.eq_ignore_ascii_case(account))
    }

    pub fn connection_mut(&mut self, account: &str) -> Option<&mut Connection> {
        self.connections.iter_mut().find(|c| c.account.eq_ignore_ascii_case(account))
    }

    /// The connection for this provider and account (the same name can be connected to several).
    pub fn connection_for(&self, provider: &str, account: &str) -> Option<&Connection> {
        self.connections.iter().find(|c| c.provider == provider && c.account.eq_ignore_ascii_case(account))
    }

    pub fn connection_for_mut(&mut self, provider: &str, account: &str) -> Option<&mut Connection> {
        self.connections.iter_mut().find(|c| c.provider == provider && c.account.eq_ignore_ascii_case(account))
    }
}

impl Connection {
    /// Names this connection uniquely: `provider:account`, e.g. "spotify:alex".
    pub fn key(&self) -> String {
        format!("{}:{}", self.provider, self.account)
    }
}

pub fn is_valid_client_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_ai_settings_keep_working_with_optional_service_settings() {
        let mut config = Config::parse("version = 1\n[ai]\nmodel = 'claude-opus-5-5'\n").expect("old config");
        let ai = config.ai.as_mut().expect("ai");
        assert!(ai.endpoints.is_empty());
        assert!(ai.catalog_url.is_none());
        ai.provider = AiProvider::Compatible;
        ai.compatible_model = Some("ollama:qwen3:8b".into());
        ai.endpoints.insert("ollama".into(), "http://127.0.0.1:11434/v1".into());
        ai.catalog_url = Some("https://catalog.example/models.json".into());
        let encoded = config.to_toml().expect("encode");
        assert_eq!(Config::parse(&encoded).expect("round trip"), config);
    }

    #[test]
    fn default_settings_round_trip_through_the_file_format() {
        let config = Config::default();
        let text = config.to_toml().expect("serialises");
        assert!(text.starts_with("# Savant drive settings."));
        assert_eq!(Config::parse(&text).expect("parses"), config);
    }

    #[test]
    fn allow_lists_cannot_point_outside_the_drive() {
        let mut config = Config::default();
        config.clients.push(ClientDef {
            id: "claude-desktop".into(),
            name: "Claude Desktop".into(),
            allow: vec!["/startup/../..".into()],
            deny: vec![],
            ..Default::default()
        });
        assert!(config.validate().is_err());
    }

    #[test]
    fn connections_and_google_sign_in_round_trip() {
        let mut config = Config {
            google: Some(GoogleApp { client_id: "id.apps.googleusercontent.com".into(), client_secret: "s".into() }),
            ..Default::default()
        };
        config.connections.push(Connection {
            provider: "google".into(),
            account: "alex@gmail.com".into(),
            vault: "personal".into(),
            services: vec!["gmail".into(), "drive".into()],
            since: Some("2025-01-01".into()),
            last_sync: None,
            live: Vec::new(),
            recent_days: None,
        });
        let text = config.to_toml().expect("serialises");
        assert_eq!(Config::parse(&text).expect("parses"), config);
        assert!(config.connection("Alex@Gmail.com").is_some());
    }

    #[test]
    fn a_connection_must_name_a_real_vault_and_known_services() {
        let mut config = Config::default();
        config.connections.push(Connection {
            provider: "google".into(),
            account: "alex@gmail.com".into(),
            vault: "nope".into(),
            services: vec!["gmail".into()],
            since: None,
            last_sync: None,
            live: Vec::new(),
            recent_days: None,
        });
        assert!(config.validate().is_err());
        config.connections[0].vault = "personal".into();
        config.connections[0].services = vec!["photos".into()];
        assert!(config.validate().is_err());
        // Each provider has its own services.
        config.connections[0].services = vec!["calendar".into(), "contacts".into(), "youtube".into()];
        assert!(config.validate().is_ok());
        config.connections[0].provider = "spotify".into();
        assert!(config.validate().is_err());
        config.connections[0].services = vec!["listening".into(), "top".into()];
        assert!(config.validate().is_ok());
        config.connections[0].provider = "dropbox".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn the_same_name_can_be_connected_to_google_and_spotify() {
        let connection = |provider: &str, services: &[&str]| Connection {
            provider: provider.into(),
            account: "alex@gmail.com".into(),
            vault: "personal".into(),
            services: services.iter().map(|s| (*s).to_owned()).collect(),
            since: None,
            last_sync: None,
            live: Vec::new(),
            recent_days: None,
        };
        let mut config = Config {
            spotify: Some(SpotifyApp { client_id: "abc123".into() }),
            ai: Some(AiSettings::claude("claude-opus-5-5")),
            ..Default::default()
        };
        config.connections.push(connection("google", &["gmail"]));
        config.connections.push(connection("spotify", &["listening"]));
        config.connections.push(connection("github", &["repos", "gists"]));
        let text = config.to_toml().expect("serialises");
        assert_eq!(Config::parse(&text).expect("parses"), config);
        assert_eq!(
            config.connection_for("spotify", "Alex@Gmail.com").map(Connection::key).as_deref(),
            Some("spotify:alex@gmail.com")
        );
        config.connections.push(connection("google", &["drive"]));
        assert!(config.validate().is_err(), "the same provider and account twice");
    }

    #[test]
    fn a_slack_app_round_trips_and_its_client_id_is_checked() {
        let mut config = Config {
            slack: Some(SlackApp { client_id: "1234567890.987654321".into(), client_secret: Some("abc123".into()) }),
            ..Default::default()
        };
        let text = config.to_toml().expect("serialises");
        assert_eq!(Config::parse(&text).expect("parses"), config);
        config.slack = Some(SlackApp { client_id: "1234567890.987654321".into(), client_secret: None });
        assert!(config.validate().is_ok(), "the secret can be left out (PKCE)");
        config.slack = Some(SlackApp { client_id: "not an id".into(), client_secret: None });
        assert!(config.validate().is_err());
        config.slack = Some(SlackApp { client_id: "1.2".into(), client_secret: Some(" ".into()) });
        assert!(config.validate().is_err());
    }

    #[test]
    fn app_ids_are_simple_slugs() {
        assert!(is_valid_client_id("claude-desktop"));
        assert!(!is_valid_client_id("Claude Desktop"));
        assert!(!is_valid_client_id(""));
    }
}
