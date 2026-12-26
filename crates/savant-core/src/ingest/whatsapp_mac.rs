//! WhatsApp, read from WhatsApp for Mac on this computer, so chats come in on their own instead of
//! one export at a time:
//!
//! ```text
//! /personal/whatsapp/me/Sarah Chen/2026.md          the same documents an export makes
//! ```
//!
//! WhatsApp for Mac keeps every chat it shows in a database in its own folder
//! (`~/Library/Group Containers/group.net.whatsapp.WhatsApp.shared/ChatStorage.sqlite`). Each read
//! works on a copy of it in the temporary folder, deleted right after: WhatsApp's own files are
//! never opened for writing, and nothing here talks to WhatsApp's servers.
//!
//! What it has is what the phone gave it when the two were linked (about a year back) and
//! everything since, as long as WhatsApp for Mac is opened now and then. Older messages come from
//! an export of the chat ([`super::whatsapp`]), filed in the same folder: over the stretch an
//! export covers its messages are the ones kept, and this fills in around it. Photos and files
//! aren't copied: a message says there was one, with its caption.
//!
//! Left out: status updates, channels and broadcast lists, chats hidden or deleted in WhatsApp,
//! WhatsApp's own notices ("Sarah added Alex") and calls. A message deleted for everyone says so
//! and no more.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{Local, TimeZone};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::ingest::doc::{link, one_line};
use crate::ingest::whatsapp::{ChatLog, INFO, LOCAL_ID, free_folder};
use crate::ingest::{Report, source_folder};
use crate::links::TempCopy;
use crate::state::{ItemState, SourceState};
use crate::{Drive, Error, Result, VPath, naming};

/// Seconds from 1970 to 2001, where WhatsApp's clock starts on a Mac.
const APPLE_EPOCH: i64 = 978_307_200;
/// Messages this recent are read again each time, so one edited or deleted since shows as it is now.
const READ_AGAIN: i64 = 3 * 24 * 3600;
/// How a chat's place is remembered by who it's with, so it stays in its folder when the contact
/// is renamed. In capitals: a chat's own id (its name, lowercased) can never be this.
const BY_ADDRESS: &str = "ON-THIS-COMPUTER ";
/// Who a message is from when WhatsApp doesn't say.
const UNKNOWN: &str = "Unknown";
/// The account chats are filed under: the one an export of a chat uses when none is named, so
/// both land in the same folders.
pub const ACCOUNT: &str = "me";

/// Where WhatsApp for Mac keeps its chats, whether or not it's installed. `None` on other systems.
pub fn folder() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    Some(std::env::home_dir()?.join("Library/Group Containers/group.net.whatsapp.WhatsApp.shared"))
}

/// What WhatsApp on this computer has to bring in.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Found {
    pub chats: usize,
    pub messages: usize,
    /// When its newest message was sent: old when WhatsApp hasn't been opened for a while.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newest: Option<String>,
}

/// What one read brought in.
#[derive(Debug, Default)]
pub struct Synced {
    pub report: Report,
    /// Chats with something new.
    pub chats: usize,
    /// Messages read (new ones, and recent ones read again).
    pub messages: usize,
}

/// Looks at what WhatsApp in `folder` has: `None` when it isn't installed there, or was never
/// opened and linked to a phone.
pub fn look(folder: &Path) -> Result<Option<Found>> {
    let Some(store) = Store::open(folder)? else { return Ok(None) };
    let chats = store.chats(&["chats".to_owned(), "groups".to_owned()]).map_err(unknown)?;
    let count = || -> rusqlite::Result<(Found, Option<f64>)> {
        let mut found = Found::default();
        let mut newest: Option<f64> = None;
        let mut counts = store.db.prepare(
            "SELECT ZCHATSESSION, COUNT(*), MAX(ZMESSAGEDATE) FROM ZWAMESSAGE \
             WHERE ZMESSAGEDATE IS NOT NULL AND ZCHATSESSION IS NOT NULL GROUP BY 1",
        )?;
        let rows =
            counts.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, f64>(2)?)))?;
        for row in rows {
            let (chat, messages, last) = row?;
            if chats.contains_key(&chat) {
                found.chats += 1;
                found.messages += usize::try_from(messages).unwrap_or_default();
                newest = Some(newest.map_or(last, |n| n.max(last)));
            }
        }
        Ok((found, newest))
    };
    let (mut found, newest) = count().map_err(unknown)?;
    found.newest = newest
        .and_then(|at| Local.timestamp_opt(at as i64 + APPLE_EPOCH, 0).single())
        .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, false));
    Ok(Some(found))
}

/// Brings in what WhatsApp in `folder` has that isn't in the drive yet, filed under
/// `/<vault>/whatsapp/<account>`. `services` are "chats" (one-to-one) and "groups". `on_chat` is
/// told each chat as it's filed, and how many there are.
pub fn sync(
    drive: &Drive,
    vault: &str,
    account: &str,
    services: &[String],
    folder: &Path,
    on_chat: &mut dyn FnMut(usize, usize),
) -> Result<Synced> {
    let base = source_folder(drive, vault, INFO.service, account)?;
    let key = format!("whatsapp {vault} {account}");
    let cursor_file = drive
        .state_dir()
        .join(format!("{}.json", naming::sanitize(&format!("whatsapp-on-this-computer {vault} {account}"), 150)));
    let mut cursor: Cursor = std::fs::read_to_string(&cursor_file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    // WhatsApp hasn't written anything since the last read: nothing to copy or look through.
    let chosen =
        services.iter().filter(|s| ["chats", "groups"].contains(&s.as_str())).cloned().collect::<Vec<_>>().join(",");
    let stamp = stamp(folder);
    if cursor.stamp == stamp && cursor.services == chosen {
        return Ok(Synced::default());
    }
    // Chats left out before (groups, say) are read from the start once they're asked for.
    if cursor.services != chosen {
        cursor.last = 0;
    }
    let Some(store) = Store::open(folder)? else {
        return Err(Error::Live(NOT_INSTALLED.into()));
    };
    let chats = store.chats(services).map_err(unknown)?;
    let mut state = SourceState::load(drive, &key)?;
    let mut synced = Synced::default();
    let recent = (Local::now().timestamp() - READ_AGAIN - APPLE_EPOCH) as f64;
    let (by_chat, last) = store.messages(cursor.last, recent, &chats).map_err(unknown)?;
    let total = by_chat.len();
    for (done, (chat, rows)) in by_chat.into_iter().enumerate() {
        on_chat(done, total);
        let Some(chat) = chats.get(&chat) else { continue };
        let name = crate::vpath::nfc(&chat.name);
        let (folder, id) = place(drive, &base, &key, &mut state, chat)?;
        let mut log = ChatLog::new(format!("{key} {id}")).for_this_computer();
        let mut filed = 0;
        for row in &rows {
            let Some(at) = Local.timestamp_opt(row.at as i64 + APPLE_EPOCH, 0).single() else { continue };
            let Some(text) = shown(row) else { continue };
            let who = if row.mine {
                store.me.clone()
            } else if chat.group {
                row.member.as_deref().map_or_else(|| UNKNOWN.to_owned(), |address| store.names.of(address))
            } else {
                name.clone()
            };
            let id = match row.id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
                Some(id) => format!("{LOCAL_ID}{id}"),
                None => format!("{LOCAL_ID}row-{}", row.number),
            };
            log.add(at, u64::try_from(row.number).unwrap_or_default(), id, &one_line(&who), text);
            filed += 1;
        }
        if filed == 0 {
            continue;
        }
        let before = (synced.report.added, synced.report.updated);
        let kind = if chat.group { "group" } else { "chat" };
        match log.write(drive, &folder, &name, INFO.name, Some(kind), &mut synced.report) {
            Err(Error::Closed) => return Err(Error::Closed),
            Err(e) => synced.report.warnings.push(format!("{name}: {e}")),
            Ok(()) => {}
        }
        synced.messages += filed;
        if before != (synced.report.added, synced.report.updated) {
            synced.chats += 1;
        }
    }
    on_chat(total, total);
    state.save(drive, &key)?;
    cursor = Cursor { last, stamp, services: chosen };
    drive.ensure_open()?;
    let json = serde_json::to_vec(&cursor).map_err(|e| Error::Import(e.to_string()))?;
    crate::drive::write_atomic(&cursor_file, &json)?;
    Ok(synced)
}

pub const NOT_INSTALLED: &str =
    "WhatsApp for Mac isn't set up on this computer: install it, open it and link it to your phone, then try again";
pub const NO_ACCESS: &str = "Savant isn't allowed to read WhatsApp's chats: allow it when your Mac asks, or give Savant Full Disk Access (System Settings → Privacy & Security → Full Disk Access)";

/// How far the last read got, and what WhatsApp's database looked like then.
#[derive(Default, Serialize, Deserialize)]
struct Cursor {
    /// The newest message read, by the number WhatsApp gave it as it came in.
    #[serde(default)]
    last: i64,
    #[serde(default)]
    stamp: String,
    /// What was asked for then ("chats,groups").
    #[serde(default)]
    services: String,
}

/// WhatsApp changed how it keeps its chats.
fn unknown(e: rusqlite::Error) -> Error {
    Error::Live(format!("WhatsApp keeps its chats in a way this version of Savant can't read yet: {e}"))
}

/// The database's size and time, and its journal's: they change when WhatsApp writes anything.
pub fn stamp(folder: &Path) -> String {
    ["ChatStorage.sqlite", "ChatStorage.sqlite-wal"]
        .iter()
        .map(|file| match std::fs::metadata(folder.join(file)) {
            Ok(meta) => {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |since| since.as_nanos());
                format!("{}@{modified}", meta.len())
            }
            Err(_) => "-".to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Each chat's messages together, by WhatsApp's number for the chat.
type ByChat = Vec<(i64, Vec<Row>)>;

/// A message as WhatsApp keeps it.
struct Row {
    /// The number WhatsApp gave it as it came in: later messages have higher ones.
    number: i64,
    chat: i64,
    /// 0 text, 1 photo, 2 video, 3 voice message, 4 contact, 5 location, 6 a notice, 7 a link,
    /// 8 a file, 10 a call, 11 a GIF, 14 deleted for everyone, 15 a sticker, 46 a poll.
    kind: i64,
    mine: bool,
    /// Seconds since 2001.
    at: f64,
    id: Option<String>,
    text: Option<String>,
    /// In a group: who sent it, as WhatsApp addresses them.
    member: Option<String>,
    /// A photo's or video's caption, or a file's name.
    title: Option<String>,
    card: Option<String>,
    latitude: Option<f64>,
    longitude: Option<f64>,
}

/// The message as Markdown, or `None` for what isn't one (a notice, a call) or has nothing to say.
fn shown(row: &Row) -> Option<String> {
    let clean = |text: &Option<String>| {
        let text: String =
            text.as_deref().unwrap_or_default().chars().filter(|c| !matches!(c, '\u{200e}' | '\u{200f}')).collect();
        Some(text.trim().to_owned()).filter(|t| !t.is_empty())
    };
    let (text, title) = (clean(&row.text), clean(&row.title));
    let with = |what: &str, more: Option<String>| match more {
        Some(more) => Some(format!("_{what}_\n{more}")),
        None => Some(format!("_{what}_")),
    };
    match row.kind {
        6 | 10 => None,
        14 => Some("_This message was deleted_".to_owned()),
        1 => with("photo", title.or(text)),
        2 => with("video", title.or(text)),
        11 => with("GIF", title.or(text)),
        3 => with("voice message", None),
        15 => with("sticker", None),
        46 => with("poll", text),
        4 => match clean(&row.card) {
            Some(name) => with(&format!("contact: {}", one_line(&name)), None),
            None => with("contact", None),
        },
        5 => match (row.latitude, row.longitude) {
            (Some(latitude), Some(longitude)) if latitude != 0.0 || longitude != 0.0 => {
                Some(link("location", &format!("https://maps.google.com/?q={latitude:.6},{longitude:.6}")))
            }
            _ => with("location", None),
        },
        8 => match (text, title) {
            (Some(name), caption) => with(&format!("file: {}", one_line(&name)), caption.filter(|c| *c != name)),
            (None, Some(name)) => with(&format!("file: {}", one_line(&name)), None),
            (None, None) => with("file", None),
        },
        // Text, a link, and kinds this version doesn't know that still have words.
        _ => text,
    }
}

/// A chat on this computer.
struct Chat {
    /// Who it's with as WhatsApp addresses them: the same for a person's number and the hidden id
    /// WhatsApp also knows them by, so both are one chat.
    address: String,
    name: String,
    group: bool,
}

/// WhatsApp's database (a copy), open, with the names it knows people by.
struct Store {
    db: Connection,
    names: Names,
    /// The name on your own messages: your WhatsApp name, as an export writes it.
    me: String,
    _copy: TempCopy,
}

impl Store {
    /// `None` when there's no WhatsApp database in `folder`.
    fn open(folder: &Path) -> Result<Option<Self>> {
        let file = folder.join("ChatStorage.sqlite");
        match std::fs::File::open(&file) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Err(Error::Live(NO_ACCESS.into())),
            Err(_) => return Ok(None),
        }
        let (db, copy) = copy_of(&file)?;
        let mut names = Names::default();
        names.read_chats(&db).map_err(unknown)?;
        // People's saved names and numbers are in databases next to it: without them (an older
        // WhatsApp, a newer one that moved them) names are the ones people gave themselves.
        if let Ok((contacts, _copy)) = copy_of(&folder.join("ContactsV2.sqlite")) {
            let _ = names.read_contacts(&contacts);
        }
        if let Ok((accounts, _copy)) = copy_of(&folder.join("LID.sqlite")) {
            let _ = names.read_accounts(&accounts);
        }
        let me = plist::Value::from_file(folder.join("Library/Preferences/group.net.whatsapp.WhatsApp.shared.plist"))
            .ok()
            .and_then(|settings| settings.as_dictionary()?.get("FullUserName")?.as_string().map(one_line))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "You".to_owned());
        Ok(Some(Self { db, names, me, _copy: copy }))
    }

    /// The chats to bring in, by WhatsApp's number for each: one-to-one ones for "chats", groups
    /// for "groups". Never status updates, channels, broadcast lists, or chats hidden or deleted.
    fn chats(&self, services: &[String]) -> rusqlite::Result<HashMap<i64, Chat>> {
        let wants = |service: &str| services.iter().any(|s| s == service);
        let mut statement = self.db.prepare(
            "SELECT Z_PK, ZCONTACTJID, COALESCE(ZPARTNERNAME, '') FROM ZWACHATSESSION \
             WHERE ZCONTACTJID IS NOT NULL AND COALESCE(ZHIDDEN, 0) = 0 AND COALESCE(ZREMOVED, 0) = 0",
        )?;
        let rows = statement
            .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))?;
        let mut chats = HashMap::new();
        for row in rows {
            let (number, address, name) = row?;
            let group = address.ends_with("@g.us");
            let person = address.ends_with("@s.whatsapp.net") || address.ends_with("@lid");
            if !(group && wants("groups") || person && wants("chats")) {
                continue;
            }
            let address = if group { address } else { self.names.person(&address) };
            let name = Some(one_line(&name)).filter(|n| !n.is_empty()).unwrap_or_else(|| self.names.of(&address));
            chats.insert(number, Chat { address, name, group });
        }
        Ok(chats)
    }

    /// The messages of `chats` that came in after `last`, or were sent since `recent` (seconds
    /// since 2001), each chat's together in the order they came in; and the newest one's number.
    fn messages(&self, last: i64, recent: f64, chats: &HashMap<i64, Chat>) -> rusqlite::Result<(ByChat, i64)> {
        let mut statement = self.db.prepare(
            "SELECT m.Z_PK, m.ZCHATSESSION, COALESCE(m.ZMESSAGETYPE, 0), COALESCE(m.ZISFROMME, 0), m.ZMESSAGEDATE, \
                    m.ZSTANZAID, m.ZTEXT, g.ZMEMBERJID, i.ZTITLE, i.ZVCARDNAME, i.ZLATITUDE, i.ZLONGITUDE \
             FROM ZWAMESSAGE m \
             LEFT JOIN ZWAGROUPMEMBER g ON g.Z_PK = m.ZGROUPMEMBER \
             LEFT JOIN ZWAMEDIAITEM i ON i.Z_PK = m.ZMEDIAITEM \
             WHERE m.ZMESSAGEDATE IS NOT NULL AND m.ZCHATSESSION IS NOT NULL AND (m.Z_PK > ?1 OR m.ZMESSAGEDATE >= ?2) \
             ORDER BY m.ZCHATSESSION, m.Z_PK",
        )?;
        let rows = statement.query_map(rusqlite::params![last, recent], |row| {
            Ok(Row {
                number: row.get(0)?,
                chat: row.get(1)?,
                kind: row.get(2)?,
                mine: row.get::<_, i64>(3)? != 0,
                at: row.get(4)?,
                id: row.get(5)?,
                text: row.get(6)?,
                member: row.get(7)?,
                title: row.get(8)?,
                card: row.get(9)?,
                latitude: row.get(10)?,
                longitude: row.get(11)?,
            })
        })?;
        let mut by_chat: ByChat = Vec::new();
        let mut newest = last;
        for row in rows {
            let row = row?;
            newest = newest.max(row.number);
            if !chats.contains_key(&row.chat) {
                continue;
            }
            match by_chat.last_mut() {
                Some((chat, rows)) if *chat == row.chat => rows.push(row),
                _ => by_chat.push((row.chat, vec![row])),
            }
        }
        Ok((by_chat, newest))
    }
}

/// A fresh copy of one of WhatsApp's databases, open.
fn copy_of(file: &Path) -> Result<(Connection, TempCopy)> {
    let unreadable = |why: String| {
        if why.contains("ermission") || why.contains("not permitted") {
            Error::Live(NO_ACCESS.into())
        } else {
            Error::Live(format!("couldn't read WhatsApp's chats: {why}"))
        }
    };
    let copy = TempCopy::of(file, "whatsapp").map_err(|e| unreadable(e.to_string()))?;
    let db = Connection::open(&copy.path).map_err(|e| unreadable(e.to_string()))?;
    Ok((db, copy))
}

/// The names WhatsApp knows people by, each by address ("15551234567@s.whatsapp.net", or the
/// hidden id "…@lid" WhatsApp gives people whose number a group doesn't show).
#[derive(Default)]
struct Names {
    /// Saved in the phone's contacts.
    contacts: HashMap<String, String>,
    /// A hidden id → the number's address, when WhatsApp knows it.
    numbers: HashMap<String, String>,
    /// The name of a one-to-one chat with them.
    chats: HashMap<String, String>,
    /// The name they gave themselves.
    profiles: HashMap<String, String>,
}

impl Names {
    /// The address a person's chats are filed by: their number's when a hidden id has one.
    fn person(&self, address: &str) -> String {
        self.numbers.get(address).cloned().unwrap_or_else(|| address.to_owned())
    }

    /// Who an address is: the contact's saved name, else the name of a chat with them, else the
    /// name they gave themselves, else their number.
    fn of(&self, address: &str) -> String {
        let number = self.person(address);
        [&self.contacts, &self.chats, &self.profiles]
            .iter()
            .find_map(|names| names.get(address).or_else(|| names.get(&number)))
            .map(|name| one_line(name))
            .filter(|name| !name.is_empty())
            .or_else(|| {
                let digits = number.strip_suffix("@s.whatsapp.net")?;
                (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())).then(|| format!("+{digits}"))
            })
            .unwrap_or_else(|| UNKNOWN.to_owned())
    }

    fn read_chats(&mut self, db: &Connection) -> rusqlite::Result<()> {
        let mut chats = db.prepare(
            "SELECT ZCONTACTJID, ZPARTNERNAME FROM ZWACHATSESSION \
             WHERE ZCONTACTJID IS NOT NULL AND ZPARTNERNAME IS NOT NULL AND ZCONTACTJID NOT LIKE '%@g.us'",
        )?;
        for row in chats.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))? {
            let (address, name) = row?;
            // A chat with someone not in the contacts is named by their number: not a name.
            if !name.trim().is_empty() && !name.trim_start().starts_with('+') {
                self.chats.insert(address, name);
            }
        }
        // Not in every version.
        if let Ok(mut profiles) = db.prepare("SELECT ZJID, ZPUSHNAME FROM ZWAPROFILEPUSHNAME") {
            let rows = profiles
                .query_map([], |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?)))?;
            for (address, name) in rows.flatten() {
                if let (Some(address), Some(name)) = (address, name)
                    && !name.trim().is_empty()
                {
                    self.profiles.insert(address, name);
                }
            }
        }
        Ok(())
    }

    fn read_contacts(&mut self, db: &Connection) -> rusqlite::Result<()> {
        let mut contacts = db.prepare("SELECT ZWHATSAPPID, ZLID, ZFULLNAME FROM ZWAADDRESSBOOKCONTACT")?;
        let rows = contacts.query_map([], |row| {
            Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, Option<String>>(2)?))
        })?;
        for (number, hidden, name) in rows.flatten() {
            let name = name.unwrap_or_default();
            for address in [&number, &hidden].into_iter().flatten() {
                if !name.trim().is_empty() {
                    self.contacts.insert(address.clone(), name.clone());
                }
            }
            if let (Some(number), Some(hidden)) = (number, hidden) {
                self.numbers.insert(hidden, number);
            }
        }
        Ok(())
    }

    fn read_accounts(&mut self, db: &Connection) -> rusqlite::Result<()> {
        let mut accounts = db.prepare("SELECT ZIDENTIFIER, ZDISPLAYNAME, ZPHONENUMBER FROM ZWAZACCOUNT")?;
        let rows = accounts.query_map([], |row| {
            Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, Option<String>>(2)?))
        })?;
        for (hidden, name, number) in rows.flatten() {
            let Some(hidden) = hidden else { continue };
            if let Some(name) = name.filter(|n| !n.trim().is_empty()) {
                self.profiles.entry(hidden.clone()).or_insert(name);
            }
            let digits: String = number.unwrap_or_default().chars().filter(char::is_ascii_digit).collect();
            if !digits.is_empty() {
                self.numbers.entry(hidden).or_insert(format!("{digits}@s.whatsapp.net"));
            }
        }
        Ok(())
    }
}

/// A chat's folder and the id its messages are saved under. A chat an export already brought in
/// (the same name) is the same chat: this one's messages join it. Two chats on this computer with
/// one name each get a folder, the second with its number.
fn place(drive: &Drive, base: &VPath, key: &str, state: &mut SourceState, chat: &Chat) -> Result<(VPath, String)> {
    let by_address = format!("{BY_ADDRESS}{}", chat.address);
    if let Some(id) = state.items.get(&by_address).and_then(|item| item.version.clone())
        && let Some(folder) = state.items.get(&id).and_then(|item| VPath::parse(&item.path).ok())
    {
        return Ok((folder, id));
    }
    let short = match chat.address.split_once('@') {
        Some((digits, "s.whatsapp.net")) => format!("+{digits}"),
        Some((id, _)) => id.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect(),
        None => chat.address.clone(),
    };
    for n in 1.. {
        let name = match n {
            1 => chat.name.clone(),
            2 => format!("{} ({short})", chat.name),
            n => format!("{} ({short} {n})", chat.name),
        };
        // As an export names the chat (see `whatsapp::file_chat`).
        let legacy = one_line(&name).to_lowercase();
        let id = match crate::vpath::fold(&legacy) {
            id if !state.items.contains_key(&id) && state.items.contains_key(&legacy) => legacy,
            id => id,
        };
        let another_has_it = state
            .items
            .iter()
            .any(|(k, item)| k.starts_with(BY_ADDRESS) && item.version.as_deref() == Some(id.as_str()));
        if another_has_it {
            continue;
        }
        let folder = match state.items.get(&id).and_then(|item| VPath::parse(&item.path).ok()) {
            Some(folder) => folder,
            None => {
                let folder = free_folder(drive, base, state, &crate::vpath::nfc(&name))?;
                state.record(drive, key, id.clone(), ItemState { path: folder.to_string(), version: None })?;
                folder
            }
        };
        // No path of its own: the chat's folder stays the one its id names.
        state.record(drive, key, by_address, ItemState { path: String::new(), version: Some(id.clone()) })?;
        return Ok((folder, id));
    }
    Err(Error::Import(format!("no folder for {}", chat.name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(kind: i64, text: Option<&str>, title: Option<&str>) -> Row {
        Row {
            number: 1,
            chat: 1,
            kind,
            mine: false,
            at: 0.0,
            id: None,
            text: text.map(str::to_owned),
            member: None,
            title: title.map(str::to_owned),
            card: None,
            latitude: None,
            longitude: None,
        }
    }

    #[test]
    fn photos_and_files_say_what_they_were_and_keep_their_caption() {
        assert_eq!(shown(&row(0, Some(" Hi "), None)).as_deref(), Some("Hi"));
        assert_eq!(shown(&row(1, None, Some("At the beach"))).as_deref(), Some("_photo_\nAt the beach"));
        assert_eq!(shown(&row(1, None, None)).as_deref(), Some("_photo_"));
        assert_eq!(shown(&row(8, Some("Term_Sheet.pdf"), None)).as_deref(), Some("_file: Term_Sheet.pdf_"));
        assert_eq!(shown(&row(3, None, None)).as_deref(), Some("_voice message_"));
    }

    #[test]
    fn notices_and_calls_are_left_out_and_a_deleted_message_says_only_that() {
        assert_eq!(shown(&row(6, Some("15551234567@s.whatsapp.net"), None)), None);
        assert_eq!(shown(&row(10, None, None)), None);
        assert_eq!(
            shown(&row(14, Some("15551234567@s.whatsapp.net"), None)).as_deref(),
            Some("_This message was deleted_")
        );
        assert_eq!(shown(&row(59, None, None)), None, "a kind this version doesn't know, with no words");
        assert_eq!(shown(&row(43, Some("Long text"), None)).as_deref(), Some("Long text"));
    }

    #[test]
    fn people_are_named_by_contact_then_chat_then_their_own_name_then_number() {
        let mut names = Names::default();
        names.contacts.insert("1@s.whatsapp.net".into(), "Sarah Chen".into());
        names.numbers.insert("9@lid".into(), "1@s.whatsapp.net".into());
        names.profiles.insert("8@lid".into(), "~alex".into());
        assert_eq!(names.of("1@s.whatsapp.net"), "Sarah Chen");
        assert_eq!(names.of("9@lid"), "Sarah Chen", "a hidden id is the same person as their number");
        assert_eq!(names.of("8@lid"), "~alex");
        assert_eq!(names.of("15551234567@s.whatsapp.net"), "+15551234567");
        assert_eq!(names.of("7@lid"), "Unknown");
        assert_eq!(names.person("9@lid"), "1@s.whatsapp.net");
    }
}
