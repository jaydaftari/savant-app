//! Contacts from vCard files (.vcf): Google Contacts, Apple Contacts, Outlook, phones, or Google
//! Takeout's "Contacts". One document per person, with every email, phone and address:
//!
//! ```text
//! /personal/contacts/me/Sarah Chen.md
//! /personal/contacts/me/Sam Lee.md
//! ```
//!
//! vCard 2.1, 3.0 and 4.0 are read (photos are left out). A person keeps their file when they're
//! edited, and someone who is in several files (Takeout has one per group) is filed once.

use std::collections::HashMap;

use chrono::NaiveDate;
use serde_json::json;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::Archive;
use crate::ingest::calendar::{Line, decode, parse_line, split_unescaped, unescape, unfold};
use crate::ingest::doc::{Doc, one_line, put_doc};
use crate::ingest::keep::ItemFiles;
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "contacts",
    name: "Contacts (.vcf)",
    category: Category::Notes,
    service: "contacts",
    brings: "People, with their emails, phones, addresses and notes.",
    steps: &[
        "Export contacts as a vCard: Google Contacts → Export → vCard; Apple Contacts → File → Export → Export vCard.",
        "Pick the .vcf file and import it.",
    ],
    url: None,
    accepts: &["vcf", "zip"],
    live: Some("google"),
    default_vault: "personal",
    unit: ("contact", "contacts"),
};

/// A value and its label ("work", "mobile"…, or "").
type Labelled = (String, String);

#[derive(Default)]
struct Contact {
    uid: Option<String>,
    /// FN, the name as shown.
    full_name: String,
    /// From N: "Dr Sarah J Chen".
    structured_name: String,
    nicknames: Vec<String>,
    organization: Option<String>,
    title: Option<String>,
    emails: Vec<Labelled>,
    phones: Vec<Labelled>,
    addresses: Vec<Labelled>,
    websites: Vec<Labelled>,
    profiles: Vec<Labelled>,
    /// ("12 April 1988", "Birthday").
    dates: Vec<Labelled>,
    notes: Vec<String>,
    groups: Vec<String>,
    /// A group card (Apple's way of storing groups), not a person.
    is_group: bool,
    members: Vec<String>,
}

impl Contact {
    fn display_name(&self) -> String {
        [&self.full_name, &self.structured_name]
            .into_iter()
            .chain(&self.nicknames)
            .chain(&self.organization)
            .chain(self.emails.iter().map(|(v, _)| v))
            .chain(self.phones.iter().map(|(v, _)| v))
            .find(|n| !n.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| "Unnamed contact".to_owned())
    }

    /// The same person from another file: what this card lacks is taken from it.
    fn absorb(&mut self, other: Self) {
        let fill = |mine: &mut Option<String>, theirs: Option<String>| {
            if mine.is_none() {
                *mine = theirs;
            }
        };
        fill(&mut self.organization, other.organization);
        fill(&mut self.title, other.title);
        for (mine, theirs) in [
            (&mut self.emails, other.emails),
            (&mut self.phones, other.phones),
            (&mut self.addresses, other.addresses),
            (&mut self.websites, other.websites),
            (&mut self.profiles, other.profiles),
            (&mut self.dates, other.dates),
        ] {
            for item in theirs {
                if !mine.iter().any(|(v, _)| v.eq_ignore_ascii_case(&item.0)) {
                    mine.push(item);
                }
            }
        }
        for (mine, theirs) in [(&mut self.notes, other.notes), (&mut self.groups, other.groups)] {
            for item in theirs {
                if !mine.contains(&item) {
                    mine.push(item);
                }
            }
        }
    }

    /// Who this is across imports: the card's UID, or (Google's cards have none) the name and the
    /// first email or phone.
    fn key(&self, name: &str) -> String {
        if let Some(uid) = &self.uid {
            return format!("uid {uid}");
        }
        let name = name.to_lowercase();
        if let Some((email, _)) = self.emails.first() {
            return format!("name {name}|{}", email.to_lowercase());
        }
        if let Some((phone, _)) = self.phones.first() {
            let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
            return format!("name {name}|{digits}");
        }
        format!("name {name}")
    }
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut report = Report::default();
    let mut cards = Vec::new();
    let mut recognised = false;
    for name in export.matching(|n| n.ends_with(".vcf") || n.ends_with(".vcard")) {
        let found = parse_cards(&export.read(name)?);
        recognised |= !found.is_empty();
        cards.extend(found);
    }
    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a contacts export: pick the .vcf file your contacts app exported".into(),
        ));
    }

    // Group cards name their members; everyone else is a person, filed once however many files
    // they're in. Two cards with only the same name are one person only if they say the same.
    let (groups, people): (Vec<Contact>, Vec<Contact>) = cards.into_iter().partition(|c| c.is_group);
    let mut by_key: Vec<(String, Contact)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for person in people {
        let name = person.display_name();
        let mut key = person.key(&name);
        if !key.contains('|') && !key.starts_with("uid ") {
            let card = contact_doc(&person, &name).render();
            key = format!("{key}|{:016x}", crate::naming::stable_hash(card.as_bytes()));
        }
        match index.get(&key) {
            Some(&i) => by_key[i].1.absorb(person),
            None => {
                index.insert(key.clone(), by_key.len());
                by_key.push((key, person));
            }
        }
    }
    for group in &groups {
        let title = group.display_name();
        for (_, person) in &mut by_key {
            let member = person.uid.as_deref().is_some_and(|uid| group.members.iter().any(|m| m == uid));
            if member && !person.groups.contains(&title) {
                person.groups.push(title.clone());
            }
        }
    }

    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut files = ItemFiles::load(drive, format!("contacts {} {account}", target.vault))?;
    for (key, person) in &by_key {
        let name = person.display_name();
        let path = files.path(drive, key, &base, &name)?;
        put_doc(drive, &path, &contact_doc(person, &name), None, &mut report)?;
    }
    files.save(drive)?;
    Ok(report)
}

/// Every card in a .vcf file.
fn parse_cards(bytes: &[u8]) -> Vec<Contact> {
    let unfolded = unfold(bytes);
    let mut lines = unfolded.split(|&b| b == b'\n').map(|l| decode(l.strip_suffix(b"\r").unwrap_or(l)));
    // vCard 2.1 wraps quoted-printable values with a `=` at the end of the line instead.
    let mut joined: Vec<String> = Vec::new();
    while let Some(mut line) = lines.next() {
        let quoted = line.split(':').next().is_some_and(|head| head.to_uppercase().contains("QUOTED-PRINTABLE"));
        while quoted && line.ends_with('=') {
            let Some(next) = lines.next() else { break };
            line.pop();
            line.push_str(&next);
        }
        joined.push(line);
    }

    let mut cards = Vec::new();
    let mut card: Vec<Line> = Vec::new();
    let mut depth = 0;
    for line in joined.iter().filter_map(|l| parse_line(l)) {
        let what = || line.value.trim().eq_ignore_ascii_case("VCARD");
        match line.name.as_str() {
            "BEGIN" if what() => {
                depth += 1;
                if depth == 1 {
                    card.clear();
                }
            }
            "END" if what() && depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    cards.push(contact_from(&card));
                }
            }
            _ if depth == 1 => card.push(line),
            _ => {}
        }
    }
    cards
}

fn contact_from(lines: &[Line]) -> Contact {
    // Apple labels an item with a line of its own in the same group: `item1.X-ABLabel:_$!<Mobile>!$_`.
    let labels: HashMap<&str, String> = lines
        .iter()
        .filter(|l| l.name == "X-ABLABEL" && !l.group.is_empty())
        .map(|l| (l.group.as_str(), apple_label(&unescape(&value_of(l)))))
        .collect();
    let mut c = Contact::default();
    for line in lines {
        // Photos, logos and sounds are left out (and can be large).
        if matches!(line.name.as_str(), "PHOTO" | "LOGO" | "SOUND" | "KEY") {
            continue;
        }
        let value = value_of(line);
        let text = || one_line(&unescape(&value));
        let label =
            || labels.get(line.group.as_str()).filter(|l| !l.is_empty()).cloned().unwrap_or_else(|| type_label(line));
        let parts = || split_unescaped(&value, ';').iter().map(|p| one_line(p)).collect::<Vec<_>>();
        let push = |list: &mut Vec<Labelled>, value: String| {
            if !value.is_empty() && !list.iter().any(|(v, _)| *v == value) {
                list.push((value, label()));
            }
        };
        match line.name.as_str() {
            "FN" => c.full_name = text(),
            "N" => {
                // family;given;additional;prefix;suffix
                let p = parts();
                let get = |i: usize| p.get(i).cloned().unwrap_or_default();
                c.structured_name = one_line(&[get(3), get(1), get(2), get(0), get(4)].join(" "));
            }
            "NICKNAME" => {
                c.nicknames.extend(split_unescaped(&value, ',').iter().map(|n| one_line(n)).filter(|n| !n.is_empty()))
            }
            "ORG" => {
                c.organization = Some(parts().into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", "))
                    .filter(|o| !o.is_empty())
            }
            "TITLE" => c.title = Some(text()).filter(|t| !t.is_empty()),
            "ROLE" if c.title.is_none() => c.title = Some(text()).filter(|t| !t.is_empty()),
            "EMAIL" => push(&mut c.emails, strip_scheme(&text(), "mailto:")),
            "TEL" => push(&mut c.phones, strip_scheme(&text(), "tel:")),
            "ADR" => {
                // PO box;extended;street;city;region;postal code;country
                let p = parts();
                let get = |i: usize| p.get(i).cloned().unwrap_or_default();
                let region = one_line(&format!("{} {}", get(4), get(5)));
                let address: Vec<String> =
                    [get(0), get(1), get(2), get(3), region, get(6)].into_iter().filter(|s| !s.is_empty()).collect();
                push(&mut c.addresses, address.join(", "));
            }
            "URL" => push(&mut c.websites, text()),
            "X-SOCIALPROFILE" | "IMPP" => {
                let profile = Some(text()).filter(|t| !t.is_empty()).or_else(|| line.param("X-USER").map(one_line));
                push(&mut c.profiles, profile.unwrap_or_default());
            }
            "BDAY" => c.dates.push((date_text(&value, line), "Birthday".to_owned())),
            "ANNIVERSARY" | "X-ANNIVERSARY" => c.dates.push((date_text(&value, line), "Anniversary".to_owned())),
            "X-ABDATE" => {
                let what = Some(label()).filter(|l| !l.is_empty()).unwrap_or_else(|| "Date".to_owned());
                c.dates.push((date_text(&value, line), what));
            }
            "NOTE" => {
                let note = unescape(&value).replace("\r\n", "\n").trim().to_owned();
                if !note.is_empty() {
                    c.notes.push(note);
                }
            }
            "CATEGORIES" => {
                for group in split_unescaped(&value, ',').iter().map(|g| one_line(g)) {
                    // Google files everyone under "myContacts"; it isn't a group anyone made.
                    let group = match group.as_str() {
                        "" | "myContacts" => continue,
                        "starred" => "Starred".to_owned(),
                        _ => group,
                    };
                    if !c.groups.contains(&group) {
                        c.groups.push(group);
                    }
                }
            }
            "UID" => c.uid = Some(text()).filter(|u| !u.is_empty()),
            "KIND" | "X-ADDRESSBOOKSERVER-KIND" => c.is_group = text().eq_ignore_ascii_case("group"),
            "MEMBER" | "X-ADDRESSBOOKSERVER-MEMBER" => {
                c.members.push(text().trim_start_matches("urn:uuid:").to_owned())
            }
            _ => {}
        }
    }
    if let Some(uid) = &mut c.uid {
        *uid = uid.trim_start_matches("urn:uuid:").to_owned();
    }
    c
}

/// A line's value with vCard 2.1's quoted-printable undone (in its CHARSET); still escaped.
fn value_of(line: &Line) -> String {
    let quoted = line.param("ENCODING").is_some_and(|e| e.eq_ignore_ascii_case("QUOTED-PRINTABLE"))
        || line.param_values("TYPE").iter().any(|t| t.eq_ignore_ascii_case("QUOTED-PRINTABLE"));
    if !quoted {
        return line.value.clone();
    }
    let bytes = quoted_printable(&line.value);
    match line.param("CHARSET").map(str::to_ascii_lowercase).as_deref() {
        None | Some("utf-8" | "utf8") => decode(&bytes),
        // ISO-8859-1, Windows-1252…: each byte is the character with that number.
        Some(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

/// `Caf=C3=A9` → the bytes of "Café". A `=` that isn't followed by two hex digits is what's left of
/// a wrapped line, and is dropped.
fn quoted_printable(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'=' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => i += 1,
        }
    }
    out
}

/// "work, mobile" from `TYPE=WORK,CELL` (or vCard 2.1's bare `;WORK;CELL`), without the types that
/// say nothing to a person (`INTERNET`, `VOICE`, `PREF`…).
fn type_label(line: &Line) -> String {
    let mut labels: Vec<String> = Vec::new();
    for kind in line.param_values("TYPE") {
        let kind = kind.to_lowercase();
        let word = match kind.as_str() {
            "internet" | "voice" | "pref" | "x400" | "quoted-printable" | "base64" | "b" | "text" | "uri" | "msg"
            | "dom" | "intl" | "postal" | "parcel" => continue,
            "cell" => "mobile".to_owned(),
            "iphone" => "iPhone".to_owned(),
            other => other.strip_prefix("x-").unwrap_or(other).to_owned(),
        };
        if !word.is_empty() && !labels.contains(&word) {
            labels.push(word);
        }
    }
    labels.join(", ")
}

/// Apple's built-in labels look like `_$!<Mobile>!$_`; custom ones are plain text.
fn apple_label(label: &str) -> String {
    let label = one_line(label);
    label.strip_prefix("_$!<").and_then(|l| l.strip_suffix(">!$_")).map(str::to_owned).unwrap_or(label)
}

fn strip_scheme(value: &str, scheme: &str) -> String {
    value
        .get(..scheme.len())
        .filter(|s| s.eq_ignore_ascii_case(scheme))
        .map_or(value, |_| &value[scheme.len()..])
        .trim()
        .to_owned()
}

/// A birthday in words: `1988-04-12` or `19880412` → "12 April 1988"; `--04-12`, `--0412` or Apple's
/// year-left-out `1604-04-12` → "12 April". Anything else is shown as written.
fn date_text(value: &str, line: &Line) -> String {
    let value = value.trim();
    let date_part = value.split('T').next().unwrap_or(value);
    let digits: String = date_part.chars().filter(char::is_ascii_digit).collect();
    let day = |y: i32, m: &str, d: &str| NaiveDate::from_ymd_opt(y, m.parse().ok()?, d.parse().ok()?);
    if date_part.starts_with("--") && digits.len() == 4 {
        if let Some(date) = day(2000, &digits[..2], &digits[2..]) {
            return date.format("%-d %B").to_string();
        }
    } else if digits.len() == 8 {
        let year: i32 = digits[..4].parse().unwrap_or(0);
        if let Some(date) = day(year, &digits[4..6], &digits[6..]) {
            let omitted = line.param("X-APPLE-OMIT-YEAR").is_some_and(|y| y.trim() == &digits[..4]);
            return date.format(if omitted { "%-d %B" } else { "%-d %B %Y" }).to_string();
        }
    }
    one_line(value)
}

fn contact_doc(c: &Contact, name: &str) -> Doc<'static> {
    let mut body = String::new();
    let role = match (&c.title, &c.organization) {
        (Some(title), Some(org)) => format!("{title} at {org}"),
        (Some(one), None) | (None, Some(one)) => one.clone(),
        (None, None) => String::new(),
    };
    if !role.is_empty() {
        body.push_str(&format!("{role}\n\n"));
    }
    let mut list = String::new();
    let mut add = |what: &str, items: &[Labelled]| {
        for (value, label) in items {
            let label = if label.is_empty() { String::new() } else { format!(" ({label})") };
            list.push_str(&format!("- {what}{label}: {value}\n"));
        }
    };
    add("Email", &c.emails);
    add("Phone", &c.phones);
    add("Address", &c.addresses);
    add("Website", &c.websites);
    add("Profile", &c.profiles);
    for (date, what) in &c.dates {
        list.push_str(&format!("- {what}: {date}\n"));
    }
    if !c.nicknames.is_empty() {
        list.push_str(&format!("- Nickname: {}\n", c.nicknames.join(", ")));
    }
    if !c.groups.is_empty() {
        list.push_str(&format!("- Groups: {}\n", c.groups.join(", ")));
    }
    body.push_str(&list);
    if !c.notes.is_empty() {
        body.push_str(&format!("\n## Notes\n\n{}\n", c.notes.join("\n\n")));
    }
    let values = |items: &[Labelled]| json!(items.iter().map(|(v, _)| v.clone()).collect::<Vec<_>>());
    Doc {
        fields: vec![
            ("service", "Contacts".into()),
            ("name", name.to_owned().into()),
            ("emails", values(&c.emails)),
            ("phones", values(&c.phones)),
            ("organization", c.organization.clone().unwrap_or_default().into()),
            ("groups", json!(c.groups)),
        ],
        title: name.to_owned(),
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_google_vcard_reads_labels_groups_and_escapes() {
        let card = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Sarah Chen\r\nN:Chen;Sarah;;;\r\nEMAIL;TYPE=INTERNET;TYPE=WORK:sarah@northstar.vc\r\n\
TEL;TYPE=CELL:+1 415-555-0100\r\nADR;TYPE=WORK:;;1 Market St\\, Suite 2;San Francisco;CA;94105;US\r\nORG:Northstar Ventures\r\n\
TITLE:Partner\r\nBDAY:--0412\r\nitem1.URL:https\\://northstar.vc\r\nitem1.X-ABLabel:\r\nNOTE:Met at demo day.\\nLikes cortados.\r\n\
CATEGORIES:myContacts,starred,Investors\r\nPHOTO:https://lh3.googleusercontent.com/x\r\nEND:VCARD\r\n";
        let cards = parse_cards(card.as_bytes());
        assert_eq!(cards.len(), 1);
        let c = &cards[0];
        assert_eq!(c.emails, [("sarah@northstar.vc".to_owned(), "work".to_owned())]);
        assert_eq!(c.phones, [("+1 415-555-0100".to_owned(), "mobile".to_owned())]);
        assert_eq!(c.addresses[0].0, "1 Market St, Suite 2, San Francisco, CA 94105, US");
        assert_eq!(c.websites, [("https://northstar.vc".to_owned(), String::new())]);
        assert_eq!(c.groups, ["Starred", "Investors"]);
        assert_eq!(c.dates, [("12 April".to_owned(), "Birthday".to_owned())]);
        assert_eq!(c.key("Sarah Chen"), "name sarah chen|sarah@northstar.vc");
        let doc = contact_doc(c, "Sarah Chen").render();
        assert!(doc.contains("Partner at Northstar Ventures\n\n- Email (work): sarah@northstar.vc\n"), "{doc}");
        assert!(doc.contains("## Notes\n\nMet at demo day.\nLikes cortados.\n"), "{doc}");
    }

    #[test]
    fn vcard_2_1_quoted_printable_and_bare_types_are_read() {
        let card = "BEGIN:VCARD\r\nVERSION:2.1\r\nN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:M=C3=BCller;J=C3=BCrgen;;;\r\n\
FN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:J=C3=BCrgen M=C3=BC=\r\nller\r\nTEL;HOME;VOICE:+49 30 1234567\r\n\
NOTE;ENCODING=QUOTED-PRINTABLE;CHARSET=ISO-8859-1:Gr=FC=DFe aus Berlin\r\nPHOTO;ENCODING=BASE64;TYPE=JPEG:/9j/4AAQ\r\n abcd\r\n\r\nEND:VCARD\r\n";
        let cards = parse_cards(card.as_bytes());
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].full_name, "Jürgen Müller");
        assert_eq!(cards[0].structured_name, "Jürgen Müller");
        assert_eq!(cards[0].phones, [("+49 30 1234567".to_owned(), "home".to_owned())]);
        assert_eq!(cards[0].notes, ["Grüße aus Berlin"]);
    }

    #[test]
    fn vcard_4_and_apple_labels_are_read() {
        let card = "BEGIN:VCARD\nVERSION:4.0\nUID:urn:uuid:4fbe8971-0bc3-424c-9c26-36c3e1eff6b1\nFN:Sam Lee\n\
TEL;VALUE=uri;TYPE=\"work,voice\";PREF=1:tel:+1-555-555-5555\nitem1.EMAIL;type=INTERNET:sam@lee.dev\n\
item1.X-ABLabel:_$!<Other>!$_\nX-SOCIALPROFILE;type=twitter;x-user=samlee:http://twitter.com/samlee\n\
BDAY;X-APPLE-OMIT-YEAR=1604:1604-08-09\nEND:VCARD\n";
        let c = &parse_cards(card.as_bytes())[0];
        assert_eq!(c.uid.as_deref(), Some("4fbe8971-0bc3-424c-9c26-36c3e1eff6b1"));
        assert_eq!(c.phones, [("+1-555-555-5555".to_owned(), "work".to_owned())]);
        assert_eq!(c.emails, [("sam@lee.dev".to_owned(), "Other".to_owned())]);
        assert_eq!(c.profiles, [("http://twitter.com/samlee".to_owned(), "twitter".to_owned())]);
        assert_eq!(c.dates[0].0, "9 August");
    }
}
