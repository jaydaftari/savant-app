//! Mailboxes from Apple Mail, Thunderbird or any app that saves `.mbox` files. Each email becomes a
//! folder, the same way Gmail's do:
//!
//! ```text
//! /personal/mail/alex@icloud.com/2026/05/12 Re Seed timing – Sarah Chen/
//!     message.md           headers (from, to, date, subject; the mailbox as its label) + the body
//!     Term_Sheet.pdf       attachments, exactly as sent
//! ```
//!
//! Apple Mail's "Export Mailbox…" saves a `Name.mbox` folder holding a file called `mbox`.
//! Thunderbird keeps each mail folder as a file with no extension (`Inbox`, `Inbox.sbd/Receipts`),
//! and its ImportExportTools add-on saves `.mbox` or `.eml` files. All of them are found, by name or
//! by their first line. An email that's in two mailboxes is filed once.

use std::io::{self, BufRead, BufReader, Read};

use regex::Regex;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::Report;
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::one_line;
use crate::ingest::mbox::{EmailImporter, import_mbox_from};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "mail",
    name: "Apple Mail or Thunderbird",
    category: Category::Email,
    service: "mail",
    brings: "Every email in the mailboxes you export, with attachments.",
    steps: &[
        "In Apple Mail select one or more mailboxes, then Mailbox → Export Mailbox… and choose a folder.",
        "In Thunderbird export folders as mbox with the ImportExportTools NG add-on, or use the Mail folder in your Thunderbird profile.",
        "Pick the folder that was saved (or a .mbox file) and import it.",
    ],
    url: None,
    accepts: &["mbox", "eml", "zip"],
    live: None,
    default_vault: "personal",
    unit: ("email", "emails"),
};

/// Files that are never mailboxes, though they sit beside them (Thunderbird's indexes, Apple
/// Mail's table of contents…), so they aren't read to check.
const NOT_MAIL: &[&str] = &[
    "msf", "plist", "dat", "json", "jsonlz4", "mozlz4", "sqlite", "sqlite-wal", "sqlite-shm", "db", "html", "htm",
    "js", "css", "xml", "rdf", "txt", "md", "csv", "log", "ini", "lock", "png", "jpg", "jpeg", "gif", "pdf", "zip",
    "emlx", "toc", "bak", "tmp",
];

/// A mailbox found in the export.
struct Mailbox<'a> {
    entry: &'a str,
    /// "Work/Clients", when the export says.
    name: Option<String>,
    /// Named as a mailbox (`mbox`, `.mbox`), so it isn't checked by its first line.
    named: bool,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut mailboxes = Vec::new();
    let mut emails = Vec::new();
    for entry in export.names() {
        if entry.split('/').any(|p| p.starts_with('.') || p == "__MACOSX") {
            continue;
        }
        let file = archive::file_name(entry);
        let lower = file.to_ascii_lowercase();
        let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or_default();
        if ext == "eml" {
            emails.push(entry);
        } else if lower == "mbox" || ext == "mbox" || ext == "mbx" {
            mailboxes.push(Mailbox { entry, name: mailbox_name(entry), named: true });
        } else if lower != "table_of_contents" && !NOT_MAIL.contains(&ext) {
            mailboxes.push(Mailbox { entry, name: mailbox_name(entry), named: false });
        }
    }
    // The inbox first, so the account is read from mail sent to it; sent mail last.
    mailboxes.sort_by_key(|m| (priority(m.name.as_deref()), m.name.clone(), m.entry));
    emails.sort_unstable();

    let mut account: Option<String> = None;
    let mut report = Report::default();
    let mut found = 0;
    for mailbox in &mailboxes {
        // Read whole (up to the export's size limit), then split email by email without copying.
        let bytes = match export.read(mailbox.entry) {
            Ok(bytes) => bytes,
            Err(e) => {
                if mailbox.named {
                    report.warnings.push(format!("{}: {e}", mailbox.entry));
                }
                continue;
            }
        };
        if !mailbox.named && !looks_like_mbox(&bytes) {
            continue;
        }
        found += 1;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let account = account
            .get_or_insert_with(|| target.account(account_in(&bytes, priority(mailbox.name.as_deref()) == 2)))
            .clone();
        // An email that can't be read is a warning in the report; failing to write to the drive stops here.
        let labelled = BufReader::new(Labelled::new(&bytes[..], mailbox.name.as_deref()));
        let part = import_mbox_from(drive, labelled, INFO.service, target.vault, &account)?;
        add(&mut report, part, mailbox.name.as_deref().unwrap_or(mailbox.entry));
    }

    // Single emails go in after the mailboxes (one importer at a time keeps one record of what's filed).
    if !emails.is_empty() {
        let mut importer: Option<EmailImporter<'_>> = None;
        for entry in emails {
            let raw = match export.read(entry) {
                Ok(raw) => raw,
                Err(e) => {
                    report.warnings.push(format!("{entry}: {e}"));
                    continue;
                }
            };
            found += 1;
            let folder = archive::parent(entry).rsplit('/').next().filter(|f| !f.is_empty()).map(strip_box);
            if importer.is_none() {
                let account = account.get_or_insert_with(|| target.account(account_in(&raw, false)));
                importer = Some(EmailImporter::open_for(drive, INFO.service, target.vault, account)?);
            }
            let Some(importer) = importer.as_mut() else { continue };
            let mut labelled = match &folder {
                Some(name) => format!("X-Gmail-Labels: {}\r\n", label(name)).into_bytes(),
                None => Vec::new(),
            };
            labelled.extend_from_slice(&raw);
            if let Err(e) = importer.import(&labelled, &mut report) {
                report.warnings.push(format!("{entry}: {e}"));
            }
        }
        if let Some(importer) = importer {
            importer.finish()?;
        }
    }

    if found == 0 {
        return Err(Error::Import(
            "this doesn't look like a mailbox export: pick the folder Apple Mail's Export Mailbox saved, a Thunderbird mail folder, or a .mbox file".into(),
        ));
    }
    Ok(report)
}

/// The mailbox a file is, from its place in the export: `Work.mbox/Clients.mbox/mbox` (Apple
/// Mail) → "Work/Clients", `Local Folders/Inbox.sbd/Receipts` (Thunderbird) → "Inbox/Receipts",
/// `Archive.mbox` → "Archive". `None` for a bare `mbox` (its folder's name wasn't part of the export).
fn mailbox_name(entry: &str) -> Option<String> {
    let parts: Vec<&str> = entry.split('/').collect();
    let (file, folders) = parts.split_last()?;
    let mut names = Vec::new();
    if !file.eq_ignore_ascii_case("mbox") {
        names.push(strip_box(file));
    }
    for folder in folders.iter().rev() {
        let lower = folder.to_ascii_lowercase();
        if !(lower.ends_with(".mbox") || lower.ends_with(".sbd")) {
            break;
        }
        names.push(strip_box(folder));
    }
    names.reverse();
    let name = names.join("/");
    (!name.is_empty()).then_some(name)
}

/// "Work.mbox" → "Work", "Inbox.sbd" → "Inbox".
fn strip_box(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    [".mbox", ".mbx", ".sbd"]
        .iter()
        .find(|ext| lower.ends_with(*ext) && name.len() > ext.len())
        .map_or(name, |ext| &name[..name.len() - ext.len()])
        .to_owned()
}

/// 0 for the inbox, 2 for mail you wrote (sent, drafts), 1 for the rest.
fn priority(name: Option<&str>) -> u8 {
    let last = name.and_then(|n| n.rsplit('/').next()).unwrap_or_default().to_lowercase();
    match last.as_str() {
        "inbox" => 0,
        "sent" | "sent messages" | "sent items" | "sent mail" | "drafts" | "outbox" => 2,
        _ => 1,
    }
}

/// The mailbox name as a label: one line, and without commas (they separate labels).
fn label(name: &str) -> String {
    one_line(&name.replace(',', " "))
}

/// Whether a file is an mbox: its first line starts with "From ".
fn looks_like_mbox(bytes: &[u8]) -> bool {
    bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes).starts_with(b"From ")
}

/// The address mail in a mailbox was sent to, from the first email's headers: Delivered-To (or
/// X-Original-To), else the first To. In mail you wrote (`sent`), From instead.
fn account_in(raw: &[u8], sent: bool) -> Option<String> {
    let start = &raw[..raw.len().min(64 * 1024)];
    let head_end = start.windows(2).position(|w| w == b"\n\n");
    let head_end = start.windows(4).position(|w| w == b"\r\n\r\n").into_iter().chain(head_end).min();
    let head = String::from_utf8_lossy(&start[..head_end.unwrap_or(start.len())]);
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in head.lines() {
        if line.starts_with("From ") && headers.is_empty() {
            continue; // the mbox envelope line
        }
        if line.starts_with([' ', '\t']) {
            if let Some((_, value)) = headers.last_mut() {
                value.push(' ');
                value.push_str(line.trim());
            }
        } else if let Some((key, value)) = line.split_once(':') {
            headers.push((key.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    let address = Regex::new(r"[A-Za-z0-9._%+'-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}").ok()?;
    let order: &[&str] = if sent { &["from"] } else { &["delivered-to", "x-original-to", "to"] };
    order.iter().find_map(|want| {
        headers.iter().filter(|(k, _)| k == want).find_map(|(_, v)| address.find(v)).map(|m| m.as_str().to_lowercase())
    })
}

/// Adds what one mailbox brought in to the total.
fn add(total: &mut Report, part: Report, mailbox: &str) {
    total.added += part.added;
    total.updated += part.updated;
    total.unchanged += part.unchanged;
    total.texts_extracted += part.texts_extracted;
    total.bytes_written += part.bytes_written;
    total.warnings.extend(part.warnings.into_iter().map(|w| format!("{mailbox}: {w}")));
}

/// An mbox read line by line, with each email's envelope line rewritten in the form the mbox
/// reader splits on (Thunderbird writes "From - <date>", without an address) and the mailbox's
/// name added as the email's first header, so it's kept as its label.
struct Labelled<R> {
    inner: R,
    label: Option<String>,
    line: Vec<u8>,
    out: Vec<u8>,
    at: usize,
    started: bool,
    previous_blank: bool,
}

impl<R: BufRead> Labelled<R> {
    fn new(inner: R, mailbox: Option<&str>) -> Self {
        Self {
            inner,
            label: mailbox.map(label).filter(|l| !l.is_empty()),
            line: Vec::new(),
            out: Vec::new(),
            at: 0,
            started: false,
            previous_blank: true,
        }
    }

    /// The next line's worth of output, or `false` at the end.
    fn next_line(&mut self) -> io::Result<bool> {
        self.out.clear();
        self.at = 0;
        loop {
            self.line.clear();
            if self.inner.read_until(b'\n', &mut self.line)? == 0 {
                return Ok(false);
            }
            let blank = self.line.iter().all(u8::is_ascii_whitespace);
            if !self.started && blank {
                continue; // blank lines before the first email
            }
            let envelope = self.previous_blank && is_envelope(&self.line);
            if envelope || !self.started {
                let end: &[u8] = if self.line.ends_with(b"\r\n") { b"\r\n" } else { b"\n" };
                self.out.extend_from_slice(b"From MAILER-DAEMON Thu Jan 01 00:00:00 1970");
                self.out.extend_from_slice(end);
                if let Some(label) = &self.label {
                    self.out.extend_from_slice(format!("X-Gmail-Labels: {label}").as_bytes());
                    self.out.extend_from_slice(end);
                }
            }
            if !envelope {
                self.out.extend_from_slice(&self.line);
            }
            self.started = true;
            self.previous_blank = blank;
            return Ok(true);
        }
    }
}

impl<R: BufRead> Read for Labelled<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at == self.out.len() && !self.next_line()? {
            return Ok(0);
        }
        let n = buf.len().min(self.out.len() - self.at);
        buf[..n].copy_from_slice(&self.out[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// The line that starts each email: `From <sender> <weekday> <month> <day> <time> [zone] <year>`,
/// where the sender is an address, MAILER-DAEMON, or "-" (Thunderbird). Strict, so a body line like
/// "From 9:00 to 17:00 in 2026…" after a blank line never splits an email in two.
fn is_envelope(line: &[u8]) -> bool {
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
        && (sender.contains('@') || *sender == "MAILER-DAEMON" || *sender == "-")
        && DAYS.contains(day)
        && MONTHS.contains(month)
        && date.parse::<u8>().is_ok_and(|d| (1..=31).contains(&d))
        && is_time(time)
        && rest.len() <= 2
        && year.len() == 4
        && year.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labelled(mbox: &str, mailbox: Option<&str>) -> String {
        let mut out = String::new();
        Labelled::new(mbox.as_bytes(), mailbox).read_to_string(&mut out).expect("read");
        out
    }

    #[test]
    fn thunderbird_envelopes_are_recognised_and_each_email_gets_its_mailbox() {
        let mbox = "\nFrom - Tue Mar 25 14:59:59 2025\r\nX-Mozilla-Status: 0001\r\nSubject: one\r\n\r\nFrom 9:00 to 17:00 in 2026 I'm out.\r\n\r\nFrom - Wed May 06 09:45:00 2025\r\nSubject: two\r\n\r\nbody\r\n";
        let out = labelled(mbox, Some("Inbox/Receipts, 2025"));
        let envelopes =
            out.matches("From MAILER-DAEMON Thu Jan 01 00:00:00 1970\r\nX-Gmail-Labels: Inbox/Receipts 2025\r\n");
        assert_eq!(envelopes.count(), 2, "{out}");
        assert!(out.contains("\r\nFrom 9:00 to 17:00 in 2026 I'm out.\r\n"), "body lines stay as they are: {out}");
        assert!(!out.contains("From - "), "{out}");
        // A file that isn't an mbox at all is one email.
        assert!(
            labelled("Subject: lone\n\nhi\n", None)
                .starts_with("From MAILER-DAEMON Thu Jan 01 00:00:00 1970\nSubject: lone\n")
        );
    }

    #[test]
    fn envelope_lines_are_strict() {
        assert!(is_envelope(b"From - Tue Mar 25 14:59:59 2025\n"));
        assert!(is_envelope(b"From alex@icloud.com Mon Jan  5 10:00:00 2026\n"));
        assert!(!is_envelope(b"From me Mon Jan 5 10:00 2026\n"));
        assert!(!is_envelope(b"From - the team\n"));
        assert!(looks_like_mbox(b"\xef\xbb\xbfFrom - Tue Mar 25 14:59:59 2025\n"));
        assert!(!looks_like_mbox(b"# Mail filters\n"));
    }

    #[test]
    fn mailbox_names_come_from_apple_and_thunderbird_folders() {
        assert_eq!(mailbox_name("Mail export/Work.mbox/Clients.mbox/mbox").as_deref(), Some("Work/Clients"));
        assert_eq!(mailbox_name("Mail/Local Folders/Inbox.sbd/Receipts").as_deref(), Some("Inbox/Receipts"));
        assert_eq!(mailbox_name("Archive 2024.mbox").as_deref(), Some("Archive 2024"));
        assert_eq!(mailbox_name("mbox"), None);
        assert_eq!(priority(Some("Inbox")), 0);
        assert_eq!(priority(Some("[Gmail]/Sent Mail")), 2);
    }

    #[test]
    fn the_account_is_who_the_mail_was_delivered_to() {
        let inbox = b"From - Tue Mar 25 14:59:59 2025\nFrom: Sarah Chen <sarah@northstar.vc>\nTo: Team <team@acme.io>,\n  Alex <alex@icloud.com>\nDelivered-To: Alex@iCloud.com\n\nhi\n";
        assert_eq!(account_in(inbox, false).as_deref(), Some("alex@icloud.com"));
        let to_only = b"From: s@n.vc\nTo: \"Alex M\" <alex@icloud.com>\n\nDelivered-To: body@x.io\n";
        assert_eq!(account_in(to_only, false).as_deref(), Some("alex@icloud.com"));
        assert_eq!(account_in(inbox, true).as_deref(), Some("sarah@northstar.vc"), "mail you wrote is from you");
        assert_eq!(account_in(b"Subject: none\n\n", false), None);
    }
}
