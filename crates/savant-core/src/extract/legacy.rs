//! Office 97–2003 files and Outlook messages. Most are "compound files", a small file system in one
//! file: Word keeps its text in pieces listed in a table, PowerPoint in text records, and an Outlook
//! message each header, its body and each attachment in a stream of its own. Excel's old and
//! binary workbooks are read with calamine.

use std::io::Cursor;
use std::path::Path;

use calamine::{Data, DataRef, ExcelDateTime, Reader, Xls, Xlsb};

use super::compound::Compound;
use super::office::{Rows, add_section, clock, number};
use super::{Format, TextKind, classify, decode_text, extract, html_to_text};
use crate::ingest::doc::one_line;

/// The most text one file gives.
const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;

fn open(bytes: &[u8]) -> Result<Compound<'_>, String> {
    Compound::open(bytes).ok_or_else(|| "not a valid Office 97–2003 file".to_owned())
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
    String::from_utf16_lossy(&units)
}

// ---------------------------------------------------------------------------------------------
// Word

/// The body, then footnotes, headers and footers, comments, endnotes and text boxes.
pub(super) fn word(bytes: &[u8]) -> Result<String, String> {
    const DAMAGED: &str = "the Word document is damaged";
    let file = open(bytes)?;
    let doc = file.stream("/WordDocument").ok_or("not a Word document")?;
    if u16_at(&doc, 0) != Some(0xA5EC) {
        return Err("not a Word document".into());
    }
    if u16_at(&doc, 2).unwrap_or(0) < 0x00C0 {
        return Err("saved by Word 95 or older, which Savant can't read".into());
    }
    let flags = u16_at(&doc, 0x0A).unwrap_or(0);
    if flags & 0x0100 != 0 {
        return Err("it's protected with a password".into());
    }
    let table = file.stream(if flags & 0x0200 != 0 { "/1Table" } else { "/0Table" }).ok_or(DAMAGED)?;

    // The header: counts of characters in each part, then where things are in the table stream.
    let words = usize::from(u16_at(&doc, 0x20).ok_or(DAMAGED)?);
    let longs_at = 0x22 + words * 2 + 2;
    let longs = usize::from(u16_at(&doc, longs_at - 2).ok_or(DAMAGED)?);
    let places_at = longs_at + longs * 4 + 2;
    let count = |n: usize| u32_at(&doc, longs_at + n * 4).unwrap_or(0) as usize;
    let parts = [
        (None, count(3)),
        (Some("Footnotes"), count(4)),
        (Some("Headers and footers"), count(5)),
        (Some("Comments"), count(7)),
        (Some("Endnotes"), count(8)),
        (Some("Text boxes"), count(9) + count(10)),
    ];
    let clx_at = u32_at(&doc, places_at + 33 * 8).ok_or(DAMAGED)? as usize;
    let clx_len = u32_at(&doc, places_at + 33 * 8 + 4).ok_or(DAMAGED)? as usize;
    let clx = table.get(clx_at..clx_at.saturating_add(clx_len)).ok_or(DAMAGED)?;

    // The piece table, after any formatting entries.
    let mut at = 0;
    let pieces = loop {
        match clx.get(at) {
            Some(1) => at += 3 + usize::from(u16_at(clx, at + 1).ok_or(DAMAGED)?),
            Some(2) => {
                let len = u32_at(clx, at + 1).ok_or(DAMAGED)? as usize;
                break clx.get(at + 5..(at + 5).saturating_add(len)).ok_or(DAMAGED)?;
            }
            _ => return Err(DAMAGED.into()),
        }
    };
    let n = pieces.len().saturating_sub(4) / 12;
    // A UTF-16 unit per character position, as Word counts them.
    let mut units: Vec<u16> = Vec::new();
    for k in 0..n {
        let (Some(start), Some(end)) = (u32_at(pieces, k * 4), u32_at(pieces, (k + 1) * 4)) else {
            break;
        };
        let len = end.saturating_sub(start) as usize;
        let Some(raw) = u32_at(pieces, (n + 1) * 4 + k * 8 + 2) else {
            break;
        };
        let at = (raw & 0x3FFF_FFFF) as usize;
        if raw & 0x4000_0000 != 0 {
            // One byte per character, in Windows-1252.
            if let Some(bytes) = doc.get(at / 2..(at / 2).saturating_add(len)) {
                units.extend(encoding_rs::WINDOWS_1252.decode_without_bom_handling(bytes).0.encode_utf16());
            }
        } else if let Some(bytes) = doc.get(at..at.saturating_add(len * 2)) {
            units.extend(bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)));
        }
        if units.len() * 2 > MAX_TEXT_BYTES {
            break;
        }
    }

    let mut out = String::new();
    let mut start = 0usize;
    for (label, len) in parts {
        let end = start.saturating_add(len).min(units.len());
        add_section(&mut out, label, &word_text(&String::from_utf16_lossy(&units[start..end])));
        start = end;
    }
    // A document that doesn't count its parts: all of it.
    if out.is_empty() {
        add_section(&mut out, None, &word_text(&String::from_utf16_lossy(&units)));
    }
    Ok(out)
}

/// Word's marks turned into text: paragraph and line ends into line breaks, table cells into tabs,
/// fields into what they show (a page number, a link's words), not their codes.
fn word_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // For each field being read: whether still in its code (before its result).
    let mut fields: Vec<bool> = Vec::new();
    for c in text.chars() {
        match c {
            '\u{13}' => fields.push(true),
            '\u{14}' => {
                if let Some(code) = fields.last_mut() {
                    *code = false;
                }
            }
            '\u{15}' => {
                fields.pop();
            }
            _ if fields.iter().any(|&code| code) => {}
            '\r' | '\u{0B}' | '\u{0C}' | '\u{0E}' => out.push('\n'),
            // A cell ends; two in a row end the table row.
            '\u{07}' => {
                if out.ends_with('\t') {
                    out.pop();
                    out.push('\n');
                } else {
                    out.push('\t');
                }
            }
            '\u{1E}' => out.push('-'),
            '\u{A0}' => out.push(' '),
            // Pictures, footnote marks and other placeholders.
            c if c < ' ' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// PowerPoint

/// The text of every slide and its notes, in the order stored.
pub(super) fn slides(bytes: &[u8]) -> Result<String, String> {
    let file = open(bytes)?;
    if file.exists("/EncryptedSummary") {
        return Err("it's protected with a password".into());
    }
    let deck = file.stream("/PowerPoint Document").ok_or("not a PowerPoint presentation")?;
    let mut texts: Vec<String> = Vec::new();
    text_records(&deck, &mut texts, 0);
    texts.dedup();
    Ok(texts.join("\n\n"))
}

fn text_records(data: &[u8], texts: &mut Vec<String>, depth: usize) {
    /// Master slides and handouts hold only placeholder prompts ("Click to edit Master title style").
    const MASTERS: [u16; 2] = [0x03F8, 0x0FC9];
    let mut at = 0;
    while let (Some(version), Some(kind), Some(len)) = (u16_at(data, at), u16_at(data, at + 2), u32_at(data, at + 4)) {
        let start = at + 8;
        let end = start.saturating_add(len as usize).min(data.len());
        at = end;
        let body = &data[start..end];
        if version & 0x0F == 0x0F {
            // A container: its records are inside.
            if depth < 32 && !MASTERS.contains(&kind) {
                text_records(body, texts, depth + 1);
            }
            continue;
        }
        let text = match kind {
            0x0FA0 => utf16(body),
            // Latin-1, a byte per character.
            0x0FA8 => body.iter().map(|&b| char::from(b)).collect(),
            _ => continue,
        };
        let text = text.replace(['\r', '\u{0B}'], "\n");
        if !text.trim().is_empty() {
            texts.push(text.trim().to_owned());
        }
        if texts.iter().map(String::len).sum::<usize>() > MAX_TEXT_BYTES {
            return;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Excel

/// Every sheet of an Excel 97–2003 workbook, row by row.
pub(super) fn sheets(bytes: &[u8]) -> Result<String, String> {
    let mut book: Xls<_> = Xls::new(Cursor::new(bytes)).map_err(|e| format!("could not read the workbook: {e}"))?;
    let mut out = String::new();
    for name in book.sheet_names() {
        let Ok(range) = book.worksheet_range(&name) else {
            continue;
        };
        let first_column = range.start().map_or(0, |(_, c)| c as usize);
        let mut rows = Rows::default();
        for row in range.rows() {
            for (n, cell) in row.iter().enumerate() {
                rows.cell(first_column + n, &cell_text(cell));
            }
            rows.end_row();
            if out.len() + rows.len() >= MAX_TEXT_BYTES {
                break;
            }
        }
        add_section(&mut out, Some(&format!("Sheet: {}", one_line(&name))), &rows.finish());
    }
    Ok(out)
}

/// Every sheet of a binary Excel workbook (`.xlsb`), read a cell at a time.
pub(super) fn binary_sheets(bytes: &[u8]) -> Result<String, String> {
    let mut book: Xlsb<_> = Xlsb::new(Cursor::new(bytes)).map_err(|e| format!("could not read the workbook: {e}"))?;
    let mut out = String::new();
    for name in book.sheet_names() {
        let Ok(mut cells) = book.worksheet_cells_reader(&name) else {
            continue;
        };
        let mut rows = Rows::default();
        let mut row = None;
        while let Ok(Some(cell)) = cells.next_cell() {
            let (r, c) = cell.get_position();
            if row != Some(r) {
                rows.end_row();
                row = Some(r);
            }
            let text = match cell.get_value() {
                DataRef::SharedString(s) => (*s).to_owned(),
                DataRef::String(s) | DataRef::DateTimeIso(s) | DataRef::DurationIso(s) => s.clone(),
                DataRef::Int(n) => n.to_string(),
                DataRef::Float(f) => number(*f),
                DataRef::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_owned(),
                DataRef::Error(e) => e.to_string(),
                DataRef::DateTime(d) => moment(d),
                DataRef::Empty => String::new(),
            };
            rows.cell(c as usize, &text);
            if out.len() + rows.len() >= MAX_TEXT_BYTES {
                break;
            }
        }
        add_section(&mut out, Some(&format!("Sheet: {}", one_line(&name))), &rows.finish());
    }
    Ok(out)
}

fn cell_text(cell: &Data) -> String {
    match cell {
        Data::String(s) | Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
        Data::Int(n) => n.to_string(),
        Data::Float(f) => number(*f),
        Data::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_owned(),
        Data::Error(e) => e.to_string(),
        Data::DateTime(d) => moment(d),
        Data::Empty => String::new(),
    }
}

/// A date as `2026-03-14`, with its time if it has one; a time or duration as `09:30`.
fn moment(d: &ExcelDateTime) -> String {
    if d.is_duration() || d.as_f64() < 1.0 {
        return clock(d.as_f64());
    }
    let (year, month, day, hour, minute, second, _) = d.to_ymd_hms_milli();
    let date = format!("{year:04}-{month:02}-{day:02}");
    match (hour, minute, second) {
        (0, 0, 0) => date,
        (h, m, 0) => format!("{date} {h:02}:{m:02}"),
        (h, m, s) => format!("{date} {h:02}:{m:02}:{s:02}"),
    }
}

// ---------------------------------------------------------------------------------------------
// Outlook

/// Headers and body of an Outlook message, then each attachment (with its text when Savant can
/// read it).
pub(super) fn message(bytes: &[u8]) -> Result<String, String> {
    let file = open(bytes)?;
    if !file.exists("/__properties_version1.0") {
        return Err("not an Outlook message".into());
    }
    let prop = |id: &str| property(&file, "", id).filter(|v| !v.trim().is_empty());
    let subject = prop("0037").unwrap_or_default();
    let from_name = prop("0C1A");
    let from_address = prop("5D01").or_else(|| prop("0C1F"));
    let to = prop("0E04");
    let cc = prop("0E03");
    let body = prop("1000");
    let html = file.stream("/__substg1.0_10130102");
    let sent = file.stream("/__properties_version1.0").and_then(|p| sent_time(&p));

    let from = match (from_name, from_address) {
        (Some(name), Some(address)) if name != address => format!("{name} <{address}>"),
        (name, address) => name.or(address).unwrap_or_default(),
    };
    let mut out = format!("From: {from}\nTo: {}\n", to.unwrap_or_default());
    if let Some(cc) = cc {
        out.push_str(&format!("Cc: {cc}\n"));
    }
    if let Some(sent) = sent {
        out.push_str(&format!("Date: {sent}\n"));
    }
    out.push_str(&format!("Subject: {subject}\n\n"));
    match (body, html) {
        (Some(body), _) => out.push_str(&body),
        (None, Some(html)) => out.push_str(&html_to_text(&decode_text(&html), 400)),
        (None, None) => {}
    }

    let attachments: Vec<String> =
        file.top_storages().into_iter().filter(|name| name.starts_with("__attach_version1.0_")).collect();
    for storage in attachments {
        let Some(name) = property(&file, &storage, "3707").or_else(|| property(&file, &storage, "3704")) else {
            continue;
        };
        let name = one_line(&name);
        out.push_str(&format!("\n\n[attachment: {name}]"));
        let readable = match classify(Path::new(&name)) {
            TextKind::Extractable(Format::Msg) | TextKind::Opaque => None,
            kind => Some(kind),
        };
        if let Some(kind) = readable
            && let Some(data) = file.stream(&format!("/{storage}/__substg1.0_37010102"))
        {
            let text = match kind {
                TextKind::Extractable(format) => extract(&data, format).unwrap_or_default(),
                _ if super::is_binary(&data) => String::new(),
                _ => decode_text(&data).into_owned(),
            };
            if !text.trim().is_empty() {
                out.push('\n');
                out.push_str(text.trim());
            }
        }
        if out.len() >= MAX_TEXT_BYTES {
            break;
        }
    }
    Ok(out)
}

/// A text property of the message (or of an attachment, inside `storage`), by its id: stored as
/// UTF-16 (`…001F`) or as 8-bit text (`…001E`).
fn property(file: &Compound<'_>, storage: &str, id: &str) -> Option<String> {
    let base = if storage.is_empty() { String::new() } else { format!("/{storage}") };
    if let Some(bytes) = file.stream(&format!("{base}/__substg1.0_{id}001F")) {
        return Some(utf16(&bytes).trim_end_matches('\0').to_owned());
    }
    let bytes = file.stream(&format!("{base}/__substg1.0_{id}001E"))?;
    Some(decode_text(&bytes).trim_end_matches('\0').to_owned())
}

/// When the message was sent (or else received), from its fixed-size properties.
fn sent_time(properties: &[u8]) -> Option<String> {
    // After a 32-byte header, 16 bytes per property: its tag, flags, and the value.
    let find = |tag: u32| {
        properties.get(32..)?.as_chunks::<16>().0.iter().find(|p| u32_at(&p[..], 0) == Some(tag)).and_then(|p| {
            let ticks = u64::from_le_bytes(p.get(8..16)?.try_into().ok()?);
            // 100-nanosecond ticks since 1601.
            let seconds = i64::try_from(ticks / 10_000_000).ok()? - 11_644_473_600;
            chrono::DateTime::from_timestamp(seconds, 0)
        })
    };
    let time = find(0x0039_0040).or_else(|| find(0x0E06_0040))?;
    Some(time.to_rfc3339())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn compound(streams: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create");
        for (path, bytes) in streams {
            if let Some((storage, _)) = path.rsplit_once('/').filter(|(s, _)| !s.is_empty())
                && !file.exists(storage)
            {
                file.create_storage(storage).expect("storage");
            }
            file.create_stream(path).expect("stream").write_all(bytes).expect("write");
        }
        file.flush().expect("flush");
        file.into_inner().into_inner()
    }

    fn utf16_bytes(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    /// A Word 97 file holding `body` then `footnotes` (one byte per character, in Latin-1).
    fn word_file(body: &str, footnotes: &str) -> Vec<u8> {
        let latin1 = |s: &str| s.chars().map(|c| u8::try_from(u32::from(c)).expect("latin-1")).collect::<Vec<u8>>();
        let text: Vec<u8> = [latin1(body), latin1(footnotes)].concat();
        let mut doc = vec![0u8; 0x200];
        let put16 = |doc: &mut Vec<u8>, at: usize, v: u16| doc[at..at + 2].copy_from_slice(&v.to_le_bytes());
        let put32 = |doc: &mut Vec<u8>, at: usize, v: u32| doc[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put16(&mut doc, 0, 0xA5EC);
        put16(&mut doc, 2, 0x00C1);
        put16(&mut doc, 0x20, 14);
        put16(&mut doc, 0x3E, 22);
        put32(&mut doc, 0x4C, body.chars().count() as u32);
        put32(&mut doc, 0x50, footnotes.chars().count() as u32);
        put16(&mut doc, 0x98, 0x5D);
        doc.extend_from_slice(&text);
        // One piece: all the text, compressed, at 0x200.
        let mut clx = vec![2u8];
        clx.extend_from_slice(&16u32.to_le_bytes());
        clx.extend_from_slice(&0u32.to_le_bytes());
        clx.extend_from_slice(&(text.len() as u32).to_le_bytes());
        clx.extend_from_slice(&[0, 0]);
        clx.extend_from_slice(&((0x200u32 * 2) | 0x4000_0000).to_le_bytes());
        clx.extend_from_slice(&[0, 0]);
        put32(&mut doc, 0x1A2, 0);
        put32(&mut doc, 0x1A6, clx.len() as u32);
        compound(&[("/WordDocument", doc), ("/0Table", clx)])
    }

    #[test]
    fn old_word_documents_give_their_text_without_field_codes() {
        let doc = word_file("Seed round\rPage \u{13} PAGE \u{14}3\u{15} of caf\u{e9}\rA\u{7}B\u{7}\u{7}", "A note\r");
        assert_eq!(word(&doc).expect("text"), "Seed round\nPage 3 of café\nA\tB\n\n[Footnotes]\nA note\n");
    }

    #[test]
    fn old_word_documents_with_a_password_say_so() {
        let mut doc = word_file("secret", "");
        // Rebuild with the "encrypted" flag set.
        let mut file = cfb::CompoundFile::open(Cursor::new(doc.clone())).expect("open");
        let mut fib = Vec::new();
        file.open_stream("/WordDocument").expect("stream").read_to_end(&mut fib).expect("read");
        fib[0x0A] |= 0x00;
        fib[0x0B] |= 0x01;
        doc = compound(&[("/WordDocument", fib), ("/0Table", vec![])]);
        assert_eq!(word(&doc).expect_err("locked"), "it's protected with a password");
    }

    #[test]
    fn old_powerpoint_gives_slide_text_but_not_master_prompts() {
        let record = |version: u16, kind: u16, body: &[u8]| {
            let mut r = version.to_le_bytes().to_vec();
            r.extend_from_slice(&kind.to_le_bytes());
            r.extend_from_slice(&(body.len() as u32).to_le_bytes());
            r.extend_from_slice(body);
            r
        };
        let master = record(0x0F, 0x03F8, &record(0, 0x0FA0, &utf16_bytes("Click to edit Master title style")));
        let mut slide_list = record(0, 0x0FA0, &utf16_bytes("Q3 plan\rHire two"));
        slide_list.extend(record(0, 0x0FA8, b"Caf\xe9 budget"));
        let mut document = master;
        document.extend(record(0x0F, 0x0FF0, &slide_list));
        let deck = compound(&[("/PowerPoint Document", record(0x0F, 0x03E8, &document))]);
        assert_eq!(slides(&deck).expect("text"), "Q3 plan\nHire two\n\nCafé budget");
    }

    #[test]
    fn outlook_messages_give_headers_body_and_attachments() {
        let mut properties = vec![0u8; 32];
        // Sent 2026-03-14 09:30 UTC.
        let ticks = (1_773_480_600u64 + 11_644_473_600) * 10_000_000;
        properties.extend_from_slice(&0x0039_0040u32.to_le_bytes());
        properties.extend_from_slice(&6u32.to_le_bytes());
        properties.extend_from_slice(&ticks.to_le_bytes());
        let attachment = "__attach_version1.0_#00000000";
        let msg = compound(&[
            ("/__properties_version1.0", properties),
            ("/__substg1.0_0037001F", utf16_bytes("Term sheet")),
            ("/__substg1.0_0C1A001F", utf16_bytes("Sarah Lee")),
            ("/__substg1.0_5D01001F", utf16_bytes("sarah@fund.vc")),
            ("/__substg1.0_0E04001F", utf16_bytes("Kai")),
            ("/__substg1.0_1000001F", utf16_bytes("Draft attached.\r\n")),
            (&format!("/{attachment}/__substg1.0_3707001F"), utf16_bytes("terms.txt")),
            (&format!("/{attachment}/__substg1.0_37010102"), b"Valuation: 12M".to_vec()),
        ]);
        assert_eq!(
            message(&msg).expect("text"),
            "From: Sarah Lee <sarah@fund.vc>\nTo: Kai\nDate: 2026-03-14T09:30:00+00:00\nSubject: Term sheet\n\n\
             Draft attached.\r\n\n\n[attachment: terms.txt]\nValuation: 12M"
        );
    }

    #[test]
    fn a_file_that_isnt_a_compound_file_is_reported() {
        assert!(word(b"not a document").is_err());
        assert!(message(b"not a message").is_err());
        assert!(sheets(b"not a workbook").is_err());
    }
}
