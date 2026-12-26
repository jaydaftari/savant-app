//! Pages, Numbers and Keynote files (2013 and later): zips of `.iwa` parts, each a run of
//! Snappy-compressed Protocol Buffers messages. Apple doesn't document them; the message numbers
//! here are the ones its apps have used since 2013. Documents, text boxes, slides and notes keep
//! their words in text storages; a Numbers table keeps its strings in a list and its cells packed
//! in tiles. Older files (iWork '09) carry a PDF preview, which is read instead.

use std::collections::HashMap;
use std::ops::Range;

use super::office::{Package, Rows, add_section, clock, number};
use crate::ingest::doc::one_line;

/// The most text one file gives.
const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;
/// The most all of a file's parts may unpack to.
const MAX_UNPACKED_BYTES: usize = 256 * 1024 * 1024;

/// A text storage: the words of a document body, text box, slide, note or table cell.
const TEXT_STORAGE: u32 = 2001;
/// A Numbers table.
const TABLE: u32 = 6001;
/// A tile of a table's cells, up to 256 rows.
const TILE: u32 = 6002;
/// One of a table's lists: of strings, styles, formats…
const DATA_LIST: u32 = 6005;

pub(super) fn text(bytes: &[u8]) -> Result<String, String> {
    let mut file = Package::open(bytes)?;
    let mut names: Vec<String> = file
        .names()
        .into_iter()
        .filter(|n| n.starts_with("Index/") && n.ends_with(".iwa"))
        // Themes' master slides and styles hold only placeholder text ("Title Text").
        .filter(|n| !["TemplateSlide", "MasterSlide", "Stylesheet"].iter().any(|skip| n.contains(skip)))
        .collect();
    if names.is_empty() {
        let preview = file.part_bytes("QuickLook/Preview.pdf")?.ok_or("not a Pages, Numbers or Keynote file")?;
        return super::extract(&preview, super::Format::Pdf);
    }
    // The document first, then slides in the order stored.
    names.sort_by_key(|n| !n.ends_with("/Document.iwa"));

    let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
    let mut unpacked = 0;
    for name in names {
        let Some(compressed) = file.part_bytes(&name)? else {
            continue;
        };
        let Some(data) = decompress(&compressed, MAX_UNPACKED_BYTES - unpacked) else {
            continue;
        };
        unpacked += data.len();
        parts.push((name, data));
    }
    let mut objects: HashMap<u64, (u32, usize, Range<usize>)> = HashMap::new();
    let mut order: Vec<(u64, u32, usize, Range<usize>)> = Vec::new();
    for (part, (_, data)) in parts.iter().enumerate() {
        for (id, kind, range) in messages(data) {
            objects.entry(id).or_insert((kind, part, range.clone()));
            order.push((id, kind, part, range));
        }
    }
    let body = |part: usize, range: &Range<usize>| parts.get(part).and_then(|(_, data)| data.get(range.clone()));

    let mut out = String::new();
    let mut seen: Vec<String> = Vec::new();
    let mut slides: Vec<(usize, String)> = Vec::new();
    let mut body_text = String::new();
    for (_, kind, part, range) in &order {
        if *kind != TEXT_STORAGE {
            continue;
        }
        let Some(text) = body(*part, range).map(storage_text).filter(|t| !t.is_empty() && !seen.contains(t)) else {
            continue;
        };
        seen.push(text.clone());
        if parts[*part].0.contains("/Slide") {
            match slides.last_mut() {
                Some((p, slide)) if *p == *part => {
                    slide.push('\n');
                    slide.push_str(&text);
                }
                _ => slides.push((*part, text)),
            }
        } else {
            body_text.push_str(&text);
            body_text.push('\n');
        }
        if body_text.len() >= MAX_TEXT_BYTES {
            break;
        }
    }
    add_section(&mut out, None, &body_text);
    for (_, slide) in &slides {
        add_section(&mut out, Some("Slide"), slide);
    }
    for (_, kind, part, range) in &order {
        if *kind == TABLE
            && let Some(table) = body(*part, range)
            && let Some((name, rows)) = table_text(table, &|id| {
                objects.get(&id).and_then(|(kind, part, range)| Some((*kind, body(*part, range)?)))
            })
        {
            add_section(&mut out, Some(&format!("Table: {}", one_line(&name))), &rows);
        }
        if out.len() >= MAX_TEXT_BYTES {
            break;
        }
    }
    Ok(out)
}

/// A storage's words: line and paragraph separators as line breaks, without the placeholders
/// for pictures, page numbers and the like.
fn storage_text(storage: &[u8]) -> String {
    let mut out = String::new();
    for (field, value) in fields(storage) {
        if let (3, Value::Bytes(text)) = (field, value) {
            out.push_str(&String::from_utf8_lossy(text));
        }
    }
    out.chars()
        .map(|c| if matches!(c, '\u{2028}' | '\u{2029}') { '\n' } else { c })
        .filter(|&c| c == '\n' || c == '\t' || (c >= ' ' && c != '\u{FFFC}'))
        .collect::<String>()
        .trim()
        .to_owned()
}

// ---------------------------------------------------------------------------------------------
// Numbers tables

/// A table's name and its rows. `object` finds another message (a tile, a list) by its id.
fn table_text<'a>(table: &[u8], object: &dyn Fn(u64) -> Option<(u32, &'a [u8])>) -> Option<(String, String)> {
    let table = fields(table);
    let name = bytes_field(&table, 8).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
    let store = fields(bytes_field(&table, 4)?);
    let reference = |message: &[u8]| int_field(&fields(message), 1);

    // The strings cells point to, by key.
    let mut strings: HashMap<u64, String> = HashMap::new();
    if let Some((DATA_LIST, list)) = bytes_field(&store, 4).and_then(reference).and_then(object) {
        for (field, value) in fields(list) {
            if let (3, Value::Bytes(entry)) = (field, value) {
                let entry = fields(entry);
                if let (Some(key), Some(text)) = (int_field(&entry, 1), bytes_field(&entry, 3)) {
                    strings.insert(key, String::from_utf8_lossy(text).into_owned());
                }
            }
        }
    }

    // Tiles of rows: row = tile number × tile height + row in the tile.
    let tiles = fields(bytes_field(&store, 3)?);
    let height = int_field(&tiles, 2).unwrap_or(256);
    let mut rows: Vec<(u64, Vec<(usize, String)>)> = Vec::new();
    for (field, value) in &tiles {
        let (1, Value::Bytes(tile)) = (*field, value) else {
            continue;
        };
        let tile = fields(tile);
        let number = int_field(&tile, 1).unwrap_or(0);
        let Some((TILE, cells)) = bytes_field(&tile, 2).and_then(reference).and_then(object) else {
            continue;
        };
        for (field, value) in fields(cells) {
            let (5, Value::Bytes(row)) = (field, value) else {
                continue;
            };
            let row = fields(row);
            let (Some(storage), Some(offsets)) = (bytes_field(&row, 6), bytes_field(&row, 7)) else {
                continue;
            };
            let wide = int_field(&row, 8) == Some(1);
            let index = number * height + int_field(&row, 1).unwrap_or(0);
            let cells = offsets
                .as_chunks::<2>()
                .0
                .iter()
                .enumerate()
                .filter_map(|(column, offset)| {
                    let offset = u16::from_le_bytes(*offset);
                    if offset == 0xFFFF {
                        return None;
                    }
                    let at = usize::from(offset) * if wide { 4 } else { 1 };
                    Some((column, cell_text(storage.get(at..)?, &strings)?))
                })
                .collect();
            rows.push((index, cells));
        }
    }
    rows.sort_by_key(|(index, _)| *index);
    let mut table = Rows::default();
    for (_, cells) in rows {
        for (column, text) in cells {
            table.cell(column, &text);
        }
        table.end_row();
    }
    let mut text = table.finish();
    // Cells in a layout this doesn't know: at least their words.
    if text.is_empty() {
        let mut words: Vec<(&u64, &String)> = strings.iter().collect();
        words.sort();
        text = words.into_iter().map(|(_, w)| w.as_str()).collect::<Vec<_>>().join("\n");
    }
    Some((name, text))
}

/// A packed cell (layout 5): its kind, flags saying which values follow, then the values.
fn cell_text(cell: &[u8], strings: &HashMap<u64, String>) -> Option<String> {
    let (&version, &kind) = (cell.first()?, cell.get(1)?);
    if version != 5 {
        return None;
    }
    let flags = u32::from_le_bytes(cell.get(8..12)?.try_into().ok()?);
    let mut at = 12;
    let mut take = |len: usize| {
        let bytes = cell.get(at..at + len);
        at += len;
        bytes
    };
    let decimal = if flags & 0x1 != 0 { take(16).map(decimal128) } else { None };
    let double =
        if flags & 0x2 != 0 { take(8).and_then(|b| Some(f64::from_le_bytes(b.try_into().ok()?))) } else { None };
    let seconds =
        if flags & 0x4 != 0 { take(8).and_then(|b| Some(f64::from_le_bytes(b.try_into().ok()?))) } else { None };
    let string =
        if flags & 0x8 != 0 { take(4).and_then(|b| Some(u32::from_le_bytes(b.try_into().ok()?))) } else { None };
    let text = match kind {
        // Number, currency.
        2 | 10 => decimal.or_else(|| double.map(number))?,
        3 => strings.get(&u64::from(string?))?.clone(),
        5 => date(seconds?)?,
        6 => if double? != 0.0 { "TRUE" } else { "FALSE" }.to_owned(),
        7 => clock(double? / 86_400.0),
        8 => "#ERROR".to_owned(),
        // Rich text cells are read with the other text storages.
        _ => return None,
    };
    Some(text)
}

/// An IEEE 754 decimal128 (binary integer form) written exactly: `8573.4`, `0.0825`.
fn decimal128(bytes: &[u8]) -> String {
    let (lo, hi) = (
        u64::from_le_bytes(bytes[..8].try_into().unwrap_or_default()),
        u64::from_le_bytes(bytes[8..16].try_into().unwrap_or_default()),
    );
    let exponent = i64::try_from((hi >> 49) & 0x3FFF).unwrap_or(0) - 0x1820;
    let mantissa = (u128::from(hi & 0x1_FFFF_FFFF_FFFF) << 64) | u128::from(lo);
    let digits = mantissa.to_string();
    let mut text = if exponent >= 0 {
        format!("{digits}{}", "0".repeat(usize::try_from(exponent).unwrap_or(0).min(40)))
    } else {
        let shift = usize::try_from(-exponent).unwrap_or(0);
        let digits = format!("{}{digits}", "0".repeat((shift + 1).saturating_sub(digits.len())));
        let (whole, fraction) = digits.split_at(digits.len() - shift);
        let fraction = fraction.trim_end_matches('0');
        if fraction.is_empty() { whole.to_owned() } else { format!("{whole}.{fraction}") }
    };
    if hi >> 63 == 1 && mantissa != 0 {
        text.insert(0, '-');
    }
    text
}

/// A date stored as seconds since 1 January 2001: `2026-03-14`, with the time if it has one.
fn date(seconds: f64) -> Option<String> {
    let start = chrono::NaiveDate::from_ymd_opt(2001, 1, 1)?.and_hms_opt(0, 0, 0)?;
    let when = start.checked_add_signed(chrono::TimeDelta::try_seconds(seconds.round() as i64)?)?;
    Some(if when.time() == chrono::NaiveTime::MIN {
        when.format("%Y-%m-%d").to_string()
    } else {
        when.format("%Y-%m-%d %H:%M").to_string()
    })
}

// ---------------------------------------------------------------------------------------------
// .iwa parts

/// An `.iwa` part unpacked: chunks of a zero byte, a 3-byte length and Snappy-compressed data.
fn decompress(part: &[u8], budget: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < part.len() {
        if part[at] != 0 {
            return None;
        }
        let len = usize::from(*part.get(at + 1)?)
            | usize::from(*part.get(at + 2)?) << 8
            | usize::from(*part.get(at + 3)?) << 16;
        snappy(part.get(at + 4..at + 4 + len)?, &mut out, budget)?;
        at += 4 + len;
    }
    Some(out)
}

/// Snappy's raw format: the length unpacked, then literals and copies of earlier bytes.
fn snappy(src: &[u8], out: &mut Vec<u8>, budget: usize) -> Option<()> {
    let mut at = 0;
    let expected = usize::try_from(varint(src, &mut at)?).ok()?;
    let end = out.len().checked_add(expected)?;
    if end > budget {
        return None;
    }
    let start = out.len();
    while at < src.len() {
        let tag = src[at];
        at += 1;
        let (len, offset) = match tag & 3 {
            0 => {
                let mut len = usize::from(tag >> 2);
                if len >= 60 {
                    let bytes = len - 59;
                    len = src.get(at..at + bytes)?.iter().rev().fold(0, |n, &b| n << 8 | usize::from(b));
                    at += bytes;
                }
                let literal = src.get(at..at + len + 1)?;
                out.extend_from_slice(literal);
                at += len + 1;
                continue;
            }
            1 => {
                let offset = usize::from(tag >> 5) << 8 | usize::from(*src.get(at)?);
                at += 1;
                (usize::from((tag >> 2) & 7) + 4, offset)
            }
            2 => {
                let offset = usize::from(u16::from_le_bytes(src.get(at..at + 2)?.try_into().ok()?));
                at += 2;
                (usize::from(tag >> 2) + 1, offset)
            }
            _ => {
                let offset = usize::try_from(u32::from_le_bytes(src.get(at..at + 4)?.try_into().ok()?)).ok()?;
                at += 4;
                (usize::from(tag >> 2) + 1, offset)
            }
        };
        if offset == 0 || offset > out.len() - start || out.len() + len > end {
            return None;
        }
        // Copies may overlap what they write (a run of the same bytes), so byte by byte.
        for _ in 0..len {
            out.push(out[out.len() - offset]);
        }
    }
    (out.len() == end).then_some(())
}

/// The messages of an unpacked part: each object's header (its id, and the type and length of
/// each message), then the messages.
fn messages(data: &[u8]) -> Vec<(u64, u32, Range<usize>)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let Some(len) = varint(data, &mut at).and_then(|l| usize::try_from(l).ok()) else {
            break;
        };
        let Some(header) = data.get(at..at + len) else {
            break;
        };
        at += len;
        let header = fields(header);
        let id = int_field(&header, 1).unwrap_or(0);
        for (field, value) in header {
            if let (2, Value::Bytes(info)) = (field, value) {
                let info = fields(info);
                let kind = int_field(&info, 1).and_then(|k| u32::try_from(k).ok()).unwrap_or(0);
                let len = int_field(&info, 3).and_then(|l| usize::try_from(l).ok()).unwrap_or(0);
                let Some(end) = at.checked_add(len).filter(|&end| end <= data.len()) else {
                    return found;
                };
                found.push((id, kind, at..end));
                at = end;
            }
        }
    }
    found
}

// ---------------------------------------------------------------------------------------------
// Protocol Buffers, just enough to walk messages without their definitions

enum Value<'a> {
    Int(u64),
    Bytes(&'a [u8]),
    Fixed,
}

fn varint(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *bytes.get(*at)?;
        *at += 1;
        value |= u64::from(byte & 0x7F) << shift;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

/// A message's fields, in order, up to anything malformed.
fn fields(message: &[u8]) -> Vec<(u32, Value<'_>)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < message.len() {
        let Some(key) = varint(message, &mut at) else {
            break;
        };
        let field = u32::try_from(key >> 3).unwrap_or(0);
        let value = match key & 7 {
            0 => match varint(message, &mut at) {
                Some(n) => Value::Int(n),
                None => break,
            },
            1 => {
                at += 8;
                Value::Fixed
            }
            2 => {
                let Some(len) = varint(message, &mut at).and_then(|l| usize::try_from(l).ok()) else {
                    break;
                };
                let Some(bytes) = message.get(at..at.saturating_add(len)) else {
                    break;
                };
                at += len;
                Value::Bytes(bytes)
            }
            5 => {
                at += 4;
                Value::Fixed
            }
            _ => break,
        };
        found.push((field, value));
    }
    found
}

fn int_field(fields: &[(u32, Value<'_>)], number: u32) -> Option<u64> {
    fields.iter().find_map(|(f, v)| match v {
        Value::Int(n) if *f == number => Some(*n),
        _ => None,
    })
}

fn bytes_field<'a>(fields: &[(u32, Value<'a>)], number: u32) -> Option<&'a [u8]> {
    fields.iter().find_map(|(f, v)| match v {
        Value::Bytes(b) if *f == number => Some(*b),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snappy_unpacks_literals_and_overlapping_copies() {
        // "abcabcabcabc!": 3 literal bytes, a 9-byte copy from 3 back, then "!".
        let src = [13, 0b0000_1000, b'a', b'b', b'c', 0b0001_0101, 3, 0, b'!'];
        let mut out = Vec::new();
        snappy(&src, &mut out, 1024).expect("unpacks");
        assert_eq!(out, b"abcabcabcabc!");
        // A copy reaching before the start is refused, not read.
        assert!(snappy(&[4, 0b0000_0001, 9], &mut Vec::new(), 1024).is_none());
    }

    #[test]
    fn decimals_are_written_exactly() {
        let decimal = |mantissa: u128, exponent: i64, negative: bool| {
            let hi = (u64::try_from(exponent + 0x1820).expect("exp") << 49)
                | u64::try_from(mantissa >> 64).expect("hi")
                | if negative { 1 << 63 } else { 0 };
            let mut bytes = (mantissa as u64).to_le_bytes().to_vec();
            bytes.extend_from_slice(&hi.to_le_bytes());
            decimal128(&bytes)
        };
        assert_eq!(decimal(85734, -1, false), "8573.4");
        assert_eq!(decimal(825, -4, false), "0.0825");
        assert_eq!(decimal(55, 0, false), "55");
        assert_eq!(decimal(12, 3, true), "-12000");
        assert_eq!(decimal(5000, -2, false), "50");
    }

    #[test]
    fn numbers_dates_count_from_2001() {
        assert_eq!(date(0.0).as_deref(), Some("2001-01-01"));
        assert_eq!(date(795_173_400.0).as_deref(), Some("2026-03-14 09:30"));
    }

    #[test]
    fn text_storages_lose_placeholders_but_keep_line_breaks() {
        let mut storage = vec![0x1A];
        let words = "Title\u{2028}Line two\u{FFFC}\u{4}";
        storage.push(u8::try_from(words.len()).expect("short"));
        storage.extend_from_slice(words.as_bytes());
        assert_eq!(storage_text(&storage), "Title\nLine two");
    }
}
