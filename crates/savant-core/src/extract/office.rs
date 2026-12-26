//! The text of Office files, which are zips of XML parts. Word gives its body, then its footnotes,
//! endnotes, comments, headers and footers; PowerPoint each slide followed by its speaker notes;
//! Excel every sheet row by row, cells split by tabs, with numbers and dates as Excel shows them.

use std::io::{Cursor, Read};

use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::reader::Reader;

use super::MAX_EXTRACT_BYTES;
use crate::ingest::doc::{one_line, unescape_html};

/// The most text one file gives: a small zip can unpack to far more than it weighs.
const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;
/// The most read from all of one file's parts together.
const MAX_UNPACKED_BYTES: u64 = 4 * MAX_EXTRACT_BYTES;
/// Empty columns kept between two cells of a row, so columns line up without a far-off cell
/// (column XFD) turning into thousands of tabs.
const MAX_EMPTY_COLUMNS: usize = 64;

/// Body, then footnotes, endnotes, comments (each with its author), headers and footers.
pub(super) fn word(bytes: &[u8]) -> Result<String, String> {
    let mut doc = Package::open(bytes)?;
    let mut out = String::new();
    if let Some(xml) = doc.part("word/document.xml")? {
        add_section(&mut out, None, &paragraphs(&xml, &[], None));
    }
    for (part, label) in [("footnotes", "Footnotes"), ("endnotes", "Endnotes"), ("comments", "Comments")] {
        if let Some(xml) = doc.part(&format!("word/{part}.xml"))? {
            add_section(&mut out, Some(label), &paragraphs(&xml, &[], Some(("comment", "author"))));
        }
    }
    // A document often has the same header three times (first page, even pages, the rest).
    for (stem, label) in [("header", "Header"), ("footer", "Footer")] {
        let mut seen: Vec<String> = Vec::new();
        for part in doc.numbered("word/", stem) {
            if let Some(xml) = doc.part(&part)? {
                let text = tidy(&paragraphs(&xml, &[], None));
                if !text.is_empty() && !seen.contains(&text) {
                    seen.push(text);
                }
            }
        }
        add_section(&mut out, Some(label), &seen.join("\n"));
    }
    Ok(out)
}

/// Each slide, in order, followed by its speaker notes.
pub(super) fn slides(bytes: &[u8]) -> Result<String, String> {
    let mut deck = Package::open(bytes)?;
    let mut out = String::new();
    for (n, slide) in deck.numbered("ppt/slides/", "slide").into_iter().enumerate() {
        let mut text = deck.part(&slide)?.map(|xml| tidy(&paragraphs(&xml, &[], None))).unwrap_or_default();
        let notes = match deck.relationships(&slide).into_iter().find(|r| r.kind == "notesSlide") {
            // A notes page also shows the slide number, a field: leave fields out.
            Some(rel) => deck.part(&rel.target)?.map(|xml| tidy(&paragraphs(&xml, &["fld"], None))),
            None => None,
        };
        if let Some(notes) = notes.filter(|n| !n.is_empty()) {
            text.push_str(&format!("\n[Notes]\n{notes}"));
        }
        add_section(&mut out, Some(&format!("Slide {}", n + 1)), &text);
    }
    Ok(out)
}

/// Every sheet, row by row, with cells split by tabs.
pub(super) fn sheets(bytes: &[u8]) -> Result<String, String> {
    const WORKBOOK: &str = "xl/workbook.xml";
    let mut book = Package::open(bytes)?;
    let rels = book.relationships(WORKBOOK);
    let target = |kind: &str, usual: &str| {
        rels.iter().find(|r| r.kind == kind).map_or_else(|| usual.to_owned(), |r| r.target.clone())
    };
    let shared =
        book.part(&target("sharedStrings", "xl/sharedStrings.xml"))?.map(|x| shared_strings(&x)).unwrap_or_default();
    let styles = book.part(&target("styles", "xl/styles.xml"))?.map(|x| Styles::read(&x)).unwrap_or_default();
    let workbook = book.part(WORKBOOK)?.map(|x| Workbook::read(&x)).unwrap_or_default();

    let mut sheets: Vec<(String, String)> = workbook
        .sheets
        .iter()
        .filter_map(|(name, id)| {
            let rel = rels.iter().find(|r| &r.id == id && r.kind == "worksheet")?;
            Some((name.clone(), rel.target.clone()))
        })
        .collect();
    if sheets.is_empty() {
        sheets = book
            .numbered("xl/worksheets/", "sheet")
            .into_iter()
            .enumerate()
            .map(|(n, part)| (format!("Sheet{}", n + 1), part))
            .collect();
    }
    let mut out = String::new();
    for (name, part) in sheets {
        let Some(xml) = book.part(&part)? else {
            continue;
        };
        let budget = MAX_TEXT_BYTES.saturating_sub(out.len());
        let rows = sheet_rows(&xml, &shared, &styles, workbook.date1904, budget);
        add_section(&mut out, Some(&format!("Sheet: {}", one_line(&name))), &rows);
        if out.len() >= MAX_TEXT_BYTES {
            break;
        }
    }
    Ok(out)
}

/// Adds `text` under a `[label]` line, a blank line after the section before; nothing if empty.
pub(super) fn add_section(out: &mut String, label: Option<&str>, text: &str) {
    let text = tidy(text);
    if text.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push('\n');
    }
    if let Some(label) = label {
        out.push_str(&format!("[{label}]\n"));
    }
    out.push_str(&text);
    out.push('\n');
}

/// Text without blank lines at either end, and at most one blank line in a row (documents are
/// full of empty paragraphs).
pub(super) fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = false;
    for line in text.lines().map(str::trim_end) {
        if line.trim().is_empty() {
            blank = !out.is_empty();
            continue;
        }
        if blank {
            out.push('\n');
            blank = false;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.truncate(out.trim_end().len());
    out
}

// ---------------------------------------------------------------------------------------------
// the zip

pub(super) struct Package<'a> {
    archive: zip::ZipArchive<Cursor<&'a [u8]>>,
    unpacked: u64,
}

/// Where one part points: a slide to its notes, a workbook to its sheets.
struct Relationship {
    id: String,
    /// The end of its type: `notesSlide`, `worksheet`, `sharedStrings`…
    kind: String,
    /// The part it points to, as a name in the zip.
    target: String,
}

impl<'a> Package<'a> {
    pub(super) fn open(bytes: &'a [u8]) -> Result<Self, String> {
        let archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("not a valid Office file: {e}"))?;
        Ok(Self { archive, unpacked: 0 })
    }

    /// A part's XML, or `None` if there's no such part (names are matched ignoring case, as
    /// Office does) or the file has already unpacked to the most it may: the text read so far is
    /// kept.
    pub(super) fn part(&mut self, name: &str) -> Result<Option<String>, String> {
        Ok(self.part_bytes(name)?.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// A part's bytes, as [`Package::part`] reads them.
    pub(super) fn part_bytes(&mut self, name: &str) -> Result<Option<Vec<u8>>, String> {
        let left = MAX_UNPACKED_BYTES.saturating_sub(self.unpacked);
        let Some(name) = self.find(name).filter(|_| left > 0) else {
            return Ok(None);
        };
        let file = self.archive.by_name(&name).map_err(|e| format!("could not read {name}: {e}"))?;
        let mut bytes = Vec::new();
        file.take(MAX_EXTRACT_BYTES.min(left))
            .read_to_end(&mut bytes)
            .map_err(|e| format!("could not read {name}: {e}"))?;
        self.unpacked += bytes.len() as u64;
        Ok(Some(bytes))
    }

    pub(super) fn find(&self, name: &str) -> Option<String> {
        if self.archive.index_for_name(name).is_some() {
            return Some(name.to_owned());
        }
        self.archive.file_names().find(|n| n.eq_ignore_ascii_case(name)).map(str::to_owned)
    }

    /// Every name in the zip, in the order stored.
    pub(super) fn names(&self) -> Vec<String> {
        self.archive.file_names().map(str::to_owned).collect()
    }

    /// `folder` + `stem` + a number + `.xml` (`ppt/slides/slide1.xml`, `slide2.xml`…), in number order.
    pub(super) fn numbered(&self, folder: &str, stem: &str) -> Vec<String> {
        let prefix = format!("{folder}{stem}");
        let mut found: Vec<(u32, String)> = self
            .archive
            .file_names()
            .filter_map(|name| {
                let n = name.strip_prefix(&prefix)?.strip_suffix(".xml")?.parse().ok()?;
                Some((n, name.to_owned()))
            })
            .collect();
        found.sort();
        found.into_iter().map(|(_, name)| name).collect()
    }

    /// The parts `part` points to, from its `_rels/<name>.rels` (links to the web left out).
    fn relationships(&mut self, part: &str) -> Vec<Relationship> {
        let (folder, file) = part.rsplit_once('/').unwrap_or(("", part));
        let rels = if folder.is_empty() { format!("_rels/{file}.rels") } else { format!("{folder}/_rels/{file}.rels") };
        let Ok(Some(xml)) = self.part(&rels) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        each_element(&xml, |name, e| {
            if name != "Relationship" || attr(e, "TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("external")) {
                return;
            }
            if let (Some(id), Some(kind), Some(target)) = (attr(e, "Id"), attr(e, "Type"), attr(e, "Target")) {
                let kind = kind.rsplit('/').next().unwrap_or_default().to_owned();
                found.push(Relationship { id, kind, target: resolve(folder, &target) });
            }
        });
        found
    }
}

/// `target` as a name in the zip: absolute (`/xl/sharedStrings.xml`) or relative to `folder`
/// (`../notesSlides/notesSlide1.xml` from `ppt/slides`).
pub(super) fn resolve(folder: &str, target: &str) -> String {
    let mut parts: Vec<&str> =
        if target.starts_with('/') { Vec::new() } else { folder.split('/').filter(|p| !p.is_empty()).collect() };
    for piece in target.split('/') {
        match piece {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            piece => parts.push(piece),
        }
    }
    parts.join("/")
}

// ---------------------------------------------------------------------------------------------
// reading XML

/// A forgiving reader: a damaged part gives the text before the damage.
pub(super) fn reader(xml: &str) -> Reader<&[u8]> {
    let mut reader = Reader::from_str(xml);
    let config = reader.config_mut();
    config.expand_empty_elements = true;
    config.check_end_names = false;
    config.allow_unmatched_ends = true;
    config.allow_dangling_amp = true;
    reader
}

/// Calls `f` with each element's name (without its prefix) and the element.
pub(super) fn each_element(xml: &str, mut f: impl FnMut(&str, &BytesStart<'_>)) {
    let mut reader = reader(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => f(e.local_name().as_ref(), &e),
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

/// An attribute's value, by its name without a prefix (`w:author` → `author`).
pub(super) fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes()
        .with_checks(false)
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .map(|a| unescape_html(&a.value))
}

pub(super) fn push_reference(out: &mut String, reference: &BytesRef<'_>) {
    match reference.resolve_char_ref() {
        Ok(Some(c)) => out.push(c),
        _ => out.push_str(match &**reference {
            "amp" => "&",
            "lt" => "<",
            "gt" => ">",
            "quot" => "\"",
            "apos" => "'",
            _ => "",
        }),
    }
}

/// The text of a Word or PowerPoint part: what its `t` elements hold, a line per paragraph, with
/// tabs and line breaks kept. Left out: elements named in `skip`, with everything in them, and the
/// fallback copy Word keeps of text boxes. With `label` (element, attribute), each such element
/// starts with that attribute's value, e.g. a comment with its author.
fn paragraphs(xml: &str, skip: &[&str], label: Option<(&str, &str)>) -> String {
    let mut reader = reader(xml);
    let mut out = String::new();
    let (mut skipping, mut in_run, mut in_text) = (0usize, false, false);
    while out.len() < MAX_TEXT_BYTES {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.local_name();
                let name: &str = name.as_ref();
                if skipping > 0 || name == "Fallback" || skip.contains(&name) {
                    skipping += 1;
                    continue;
                }
                match name {
                    "r" => in_run = true,
                    "t" => in_text = true,
                    // Tab stops are `tab` too, in a paragraph's settings: only a run's tabs count.
                    "tab" if in_run => out.push('\t'),
                    "br" | "cr" => out.push('\n'),
                    _ => {}
                }
                if let Some((element, attribute)) = label
                    && name == element
                    && let Some(value) = attr(&e, attribute).filter(|v| !v.trim().is_empty())
                {
                    out.push_str(&format!("{}: ", one_line(&value)));
                }
            }
            Ok(Event::End(e)) => {
                if skipping > 0 {
                    skipping -= 1;
                    continue;
                }
                match e.local_name().as_ref() {
                    "r" => in_run = false,
                    "t" => in_text = false,
                    "p" => out.push('\n'),
                    _ => {}
                }
            }
            Ok(Event::Text(t)) if in_text && skipping == 0 => out.push_str(&t),
            Ok(Event::CData(t)) if in_text && skipping == 0 => out.push_str(&t),
            Ok(Event::GeneralRef(r)) if in_text && skipping == 0 => push_reference(&mut out, &r),
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Excel

/// The workbook's shared strings, in order: cells of type `s` hold an index into them.
fn shared_strings(xml: &str) -> Vec<String> {
    let mut reader = reader(xml);
    let mut strings = Vec::new();
    let mut current = String::new();
    // Phonetic guides (`rPh`) hold readings of Japanese text, not the text itself.
    let (mut in_text, mut phonetic) = (false, 0usize);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                "si" => current.clear(),
                "t" => in_text = true,
                "rPh" => phonetic += 1,
                _ => {}
            },
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                "si" => strings.push(std::mem::take(&mut current)),
                "t" => in_text = false,
                "rPh" => phonetic = phonetic.saturating_sub(1),
                _ => {}
            },
            Ok(Event::Text(t)) if in_text && phonetic == 0 => current.push_str(&t),
            Ok(Event::CData(t)) if in_text && phonetic == 0 => current.push_str(&t),
            Ok(Event::GeneralRef(r)) if in_text && phonetic == 0 => push_reference(&mut current, &r),
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    strings
}

#[derive(Default)]
struct Workbook {
    /// Each sheet's name and relationship id, in tab order.
    sheets: Vec<(String, String)>,
    /// Dates count from 1904 (old Mac Excel) instead of 1900.
    date1904: bool,
}

impl Workbook {
    fn read(xml: &str) -> Self {
        let mut book = Self::default();
        each_element(xml, |name, e| match name {
            "sheet" => {
                if let (Some(name), Some(id)) = (attr(e, "name"), attr(e, "id")) {
                    book.sheets.push((name, id));
                }
            }
            "workbookPr" => book.date1904 = attr(e, "date1904").is_some_and(|v| v == "1" || v == "true"),
            _ => {}
        });
        book
    }
}

/// How a number cell is shown, from its number format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    Number,
    Percent,
    Date,
    DateTime,
    Time,
}

/// What each cell style shows numbers as (cells name their style by index, `s="3"`).
#[derive(Default)]
struct Styles {
    shown: Vec<Shown>,
}

impl Styles {
    fn read(xml: &str) -> Self {
        let mut codes: Vec<(u32, String)> = Vec::new();
        let mut format_ids: Vec<u32> = Vec::new();
        // Only the cell formats count: `cellStyleXfs` holds `xf` elements too.
        let mut reader = reader(xml);
        let mut in_cell_formats = false;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => match e.local_name().as_ref() {
                    "numFmt" => {
                        if let (Some(id), Some(code)) = (attr(&e, "numFmtId"), attr(&e, "formatCode"))
                            && let Ok(id) = id.trim().parse()
                        {
                            codes.push((id, code));
                        }
                    }
                    "cellXfs" => in_cell_formats = true,
                    "xf" if in_cell_formats => {
                        format_ids.push(attr(&e, "numFmtId").and_then(|id| id.trim().parse().ok()).unwrap_or(0));
                    }
                    _ => {}
                },
                Ok(Event::End(e)) if e.local_name().as_ref() == "cellXfs" => in_cell_formats = false,
                Ok(Event::Eof) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let shown = format_ids
            .into_iter()
            .map(|id| match codes.iter().find(|(c, _)| *c == id) {
                Some((_, code)) => shown_by_code(code),
                None => shown_by_builtin_id(id),
            })
            .collect();
        Self { shown }
    }

    fn show(&self, style: usize, value: f64, date1904: bool) -> String {
        let shown = self.shown.get(style).copied().unwrap_or(Shown::Number);
        let text = match shown {
            Shown::Number => None,
            Shown::Percent => Some(format!("{}%", number(value * 100.0))),
            Shown::Date | Shown::DateTime => excel_date(value, date1904, shown == Shown::DateTime),
            Shown::Time => Some(clock(value)),
        };
        text.unwrap_or_else(|| number(value))
    }
}

/// Excel's built-in formats, which files name by number only.
fn shown_by_builtin_id(id: u32) -> Shown {
    match id {
        9 | 10 => Shown::Percent,
        14..=17 | 27..=31 | 34..=36 | 50..=58 => Shown::Date,
        22 => Shown::DateTime,
        18..=21 | 32 | 33 | 45..=47 => Shown::Time,
        _ => Shown::Number,
    }
}

/// What a format code like `yyyy-mm-dd`, `h:mm AM/PM` or `0.0%` shows. Quoted text (`0 "days"`),
/// escaped and padding characters and `[Red]`-style sections don't count; `m` is minutes next to
/// hours or seconds, else months.
fn shown_by_code(code: &str) -> Shown {
    let mut plain = String::new();
    let mut chars = code.split(';').next().unwrap_or_default().chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                for q in chars.by_ref() {
                    if q == '"' {
                        break;
                    }
                }
            }
            '[' => {
                let inside: String = chars.by_ref().take_while(|&b| b != ']').collect();
                // Elapsed time: [h]:mm, [mm]:ss.
                if inside.chars().all(|b| matches!(b.to_ascii_lowercase(), 'h' | 'm' | 's')) {
                    plain.push_str(&inside);
                }
            }
            '\\' | '_' | '*' => {
                chars.next();
            }
            c => plain.push(c.to_ascii_lowercase()),
        }
    }
    let has = |c: char| plain.contains(c);
    let time = has('h') || has('s');
    let date = has('y') || has('d') || (has('m') && !time);
    match (date, time) {
        (true, true) => Shown::DateTime,
        (true, false) => Shown::Date,
        (false, true) => Shown::Time,
        _ if has('%') => Shown::Percent,
        _ => Shown::Number,
    }
}

/// A number without floating-point noise: `48213.57`, `15`, `0.3` (not `0.30000000000000004`).
pub(super) fn number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return format!("{}", value as i64);
    }
    let text = format!("{value:.10}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".to_owned() } else { text.to_owned() }
}

/// An Excel date number as `2026-03-14` (or `2026-03-14 09:30` with a time). Excel counts days from
/// 1900, keeping the 29 February 1900 that never was; old Mac files count from 1904.
pub(super) fn excel_date(serial: f64, date1904: bool, with_time: bool) -> Option<String> {
    if !(1.0..2_958_466.0).contains(&serial) {
        return None;
    }
    let (start, days) = match (date1904, serial) {
        (true, _) => (chrono::NaiveDate::from_ymd_opt(1904, 1, 1)?, serial),
        (false, s) if s < 61.0 => (chrono::NaiveDate::from_ymd_opt(1899, 12, 31)?, s),
        (false, s) => (chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?, s),
    };
    let date = start.checked_add_days(chrono::Days::new(days.trunc() as u64))?;
    let day = date.format("%Y-%m-%d").to_string();
    Some(if with_time { format!("{day} {}", clock(serial.fract())) } else { day })
}

/// A time of day (`09:30`, `17:05:42`) from the fraction of a day, or hours past a day (`30:00`)
/// for a duration.
pub(super) fn clock(days: f64) -> String {
    let seconds = (days * 86_400.0).round().max(0.0) as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if seconds == 0 { format!("{hours:02}:{minutes:02}") } else { format!("{hours:02}:{minutes:02}:{seconds:02}") }
}

/// A cell reference's column, from 0: `A1` → 0, `AB12` → 27.
fn column(reference: &str) -> Option<usize> {
    let letters: Vec<char> = reference.chars().take_while(char::is_ascii_alphabetic).collect();
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let n = letters.iter().fold(0usize, |n, c| n * 26 + usize::from(c.to_ascii_uppercase() as u8 - b'A' + 1));
    Some(n - 1)
}

/// One cell as it's read.
#[derive(Default)]
struct Cell {
    column: usize,
    /// `s` shared string, `inlineStr`, `str` formula text, `b` true/false, `e` error, `d` date,
    /// else a number.
    kind: String,
    style: usize,
    value: String,
    formula: String,
    inline: String,
}

impl Cell {
    fn text(&self, shared: &[String], styles: &Styles, date1904: bool) -> String {
        let value = self.value.trim();
        let text = match self.kind.as_str() {
            "s" => value.parse::<usize>().ok().and_then(|i| shared.get(i)).cloned().unwrap_or_default(),
            "inlineStr" => self.inline.clone(),
            "b" => match value {
                "1" => "TRUE".to_owned(),
                "0" => "FALSE".to_owned(),
                other => other.to_owned(),
            },
            _ if value.is_empty() => String::new(),
            "str" | "e" | "d" => self.value.clone(),
            _ => value.parse::<f64>().map_or_else(|_| self.value.clone(), |n| styles.show(self.style, n, date1904)),
        };
        // A formula whose result was never saved (files written by scripts): show the formula.
        if text.is_empty() && !self.formula.trim().is_empty() { format!("={}", self.formula.trim()) } else { text }
    }
}

/// A table as text: a line per row, cells split by tabs, empty rows left out. Cells come in
/// column order; at most [`MAX_EMPTY_COLUMNS`] empty columns are kept between two of them.
#[derive(Default)]
pub(super) struct Rows {
    out: String,
    line: String,
    /// The column after the last cell written in this row (None: nothing yet).
    next_column: Option<usize>,
}

impl Rows {
    /// Adds a cell to the row (nothing for empty text). Tabs and line breaks in it become spaces.
    pub(super) fn cell(&mut self, column: usize, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let empty = column.saturating_sub(self.next_column.unwrap_or(0)).min(MAX_EMPTY_COLUMNS);
        let tabs = usize::from(self.next_column.is_some()) + empty;
        self.line.extend(std::iter::repeat_n('\t', tabs));
        self.line.extend(text.chars().map(|c| if matches!(c, '\t' | '\n' | '\r') { ' ' } else { c }));
        self.next_column = Some(column + 1);
    }

    pub(super) fn end_row(&mut self) {
        if self.next_column.take().is_some() {
            self.out.push_str(self.line.trim_end_matches('\t'));
            self.out.push('\n');
        }
        self.line.clear();
    }

    /// How much text so far.
    pub(super) fn len(&self) -> usize {
        self.out.len() + self.line.len()
    }

    pub(super) fn finish(mut self) -> String {
        self.end_row();
        self.out
    }
}

/// A sheet's rows, one line each, cells split by tabs and empty rows left out.
fn sheet_rows(xml: &str, shared: &[String], styles: &Styles, date1904: bool, budget: usize) -> String {
    #[derive(Clone, Copy)]
    enum In {
        Other,
        Value,
        Formula,
        InlineText,
    }
    let mut reader = reader(xml);
    let mut rows = Rows::default();
    let mut next_unnamed = 0usize;
    let mut cell = Cell::default();
    let (mut inside, mut in_inline, mut phonetic) = (In::Other, false, 0usize);
    while rows.len() < budget {
        match reader.read_event() {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                "row" => {
                    rows.end_row();
                    next_unnamed = 0;
                }
                "c" => {
                    cell = Cell {
                        column: attr(&e, "r").and_then(|r| column(&r)).unwrap_or(next_unnamed),
                        kind: attr(&e, "t").unwrap_or_default(),
                        style: attr(&e, "s").and_then(|s| s.trim().parse().ok()).unwrap_or(0),
                        ..Cell::default()
                    };
                }
                "v" => inside = In::Value,
                "f" => inside = In::Formula,
                "is" => in_inline = true,
                "t" if in_inline => inside = In::InlineText,
                "rPh" => phonetic += 1,
                _ => {}
            },
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                "v" | "f" | "t" => inside = In::Other,
                "is" => in_inline = false,
                "rPh" => phonetic = phonetic.saturating_sub(1),
                "c" => {
                    next_unnamed = cell.column + 1;
                    rows.cell(cell.column, &cell.text(shared, styles, date1904));
                }
                "row" => rows.end_row(),
                _ => {}
            },
            Ok(Event::Text(t)) => match inside {
                In::Value => cell.value.push_str(&t),
                In::Formula => cell.formula.push_str(&t),
                In::InlineText if phonetic == 0 => cell.inline.push_str(&t),
                _ => {}
            },
            Ok(Event::GeneralRef(r)) => match inside {
                In::Value => push_reference(&mut cell.value, &r),
                In::Formula => push_reference(&mut cell.formula, &r),
                In::InlineText if phonetic == 0 => push_reference(&mut cell.inline, &r),
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    rows.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn office_file(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut buf);
        for (name, body) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).expect("start");
            zip.write_all(body.as_bytes()).expect("write");
        }
        zip.finish().expect("finish");
        buf.into_inner()
    }

    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

    #[test]
    fn word_documents_give_their_paragraphs() {
        let docx = office_file(&[(
            "word/document.xml",
            r#"<w:document><w:body><w:p><w:r><w:t>Seed round</w:t></w:r></w:p><w:p><w:r><w:t xml:space="preserve">Raise &amp; hire</w:t><w:tab/><w:t>Q3</w:t></w:r></w:p></w:body></w:document>"#,
        )]);
        assert_eq!(word(&docx).expect("text").trim(), "Seed round\nRaise & hire\tQ3");
    }

    #[test]
    fn word_documents_include_footnotes_comments_headers_and_footers() {
        let p = |text: &str| format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>");
        let docx = office_file(&[
            ("word/document.xml", &format!("<w:document {W}><w:body>{}</w:body></w:document>", p("Body text"))),
            (
                "word/footnotes.xml",
                &format!("<w:footnotes {W}><w:footnote>{}</w:footnote></w:footnotes>", p("A footnote")),
            ),
            ("word/endnotes.xml", &format!("<w:endnotes {W}><w:endnote>{}</w:endnote></w:endnotes>", p("An endnote"))),
            (
                "word/comments.xml",
                &format!(
                    r#"<w:comments {W}><w:comment w:id="0" w:author="Sarah &amp; Co">{}</w:comment></w:comments>"#,
                    p("Check this clause")
                ),
            ),
            ("word/header1.xml", &format!("<w:hdr {W}>{}</w:hdr>", p("Confidential"))),
            ("word/header2.xml", &format!("<w:hdr {W}>{}</w:hdr>", p("Confidential"))),
            ("word/footer1.xml", &format!("<w:ftr {W}>{}</w:ftr>", p("Page footer"))),
        ]);
        assert_eq!(
            word(&docx).expect("text"),
            "Body text\n\n[Footnotes]\nA footnote\n\n[Endnotes]\nAn endnote\n\n[Comments]\nSarah & Co: Check this clause\n\n\
             [Header]\nConfidential\n\n[Footer]\nPage footer\n"
        );
    }

    #[test]
    fn word_leaves_out_tab_stops_deleted_text_field_codes_and_fallback_copies() {
        let docx = office_file(&[(
            "word/document.xml",
            &format!(
                r#"<w:document {W}><w:body><w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr>
                <w:r><w:t>Kept</w:t></w:r><w:del><w:r><w:delText>Deleted</w:delText></w:r></w:del>
                <w:r><w:instrText> PAGE </w:instrText></w:r>
                <mc:AlternateContent><mc:Choice><w:r><w:t> once</w:t></w:r></mc:Choice><mc:Fallback><w:r><w:t> twice</w:t></w:r></mc:Fallback></mc:AlternateContent>
                </w:p></w:body></w:document>"#
            ),
        )]);
        assert_eq!(word(&docx).expect("text"), "Kept once\n");
    }

    #[test]
    fn slides_come_in_order_with_their_speaker_notes() {
        let slide = |text: &str| format!("<p:sld><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:sld>");
        let deck = office_file(&[
            ("ppt/slides/slide10.xml", &slide("Ten")),
            ("ppt/slides/slide2.xml", &slide("Two")),
            (
                "ppt/slides/_rels/slide2.xml.rels",
                r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide7.xml"/></Relationships>"#,
            ),
            (
                "ppt/notesSlides/notesSlide7.xml",
                r#"<p:notes><a:p><a:r><a:t>Say the number twice</a:t></a:r></a:p><a:p><a:fld type="slidenum"><a:t>2</a:t></a:fld></a:p></p:notes>"#,
            ),
        ]);
        assert_eq!(slides(&deck).expect("text"), "[Slide 1]\nTwo\n[Notes]\nSay the number twice\n\n[Slide 2]\nTen\n");
    }

    #[test]
    fn spreadsheets_give_every_sheet_row_by_row_with_numbers_dates_and_results() {
        let xlsx = office_file(&[
            (
                "xl/workbook.xml",
                r#"<workbook xmlns:r="r"><sheets><sheet name="Revenue &amp; costs" sheetId="1" r:id="rId1"/><sheet name="Notes" sheetId="2" r:id="rId2"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="/xl/worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/sharedStrings.xml",
                r#"<sst><si><t>Customer</t></si><si><r><t>Acme</t></r><r><t> Ltd</t></r><rPh><t>アクメ</t></rPh></si></sst>"#,
            ),
            (
                "xl/styles.xml",
                r#"<styleSheet><numFmts><numFmt numFmtId="164" formatCode="yyyy\-mm\-dd hh:mm"/><numFmt numFmtId="165" formatCode="0.0 &quot;days&quot;"/></numFmts>
                <cellStyleXfs><xf numFmtId="14"/></cellStyleXfs>
                <cellXfs><xf numFmtId="0"/><xf numFmtId="14"/><xf numFmtId="164"/><xf numFmtId="9"/><xf numFmtId="165"/></cellXfs></styleSheet>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData>
                <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="inlineStr"><is><t>Amount</t></is></c><c r="D1" t="inlineStr"><is><t>Due</t></is></c></row>
                <row r="3"><c r="A3" t="s"><v>1</v></c><c r="B3"><v>48213.57</v></c><c r="C3" s="3"><v>0.15</v></c><c r="D3" s="1"><v>46095</v></c></row>
                <row r="4"><c r="A4" t="b"><v>1</v></c><c r="B4"><f>SUM(B3:B3)</f><v>48213.57</v></c><c r="C4"><f>B4*2</f></c><c r="D4" s="2"><v>46095.75</v></c><c r="E4" s="4"><v>3</v></c></row>
                <row r="5"><c r="A5" t="e"><v>#DIV/0!</v></c><c r="B5" t="str"><f>A1</f><v>Customer</v></c></row>
                </sheetData></worksheet>"#,
            ),
            (
                "xl/worksheets/sheet2.xml",
                r#"<worksheet><sheetData><row r="1"><c r="B1" t="inlineStr"><is><t>Second sheet</t></is></c></row></sheetData></worksheet>"#,
            ),
        ]);
        assert_eq!(
            sheets(&xlsx).expect("text"),
            "[Sheet: Revenue & costs]\nCustomer\tAmount\t\tDue\nAcme Ltd\t48213.57\t15%\t2026-03-14\n\
             TRUE\t48213.57\t=B4*2\t2026-03-14 18:00\t3\n#DIV/0!\tCustomer\n\n[Sheet: Notes]\n\tSecond sheet\n"
        );
    }

    #[test]
    fn spreadsheets_without_a_workbook_list_still_give_their_sheets() {
        let xlsx = office_file(&[
            ("xl/sharedStrings.xml", "<sst><si><t>Total</t></si></sst>"),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData><row><c t="s"><v>0</v></c><c><v>1200</v></c></row></sheetData></worksheet>"#,
            ),
        ]);
        assert_eq!(sheets(&xlsx).expect("text"), "[Sheet: Sheet1]\nTotal\t1200\n");
    }

    #[test]
    fn excel_dates_follow_excels_calendars() {
        assert_eq!(excel_date(1.0, false, false).as_deref(), Some("1900-01-01"));
        assert_eq!(excel_date(59.0, false, false).as_deref(), Some("1900-02-28"));
        assert_eq!(excel_date(61.0, false, false).as_deref(), Some("1900-03-01"));
        assert_eq!(excel_date(46095.0, false, false).as_deref(), Some("2026-03-14"));
        assert_eq!(excel_date(44633.0, true, false).as_deref(), Some("2026-03-14"));
        assert_eq!(excel_date(46095.5, false, true).as_deref(), Some("2026-03-14 12:00"));
        assert_eq!(excel_date(0.5, false, false), None);
        assert_eq!(clock(1.25), "30:00");
        assert_eq!(clock(0.729_016_2), "17:29:47");
    }

    #[test]
    fn number_formats_are_read_as_excel_reads_them() {
        assert_eq!(shown_by_code("yyyy-mm-dd"), Shown::Date);
        assert_eq!(shown_by_code("[$-409]mmmm d, yyyy;@"), Shown::Date);
        assert_eq!(shown_by_code("h:mm AM/PM"), Shown::Time);
        assert_eq!(shown_by_code("[h]:mm:ss"), Shown::Time);
        assert_eq!(shown_by_code("m/d/yy h:mm"), Shown::DateTime);
        assert_eq!(shown_by_code("0.00%"), Shown::Percent);
        assert_eq!(shown_by_code(r#"0.0 "days""#), Shown::Number);
        assert_eq!(shown_by_code(r#"[Red]#,##0.00;[Blue]\-#,##0.00"#), Shown::Number);
        assert_eq!(shown_by_code(r#"_($* #,##0.00_);_($* (#,##0.00);_($* "-"??_);_(@_)"#), Shown::Number);
        assert_eq!(shown_by_code("General"), Shown::Number);
        assert_eq!(number(0.1 + 0.2), "0.3");
        assert_eq!(number(-12.0), "-12");
    }

    #[test]
    fn cell_references_name_their_columns() {
        assert_eq!(column("A1"), Some(0));
        assert_eq!(column("AB12"), Some(27));
        assert_eq!(column("xfd1048576"), Some(16_383));
        assert_eq!(column("12"), None);
    }

    #[test]
    fn a_far_off_cell_does_not_become_thousands_of_tabs() {
        let xml = r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Near</t></is></c><c r="XFD1"><v>1</v></c></row></sheetData></worksheet>"#;
        let rows = sheet_rows(xml, &[], &Styles::default(), false, MAX_TEXT_BYTES);
        assert_eq!(rows, format!("Near{}1\n", "\t".repeat(MAX_EMPTY_COLUMNS + 1)));
    }

    #[test]
    fn relationship_targets_are_found_in_the_zip() {
        assert_eq!(resolve("ppt/slides", "../notesSlides/notesSlide1.xml"), "ppt/notesSlides/notesSlide1.xml");
        assert_eq!(resolve("xl", "/xl/worksheets/sheet1.xml"), "xl/worksheets/sheet1.xml");
        assert_eq!(resolve("xl", "worksheets/./sheet2.xml"), "xl/worksheets/sheet2.xml");
    }
}
