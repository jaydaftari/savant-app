//! Kindle highlights, from the `My Clippings.txt` file on the device:
//!
//! ```text
//! /personal/kindle/me/The Hobbit — J.R.R. Tolkien.md    one document per book
//! ```
//!
//! Each clipping is a title line ("Title (Author)"), a line saying what and where
//! ("- Your Highlight on page 12 | Location 123-125 | Added on Tuesday, May 12, 2026 9:14:00 AM"),
//! a blank line, the text, then "==========". The line is in the Kindle's language; English,
//! German, French, Spanish, Italian, Portuguese, Dutch, Russian, Japanese and Chinese are read.
//!
//! Kindle adds a new clipping every time you change a highlight, so overlapping ones are merged
//! (the longest wins). Clippings are kept between imports, so emptying the file on the Kindle
//! never loses a highlight here.

use std::collections::BTreeMap;

use chrono::{DateTime, Local, NaiveDate, TimeZone};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, one_line, put_doc};
use crate::ingest::keep::ItemFiles;
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result, naming};

pub const INFO: Connector = Connector {
    id: "kindle",
    name: "Kindle highlights",
    category: Category::Media,
    service: "kindle",
    brings: "Highlights and notes from your books.",
    steps: &[
        "Connect your Kindle by USB and open its documents folder.",
        "Pick “My Clippings.txt” there and import it.",
    ],
    url: None,
    accepts: &["txt"],
    live: None,
    default_vault: "personal",
    unit: ("book", "books"),
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Highlight,
    Note,
    Bookmark,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Clip {
    kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    page: Option<String>,
    /// First and last location.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    location: Option<(u32, u32)>,
    /// Unix seconds, when the date could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    added: Option<i64>,
    /// The line as Kindle wrote it, shown when its date couldn't be read.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    raw: String,
    #[serde(default)]
    text: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Book {
    title: String,
    author: String,
    clips: Vec<Clip>,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("kindle {} {account}", target.vault);
    let mut report = Report::default();
    let parser = MetaParser::new().ok_or_else(|| Error::Import("can't read Kindle clippings".into()))?;

    let text_files = export.matching(|n| n.ends_with(".txt"));
    let clippings: Vec<&str> =
        text_files.iter().copied().filter(|n| archive::file_name(n).contains("clippings")).collect();
    let mut found: BTreeMap<String, Book> = BTreeMap::new();
    let mut recognised = false;
    let mut unreadable = 0;
    for name in if clippings.is_empty() { text_files } else { clippings } {
        let (books, skipped) = parse_clippings(&export.read_text(name)?, &parser);
        recognised |= !books.is_empty();
        unreadable += skipped;
        for (doc_name, book) in books {
            let entry = found.entry(doc_name).or_insert_with(|| Book {
                title: book.title,
                author: book.author,
                ..Book::default()
            });
            entry.clips.extend(book.clips);
        }
    }
    if !recognised {
        return Err(Error::Import(
            "this doesn't look like Kindle clippings: pick “My Clippings.txt” from the Kindle's documents folder"
                .into(),
        ));
    }
    if unreadable > 0 {
        report.warnings.push(format!("{unreadable} clippings without a readable “Your Highlight…” line were skipped"));
    }

    // What earlier imports brought in, so highlights since cleared from the Kindle stay.
    let file = drive.state_dir().join(format!("{} clippings.json", naming::sanitize(&key, 150)));
    let mut saved: BTreeMap<String, Book> = match std::fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => BTreeMap::new(),
    };
    let mut touched = Vec::new();
    for (name, book) in found {
        let entry = saved.entry(name.clone()).or_insert_with(|| Book {
            title: book.title,
            author: book.author,
            ..Book::default()
        });
        let mut all = std::mem::take(&mut entry.clips);
        all.extend(book.clips);
        entry.clips = merge(all);
        touched.push(name);
    }
    drive.ensure_open()?;
    let json = serde_json::to_vec(&saved).map_err(|e| Error::Import(e.to_string()))?;
    crate::drive::write_atomic(&file, &json)?;

    // Each book keeps its own document, even when two names clean up the same.
    let mut files = ItemFiles::load(drive, format!("{key} books"))?;
    for name in touched {
        let Some(book) = saved.get(&name) else { continue };
        let last = book.clips.iter().filter_map(|c| c.added).max();
        let path = files.path_adopting(drive, &crate::vpath::nfc(&name), &base, &name)?;
        put_doc(drive, &path, &book_doc(book), last, &mut report)?;
    }
    files.save(drive)?;
    Ok(report)
}

/// The books in a clippings file, by document name ("Title — Author"), and how many clippings
/// couldn't be read.
fn parse_clippings(text: &str, parser: &MetaParser) -> (BTreeMap<String, Book>, usize) {
    let mut books: BTreeMap<String, Book> = BTreeMap::new();
    let mut skipped = 0;
    let mut entry: Vec<&str> = Vec::new();
    // A last clipping without "==========" after it counts too.
    for line in text.lines().chain(std::iter::once("==========")) {
        if line.trim() != "==========" {
            entry.push(line);
            continue;
        }
        let lines = std::mem::take(&mut entry);
        // Kindle starts every clipping (not just the file) with an invisible byte-order mark.
        let mut rest = lines.iter().map(|l| l.trim_matches(invisible)).skip_while(|l| l.trim().is_empty());
        let (Some(title_line), Some(meta)) = (rest.next(), rest.next()) else { continue };
        let Some(mut clip) = parser.parse(meta) else {
            skipped += 1;
            continue;
        };
        clip.text = rest.collect::<Vec<_>>().join("\n").trim().to_owned();
        // Publishers can cap how much you clip; Kindle then saves this note instead of the text.
        if clip.text.starts_with("<You have reached the clipping limit")
            || (clip.kind != Kind::Bookmark && clip.text.is_empty())
        {
            continue;
        }
        let (title, author) = split_title(title_line);
        let name = if author.is_empty() { title.clone() } else { format!("{title} — {author}") };
        books.entry(name).or_insert_with(|| Book { title, author, ..Book::default() }).clips.push(clip);
    }
    (books, skipped)
}

fn invisible(c: char) -> bool {
    matches!(c, '\u{feff}' | '\u{200b}' | '\u{200e}' | '\u{200f}')
}

/// "Dangerous Visions (S.F. MASTERWORKS) (Ellison, Harlan)" → the title and the author in the
/// last brackets.
fn split_title(line: &str) -> (String, String) {
    let line = one_line(line.trim_matches(invisible));
    if line.ends_with(')') {
        let mut depth = 0;
        for (i, c) in line.char_indices().rev() {
            match c {
                ')' => depth += 1,
                '(' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                let (title, author) = (line[..i].trim(), line[i + 1..line.len() - 1].trim());
                if !title.is_empty() {
                    return (title.to_owned(), author.to_owned());
                }
                break;
            }
        }
    }
    (line, String::new())
}

/// Reads the "- Your Highlight on page 12 | Location 123-125 | Added on …" line in any of the
/// languages Kindle writes it in.
struct MetaParser {
    location: Regex,
    page: Regex,
    time: Regex,
    cjk_date: Regex,
}

impl MetaParser {
    fn new() -> Option<Self> {
        Some(Self {
            location: Regex::new(
                r"(?i)(?:location|loc\.|position|posición|posizione|posição|emplacement|locatie|мест[оеа]|положени[ея]|位置(?:\s*no\.)?)\s*#?\s*(\d+)(?:\s*[-–]\s*(\d+))?",
            )
            .ok()?,
            page: Regex::new(r"(?i)(?:\bpage|\bseite|página|\bpagina|страниц[аеуы]?|第)\s*([0-9ivxlcdm]+(?:[-–][0-9ivxlcdm]+)?)|(\d+)\s*ページ").ok()?,
            time: Regex::new(r"(?i)(上午|下午|午前|午後)?\s*(\d{1,2}):(\d{2})(?::(\d{2}))?(?:\s*([ap])\.?\s?m\.?)?").ok()?,
            cjk_date: Regex::new(r"(\d{4})\s*年\s*(\d{1,2})\s*月\s*(\d{1,2})\s*日").ok()?,
        })
    }

    fn parse(&self, line: &str) -> Option<Clip> {
        // A hyphen, or the en or em dash some languages' Kindles (Russian) write instead.
        let raw = line.trim().strip_prefix(['-', '–', '—'])?.trim().to_owned();
        let what = raw.split('|').next().unwrap_or_default().to_lowercase();
        let kind = if [
            "bookmark",
            "lesezeichen",
            "signet",
            "marcador",
            "segnalibro",
            "bladwijzer",
            "закладка",
            "ブックマーク",
            "书签",
        ]
        .iter()
        .any(|w| what.contains(w))
        {
            Kind::Bookmark
        } else if ["note", "notiz", "nota", "notitie", "заметка", "メモ", "笔记"].iter().any(|w| what.contains(w))
        {
            Kind::Note
        } else {
            Kind::Highlight
        };
        let location = self.location.captures(&raw).and_then(|c| {
            let start: u32 = c.get(1)?.as_str().parse().ok()?;
            let end = c.get(2).map_or(Some(start), |e| full_end(start, e.as_str()))?;
            Some((start, end))
        });
        let page = self.page.captures(&raw).and_then(|c| c.get(1).or_else(|| c.get(2))).map(|p| p.as_str().to_owned());
        // The date is in the last part that has a year in it.
        let added = raw
            .rsplit('|')
            .find(|part| part.chars().filter(char::is_ascii_digit).count() >= 4)
            .and_then(|p| self.date(p));
        if location.is_none() && page.is_none() && added.is_none() {
            return None;
        }
        Some(Clip {
            kind,
            page,
            location,
            added: added.map(|t| t.timestamp()),
            raw: if added.is_some() { String::new() } else { raw },
            text: String::new(),
        })
    }

    /// "Tuesday, May 12, 2026 9:14:00 AM", "Dienstag, 12. Mai 2026 09:14:00",
    /// "2026年5月12日火曜日 9:14:00"… as local time (Kindle writes the device's own clock).
    fn date(&self, text: &str) -> Option<DateTime<Local>> {
        let lower = text.to_lowercase();
        let (mut hour, mut minute, mut second) = (0, 0, 0);
        let mut rest = lower.clone();
        if let Some(c) = self.time.captures(&lower) {
            hour = c.get(2)?.as_str().parse().ok()?;
            minute = c.get(3)?.as_str().parse().ok()?;
            second = c.get(4).map_or(Some(0), |s| s.as_str().parse().ok())?;
            let marker = c.get(1).map(|m| m.as_str()).or_else(|| c.get(5).map(|m| m.as_str())).unwrap_or_default();
            if matches!(marker, "p" | "下午" | "午後") && hour < 12 {
                hour += 12;
            } else if matches!(marker, "a" | "上午" | "午前") && hour == 12 {
                hour = 0;
            }
            rest.replace_range(c.get(0)?.range(), " ");
        }
        let (year, month, day) = if let Some(c) = self.cjk_date.captures(&rest) {
            (c[1].parse().ok()?, c[2].parse().ok()?, c[3].parse().ok()?)
        } else {
            let month = rest.split(|c: char| !c.is_alphabetic()).find_map(month_number)?;
            let numbers: Vec<&str> = rest.split(|c: char| !c.is_ascii_digit()).filter(|n| !n.is_empty()).collect();
            let year = numbers.iter().find(|n| n.len() == 4)?.parse().ok()?;
            let day = numbers.iter().find(|n| n.len() <= 2)?.parse().ok()?;
            (year, month, day)
        };
        let naive = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour, minute, second)?;
        Local.from_local_datetime(&naive).earliest()
    }
}

/// Old Kindles shorten the end of a range: "Loc. 1234-36" means 1234 to 1236.
fn full_end(start: u32, end: &str) -> Option<u32> {
    let value: u32 = end.parse().ok()?;
    if value >= start {
        return Some(value);
    }
    let start = start.to_string();
    let keep = start.len().checked_sub(end.len())?;
    format!("{}{end}", &start[..keep]).parse().ok()
}

fn month_number(word: &str) -> Option<u32> {
    const MONTHS: [&[&str]; 12] = [
        &["january", "jan", "januar", "jänner", "janvier", "enero", "gennaio", "janeiro", "januari", "января"],
        &[
            "february", "feb", "februar", "février", "fevrier", "febrero", "febbraio", "fevereiro", "februari",
            "февраля",
        ],
        &["march", "mar", "märz", "maerz", "mars", "marzo", "março", "marco", "maart", "марта"],
        &["april", "apr", "avril", "abril", "aprile", "апреля"],
        &["may", "mai", "mayo", "maggio", "maio", "mei", "мая"],
        &["june", "jun", "juni", "juin", "junio", "giugno", "junho", "июня"],
        &["july", "jul", "juli", "juillet", "julio", "luglio", "julho", "июля"],
        &["august", "aug", "août", "aout", "agosto", "augustus", "августа"],
        &["september", "sep", "sept", "septembre", "septiembre", "setiembre", "settembre", "setembro", "сентября"],
        &["october", "oct", "oktober", "octobre", "octubre", "ottobre", "outubro", "октября"],
        &["november", "nov", "novembre", "noviembre", "novembro", "ноября"],
        &["december", "dec", "dezember", "décembre", "decembre", "diciembre", "dicembre", "dezembro", "декабря"],
    ];
    MONTHS.iter().position(|names| names.contains(&word)).and_then(|i| u32::try_from(i + 1).ok())
}

/// Drops the clippings Kindle saved more than once: a highlight you extended or trimmed (the
/// longest of the overlapping ones is kept), and repeated notes and bookmarks.
fn merge(mut clips: Vec<Clip>) -> Vec<Clip> {
    // Oldest first, so a later clipping of the same length replaces an earlier one.
    clips.sort_by_key(|c| c.added.unwrap_or(i64::MIN));
    let mut kept: Vec<Clip> = Vec::new();
    for clip in clips {
        match kept.iter().position(|k| same_passage(k, &clip)) {
            Some(i) if clip.text.chars().count() >= kept[i].text.chars().count() => kept[i] = clip,
            Some(_) => {}
            None => kept.push(clip),
        }
    }
    kept.sort_by(|a, b| {
        let place = |c: &Clip| {
            let page = c.page.as_deref().and_then(|p| p.split('-').next()?.parse::<u32>().ok());
            (c.location.map_or(u32::MAX, |l| l.0), page.unwrap_or(u32::MAX))
        };
        place(a).cmp(&place(b)).then_with(|| a.added.cmp(&b.added)).then_with(|| a.text.cmp(&b.text))
    });
    kept
}

fn same_passage(a: &Clip, b: &Clip) -> bool {
    if a.kind != b.kind {
        return false;
    }
    let near = match (a.location, b.location) {
        (Some((s1, e1)), Some((s2, e2))) => s1 <= e2 && s2 <= e1,
        _ => a.page == b.page,
    };
    if !near {
        return false;
    }
    let (x, y) = (one_line(&a.text), one_line(&b.text));
    match a.kind {
        Kind::Bookmark => a.location == b.location,
        Kind::Note => x == y,
        Kind::Highlight => {
            if x.contains(&y) || y.contains(&x) {
                return true;
            }
            // Moved both ends: still the same passage when they start or end the same way.
            let prefix = x.chars().zip(y.chars()).take_while(|(p, q)| p == q).count();
            let suffix = x.chars().rev().zip(y.chars().rev()).take_while(|(p, q)| p == q).count();
            prefix.max(suffix) >= 20
        }
    }
}

fn where_and_when(clip: &Clip) -> String {
    if !clip.raw.is_empty() {
        return clip.raw.clone();
    }
    let mut parts = Vec::new();
    if let Some(page) = &clip.page {
        parts.push(format!("page {page}"));
    }
    match clip.location {
        Some((start, end)) if end != start => parts.push(format!("location {start}–{end}")),
        Some((start, _)) => parts.push(format!("location {start}")),
        None => {}
    }
    if let Some(at) = clip.added.and_then(|t| Local.timestamp_opt(t, 0).single()) {
        parts.push(format!("added {}", at.format("%Y-%m-%d %H:%M")));
    }
    parts.join(" · ")
}

fn book_doc(book: &Book) -> Doc<'static> {
    let count = |kind: Kind| book.clips.iter().filter(|c| c.kind == kind).count();
    let mut body = String::new();
    for clip in book.clips.iter().filter(|c| c.kind != Kind::Bookmark) {
        let text = clip.text.lines().map(str::trim_end).collect::<Vec<_>>();
        match clip.kind {
            Kind::Note => body.push_str(&format!("**Note:** {}\n\n", text.join("\n"))),
            _ => body.push_str(&format!("> {}\n\n", text.join("\n> "))),
        }
        body.push_str(&format!("_{}_\n\n", where_and_when(clip)));
    }
    let bookmarks: Vec<String> =
        book.clips.iter().filter(|c| c.kind == Kind::Bookmark).map(|c| format!("- {}", where_and_when(c))).collect();
    if !bookmarks.is_empty() {
        body.push_str(&format!("## Bookmarks\n\n{}\n", bookmarks.join("\n")));
    }
    let last = book.clips.iter().filter_map(|c| c.added).max().and_then(|t| Local.timestamp_opt(t, 0).single());
    Doc {
        fields: vec![
            ("service", INFO.name.into()),
            ("title", book.title.clone().into()),
            ("author", book.author.clone().into()),
            ("highlights", count(Kind::Highlight).into()),
            ("notes", count(Kind::Note).into()),
            ("last_added", last.map(|t| Value::from(t.to_rfc3339())).unwrap_or(Value::Null)),
        ],
        title: if book.author.is_empty() { book.title.clone() } else { format!("{} — {}", book.title, book.author) },
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Datelike, Timelike};

    fn parser() -> MetaParser {
        MetaParser::new().expect("parser")
    }

    #[test]
    fn the_added_line_is_read_in_several_languages() {
        let p = parser();
        // (line, day, hour, first location)
        let cases = [
            ("- Your Highlight on page 12 | Location 123-125 | Added on Tuesday, May 12, 2026 9:14:00 PM", 12, 21, 123),
            ("- Your Highlight at location 311-317 | Added on Tuesday, 12 May 2026 03:05:21", 12, 3, 311),
            ("- Ihre Markierung bei Position 123-125 | Hinzugefügt am Dienstag, 12. Mai 2026 12:30:00", 12, 12, 123),
            (
                "- Votre surlignement sur la page 12 | emplacement 123-125 | Ajouté le mardi 12 mai 2026 09:14:00",
                12,
                9,
                123,
            ),
            (
                "- Tu subrayado en la página 12 | posición 123-125 | Añadido el martes, 12 de mayo de 2026 9:14:00",
                12,
                9,
                123,
            ),
            (
                "- Seu destaque ou posição 2309-2311 | Adicionado: terça-feira, 12 de maio de 2026 12:40:37",
                12,
                12,
                2309,
            ),
            ("- 12ページ|位置No. 123-125のハイライト |作成日: 2026年5月12日火曜日 午後9:14:00", 12, 21, 123),
            ("- 您在第 12 页（位置 #123-125）的标注 | 添加于 2026年5月12日星期二 上午9:14:00", 12, 9, 123),
            (
                "- Ваш выделенный отрывок на странице 12 | Место 123–125 | Добавлено: вторник, 12 мая 2026 г. в 21:14:00",
                12,
                21,
                123,
            ),
        ];
        for (line, day, hour, location) in cases {
            let clip = p.parse(line).unwrap_or_else(|| panic!("{line}"));
            let at =
                Local.timestamp_opt(clip.added.unwrap_or_else(|| panic!("date in {line}")), 0).single().expect("t");
            assert_eq!((at.year(), at.month(), at.day(), at.hour()), (2026, 5, day, hour), "{line}");
            assert_eq!(clip.location.map(|l| l.0), Some(location), "{line}");
            assert_eq!(clip.kind, Kind::Highlight, "{line}");
        }
        let note =
            p.parse("- Ihre Notiz auf Seite 12 | Position 125 | Hinzugefügt am Dienstag, 12. Mai 2026").expect("note");
        assert_eq!((note.kind, note.page.as_deref()), (Kind::Note, Some("12")));
        let bookmark =
            p.parse("- Votre signet sur la page 30 | emplacement 400 | Ajouté le mardi 12 mai 2026").expect("b");
        assert_eq!(bookmark.kind, Kind::Bookmark);
        let old = p.parse("- Highlight Loc. 1234-36 | Added on Someday").expect("old");
        assert_eq!(
            (old.location, old.added, old.raw.as_str()),
            (Some((1234, 1236)), None, "Highlight Loc. 1234-36 | Added on Someday")
        );
    }

    #[test]
    fn an_extended_highlight_replaces_the_shorter_one() {
        let clip = |start, end, added, text: &str| Clip {
            kind: Kind::Highlight,
            page: None,
            location: Some((start, end)),
            added: Some(added),
            raw: String::new(),
            text: text.to_owned(),
        };
        let merged = merge(vec![
            clip(100, 101, 1, "In a hole in the ground"),
            clip(100, 103, 2, "In a hole in the ground there lived a hobbit."),
            clip(103, 104, 3, "Not a nasty, dirty, wet hole."),
            clip(100, 103, 4, "In a hole in the ground there lived a hobbit."),
        ]);
        let texts: Vec<&str> = merged.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["In a hole in the ground there lived a hobbit.", "Not a nasty, dirty, wet hole."]);
    }

    #[test]
    fn titles_keep_their_own_brackets() {
        assert_eq!(
            split_title("\u{feff}Dangerous Visions (S.F. MASTERWORKS) (Ellison, Harlan)"),
            ("Dangerous Visions (S.F. MASTERWORKS)".into(), "Ellison, Harlan".into())
        );
        assert_eq!(
            split_title("Rutherford 1996 - Of Birds and Gifts  "),
            ("Rutherford 1996 - Of Birds and Gifts".into(), String::new())
        );
    }
}
