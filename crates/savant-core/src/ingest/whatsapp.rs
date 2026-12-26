//! WhatsApp, from "Export chat" (one chat at a time, with or without its media):
//!
//! ```text
//! /personal/whatsapp/me/Sarah Chen/2026.md          the chat, one document per year
//! /personal/whatsapp/me/Sarah Chen/media/00000012-PHOTO-2026-05-12-09-15-10.jpg
//! ```
//!
//! An iPhone exports a .zip with `_chat.txt` ("[12/05/2026, 09:14:00] Sarah: Hi"); Android a
//! "WhatsApp Chat with Sarah.txt" ("12/05/2026, 09:14 - Sarah: Hi"), zipped with its media or on
//! its own. Dates follow the phone's region, so whether the day or the month comes first is worked
//! out from the chat itself; times are the phone's own clock. Exporting the same chat again later
//! updates the same documents, and messages that are no longer in the newer export are kept.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, TimeZone};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, link, one_line, put_doc, put_file};
use crate::ingest::{Report, source_folder};
use crate::state::{ItemState, SourceState};
use crate::{Drive, Error, Result, VPath, naming};

pub const INFO: Connector = Connector {
    id: "whatsapp",
    name: "WhatsApp",
    category: Category::Messages,
    service: "whatsapp",
    brings: "Chats you export, with their photos and files.",
    steps: &[
        "On an iPhone open a chat, tap its name, then Export chat; on Android open the chat and tap ⋮ → More → Export chat. Include media if you like, and do this for each chat you want.",
        "Save the .zip (or .txt) and import it.",
    ],
    url: None,
    accepts: &["zip", "txt"],
    // Not a sign-in: WhatsApp for Mac on this computer, read where it keeps its chats.
    live: Some("whatsapp"),
    default_vault: "personal",
    unit: ("chat", "chats"),
};

/// The most a photo or file that comes with an export may be: bigger ones are left out, with a
/// warning.
const MAX_ATTACHMENT_BYTES: usize = 100 << 20;

/// What every chat in one import shares.
struct Run<'a> {
    drive: &'a Drive,
    base: VPath,
    key: String,
    files: Attachments<'a>,
    state: SourceState,
    report: Report,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("whatsapp {} {account}", target.vault);
    let state = SourceState::load(drive, &key)?;
    let mut run = Run { drive, base, key, files: Attachments::new(export), state, report: Report::default() };
    let mut recognised = false;
    for entry in chat_files(export) {
        let messages = parse_chat(&export.read_text(entry)?);
        if messages.is_empty() {
            continue;
        }
        recognised = true;
        // Composed, like the messages: a name from a file name may have its accents decomposed.
        let written = chat_name(export, entry, &messages);
        let chat = crate::vpath::nfc(&written);
        match file_chat(&mut run, &chat, &written, entry, &messages) {
            Err(Error::Closed) => return Err(Error::Closed),
            Err(e) => run.report.warnings.push(format!("{chat}: {e}")),
            Ok(()) => {}
        }
    }
    run.state.save(drive, &run.key)?;
    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a WhatsApp export: in WhatsApp open the chat, tap its name (on Android ⋮ → More), then Export chat"
                .into(),
        ));
    }
    Ok(run.report)
}

/// The chat text files in the export: `_chat.txt` (iPhone) and "WhatsApp Chat with ….txt"
/// (Android). Any other .txt only when there are none of those, since a chat's own attachments
/// can be .txt files.
fn chat_files(export: &Archive) -> Vec<&str> {
    let named = export.matching(|n| {
        let file = archive::file_name(n);
        file == "_chat.txt" || (file.ends_with(".txt") && chat_from_file_name(file).is_some())
    });
    if named.is_empty() { export.matching(|n| n.ends_with(".txt")) } else { named }
}

/// Files one chat. `written` is its name as the export wrote it, accents and all, which earlier
/// versions knew it by.
fn file_chat(run: &mut Run<'_>, chat: &str, written: &str, entry: &str, messages: &[Message]) -> Result<()> {
    // Exports carry no chat id: the chat's name is what makes it the same chat next time, however
    // the phone wrote its accents ("José" composed on one phone, decomposed on another).
    let legacy = one_line(written).to_lowercase();
    let id = match crate::vpath::fold(&legacy) {
        id if !run.state.items.contains_key(&id) && run.state.items.contains_key(&legacy) => legacy,
        id => id,
    };
    let saved = run.state.items.get(&id).and_then(|item| VPath::parse(&item.path).ok());
    // Earlier versions could file two chats in one folder ("Mom?" and "Mom*" both in Mom/), each
    // import writing over the other: the first of them keeps it, the other moves to a free one.
    let shared = saved.as_ref().is_some_and(|folder| {
        let folder = crate::vpath::fold(&folder.to_string());
        run.state.items.iter().any(|(other, item)| *other < id && crate::vpath::fold(&item.path) == folder)
    });
    let folder = match saved.filter(|_| !shared) {
        Some(folder) => folder,
        None => {
            let folder = free_folder(run.drive, &run.base, &run.state, chat)?;
            let item = ItemState { path: folder.to_string(), version: None };
            run.state.record(run.drive, &run.key, id.clone(), item)?;
            folder
        }
    };
    let media = folder.join("media")?;
    let beside = archive::parent(entry);
    let mut log = ChatLog::new(format!("{} {id}", run.key)).for_export();
    let mut seen: HashMap<u64, usize> = HashMap::new();
    let mut seen_before: HashMap<u64, usize> = HashMap::new();
    for (seq, m) in messages.iter().enumerate() {
        let Some(at) = Local.from_local_datetime(&m.at).earliest() else { continue };
        // A message is the n-th one its author sent at that time. Not its words: a later export
        // marks edits, and may leave out the media that this one has.
        let author = m.author.as_deref().unwrap_or_default();
        let id = message_id(&mut seen, m, author);
        // Earlier versions made it from the author's name as written, accents decomposed or not.
        let before = message_id(&mut seen_before, m, m.author_as_written.as_deref().unwrap_or(author));
        if before != id {
            log.was(&id, before);
        }
        // An iPhone signs its notices with the chat's name and starts them with an invisible mark
        // ("You blocked this contact"). So are the contact's photos, files, shared locations and
        // missed calls, which keep their sender.
        let notice = m.author.is_none()
            || (author == chat && m.text.starts_with('\u{200e}') && !is_attachment(&m.text) && !is_sent(&m.text));
        let (text, complete) = message_text(run, &m.text, beside, &media, at.timestamp())?;
        if text.trim().is_empty() {
            continue;
        }
        let who = if notice { "" } else { author };
        if complete {
            log.add(at, seq as u64, id, who, text);
        } else {
            log.add_unless_known(at, seq as u64, id, who, text);
        }
    }
    log.write(run.drive, &folder, chat, INFO.name, None, &mut run.report)
}

/// "<hash of the time and author>-<n>" for the n-th message `author` sent at that time, counted in
/// `seen`.
fn message_id(seen: &mut HashMap<u64, usize>, m: &Message, author: &str) -> String {
    let hash = naming::stable_hash(format!("{}|{author}", m.at).as_bytes());
    let n = seen.entry(hash).or_default();
    *n += 1;
    format!("{hash:016x}-{n}")
}

/// A new chat's folder: its name made safe, numbered when another chat (or anything else there)
/// already has that name as the disk compares names ("Mom?" and "Mom*" both clean up to "Mom").
pub(crate) fn free_folder(drive: &Drive, base: &VPath, state: &SourceState, chat: &str) -> Result<VPath> {
    let claimed: HashSet<String> = state.items.values().map(|item| crate::vpath::fold(&item.path)).collect();
    let on_disk: HashSet<String> = std::fs::read_dir(drive.os_path(base))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| crate::vpath::fold(&e.file_name().to_string_lossy()))
        .collect();
    let stem = naming::sanitize(&crate::vpath::nfc(chat), 120);
    for n in 1.. {
        let name = if n == 1 { stem.clone() } else { format!("{stem} ({n})") };
        let folder = base.join(&name)?;
        if !claimed.contains(&crate::vpath::fold(&folder.to_string())) && !on_disk.contains(&crate::vpath::fold(&name))
        {
            return Ok(folder);
        }
    }
    base.join(&stem)
}

/// A message as WhatsApp wrote it.
struct Message {
    /// The phone's clock.
    at: NaiveDateTime,
    /// `None` for WhatsApp's own notices ("Sarah added Alex").
    author: Option<String>,
    /// The author's name as the export wrote it, when composing its accents changed it.
    author_as_written: Option<String>,
    /// With WhatsApp's invisible marks still in, which tell an iPhone's notices apart.
    text: String,
}

/// A line that starts a message: the date (day, month and year in the phone's order), the time
/// (maybe with seconds, maybe 12-hour), then who wrote what. "[12/05/2026, 09:14:00] Sarah: Hi",
/// "12/05/2026, 09:14 - Sarah: Hi", "5/12/26, 9:14 PM - Sarah: Hi", "13.6.2018 klo 21.25.15 - …".
static HEADER: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\[?(\d{1,4})[-/.] ?(\d{1,4})[-/.] ?(\d{1,4})\.?,? \D{0,5}?(\d{1,2})[.:](\d{2})(?:[.:](\d{2}))?(?: ?([ap])\.? ?m\.?)?\]?(?: -|:)? (.*)$",
    )
    .ok()
});

/// An iPhone attachment: "<attached: 00000012-PHOTO-2026-05-12-09-15-10.jpg>", or the same in the
/// phone's language ("<adjunto: …>", "<Anhang: …>", "<pièce jointe : …>"): a word or two, a colon
/// and a space, and a file name. Never a link in brackets ("<https://example.com/deck.pdf>").
static ATTACHED: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"<[\p{L}\p{M}][\p{L}\p{M} ]{0,28}: +([^<>:/\s][^<>:]*?\.[A-Za-z0-9]{1,5}) *>").ok());

/// Android's "IMG-20260512-WA0001.jpg (file attached)" (in the phone's language) and older
/// iPhones' "2015-08-04-PHOTO-00004762.jpg <attached>".
static FILE_LINE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^(.+?\.[A-Za-z0-9]{1,5}) (?:\(([^()]+)\)|(<attached>))$").ok());

/// Media left out of an export, in the phone's language: "<Media omitted>" and "<Multimedia
/// omitido>" (Android), "image omitted" and "Bild weggelassen" (iPhone)… A word or a few, and a
/// word for "left out" before or after them.
static OMITTED: LazyLock<Option<Regex>> = LazyLock::new(|| {
    let left_out = "omitted|omitid[oa]s?|omis|omise?s?|omess[oaie]|omes[oa]s|esclus[oaie]|non inclus[oa]|\
                    weggelassen|ausgeschlossen|weggelaten|weggelaat|ocultad[oa]s?|ocultos?|oculta|não revelad[oa]|\
                    absente|pominięt[oaey]|pominięto|опущен[оаы]?|пропущен[оаы]?|tidak disertakan|dahil edilmedi|\
                    atlanmış|utelatt|utelämnad|utelämnat|utelämnats|udeladt|vynechán[aoy]?|elhagyva|\
                    jätettiin pois|jätetty pois|bỏ qua";
    let word = r"[\p{L}\p{M}\d-]+";
    Regex::new(&format!(r"(?i)^\s*(?:(?:{word}\s+){{1,3}}(?:{left_out})|(?:{left_out})(?:\s+{word}){{1,3}})\s*$")).ok()
});

/// English as older exports write it, with no mark or brackets.
static OMITTED_ENGLISH: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)^(media|image|video|audio|sticker|gif|document|contact card|file) omitted$").ok()
});

/// Media left out of the export: Android puts the words in angle brackets ("<Medien
/// ausgeschlossen>"), an iPhone starts them with an invisible mark ("\u{200e}Bild weggelassen").
/// Other words that merely say "left out" are a message.
fn is_omitted(raw: &str) -> bool {
    let text = raw.trim();
    let marked = text.starts_with(['\u{200e}', '\u{200f}']);
    let text = text.trim_start_matches(['\u{200e}', '\u{200f}']).trim();
    if let Some(inner) = text.strip_prefix('<').and_then(|t| t.strip_suffix('>')) {
        return matches(&OMITTED, inner) || matches(&OMITTED_ENGLISH, inner);
    }
    (marked && matches(&OMITTED, text)) || matches(&OMITTED_ENGLISH, text)
}

/// What Android writes for a photo or video sent to be viewed once.
const VIEW_ONCE: &str = "null";

fn matches(re: &LazyLock<Option<Regex>>, text: &str) -> bool {
    re.as_ref().is_some_and(|re| re.is_match(text))
}

/// How an iPhone starts what the contact did that it marks like a notice: a missed call, a
/// deleted or edited message, a poll. In the languages WhatsApp is most used in, lowercase.
const SENT: &[&str] = &[
    "missed voice call",
    "missed video call",
    "missed group voice call",
    "missed group video call",
    "this message was deleted",
    "this message was edited",
    "poll:",
    "verpasster sprachanruf",
    "verpasster videoanruf",
    "diese nachricht wurde gelöscht",
    "diese nachricht wurde bearbeitet",
    "umfrage:",
    "llamada perdida",
    "llamada de voz perdida",
    "videollamada perdida",
    "se eliminó este mensaje",
    "se editó este mensaje",
    "encuesta:",
    "appel vocal manqué",
    "appel vidéo manqué",
    "ce message a été supprimé",
    "ce message a été modifié",
    "sondage :",
    "sondage:",
    "chamada de voz perdida",
    "chamada de vídeo perdida",
    "esta mensagem foi apagada",
    "mensagem apagada",
    "mensagem editada",
    "enquete:",
    "chiamata vocale persa",
    "videochiamata persa",
    "questo messaggio è stato eliminato",
    "questo messaggio è stato modificato",
    "sondaggio:",
    "gemiste spraakoproep",
    "gemiste videogesprek",
    "gemist videogesprek",
    "dit bericht is verwijderd",
    "dit bericht is bewerkt",
    "peiling:",
];

/// Whether a line an iPhone starts with an invisible mark is still something the contact sent: a
/// link (a shared location, in any language), a missed call, a deleted or edited message, a poll.
/// Notices (blocked, security code changed, encryption, disappearing messages…) aren't.
fn is_sent(text: &str) -> bool {
    let text = text.trim().trim_start_matches(['\u{200e}', '\u{200f}', '<']).trim_start().to_lowercase();
    text.contains("https://") || text.contains("http://") || SENT.iter().any(|s| text.starts_with(s))
}

fn is_attachment(text: &str) -> bool {
    let marked = text.trim();
    let text = marked.trim_start_matches(['\u{200e}', '\u{200f}']);
    is_omitted(marked)
        || text == VIEW_ONCE
        || matches(&ATTACHED, text)
        || matches(&FILE_LINE, text.lines().next().unwrap_or_default())
}

/// Reads a chat's text: each line that starts with a date and time begins a message; any other
/// line continues the message before it.
fn parse_chat(text: &str) -> Vec<Message> {
    let Some(header) = HEADER.as_ref() else { return Vec::new() };
    struct Raw {
        date: [u32; 3],
        /// The first number has four digits: the year comes first.
        year_first: bool,
        time: (u32, u32, u32),
        pm: Option<bool>,
        rest: String,
        /// The first line as the export wrote it, when composing its accents changed it.
        written: Option<String>,
    }
    let number = |c: &regex::Captures<'_>, i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
    let mut raws: Vec<Raw> = Vec::new();
    for line in text.lines() {
        // Newer phones put narrow or no-break spaces before AM/PM, and some write accents
        // decomposed ("pie\u{300}ce jointe").
        let spaced = line.replace(['\u{202f}', '\u{a0}', '\u{2007}'], " ");
        let line = crate::vpath::nfc(&spaced);
        let start = line.trim_start_matches(['\u{200e}', '\u{200f}', '\u{feff}']);
        let parsed = header.captures(start).and_then(|c| {
            Some(Raw {
                date: [number(&c, 1)?, number(&c, 2)?, number(&c, 3)?],
                year_first: c.get(1).is_some_and(|m| m.as_str().len() == 4),
                time: (number(&c, 4)?, number(&c, 5)?, number(&c, 6).unwrap_or(0)),
                pm: c.get(7).map(|m| m.as_str().eq_ignore_ascii_case("p")),
                rest: c.get(8).map_or("", |m| m.as_str()).to_owned(),
                written: (spaced != line).then(|| spaced.clone()),
            })
        });
        match (parsed, raws.last_mut()) {
            (Some(raw), _) => raws.push(raw),
            (None, Some(last)) => {
                last.rest.push('\n');
                last.rest.push_str(&line);
            }
            // Anything before the first message isn't part of the chat.
            (None, None) => {}
        }
    }
    let dates: Vec<([u32; 3], bool)> = raws.iter().map(|r| (r.date, r.year_first)).collect();
    let order = date_order(&dates, raws.iter().any(|r| r.pm.is_some()));
    raws.into_iter()
        .filter_map(|r| {
            let (year, month, day) = ymd(r.date, order);
            let (mut hour, minute, second) = r.time;
            match r.pm {
                Some(true) if hour < 12 => hour += 12,
                Some(false) if hour == 12 => hour = 0,
                _ => {}
            }
            let at = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour, minute, second)?;
            let (author, text) = split_author(&r.rest);
            let author_as_written = r
                .written
                .as_deref()
                .and_then(|w| {
                    let rest = header.captures(w.trim_start_matches(['\u{200e}', '\u{200f}', '\u{feff}']))?.get(8)?;
                    split_author(rest.as_str()).0
                })
                .filter(|w| Some(w) != author.as_ref());
            Some(Message { at, author, author_as_written, text })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DateOrder {
    DayMonthYear,
    MonthDayYear,
    YearMonthDay,
}

/// Which of a date's numbers is the day, the month and the year. A four-digit first number is the
/// year; otherwise the year is last, and between day and month a number over 12 settles it, then
/// whichever reading keeps the chat moving forward in time, then whichever number changes more
/// (that's the day; Pustur's whatsapp-chat-parser sums how much each one moves between dates),
/// and only then the clock (12-hour phones are mostly American, month first).
fn date_order(dates: &[([u32; 3], bool)], twelve_hour: bool) -> DateOrder {
    use DateOrder::*;
    if dates.iter().any(|(d, year_first)| *year_first || d[0] > 31) {
        return YearMonthDay;
    }
    if dates.iter().any(|(d, _)| d[0] > 12) {
        return DayMonthYear;
    }
    if dates.iter().any(|(d, _)| d[1] > 12) {
        return MonthDayYear;
    }
    let backwards = |order| dates.windows(2).filter(|w| ymd(w[1].0, order) < ymd(w[0].0, order)).count();
    let changes = |i: usize| dates.windows(2).map(|w| w[0].0[i].abs_diff(w[1].0[i])).sum::<u32>();
    match backwards(DayMonthYear).cmp(&backwards(MonthDayYear)).then_with(|| changes(1).cmp(&changes(0))) {
        std::cmp::Ordering::Less => DayMonthYear,
        std::cmp::Ordering::Greater => MonthDayYear,
        std::cmp::Ordering::Equal if twelve_hour => MonthDayYear,
        std::cmp::Ordering::Equal => DayMonthYear,
    }
}

/// (year, month, day), with two-digit years in this century.
fn ymd(d: [u32; 3], order: DateOrder) -> (i32, u32, u32) {
    let year = |y: u32| i32::try_from(if y < 100 { 2000 + y } else { y }).unwrap_or(0);
    match order {
        DateOrder::DayMonthYear => (year(d[2]), d[1], d[0]),
        DateOrder::MonthDayYear => (year(d[2]), d[0], d[1]),
        DateOrder::YearMonthDay => (year(d[0]), d[1], d[2]),
    }
}

/// "Sarah Chen: Hi" → who and what. Lines without a name are WhatsApp's notices ("Sarah added
/// Alex"); so are ones whose "name" quotes something ("Sarah changed the subject to “Q3: plan”").
fn split_author(rest: &str) -> (Option<String>, String) {
    let first = rest.split('\n').next().unwrap_or_default();
    let split =
        first.find(": ").map(|i| (i, i + 2)).or_else(|| first.ends_with(':').then(|| (first.len() - 1, first.len())));
    if let Some((end, text_start)) = split {
        let author = first[..end].trim_matches(['\u{200e}', '\u{200f}', ' ']);
        if !author.is_empty() && author.chars().count() <= 60 && !author.contains(['"', '“', '”']) {
            return (Some(author.to_owned()), rest[text_start..].to_owned());
        }
    }
    (None, rest.to_owned())
}

/// The message as Markdown: attachments it names are saved into the chat's `media` folder and
/// linked, and WhatsApp's invisible direction marks are dropped. Also says whether it's complete:
/// not when its media was left out of this export.
fn message_text(run: &mut Run<'_>, raw: &str, beside: &str, media: &VPath, at: i64) -> Result<(String, bool)> {
    let text: String = raw.chars().filter(|c| !matches!(c, '\u{200e}' | '\u{200f}')).collect();
    let trimmed = text.trim();
    if is_omitted(raw) {
        return Ok((format!("_{}_", trimmed.trim_matches(['<', '>']).trim()), false));
    }
    if trimmed == VIEW_ONCE {
        return Ok(("_view-once photo or video (not in the export)_".to_owned(), false));
    }
    if let Some(attached) = ATTACHED.as_ref().filter(|re| re.is_match(&text)) {
        // A document comes as "Term_Sheet.pdf • 3 pages <attached: 00000014-Term_Sheet.pdf>".
        let mut out = String::new();
        let mut last = 0;
        let mut complete = true;
        for caps in attached.captures_iter(&text) {
            let (Some(whole), Some(name)) = (caps.get(0), caps.get(1)) else { continue };
            out.push_str(&text[last..whole.start()]);
            let (shown, found) = attachment(run, name.as_str(), beside, media, at)?;
            out.push_str(&shown);
            complete &= found;
            last = whole.end();
        }
        out.push_str(&text[last..]);
        return Ok((out.trim().to_owned(), complete));
    }
    let (first, rest) = text.split_once('\n').unwrap_or((&text, ""));
    if let Some(caps) = FILE_LINE.as_ref().and_then(|re| re.captures(first.trim())) {
        let name = caps.get(1).map_or("", |m| m.as_str());
        let marked = caps.get(3).is_some() || caps.get(2).is_some_and(|m| says_attached(m.as_str()));
        if marked || run.files.find(beside, name).is_some() {
            let (mut out, found) = attachment(run, name, beside, media, at)?;
            if !rest.trim().is_empty() {
                out.push('\n');
                out.push_str(rest.trim_end());
            }
            return Ok((out, found));
        }
    }
    Ok((trimmed.to_owned(), true))
}

/// "(file attached)" in the languages WhatsApp is most used in.
fn says_attached(words: &str) -> bool {
    let words = words.to_lowercase();
    ["attached", "angehängt", "adjunto", "joint", "anexado", "allegato", "bijgevoegd", "anexo", "załączony"]
        .iter()
        .any(|w| words.contains(w))
}

/// A link to an attachment saved next to the chat (now, or by an earlier import of the chat), or
/// a note saying why it isn't there; and whether it's there.
fn attachment(run: &mut Run<'_>, name: &str, beside: &str, media: &VPath, at: i64) -> Result<(String, bool)> {
    let name = name.trim();
    let Some(entry) = run.files.find(beside, name) else {
        let saved = naming::sanitize(archive::file_name(name), 150);
        if run.drive.os_path(&media.join(&saved)?).is_file() {
            return Ok((link(name, &format!("media/{saved}")), true));
        }
        return Ok((format!("{name} (not in the export)"), false));
    };
    Ok(match run.files.save(run.drive, entry, media, Some(at), &mut run.report)? {
        Some(saved) => (link(name, &format!("media/{saved}")), true),
        None => (format!("{name} (left out)"), false),
    })
}

/// The chat's name: from the .txt ("WhatsApp Chat with Sarah.txt"), else the zip or folder it came
/// in ("WhatsApp Chat - Sarah.zip"), else whoever an iPhone's notices are from (it signs "Messages
/// and calls are end-to-end encrypted" with the chat's name), else the file's own name.
fn chat_name(export: &Archive, entry: &str, messages: &[Message]) -> String {
    let file = archive::file_name(entry);
    let parent = archive::parent(entry);
    let around = if parent.is_empty() { picked_name(export) } else { Some(archive::file_name(parent).to_owned()) };
    let stem = |name: &str| strip_extension(name).trim().to_owned();
    chat_from_file_name(file)
        .or_else(|| around.as_deref().and_then(chat_from_file_name))
        .or_else(|| {
            messages
                .iter()
                .find(|m| m.text.starts_with('\u{200e}') && !is_attachment(&m.text))
                .and_then(|m| m.author_as_written.clone().or_else(|| m.author.clone()))
        })
        .or_else(|| Some(stem(file)).filter(|s| !s.is_empty() && s != "_chat"))
        .or_else(|| around.as_deref().map(stem).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "WhatsApp chat".to_owned())
}

/// The chat's name in an export's file name: "WhatsApp Chat with Sarah.txt", "WhatsApp Chat -
/// Sarah.zip", or the same in another language.
fn chat_from_file_name(file: &str) -> Option<String> {
    const PREFIXES: &[&str] = &[
        "whatsapp chat with ",
        "whatsapp chat - ",
        "whatsapp chat – ",
        "whatsapp-chat mit ",
        "chat de whatsapp con ",
        "chat whatsapp con ",
        "conversa do whatsapp com ",
        "discussion whatsapp avec ",
        "whatsapp-chat met ",
        "whatsapp chat met ",
        "czat whatsapp z ",
    ];
    let mut stem = strip_extension(file).trim();
    // A second download of the same file is "… (1)".
    if let Some((before, n)) = stem.rsplit_once(" (")
        && n.strip_suffix(')').is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    {
        stem = before;
    }
    let lower = stem.to_lowercase();
    let prefix = PREFIXES.iter().find(|p| lower.starts_with(**p))?;
    stem.get(prefix.len()..).map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned)
}

fn strip_extension(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext)) if ext.eq_ignore_ascii_case("txt") || ext.eq_ignore_ascii_case("zip") => stem,
        _ => name,
    }
}

/// The name of what was picked ("WhatsApp Chat - Sarah.zip", or the folder it unzipped to).
/// `Archive` doesn't hand it out, but names it when asked for a file it doesn't have.
fn picked_name(export: &Archive) -> Option<String> {
    const MISSING: &str = "\u{0}";
    let message = export.read(MISSING).err()?.to_string();
    let picked = message.strip_prefix(&format!("{MISSING} is not in "))?;
    std::path::Path::new(picked).file_name().map(|n| n.to_string_lossy().into_owned())
}

/// Photos and files that come with an export, saved next to what mentions them. Shared with
/// Telegram and Gemini.
pub(crate) struct Attachments<'a> {
    export: &'a Archive,
    names: HashSet<&'a str>,
    /// By name in lowercase and composed form ("José" however the zip wrote its accent).
    lowercase: HashMap<String, &'a str>,
    /// Drive path → the export file saved there, so two files with the same name both fit.
    taken: HashMap<String, String>,
}

impl<'a> Attachments<'a> {
    pub(crate) fn new(export: &'a Archive) -> Self {
        Self {
            export,
            names: export.names().collect(),
            lowercase: export.names().map(|n| (crate::vpath::fold(n), n)).collect(),
            taken: HashMap::new(),
        }
    }

    /// The export's file `name` in its folder `folder` ("" for the top), matching case when it can.
    /// Only ever matched against the export's own files.
    pub(crate) fn find(&self, folder: &str, name: &str) -> Option<&'a str> {
        let wanted = if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") };
        self.names.get(wanted.as_str()).copied().or_else(|| self.lowercase.get(&crate::vpath::fold(&wanted)).copied())
    }

    /// Saves one of the export's files into the drive folder `into` and returns the name it has
    /// there; `None` (with a warning) when it's over 100 MB or can't be read.
    pub(crate) fn save(
        &mut self,
        drive: &Drive,
        entry: &str,
        into: &VPath,
        modified: Option<i64>,
        report: &mut Report,
    ) -> Result<Option<String>> {
        let original = archive::file_name(entry);
        let bytes = match self.export.read(entry) {
            Ok(bytes) => bytes,
            Err(e) => {
                report.warnings.push(format!("{original}: {e}"));
                return Ok(None);
            }
        };
        if bytes.len() > MAX_ATTACHMENT_BYTES {
            report.warnings.push(format!("{original} is over 100 MB, so it was left out"));
            return Ok(None);
        }
        let name = self.name_in(into, entry);
        put_file(drive, &into.join(&name)?, &bytes, modified, report)?;
        Ok(Some(name))
    }

    /// A safe name in `into` for `entry`: its own, or "photo (2).jpg" when another file has it.
    fn name_in(&mut self, into: &VPath, entry: &str) -> String {
        let name = naming::sanitize(archive::file_name(entry), 150);
        let (stem, ext) = match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => (stem.to_owned(), format!(".{ext}")),
            _ => (name.clone(), String::new()),
        };
        for n in 1.. {
            let candidate = if n == 1 { name.clone() } else { format!("{stem} ({n}){ext}") };
            let owner = self.taken.entry(format!("{into}/{candidate}")).or_insert_with(|| entry.to_owned());
            if owner == entry {
                return candidate;
            }
        }
        name
    }
}

/// A chat's messages, merged with what earlier imports brought in and filed one document per year
/// (`<chat>/2026.md`), so a long chat stays readable and a growing one never moves. Like a
/// `Ledger`, the messages are kept in `.savant/state/`: an export that no longer reaches back as
/// far (WhatsApp stops at the latest 40,000 messages) never loses what came in before. Shared with
/// Telegram.
pub(crate) struct ChatLog {
    /// Names this chat's saved messages, e.g. "whatsapp personal me sarah chen".
    key: String,
    years: BTreeMap<i32, BTreeMap<String, Line>>,
    /// A message's id → the id an earlier version saved it under.
    was: HashMap<String, String>,
    source: Source,
}

/// Where a log's messages come from, when the same chat can come in two ways: exported from the
/// phone, and read from WhatsApp on this computer (see [`super::whatsapp_mac`]). The two share no
/// message ids, so they're kept apart by time: an export has every message from its first to its
/// last, with the phone's names and its media, so over that stretch it's the one kept. What this
/// computer has fills in around it (mostly: everything since the export).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Export,
    ThisComputer,
    /// Another service's messages (Telegram): one id per message however it comes in.
    Other,
}

/// How the id of a message read from WhatsApp on this computer starts.
pub(crate) const LOCAL_ID: &str = "wa:";
/// WhatsApp's first year: no chat has messages from before it.
const FIRST_YEAR: i32 = 2009;

/// From the first minute to the last (its end, as an export may give times to the minute only).
fn stretch(times: impl Iterator<Item = i64>) -> Option<(i64, i64)> {
    let (mut first, mut last) = (i64::MAX, i64::MIN);
    for at in times {
        first = first.min(at);
        last = last.max(at);
    }
    (first <= last).then(|| (first.div_euclid(60) * 60, last.div_euclid(60) * 60 + 60))
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Line {
    /// Unix seconds.
    at: i64,
    /// Keeps messages from the same second in the order they were sent.
    seq: u64,
    /// Who sent it; empty for the app's own notices.
    who: String,
    /// Markdown.
    text: String,
    /// Stands in for something this export left out ("image omitted"): it never replaces a
    /// message an earlier import brought in whole.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    partial: bool,
}

impl ChatLog {
    pub(crate) fn new(key: impl Into<String>) -> Self {
        Self { key: key.into(), years: BTreeMap::new(), was: HashMap::new(), source: Source::Other }
    }

    /// These messages are a WhatsApp export's: over the stretch it covers, they take the place of
    /// what was read from WhatsApp on this computer.
    pub(crate) fn for_export(mut self) -> Self {
        self.source = Source::Export;
        self
    }

    /// These messages were read from WhatsApp on this computer (ids start with [`LOCAL_ID`]):
    /// they're left out over any stretch an export covers.
    pub(crate) fn for_this_computer(mut self) -> Self {
        self.source = Source::ThisComputer;
        self
    }

    /// Says the message `id` may have been saved as `before` by an earlier version: it takes that
    /// one's place rather than being added again.
    pub(crate) fn was(&mut self, id: &str, before: String) {
        self.was.insert(id.to_owned(), before);
    }

    /// Adds a message. `id` makes it unique (the same id again replaces it); `seq` orders
    /// messages sent in the same second.
    pub(crate) fn add(
        &mut self,
        at: DateTime<Local>,
        seq: u64,
        id: impl Into<String>,
        who: &str,
        text: impl Into<String>,
    ) {
        self.push(at, seq, id.into(), who, text.into(), false);
    }

    /// Adds a message whose media this export left out, unless an earlier import brought it in
    /// whole.
    pub(crate) fn add_unless_known(
        &mut self,
        at: DateTime<Local>,
        seq: u64,
        id: impl Into<String>,
        who: &str,
        text: impl Into<String>,
    ) {
        self.push(at, seq, id.into(), who, text.into(), true);
    }

    fn push(&mut self, at: DateTime<Local>, seq: u64, id: String, who: &str, text: String, partial: bool) {
        let line = Line { at: at.timestamp(), seq, who: who.to_owned(), text, partial };
        self.years.entry(at.year()).or_default().insert(id, line);
    }

    /// Merges with what earlier imports saved and writes each year touched to `folder/YYYY.md`,
    /// titled e.g. "Sarah Chen — 2026".
    pub(crate) fn write(
        self,
        drive: &Drive,
        folder: &VPath,
        chat: &str,
        service: &str,
        kind: Option<&str>,
        report: &mut Report,
    ) -> Result<()> {
        // The state file's name keeps a readable start, and a hash so long keys never collide.
        let name = format!("{} {:016x}", naming::sanitize(&self.key, 80), naming::stable_hash(self.key.as_bytes()));
        let saved = |year: i32| -> BTreeMap<String, Line> {
            match std::fs::read_to_string(drive.state_dir().join(format!("chat {name} {year}.json"))) {
                Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
                Err(_) => BTreeMap::new(),
            }
        };
        // The stretch an export covers: this export's own, or, for messages read from this
        // computer, every export of the chat so far.
        let covered = match self.source {
            Source::Export => stretch(self.years.values().flat_map(|lines| lines.values().map(|l| l.at))),
            Source::ThisComputer => stretch((FIRST_YEAR..=Local::now().year() + 1).flat_map(|year| {
                saved(year)
                    .into_iter()
                    .filter(|(id, _)| !id.starts_with(LOCAL_ID))
                    .map(|(_, l)| l.at)
                    .collect::<Vec<_>>()
            })),
            Source::Other => None,
        };
        let within = |at: i64| covered.is_some_and(|(from, to)| (from..to).contains(&at));
        for (year, lines) in self.years {
            let file = drive.state_dir().join(format!("chat {name} {year}.json"));
            let mut all = saved(year);
            let mut changed = false;
            if self.source == Source::Export {
                all.retain(|id, line| !(id.starts_with(LOCAL_ID) && within(line.at)));
            }
            for (id, line) in lines {
                if self.source == Source::ThisComputer && within(line.at) {
                    changed |= all.remove(&id).is_some();
                    continue;
                }
                if !all.contains_key(&id)
                    && let Some(saved) = self.was.get(&id).and_then(|before| all.remove(before))
                {
                    all.insert(id.clone(), saved);
                }
                if !(line.partial && all.contains_key(&id)) {
                    changed |= all.get(&id) != Some(&line);
                    all.insert(id, line);
                }
            }
            // Nothing of this computer's belongs in this year: an export's document stays as it is.
            if self.source == Source::ThisComputer && (!changed || all.is_empty()) {
                continue;
            }
            drive.ensure_open()?;
            let json = serde_json::to_vec(&all).map_err(|e| Error::Import(e.to_string()))?;
            crate::drive::write_atomic(&file, &json)?;

            let mut sorted: Vec<&Line> = all.values().collect();
            sorted.sort_by_key(|l| (l.at, l.seq));
            let mut body = String::new();
            let mut day = String::new();
            for line in &sorted {
                let Some(at) = Local.timestamp_opt(line.at, 0).single() else { continue };
                let this_day = at.format("%A %-d %B").to_string();
                if this_day != day {
                    body.push_str(&format!("{}## {this_day}\n\n", if day.is_empty() { "" } else { "\n" }));
                    day = this_day;
                }
                body.push_str(&render(line, &at.format("%H:%M").to_string()));
            }
            let people: BTreeSet<&str> = sorted.iter().map(|l| l.who.as_str()).filter(|w| !w.is_empty()).collect();
            let mut fields = vec![("service", Value::from(service)), ("chat", Value::from(chat))];
            if let Some(kind) = kind {
                fields.push(("kind", Value::from(kind)));
            }
            fields.extend([("year", json!(year)), ("messages", json!(sorted.len())), ("people", json!(people))]);
            let doc = Doc { fields, title: format!("{chat} — {year}"), body };
            put_doc(drive, &folder.join(&format!("{year}.md"))?, &doc, sorted.last().map(|l| l.at), report)?;
        }
        Ok(())
    }
}

/// "- 09:14 · **Sarah**: text", or a notice in italics. Later lines of a long message are
/// indented so they stay part of it.
fn render(line: &Line, time: &str) -> String {
    if line.who.is_empty() {
        return format!("- {time} · _{}_\n", one_line(&line.text));
    }
    let mut lines = line.text.trim().lines();
    let mut out = format!("- {time} · **{}**: {}\n", line.who, lines.next().unwrap_or_default());
    for more in lines {
        if more.trim().is_empty() {
            out.push('\n');
        } else {
            out.push_str(&format!("  {more}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").expect("time")
    }

    #[test]
    fn iphone_chats_read_seconds_multi_line_messages_and_marks() {
        let chat = "[12/05/2026, 09:14:00] Sarah Chen: \u{200e}Messages and calls are end-to-end encrypted.\n\
                    [12/05/2026, 09:14:05] Sarah Chen: Did you see the term sheet?\n\
                    It's on page 3.\n\
                    \u{200e}[13/05/2026, 18:02:11] Alex: \u{200e}<attached: 00000012-PHOTO-2026-05-13-18-02-11.jpg>\n";
        let messages = parse_chat(chat);
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1].at, at("2026-05-12 09:14:05"));
        assert_eq!(messages[1].author.as_deref(), Some("Sarah Chen"));
        assert_eq!(messages[1].text, "Did you see the term sheet?\nIt's on page 3.");
        assert_eq!(messages[2].at, at("2026-05-13 18:02:11"), "a leading mark before the date");
        assert!(is_attachment(&messages[2].text));
    }

    #[test]
    fn android_chats_read_12_hour_times_short_years_and_notices() {
        let chat = "5/12/26, 9:14\u{202f}AM - Messages and calls are end-to-end encrypted. Tap to learn more.\n\
                    5/12/26, 9:15\u{202f}PM - Sarah: <Media omitted>\n\
                    5/13/26, 12:05 AM - You added Bob\n\
                    5/13/26, 12:30 p.m. - Bob: hi: all\n";
        let messages = parse_chat(chat);
        let got: Vec<_> = messages.iter().map(|m| (m.at, m.author.as_deref(), m.text.as_str())).collect();
        assert_eq!(got[0].1, None, "a notice");
        assert_eq!(got[1], (at("2026-05-12 21:15:00"), Some("Sarah"), "<Media omitted>"));
        assert_eq!(got[2], (at("2026-05-13 00:05:00"), None, "You added Bob"));
        assert_eq!(got[3], (at("2026-05-13 12:30:00"), Some("Bob"), "hi: all"));
    }

    #[test]
    fn day_and_month_order_comes_from_the_chat() {
        // A day over 12 settles it.
        let dmy = parse_chat("13/05/2026, 09:14 - A: x\n");
        assert_eq!(dmy[0].at, at("2026-05-13 09:14:00"));
        let mdy = parse_chat("05/13/2026, 09:14 - A: x\n");
        assert_eq!(mdy[0].at, at("2026-05-13 09:14:00"));
        // Otherwise, the reading that keeps time moving forward (1 Feb, 2 Feb, 1 Mar rather than
        // 2 Jan, 2 Feb, 3 Jan), even on a 12-hour phone.
        let forward =
            parse_chat("01/02/2026, 9:00 AM - A: x\n02/02/2026, 9:00 AM - A: y\n01/03/2026, 9:00 AM - A: z\n");
        assert_eq!(forward[2].at, at("2026-03-01 09:00:00"));
        // German dots, Finnish "klo", the year first.
        assert_eq!(parse_chat("12.05.26, 21:25 - A: x\n")[0].at, at("2026-05-12 21:25:00"));
        assert_eq!(parse_chat("13.6.2018 klo 21.25.15 - A: x\n")[0].at, at("2018-06-13 21:25:15"));
        assert_eq!(parse_chat("[2018/06/13, 21:25:15] A: x\n")[0].at, at("2018-06-13 21:25:15"));
        // Ambiguous with a 12-hour clock: month first.
        assert_eq!(parse_chat("3/6/18, 1:55 PM - A: x\n")[0].at, at("2018-03-06 13:55:00"));
    }

    #[test]
    fn quoted_names_are_notices_not_people() {
        assert_eq!(split_author("Sarah changed the subject to “Q3: plan”").0, None);
        assert_eq!(split_author("Sarah: ").0.as_deref(), Some("Sarah"));
        assert_eq!(split_author("+1 (555) 010-2030: hello").1, "hello");
    }

    #[test]
    fn chat_names_come_from_file_names_in_several_languages() {
        assert_eq!(chat_from_file_name("WhatsApp Chat with Sarah Chen.txt").as_deref(), Some("Sarah Chen"));
        assert_eq!(chat_from_file_name("WhatsApp Chat - Founders (1).zip").as_deref(), Some("Founders"));
        assert_eq!(chat_from_file_name("WhatsApp-Chat mit Mama.txt").as_deref(), Some("Mama"));
        assert_eq!(chat_from_file_name("_chat.txt"), None);
        assert!(is_attachment("IMG-20260512-WA0001.jpg (file attached)\nLook!"));
        assert!(is_attachment("\u{200e}image omitted"));
        assert!(says_attached("Datei angehängt"));
    }

    #[test]
    fn long_messages_stay_one_list_item() {
        let line = Line { at: 0, seq: 0, who: "Sarah".into(), text: "one\n\ntwo".into(), partial: false };
        assert_eq!(render(&line, "09:14"), "- 09:14 · **Sarah**: one\n\n  two\n");
        let notice = Line { who: String::new(), text: "Sarah added Alex".into(), ..line };
        assert_eq!(render(&notice, "09:15"), "- 09:15 · _Sarah added Alex_\n");
    }
}
