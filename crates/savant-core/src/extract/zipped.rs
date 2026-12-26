//! The files in a zip, each read as its kind under a `[name]` line, then the names of those with
//! no text. Zips inside are listed, not opened, and entry names are only ever shown, never used as
//! paths.

use std::io::{Cursor, Read};
use std::path::Path;

use super::{Format, MAX_EXTRACT_BYTES, TextKind, classify, decode_text, extract, is_binary};
use crate::ingest::doc::one_line;

/// The most read from all the files in one zip together.
const MAX_UNPACKED_BYTES: u64 = 4 * MAX_EXTRACT_BYTES;
/// The most text one zip gives.
const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;
/// The most files looked at in one zip.
const MAX_ENTRIES: usize = 10_000;

pub(super) fn text(bytes: &[u8]) -> Result<String, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("not a valid zip: {e}"))?;
    let mut out = String::new();
    let mut other: Vec<String> = Vec::new();
    let mut unpacked = 0u64;
    for index in 0..archive.len().min(MAX_ENTRIES) {
        if out.len() >= MAX_TEXT_BYTES || unpacked >= MAX_UNPACKED_BYTES {
            break;
        }
        let Ok(entry) = archive.by_index(index) else {
            continue;
        };
        let name = entry.name().to_owned();
        // Folders, and the hidden files macOS adds to zips it makes.
        if entry.is_dir() || name.split('/').any(|part| part.starts_with('.') || part == "__MACOSX") {
            continue;
        }
        let label = one_line(&name);
        let kind = classify(Path::new(&name));
        if matches!(kind, TextKind::Opaque | TextKind::Extractable(Format::Zip)) || entry.size() > MAX_EXTRACT_BYTES {
            other.push(label);
            continue;
        }
        let mut data = Vec::new();
        let limit = MAX_EXTRACT_BYTES.min(MAX_UNPACKED_BYTES - unpacked);
        if entry.take(limit).read_to_end(&mut data).is_err() {
            // Damaged, or locked with a password.
            other.push(label);
            continue;
        }
        unpacked += data.len() as u64;
        let found = match kind {
            TextKind::Extractable(format) => extract(&data, format).ok(),
            _ if is_binary(&data) => None,
            _ => Some(decode_text(&data).trim().to_owned()),
        };
        match found.filter(|t| !t.is_empty()) {
            Some(found) => out.push_str(&format!("[{label}]\n{found}\n\n")),
            None => other.push(label),
        }
    }
    if !other.is_empty() {
        out.push_str("[Also in the zip]\n");
        out.push_str(&other.join("\n"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut buf);
        for (name, body) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).expect("start");
            zip.write_all(body).expect("write");
        }
        zip.finish().expect("finish");
        buf.into_inner()
    }

    #[test]
    fn a_zip_gives_the_text_of_each_file_in_it() {
        let inner = zip_of(&[("deep.txt", b"never opened")]);
        let page = b"<html><body><p>Quarterly <b>plan</b></p></body></html>";
        let zip = zip_of(&[
            ("notes/todo.txt", b"Call the bank"),
            ("notes/page.html", page),
            ("photo.jpg", b"\xff\xd8\xff\xe0"),
            ("README", b"Start here"),
            ("old.txt", b"caf\xe9"),
            ("more.zip", &inner),
            ("__MACOSX/notes/._todo.txt", b"\x00\x05\x16\x07"),
            ("notes/.DS_Store", b"\x00\x00\x00\x01Bud1"),
        ]);
        assert_eq!(
            text(&zip).expect("text"),
            "[notes/todo.txt]\nCall the bank\n\n[notes/page.html]\nQuarterly **plan**\n\n[README]\nStart here\n\n\
             [old.txt]\ncafé\n\n[Also in the zip]\nphoto.jpg\nmore.zip"
        );
    }

    #[test]
    fn something_that_isnt_a_zip_is_reported() {
        assert!(text(b"PK but not really").is_err());
    }
}
