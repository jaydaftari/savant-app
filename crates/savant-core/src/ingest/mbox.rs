//! Importing a Gmail mailbox from Google Takeout (an `.mbox` file). Each email becomes a folder:
//!
//! ```text
//! /personal/gmail/alex@gmail.com/2026/05/12 Re Seed timing – Sarah Chen/
//!     message.md           headers (from, to, date, subject, labels…) + the body as text
//!     Term_Sheet.pdf       attachments, exactly as sent
//! ```
//!
//! The file is read as a stream, so multi-gigabyte mailboxes don't need to fit in memory.

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::Path;

use mail_parser::{MessageParser, MimeHeaders};
use serde_json::{Value, json};

use crate::extract::{format_address, message_body};
use crate::ingest::{Report, date_parts, index_text, quarantine, source_folder, unique_child, write_file};
use crate::state::{ItemState, SourceState};
use crate::{Drive, Error, Result, VPath, frontmatter, naming};

pub fn import_gmail_mbox(drive: &Drive, mbox: &Path, vault: &str, account: &str) -> Result<Report> {
    let file = File::open(mbox).map_err(|e| Error::Import(format!("can't open {}: {e}", mbox.display())))?;
    import_mbox_from(drive, BufReader::new(file), "gmail", vault, account)
}

/// Files every email in an mbox read from anywhere (say, a file inside an export's zip) under
/// `/<vault>/<service>/<account>/`: `gmail` for Gmail, `mail` for other mail apps.
pub fn import_mbox_from(
    drive: &Drive,
    mbox: impl BufRead,
    service: &str,
    vault: &str,
    account: &str,
) -> Result<Report> {
    let mut importer = EmailImporter::open_for(drive, service, vault, account)?;
    let mut reader = MboxReader::new(mbox);
    let mut report = Report::default();
    let mut seen = 0;
    while let Some(raw) = reader.next_message()? {
        seen += 1;
        if let Err(e) = importer.import(&raw, &mut report) {
            report.warnings.push(format!("email #{seen}: {e}"));
        }
    }
    importer.finish()?;
    Ok(report)
}

/// Files raw emails (RFC 822 bytes) for one Gmail account. Shared by the Takeout import and live
/// sync, so an email that arrives both ways is only filed once (matched by its Message-ID).
pub struct EmailImporter<'a> {
    drive: &'a Drive,
    base: VPath,
    key: String,
    state: SourceState,
}

impl<'a> EmailImporter<'a> {
    pub fn open(drive: &'a Drive, vault: &str, account: &str) -> Result<Self> {
        Self::open_for(drive, "gmail", vault, account)
    }

    /// The same for another mail service's folder (`mail` for Apple Mail, Thunderbird…).
    pub fn open_for(drive: &'a Drive, service: &str, vault: &str, account: &str) -> Result<Self> {
        let base = source_folder(drive, vault, service, account)?;
        let key = format!("{service} {vault} {account}");
        let state = SourceState::load(drive, &key)?;
        Ok(Self { drive, base, key, state })
    }

    /// Files one email. Returns whether it was new. Each filed email is recorded at once, so an
    /// interrupted import never files it twice.
    pub fn import(&mut self, raw: &[u8], report: &mut Report) -> Result<bool> {
        let added_before = report.added;
        import_message(self.drive, &self.base, &self.key, raw, &mut self.state, report)?;
        Ok(report.added > added_before)
    }

    /// Files one email like [`Self::import`], and says which folder it's in (just made, or filed
    /// before).
    pub fn import_into(&mut self, raw: &[u8], report: &mut Report) -> Result<String> {
        import_message(self.drive, &self.base, &self.key, raw, &mut self.state, report)
    }

    /// Saves what was filed, so the next run skips it.
    pub fn finish(self) -> Result<()> {
        self.state.save(self.drive, &self.key)
    }
}

fn import_message(
    drive: &Drive,
    base: &VPath,
    key: &str,
    raw: &[u8],
    state: &mut SourceState,
    report: &mut Report,
) -> Result<String> {
    let message = MessageParser::default().parse(raw).ok_or_else(|| Error::Import("not a readable email".into()))?;
    let id = email_id(&message, raw);
    if let Some(filed) = state.items.get(&id) {
        report.unchanged += 1;
        return Ok(filed.path.clone());
    }

    let (day, folder_name) = email_place(&message);
    let parent = match day {
        Some(day) => {
            let (year, month, _) = date_parts(day);
            base.join(&year)?.join(&month)?
        }
        None => base.join("undated")?,
    };
    drive.ensure_open()?;
    let parent_os = drive.os_path(&parent);
    fs::create_dir_all(&parent_os)?;
    let recorded: std::collections::HashSet<String> =
        state.items.values().map(|item| crate::vpath::fold(&item.path)).collect();
    let folder_os = naming::create_unique_dir(&parent_os, &naming::sanitize(&folder_name, 120), |existing| {
        // Left by an import that was stopped mid-way (never one that finished, whatever is in it):
        // clear it out and use it again.
        abandoned(existing)
            && folder_in(drive, &parent, existing)
                .filter(|f| !recorded.contains(&crate::vpath::fold(&f.to_string())))
                .is_some_and(|f| remove_email(drive, &f))
            && fs::create_dir(existing).is_ok()
    })?;
    let folder_name =
        folder_os.file_name().and_then(|n| n.to_str()).ok_or_else(|| Error::Import("bad folder name".into()))?;
    let folder = parent.join(folder_name)?;
    let filed = file_message(drive, key, &message, raw, &folder, id, state, report);
    if filed.is_err() {
        // Half-saved (and the folder is this import's own): remove it, so a retry doesn't leave an
        // incomplete copy behind.
        remove_email(drive, &folder);
    }
    filed.map(|()| folder.to_string())
}

/// What an email is remembered by: its Message-ID in angle brackets, or a hash of it without one.
fn email_id(message: &mail_parser::Message<'_>, raw: &[u8]) -> String {
    message
        .message_id()
        .map(|id| format!("<{id}>"))
        .unwrap_or_else(|| format!("hash:{:016x}", naming::stable_hash(raw)))
}

/// The day an email was sent (as its Date header says), and its folder's name before it's made
/// safe: "12 Re: Seed timing – Sarah Chen", or without the day when it has none.
fn email_place(message: &mail_parser::Message<'_>) -> (Option<chrono::NaiveDate>, String) {
    let day = message
        .date()
        .and_then(|d| chrono::NaiveDate::from_ymd_opt(i32::from(d.year), u32::from(d.month), u32::from(d.day)));
    let from = message.from().and_then(|a| a.first());
    let sender = from.and_then(|a| a.name.as_deref().or(a.address.as_deref())).unwrap_or("Unknown sender");
    let subject = message.subject().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("(no subject)");
    let name = match day {
        Some(day) => format!("{} {subject} – {sender}", date_parts(day).2),
        None => format!("{subject} – {sender}"),
    };
    (day, name)
}

/// An email as the import shows it, without saving anything: for mail read live from the service,
/// so it reads exactly like a copied one.
#[derive(Debug, Clone)]
pub struct EmailView {
    /// What the import remembers it by (see [`EmailImporter`]): its Message-ID in angle brackets.
    pub id: String,
    /// The day it was sent, as its Date header says.
    pub day: Option<chrono::NaiveDate>,
    /// Its folder's name, made safe: "12 Re Seed timing – Sarah Chen".
    pub folder: String,
    /// Its message.md: headers, then the body as text (attachments are only named).
    pub text: String,
    pub headers: std::collections::BTreeMap<String, Value>,
}

/// How the import would file a raw email (RFC 822 bytes). Only the headers are needed for its
/// place; `text` is the full message.md when the whole email is given.
pub fn view_email(raw: &[u8]) -> Result<EmailView> {
    let message = MessageParser::default().parse(raw).ok_or_else(|| Error::Import("not a readable email".into()))?;
    let (day, folder) = email_place(&message);
    let folder = naming::sanitize(&folder, 120);
    let attachments: Vec<String> = message
        .attachments()
        .filter_map(|part| part.attachment_name().map(|name| naming::sanitize(name, 150)))
        .collect();
    let fields = message_headers(&message, raw, &attachments);
    let headers = fields.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect();
    let text = message_text(&message, &fields);
    Ok(EmailView { id: email_id(&message, raw), day, folder, text, headers })
}

/// The filed emails of an account sent before `before` (by the day in their folder's place), as
/// (what the import remembers each by, its folder): its Message-ID in angle brackets, or a hash
/// of it without one. Undated emails aren't.
pub fn filed_before(
    drive: &Drive,
    service: &str,
    vault: &str,
    account: &str,
    before: chrono::NaiveDate,
) -> Result<Vec<(String, String)>> {
    let base = source_folder(drive, vault, service, account)?;
    let state = SourceState::load(drive, &format!("{service} {vault} {account}"))?;
    Ok(state
        .items
        .into_iter()
        .filter(|(_, item)| filed_day(&base, &item.path).is_some_and(|day| day < before))
        .map(|(id, item)| (id, item.path))
        .collect())
}

/// Removes these filed emails of an account (by folder) that were sent before `before`, with
/// their searchable text, and forgets them so they could be filed again. Only the folders in
/// `only` go: the caller says which copies are safe to remove (the service still has them).
/// Undated emails stay. Returns the folders removed.
pub fn remove_before(
    drive: &Drive,
    service: &str,
    vault: &str,
    account: &str,
    before: chrono::NaiveDate,
    only: &std::collections::HashSet<String>,
) -> Result<Vec<String>> {
    let base = source_folder(drive, vault, service, account)?;
    let key = format!("{service} {vault} {account}");
    let mut state = SourceState::load(drive, &key)?;
    let old: Vec<(String, String)> = state
        .items
        .iter()
        .filter(|(_, item)| only.contains(&item.path))
        .filter(|(_, item)| filed_day(&base, &item.path).is_some_and(|day| day < before))
        .map(|(id, item)| (id.clone(), item.path.clone()))
        .collect();
    if old.is_empty() {
        return Ok(Vec::new());
    }
    drive.ensure_open()?;
    let mut removed = Vec::new();
    for (id, path) in old {
        let Ok(folder) = VPath::parse(&path) else { continue };
        if drive.os_path(&folder).exists() && !remove_email(drive, &folder) {
            continue; // kept, and remembered, so it's never filed twice
        }
        state.items.remove(&id);
        // The month and year folders it leaves empty go too.
        let mut up = folder.parent();
        while let Some(dir) = up.filter(|d| d.starts_with(&base) && *d != base) {
            if fs::remove_dir(drive.os_path(&dir)).is_err() {
                break;
            }
            up = dir.parent();
        }
        removed.push(path);
    }
    state.save(drive, &key)?;
    Ok(removed)
}

/// What an email without a Message-ID is recognised by when it arrives another way (read live
/// from Gmail, say): when it was sent, to the minute, who sent it and its subject, from its
/// headers as message.md lists them. `None` without a date.
pub fn fingerprint(headers: &std::collections::BTreeMap<String, Value>) -> Option<String> {
    let text = |key: &str| headers.get(key).and_then(Value::as_str).unwrap_or_default();
    let sent = chrono::DateTime::parse_from_rfc3339(text("date")).ok()?.with_timezone(&chrono::Utc);
    Some(format!("{}\u{1f}{}\u{1f}{}", sent.format("%Y-%m-%d %H:%M"), text("from"), text("subject")))
}

/// The [`fingerprint`] of a filed email, from its message.md (`folder` is its folder).
pub fn fingerprint_of(drive: &Drive, folder: &str) -> Option<String> {
    let message = VPath::parse(folder).ok()?.join("message.md").ok()?;
    let text = fs::read_to_string(drive.os_path(&message)).ok()?;
    let (headers, _) = frontmatter::parse(&text)?;
    fingerprint(&headers)
}

/// The day in a filed email's place, `<base>/2026/05/12 Subject – Sender`.
fn filed_day(base: &VPath, path: &str) -> Option<chrono::NaiveDate> {
    let path = VPath::parse(path).ok()?;
    if !path.starts_with(base) {
        return None;
    }
    let [year, month, name] = &path.parts()[base.parts().len()..] else { return None };
    let day = name.get(..2)?;
    chrono::NaiveDate::from_ymd_opt(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
}

/// An email folder whose import was stopped part-way: saved emails always have a message.md with
/// headers, while this one's is still the empty placeholder — and has been for a while, so an
/// import still writing it is never touched.
fn abandoned(folder: &std::path::Path) -> bool {
    fs::metadata(folder.join("message.md"))
        .is_ok_and(|m| m.len() == 0 && m.modified().is_ok_and(|t| t.elapsed().is_ok_and(|age| age.as_secs() > 600)))
}

fn folder_in(drive: &Drive, parent: &VPath, os: &std::path::Path) -> Option<VPath> {
    parent.join(os.file_name()?.to_str()?).ok().filter(|f| drive.os_path(f) == os)
}

/// Removes an email's folder and its searchable text.
fn remove_email(drive: &Drive, folder: &VPath) -> bool {
    if let Ok(message) = folder.join("message.md")
        && let Some(text) = drive.text_path(&message).parent()
    {
        let _ = fs::remove_dir_all(text);
    }
    fs::remove_dir_all(drive.os_path(folder)).is_ok()
}

/// Saves one email's attachments and message.md into its new, empty folder.
#[allow(clippy::too_many_arguments)]
fn file_message(
    drive: &Drive,
    key: &str,
    message: &mail_parser::Message<'_>,
    raw: &[u8],
    folder: &VPath,
    id: String,
    state: &mut SourceState,
    report: &mut Report,
) -> Result<()> {
    let folder_os = drive.os_path(folder);
    let timestamp = message.date().map(|d| d.to_timestamp());
    // Taken first, so no attachment name the disk treats as the same ("MESSAGE.md", "meſſage.md")
    // can be saved over it, or have it saved over them.
    let message_os = folder_os.join("message.md");
    write_file(&message_os, b"")?;

    // Then the attachments, so message.md can list the names they were saved under.
    let mut saved = Vec::new();
    for (i, part) in message.attachments().enumerate() {
        // Everything here comes from the email's sender: the name and the type are untrusted.
        let ext: String = match part.content_type().map(|c| (c.ctype(), c.subtype().unwrap_or_default())) {
            Some(("message", "rfc822")) => "eml".to_owned(),
            Some((_, subtype)) => {
                subtype.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-')).take(16).collect()
            }
            None => String::new(),
        };
        let fallback =
            if ext.is_empty() { format!("attachment-{}", i + 1) } else { format!("attachment-{}.{ext}", i + 1) };
        let mut name = part.attachment_name().unwrap_or(&fallback).to_owned();
        // `message.md` is the email itself; an attachment can't take its place.
        if crate::naming::sanitize(&name, 150).eq_ignore_ascii_case("message.md") {
            name = format!("attachment {name}");
        }
        // A drive path (checked by VPath), never a raw join, so no name can lead outside the email's folder.
        let target = unique_child(drive, folder, &name)?;
        let Some(saved_name) = target.name().map(str::to_owned) else {
            continue;
        };
        let target_os = drive.os_path(&target);
        let bytes = part.contents();
        write_file(&target_os, bytes)?;
        // Came from someone else: macOS warns before it can run.
        quarantine(&target_os);
        report.bytes_written += bytes.len() as u64;
        if let Some(ts) = timestamp {
            naming::set_mtime(&target_os, ts);
        }
        index_text(drive, &target, report)?;
        saved.push(saved_name);
    }

    let text = message_text(message, &message_headers(message, raw, &saved));
    write_file(&message_os, text.as_bytes())?;
    report.bytes_written += text.len() as u64;
    if let Some(ts) = timestamp {
        naming::set_mtime(&message_os, ts);
    }

    state.record(drive, key, id, ItemState { path: folder.to_string(), version: None })?;
    report.added += 1;
    Ok(())
}

/// An email's headers as message.md lists them, with the names its attachments were saved under.
fn message_headers(
    message: &mail_parser::Message<'_>,
    raw: &[u8],
    attachments: &[String],
) -> Vec<(&'static str, Value)> {
    let addresses = |a: Option<&mail_parser::Address<'_>>| -> Value {
        a.map(|a| a.iter().map(format_address).collect::<Vec<_>>()).unwrap_or_default().into()
    };
    let from = message.from().and_then(|a| a.first());
    let subject = message.subject().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("(no subject)");
    // Gmail's own headers come first (Takeout and live sync both put them on top); later copies
    // were written by the sender and could forge labels or threads.
    let labels: Vec<String> = first_header(raw, "X-Gmail-Labels")
        .map(|l| l.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    let thread_id = first_header(raw, "X-GM-THRID").unwrap_or_default();
    vec![
        ("from", from.map(format_address).unwrap_or_default().into()),
        ("to", addresses(message.to())),
        ("cc", addresses(message.cc())),
        ("date", message.date().map(|d| d.to_rfc3339()).unwrap_or_default().into()),
        ("subject", subject.into()),
        ("labels", json!(labels)),
        ("attachments", json!(attachments)),
        ("message_id", message.message_id().unwrap_or_default().into()),
        ("thread_id", thread_id.into()),
    ]
}

/// An email's message.md: its headers, then the body as text.
fn message_text(message: &mail_parser::Message<'_>, headers: &[(&'static str, Value)]) -> String {
    let body = message_body(message);
    format!("{}\n{}\n", frontmatter::render(headers), body.trim_end())
}

/// The first value of a header in a raw message (folded lines joined), ignoring later copies.
fn first_header(raw: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let head = text.split("\r\n\r\n").next().unwrap_or_default();
    let head = head.split("\n\n").next().unwrap_or_default();
    let mut lines = head.lines().peekable();
    while let Some(line) = lines.next() {
        let Some((key, value)) = line.split_once(':') else { continue };
        if !key.trim().eq_ignore_ascii_case(name) {
            continue;
        }
        let mut value = value.trim().to_owned();
        while let Some(next) = lines.peek() {
            if !next.starts_with([' ', '\t']) {
                break;
            }
            value.push(' ');
            value.push_str(next.trim());
            lines.next();
        }
        return Some(value);
    }
    None
}

/// Splits an mbox stream into messages. A line starting with `From ` begins a new message when it
/// is the first line or follows a blank line; `>From ` escapes in bodies are undone.
struct MboxReader<R> {
    inner: R,
    started: bool,
    previous_blank: bool,
    done: bool,
}

impl<R: BufRead> MboxReader<R> {
    fn new(inner: R) -> Self {
        Self { inner, started: false, previous_blank: true, done: false }
    }

    fn next_message(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        if self.done {
            return Ok(None);
        }
        let mut message = Vec::new();
        let mut line = Vec::new();
        loop {
            line.clear();
            if self.inner.read_until(b'\n', &mut line)? == 0 {
                self.done = true;
                return Ok(non_empty(message));
            }
            let separator = self.previous_blank && looks_like_separator(&line);
            self.previous_blank = line == b"\n" || line == b"\r\n";
            if separator {
                let first = !self.started;
                self.started = true;
                if !first && let Some(message) = non_empty(std::mem::take(&mut message)) {
                    return Ok(Some(message));
                }
                continue;
            }
            self.started = true;
            let unescaped = match line.iter().position(|&b| b != b'>') {
                Some(n) if n > 0 && line[n..].starts_with(b"From ") => &line[1..],
                _ => &line[..],
            };
            message.extend_from_slice(unescaped);
        }
    }
}

/// The envelope line that starts each message: `From <sender> <weekday> <month> <day> <time> [zone] <year>`,
/// e.g. Takeout's `From 1712@xxx Sat Jan 01 00:00:00 +0000 2026`. Strict, so a body line like
/// "From 9:00 to 17:00 in 2026…" after a blank line never splits an email in two.
fn looks_like_separator(line: &[u8]) -> bool {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let Ok(text) = std::str::from_utf8(line) else {
        return false;
    };
    let words: Vec<&str> = text.split_whitespace().collect();
    let [from, sender, day, month, date, time, rest @ ..] = words.as_slice() else {
        return false;
    };
    let is_time = |t: &str| {
        let parts: Vec<&str> = t.split(':').collect();
        (2..=3).contains(&parts.len()) && parts.iter().all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_digit()))
    };
    let year = rest.last().copied().unwrap_or_default();
    *from == "From"
        && (sender.contains('@') || *sender == "MAILER-DAEMON")
        && DAYS.contains(day)
        && MONTHS.contains(month)
        && date.parse::<u8>().is_ok_and(|d| (1..=31).contains(&d))
        && is_time(time)
        && rest.len() <= 2
        && year.len() == 4
        && year.bytes().all(|b| b.is_ascii_digit())
}

fn non_empty(message: Vec<u8>) -> Option<Vec<u8>> {
    message.iter().any(|b| !b.is_ascii_whitespace()).then_some(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(input: &str) -> Vec<String> {
        let mut reader = MboxReader::new(input.as_bytes());
        let mut out = Vec::new();
        while let Some(m) = reader.next_message().expect("read") {
            out.push(String::from_utf8(m).expect("utf8"));
        }
        out
    }

    #[test]
    fn messages_split_on_from_lines_after_blank_lines() {
        let mbox = "From 1@x Mon Jan 1 00:00:00 2026\nSubject: one\n\nFrom here on it's body.\n\nFrom 2@x Tue Jan 2 00:00:00 +0000 2026\nSubject: two\n\nbody\n";
        let messages = split(mbox);
        assert_eq!(messages.len(), 2);
        assert!(messages[0].contains("From here on it's body."));
        assert!(messages[1].starts_with("Subject: two"));
    }

    #[test]
    fn escaped_from_lines_are_restored() {
        let messages = split("From 1@x Mon Jan 1 00:00:00 2026\nSubject: s\n\n>From the start\n>>From deeper\n");
        assert!(messages[0].contains("\nFrom the start\n>From deeper\n"), "{}", messages[0]);
    }

    #[test]
    fn body_lines_that_merely_start_with_from_do_not_split_an_email() {
        let mbox = "From 1@x Mon Jan 01 00:00:00 +0000 2026\nSubject: away\n\nHi,\n\nFrom 9:00 to 17:00 in 2026 I will be away.\n\nFrom Monday Jan 5 at 10:00 2026 I'm back.\n";
        let messages = split(mbox);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].contains("I'm back"));
    }

    #[test]
    fn classic_and_takeout_envelopes_are_recognised() {
        assert!(looks_like_separator(b"From 1799111@xxx Tue May 12 16:14:00 +0000 2026\r\n"));
        assert!(looks_like_separator(b"From alex@example.com Mon Jan  1 00:00:00 2026\n"));
        assert!(!looks_like_separator(b"From 9:00 to 17:00 in 2026 I will be away.\n"));
    }

    #[test]
    fn a_body_line_mimicking_an_envelope_without_an_address_is_body() {
        let messages = split(
            "From 1@x Mon Jan 01 00:00:00 +0000 2026\nSubject: s\n\nHi\n\nFrom me Mon Jan 5 10:00 2026\nstill body\n",
        );
        assert_eq!(messages.len(), 1, "{messages:?}");
    }

    #[test]
    fn only_the_first_gmail_header_counts() {
        let raw = b"X-Gmail-Labels: Spam\r\nX-GM-THRID: 111\r\nFrom: a@b.c\r\nX-Gmail-Labels: Inbox,Sent\r\n\r\nX-Gmail-Labels: body\r\n";
        assert_eq!(first_header(raw, "X-Gmail-Labels").as_deref(), Some("Spam"));
        assert_eq!(first_header(raw, "x-gm-thrid").as_deref(), Some("111"));
        assert_eq!(first_header(b"Subject: long\n  continued\n\nbody", "subject").as_deref(), Some("long continued"));
    }

    #[test]
    fn a_single_eml_without_separator_is_one_message() {
        assert_eq!(split("Subject: lone\n\nhello\n").len(), 1);
    }
}
