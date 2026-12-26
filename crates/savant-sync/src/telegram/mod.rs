//! Telegram live sync: sign in with your phone number on this computer, then your chats arrive in
//! the drive on their own, in the same documents Telegram Desktop's export makes:
//!
//! ```text
//! /personal/telegram/alexm/Sarah Chen/2026.md      a chat, one document per year
//! ```
//!
//! Savant signs in as you, the way Telegram Desktop does, with a Telegram app's api_id and
//! api_hash: built in, or your own from my.telegram.org (`savant telegram setup`). Telegram sends
//! a code to your Telegram app, and accounts with two-step verification also give their password.
//! Only the session key is kept, in the system keychain. Telegram lists the session as "Savant"
//! under Settings → Devices, where it can be ended at any time.
//!
//! Each chat remembers the newest message filed and how far back its history has been read. A run
//! only asks for what's new, chats with nothing new aren't asked at all, and a first sync that
//! stops part-way (a closed laptop, Telegram asking Savant to slow down) carries on where it left
//! off. Photos and files show where they were ("[photo]"): an export of the same account fills
//! them in later, as chats and messages have the same ids both ways.
//!
//! What comes in is chosen by kind: "chats" (one-to-one, bots, Saved Messages) and "groups"
//! (private groups) by default, like Telegram's own export; "channels" (channels and public
//! groups, often huge) only when asked for.

mod client;
#[cfg(test)]
mod tests;
mod text;

use std::collections::{BTreeMap, HashMap};
use std::future::Future;

use chrono::{Local, NaiveDate, TimeZone};
use savant_core::ingest::Report;
use savant_core::ingest::telegram::{LiveChat, LiveMessage, file_live};
use savant_core::{Config, Drive, TelegramApp};
use serde::{Deserialize, Serialize};

pub use client::{SignIn, Step};
pub(crate) use client::{Telegram, sign_out};
use text::{Incoming, quote, render};

use crate::{Error, ProgressFn, Result, load_state, reporter, save_state};

/// Messages asked for at once: the most Telegram gives in one go.
const PAGE: usize = 100;

/// The Telegram app this copy of Savant signs in with: the one in the settings, else the one it
/// was built with (`SAVANT_TELEGRAM_API_ID` and `SAVANT_TELEGRAM_API_HASH` at build time).
pub fn app(config: &Config) -> Result<TelegramApp> {
    if let Some(app) = &config.telegram {
        return Ok(app.clone());
    }
    let built_in = option_env!("SAVANT_TELEGRAM_API_ID")
        .and_then(|id| id.trim().parse().ok())
        .zip(option_env!("SAVANT_TELEGRAM_API_HASH"))
        .map(|(api_id, hash)| TelegramApp { api_id, api_hash: hash.trim().to_owned() });
    built_in.filter(|app| app.validate().is_ok()).ok_or(Error::NoTelegramApp)
}

/// A chat in your chat list.
#[derive(Debug, Clone)]
pub(crate) struct Chat {
    /// Telegram's id for it (the same one its export uses).
    pub id: i64,
    pub name: String,
    pub kind: Kind,
    /// Its newest message, when Telegram says: a chat whose newest message is filed already isn't
    /// asked for anything.
    pub top: Option<i32>,
    /// Where the source finds the chat again.
    pub handle: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Personal,
    Bot,
    Saved,
    PrivateGroup,
    PrivateSupergroup,
    PublicSupergroup,
    PrivateChannel,
    PublicChannel,
}

impl Kind {
    /// As Telegram's export names it (and the chat documents say).
    pub(crate) fn export_name(self) -> &'static str {
        match self {
            Kind::Personal => "personal_chat",
            Kind::Bot => "bot_chat",
            Kind::Saved => "saved_messages",
            Kind::PrivateGroup => "private_group",
            Kind::PrivateSupergroup => "private_supergroup",
            Kind::PublicSupergroup => "public_supergroup",
            Kind::PrivateChannel => "private_channel",
            Kind::PublicChannel => "public_channel",
        }
    }

    /// The connection service that brings it in: "chats", "groups" or "channels".
    pub(crate) fn service(self) -> &'static str {
        match self {
            Kind::Personal | Kind::Bot | Kind::Saved => "chats",
            Kind::PrivateGroup | Kind::PrivateSupergroup => "groups",
            Kind::PublicSupergroup | Kind::PrivateChannel | Kind::PublicChannel => "channels",
        }
    }
}

/// Where chats and messages come from: Telegram itself ([`Telegram`]), or a fake in tests.
pub(crate) trait Source: Sync {
    /// Every chat in the chat list, archived ones too.
    fn chats(&self) -> impl Future<Output = Result<Vec<Chat>>> + Send;
    /// Up to `limit` messages sent after message `after`, oldest first.
    fn newer(&self, chat: &Chat, after: i32, limit: usize) -> impl Future<Output = Result<Vec<Incoming>>> + Send;
    /// Up to `limit` messages sent before message `before` (0: the newest), newest first.
    fn older(&self, chat: &Chat, before: i32, limit: usize) -> impl Future<Output = Result<Vec<Incoming>>> + Send;
}

/// What's been filed of each chat (by its id), kept between runs.
#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    chats: BTreeMap<String, Progress>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Progress {
    /// The newest message filed (0: none yet).
    newest: i32,
    /// How far back the history has been read: the oldest message asked for (0: not started).
    oldest: i32,
    /// The whole history is in: back to the chat's first message, or to the connection's `since`.
    complete: bool,
}

/// What a sync run of one account asks for.
pub(crate) struct Run<'a> {
    pub drive: &'a Drive,
    pub vault: &'a str,
    pub account: &'a str,
    /// "chats", "groups", "channels".
    pub services: &'a [String],
    /// Only messages from this day on.
    pub since: Option<NaiveDate>,
    /// Read back at most this many messages of each chat's history this run (to try it out): the
    /// rest comes in on later runs.
    pub max_messages: Option<usize>,
}

/// Brings one account's chats up to date from `source`. Returns how each service asked for went,
/// in the order asked: a chat that fails is a warning in its service's report. Telegram asking
/// Savant to slow down ends the run early: what came in so far is kept, and the services with
/// chats still to go say so.
pub(crate) async fn sync<S: Source>(
    source: &S,
    run: &Run<'_>,
    progress: ProgressFn<'_>,
) -> Result<Vec<(String, Result<Report>)>> {
    let key = format!("sync telegram {} {}", run.vault, run.account);
    let mut state: State = load_state(run.drive, &key)?;
    let mut reports: Vec<(String, Report)> = run.services.iter().map(|s| (s.clone(), Report::default())).collect();
    let chats: Vec<Chat> =
        source.chats().await?.into_iter().filter(|c| run.services.iter().any(|s| s == c.kind.service())).collect();
    let report_progress = reporter(progress, run.account, "telegram");
    let cutoff = run.since.and_then(|d| Local.from_local_datetime(&d.and_hms_opt(0, 0, 0)?).earliest());
    // Telegram's wait, and the chats it left to go.
    let mut stopped: Option<(u64, &[Chat])> = None;
    for (done, chat) in chats.iter().enumerate() {
        report_progress(&chat.name, done, chats.len());
        let id = chat.id.to_string();
        let mut chat_progress = state.chats.get(&id).cloned().unwrap_or_default();
        let Some(report) = reports.iter_mut().find(|(s, _)| s == chat.kind.service()).map(|(_, r)| r) else {
            continue;
        };
        let mut budget = run.max_messages;
        let result =
            sync_chat(source, run, chat, &mut chat_progress, cutoff.map(|c| c.timestamp()), &mut budget, report).await;
        // Whatever came in is kept, even when the chat stopped part-way.
        state.chats.insert(id, chat_progress);
        save_state(run.drive, &key, &state)?;
        match result {
            Ok(()) => {}
            Err(e @ (Error::Expired(_) | Error::Drive(savant_core::Error::Closed))) => return Err(e),
            Err(Error::SlowDown(_, wait)) => {
                stopped = Some((wait, &chats[done..]));
                break;
            }
            Err(e) => report.warnings.push(format!("{}: {e}", chat.name)),
        }
    }
    report_progress("done", chats.len(), chats.len());
    Ok(reports
        .into_iter()
        .map(|(service, report)| match stopped {
            Some((wait, left)) if left.iter().any(|c| c.kind.service() == service) => {
                (service, Err(Error::SlowDown("Telegram", wait)))
            }
            _ => (service, Ok(report)),
        })
        .collect())
}

/// One chat: first what's new since last time, then on back through its history until all of it
/// is in (or the budget for this run is used up).
async fn sync_chat<S: Source>(
    source: &S,
    run: &Run<'_>,
    chat: &Chat,
    progress: &mut Progress,
    cutoff: Option<i64>,
    budget: &mut Option<usize>,
    report: &mut Report,
) -> Result<()> {
    let nothing_new = chat.top.is_some_and(|top| top <= progress.newest);
    if progress.complete && (nothing_new || progress.newest == 0 && chat.top.is_none()) {
        return Ok(());
    }
    let mut said: HashMap<i32, String> = HashMap::new();
    if progress.newest > 0 && !nothing_new {
        loop {
            let page = source.newer(chat, progress.newest, PAGE).await?;
            let Some(newest) = page.iter().map(|m| m.id).max().filter(|n| *n > progress.newest) else { break };
            file(run, chat, &page, &mut said, report)?;
            progress.newest = newest;
            if page.len() < PAGE {
                break;
            }
        }
    } else if progress.newest == 0 && progress.complete {
        // An empty chat that has messages now: read it from the start.
        progress.complete = false;
    }
    while !progress.complete {
        if budget.is_some_and(|left| left == 0) {
            break;
        }
        let page = source.older(chat, progress.oldest, PAGE).await?;
        let kept: Vec<Incoming> = page.iter().filter(|m| cutoff.is_none_or(|c| m.at >= c)).cloned().collect();
        // Oldest first, so replies can quote what they answer.
        let mut in_order = kept.clone();
        in_order.reverse();
        file(run, chat, &in_order, &mut said, report)?;
        if let Some(left) = budget.as_mut() {
            *left = left.saturating_sub(kept.len());
        }
        if let Some(top) = page.iter().map(|m| m.id).max() {
            progress.newest = progress.newest.max(top);
        }
        match page.iter().map(|m| m.id).min() {
            Some(bottom) if page.len() >= PAGE && kept.len() == page.len() && bottom > 1 => progress.oldest = bottom,
            _ => progress.complete = true,
        }
    }
    Ok(())
}

/// Files messages (oldest first) into the chat's documents.
fn file(
    run: &Run<'_>,
    chat: &Chat,
    messages: &[Incoming],
    said: &mut HashMap<i32, String>,
    report: &mut Report,
) -> Result<()> {
    let mut live = Vec::with_capacity(messages.len());
    for m in messages {
        let Some(at) = Local.timestamp_opt(m.at, 0).single() else { continue };
        let (who, text, partial) = render(m, said);
        if text.trim().is_empty() {
            continue;
        }
        said.insert(m.id, quote(&who, &text));
        live.push(LiveMessage { id: i64::from(m.id), at, who, text, partial });
    }
    let target = LiveChat { id: chat.id, name: &chat.name, kind: chat.kind.export_name() };
    Ok(file_live(run.drive, run.vault, run.account, &target, &live, report)?)
}
