//! Every source Savant can bring in, how to get your data out of it, and where it's filed.
//!
//! Most connectors read the export a service gives you (a "Download your data" zip); some also
//! sync live after you sign in (`live`). Either way the data lands as plain files under
//! `/<vault>/<service>/<account>/…`, and importing again only adds or updates what changed.

use std::path::Path;

use serde::Serialize;

use crate::ingest::archive::Archive;
use crate::ingest::{self, Report};
use crate::{Drive, Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Ai,
    Email,
    Messages,
    Social,
    Media,
    Notes,
    Google,
    Files,
    Browsing,
    Money,
    Health,
    Shopping,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Connector {
    /// Used on the command line: `savant import <id> <export>`.
    pub id: &'static str,
    pub name: &'static str,
    pub category: Category,
    /// The folder it's filed under: `/<vault>/<service>/<account>/…`.
    pub service: &'static str,
    /// What comes in, in a few words.
    pub brings: &'static str,
    /// How to get your export, step by step.
    pub steps: &'static [&'static str],
    /// Where to start the export.
    pub url: Option<&'static str>,
    /// File types to pick (an unzipped folder works too).
    pub accepts: &'static [&'static str],
    /// The sign-in that syncs it live, when there is one ("google", "spotify"…).
    pub live: Option<&'static str>,
    pub default_vault: &'static str,
    /// For the summary: ("conversation", "conversations").
    pub unit: (&'static str, &'static str),
}

/// Where an import goes. Without an account name, the importer uses the one in the export when
/// it has one, or "me".
pub struct Target<'a> {
    pub vault: &'a str,
    pub account: Option<&'a str>,
}

impl Target<'_> {
    pub fn account(&self, found_in_export: Option<String>) -> String {
        let given = self.account.map(str::trim).filter(|a| !a.is_empty()).map(str::to_owned);
        given
            .or_else(|| found_in_export.map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()))
            .unwrap_or_else(|| "me".to_owned())
    }
}

pub const FOLDER: Connector = Connector {
    id: "folder",
    name: "A folder on this computer",
    category: Category::Files,
    service: "local",
    brings: "Documents, notes, PDFs, screenshots — any folder.",
    steps: &[
        "Choose any folder. Savant copies it in and can search inside PDFs and Office files. Add it again later to bring in what changed.",
    ],
    url: None,
    accepts: &[],
    live: None,
    default_vault: "personal",
    unit: ("file", "files"),
};

pub const GMAIL: Connector = Connector {
    id: "gmail",
    name: "Gmail",
    category: Category::Email,
    service: "gmail",
    brings: "Every email with its attachments and labels.",
    steps: &[
        "Sign in with Google under Connections to sync Gmail live, or:",
        "Go to takeout.google.com, choose only Mail, and download it.",
        "Pick the .mbox file. Add each Gmail account separately.",
    ],
    url: Some("https://takeout.google.com/"),
    accepts: &["mbox"],
    live: Some("google"),
    default_vault: "personal",
    unit: ("email", "emails"),
};

pub const CHATGPT: Connector = Connector {
    id: "chatgpt",
    name: "ChatGPT",
    category: Category::Ai,
    service: "chatgpt",
    brings: "Every conversation, voice chats included.",
    steps: &[
        "In ChatGPT open Settings → Data controls → Export data, and confirm.",
        "Download the .zip from the email it sends you, and pick it (or the folder it unzips to).",
        "Long histories come in parts (conversations-000.json, conversations-001.json…): pick the .zip or the whole folder so every part comes in.",
    ],
    url: Some("https://chatgpt.com/#settings/DataControls"),
    accepts: &["zip", "json"],
    live: None,
    default_vault: "personal",
    unit: ("conversation", "conversations"),
};

pub const CLAUDE: Connector = Connector {
    id: "claude",
    name: "Claude",
    category: Category::Ai,
    service: "claude",
    brings: "Every conversation with its artifacts, plus your projects and memory.",
    steps: &[
        "In Claude open Settings → Privacy → Export data.",
        "The email links to one .zip, or to several files (conversations-000.zip, projects-000.zip, memories-000.zip, light_metadata-000.zip and a manifest). Each link works once.",
        "Download them all into one folder and pick that folder, or pick the single .zip (or the folder it unzips to).",
    ],
    url: Some("https://claude.ai/settings/data-privacy-controls"),
    accepts: &["zip", "json"],
    live: None,
    default_vault: "personal",
    unit: ("conversation", "conversations"),
};

/// Everything, in the order it's shown.
pub fn all() -> Vec<&'static Connector> {
    vec![
        // AI
        &CHATGPT,
        &CLAUDE,
        &ingest::grok::INFO,
        &ingest::gemini::INFO,
        &ingest::deepseek::INFO,
        // Google
        &ingest::takeout::INFO,
        &GMAIL,
        &ingest::google_drive::INFO,
        &ingest::youtube::INFO,
        &ingest::keep::INFO,
        &ingest::google_tasks::INFO,
        &ingest::google_maps::INFO,
        &ingest::chrome::INFO,
        // Messages
        &ingest::whatsapp::INFO,
        &ingest::telegram::INFO,
        &ingest::slack::INFO,
        &ingest::discord::INFO,
        &ingest::mail::INFO,
        // Social
        &ingest::twitter::INFO,
        &ingest::instagram::INFO,
        &ingest::facebook::INFO,
        &ingest::linkedin::INFO,
        &ingest::reddit::INFO,
        &ingest::pinterest::INFO,
        // Music, video & books
        &ingest::spotify::INFO,
        &ingest::netflix::INFO,
        &ingest::kindle::INFO,
        &ingest::goodreads::INFO,
        &ingest::letterboxd::INFO,
        // Notes, calendars & contacts
        &ingest::notion::INFO,
        &ingest::evernote::INFO,
        &ingest::calendar::INFO,
        &ingest::contacts::INFO,
        &ingest::bookmarks::INFO,
        // Money
        &ingest::paypal::INFO,
        &ingest::venmo::INFO,
        &ingest::cashapp::INFO,
        &ingest::wise::INFO,
        &ingest::splitwise::INFO,
        &ingest::google_pay::INFO,
        // Health
        &ingest::apple_health::INFO,
        &ingest::strava::INFO,
        &ingest::samsung_health::INFO,
        &ingest::fitbit::INFO,
        // Orders
        &ingest::doordash::INFO,
        // Files
        &FOLDER,
    ]
}

pub fn find(id: &str) -> Option<&'static Connector> {
    let id = id.trim().to_ascii_lowercase();
    all().into_iter().find(|c| c.id == id)
}

/// Imports an export (the .zip, the folder it unzipped to, or a file from it) with a connector.
/// A folder on your computer goes through `ingest::folder::import_folder` instead.
pub fn import(drive: &Drive, id: &str, source: &Path, vault: &str, account: Option<&str>) -> Result<Report> {
    let connector = find(id).ok_or_else(|| Error::Import(format!("there's no connector called {id:?}")))?;
    if drive.config()?.vault(vault).is_none() {
        return Err(Error::UnknownVault(vault.to_owned()));
    }
    // Files already in the drive are read again first if an older Savant read them.
    let mut earlier = Report::default();
    ingest::refresh_texts(drive, &mut earlier)?;
    crate::photos::catch_up(drive, &mut earlier)?;
    let target = Target { vault, account };
    let mut report = match connector.id {
        "folder" => Err(Error::Import("a folder is copied with a destination: use import_folder".into())),
        "gmail" => ingest::mbox::import_gmail_mbox(drive, source, vault, &target.account(None)),
        other => {
            let archive = Archive::open(source)?;
            if archive.is_empty() {
                return Err(Error::Import(format!("{} has no files in it", source.display())));
            }
            let run = match other {
                "chatgpt" => ingest::chats::chatgpt::import,
                "claude" => ingest::chats::claude::import,
                "grok" => ingest::grok::import,
                "gemini" => ingest::gemini::import,
                "deepseek" => ingest::deepseek::import,
                "takeout" => ingest::takeout::import,
                "youtube" => ingest::youtube::import,
                "keep" => ingest::keep::import,
                "google-tasks" => ingest::google_tasks::import,
                "google-maps" => ingest::google_maps::import,
                "chrome" => ingest::chrome::import,
                "whatsapp" => ingest::whatsapp::import,
                "telegram" => ingest::telegram::import,
                "slack" => ingest::slack::import,
                "discord" => ingest::discord::import,
                "mail" => ingest::mail::import,
                "x" => ingest::twitter::import,
                "instagram" => ingest::instagram::import,
                "facebook" => ingest::facebook::import,
                "linkedin" => ingest::linkedin::import,
                "reddit" => ingest::reddit::import,
                "spotify" => ingest::spotify::import,
                "netflix" => ingest::netflix::import,
                "kindle" => ingest::kindle::import,
                "goodreads" => ingest::goodreads::import,
                "letterboxd" => ingest::letterboxd::import,
                "notion" => ingest::notion::import,
                "evernote" => ingest::evernote::import,
                "calendar" => ingest::calendar::import,
                "contacts" => ingest::contacts::import,
                "bookmarks" => ingest::bookmarks::import,
                "paypal" => ingest::paypal::import,
                "venmo" => ingest::venmo::import,
                "cash-app" => ingest::cashapp::import,
                "wise" => ingest::wise::import,
                "splitwise" => ingest::splitwise::import,
                "google-pay" => ingest::google_pay::import,
                "apple-health" => ingest::apple_health::import,
                "strava" => ingest::strava::import,
                "samsung-health" => ingest::samsung_health::import,
                "fitbit" => ingest::fitbit::import,
                "doordash" => ingest::doordash::import,
                "pinterest" => ingest::pinterest::import,
                "google-drive" => ingest::google_drive::import,
                _ => return Err(Error::Import(format!("{} can't be imported from a file", connector.name))),
            };
            run(drive, &archive, &target)
        }
    }?;
    report.info.extend(earlier.info);
    report.warnings.extend(earlier.warnings);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_connector_has_a_unique_id_and_a_way_in() {
        let mut ids = std::collections::HashSet::new();
        for c in all() {
            assert!(ids.insert(c.id), "{} twice", c.id);
            assert!(!c.steps.is_empty(), "{} has no steps", c.id);
            assert!(crate::vpath::VPath::root().join(c.service).is_ok(), "{} folder", c.id);
            assert!(matches!(c.default_vault, "personal" | "work" | "startup"), "{}", c.id);
        }
        assert_eq!(find(" YouTube ").map(|c| c.id), Some("youtube"));
    }

    #[test]
    fn the_account_comes_from_you_then_the_export_then_me() {
        let given = Target { vault: "personal", account: Some("alex@gmail.com") };
        assert_eq!(given.account(Some("other".into())), "alex@gmail.com");
        let blank = Target { vault: "personal", account: Some("  ") };
        assert_eq!(blank.account(Some("found".into())), "found");
        assert_eq!(Target { vault: "personal", account: None }.account(None), "me");
    }
}
