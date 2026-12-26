//! Writing the documents importers make (Markdown with a small header), only when they changed,
//! so importing the same export again reports "already up to date" and touches nothing.

use std::fs;

use serde_json::Value;

use crate::ingest::{Report, index_text, quarantine};
use crate::{Drive, Result, VPath, frontmatter, naming};

/// A Markdown document: header fields, a title and a body.
pub struct Doc<'a> {
    pub fields: Vec<(&'a str, Value)>,
    pub title: String,
    pub body: String,
}

impl Doc<'_> {
    pub fn render(&self) -> String {
        let mut text = frontmatter::render(&self.fields);
        // One line: a title from an export can't add headings or rules to the document.
        text.push_str(&format!("\n# {}\n", one_line(&self.title)));
        if !self.body.trim().is_empty() {
            text.push('\n');
            text.push_str(self.body.trim_end());
            text.push('\n');
        }
        text
    }
}

/// Writes a document at `path` unless it already says exactly this.
pub fn put_doc(drive: &Drive, path: &VPath, doc: &Doc<'_>, modified: Option<i64>, report: &mut Report) -> Result<()> {
    put_text(drive, path, &doc.render(), modified, report)
}

/// Writes text at `path` unless it already says exactly this.
pub fn put_text(drive: &Drive, path: &VPath, text: &str, modified: Option<i64>, report: &mut Report) -> Result<()> {
    drive.ensure_open()?;
    let _cache = crate::standins::lock(drive)?;
    // Deleted or moved away by the owner: not put back.
    if crate::removed::is_removed(drive, path) {
        report.unchanged += 1;
        return Ok(());
    }
    if crate::standins::same_content(drive, path, text.len() as u64, || {
        Ok(crate::location::provider_support::sha256(text.as_bytes()))
    })? {
        report.unchanged += 1;
        return Ok(());
    }
    let was_standin = crate::standins::is_evicted(drive, path)?;
    let os = drive.os_path(path);
    match fs::read(&os) {
        Ok(existing) if !was_standin && existing == text.as_bytes() => {
            report.unchanged += 1;
            return Ok(());
        }
        Ok(_) => report.updated += 1,
        Err(_) => report.added += 1,
    }
    crate::drive::write_atomic(&os, text.as_bytes())?;
    crate::standins::replaced(drive, path)?;
    if let Some(ts) = modified {
        naming::set_mtime(&os, ts);
    }
    report.bytes_written += text.len() as u64;
    if was_standin {
        index_text(drive, path, report)?;
    }
    Ok(())
}

/// Saves a file that came with an export (a photo, an attachment) unless the same bytes are
/// already there. It came from elsewhere, so it's marked as downloaded, and its text is made
/// searchable (PDF, Word…).
pub fn put_file(drive: &Drive, path: &VPath, bytes: &[u8], modified: Option<i64>, report: &mut Report) -> Result<()> {
    drive.ensure_open()?;
    let _cache = crate::standins::lock(drive)?;
    // Deleted or moved away by the owner: not put back.
    if crate::removed::is_removed(drive, path) {
        report.unchanged += 1;
        return Ok(());
    }
    if crate::standins::same_content(drive, path, bytes.len() as u64, || {
        Ok(crate::location::provider_support::sha256(bytes))
    })? {
        report.unchanged += 1;
        return Ok(());
    }
    let os = drive.os_path(path);
    match fs::metadata(&os) {
        Ok(meta)
            if !crate::standins::is_evicted(drive, path)?
                && meta.len() == bytes.len() as u64
                && fs::read(&os).is_ok_and(|b| b == bytes) =>
        {
            report.unchanged += 1;
            return Ok(());
        }
        Ok(_) => report.updated += 1,
        Err(_) => report.added += 1,
    }
    crate::drive::write_atomic(&os, bytes)?;
    crate::standins::replaced(drive, path)?;
    quarantine(&os);
    if let Some(ts) = modified {
        naming::set_mtime(&os, ts);
    }
    report.bytes_written += bytes.len() as u64;
    index_text(drive, path, report)?;
    Ok(())
}

/// A Markdown link whose text can't break out of the brackets (titles often contain `[` or `]`).
pub fn link(text: &str, url: &str) -> String {
    let text = one_line(text).replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]");
    let url = url.trim().replace(' ', "%20").replace('(', "%28").replace(')', "%29");
    if url.is_empty() { text } else { format!("[{text}]({url})") }
}

/// Marks a file a message shows (a picture, an attachment) until it's saved: this, the file's id
/// in the export, then [`MARK_END`]. See [`replace_marks`].
pub(crate) const MARK: char = '\u{1}';
pub(crate) const MARK_END: char = '\u{2}';

/// The mark for the export's file `id` (one with characters a mark can't hold is never marked).
pub(crate) fn mark(id: &str) -> Option<String> {
    let id = id.trim();
    (!id.is_empty() && !id.contains([MARK, MARK_END])).then(|| format!("{MARK}{id}{MARK_END}"))
}

/// `text` with each mark replaced by what `replace` makes of its id.
pub(crate) fn replace_marks(text: &str, mut replace: impl FnMut(&str) -> Result<String>) -> Result<String> {
    if !text.contains(MARK) {
        return Ok(text.to_owned());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(MARK) {
        out.push_str(&rest[..start]);
        let after = &rest[start + MARK.len_utf8()..];
        let Some(end) = after.find(MARK_END) else {
            rest = after;
            break;
        };
        out.push_str(&replace(&after[..end])?);
        rest = &after[end + MARK_END.len_utf8()..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Text on one line: newlines and runs of spaces become single spaces.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Undoes the HTML escapes exports use (`&amp;`, `&#39;`, `&nbsp;`…).
pub fn unescape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        // Entities are short: look for the `;` in the next few characters only.
        let window = rest.char_indices().nth(12).map_or(rest.len(), |(i, _)| i);
        let Some(end) = rest[..window].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Every row of a CSV file (rows may have different lengths; broken rows are skipped).
pub fn csv_rows(text: &str) -> Vec<Vec<String>> {
    csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(text.as_bytes())
        .records()
        .filter_map(std::result::Result::ok)
        .map(|r| r.iter().map(str::to_owned).collect())
        .collect()
}

/// The rows of a CSV file with a header row, each as `lowercased header → value`. Lines before
/// the header that don't have `first_column` (LinkedIn puts notes there) are skipped.
pub fn csv_records(text: &str, first_column: &str) -> Vec<std::collections::HashMap<String, String>> {
    let rows = csv_rows(text);
    let Some(start) = rows.iter().position(|r| r.first().is_some_and(|c| c.trim().eq_ignore_ascii_case(first_column)))
    else {
        return Vec::new();
    };
    let header: Vec<String> = rows[start].iter().map(|h| h.trim().to_lowercase()).collect();
    rows[start + 1..].iter().map(|r| header.iter().cloned().zip(r.iter().cloned()).collect()).collect()
}

/// File names for documents named by their titles, unique the way disks compare names: titles that
/// clean up the same ("Notes?", "Notes*") or differ only in case ("Chill", "chill") get "Title (2)",
/// "Title (3)"…, given out in title order so the same titles always get the same names.
pub fn unique_stems<'a>(titles: impl IntoIterator<Item = &'a str>) -> std::collections::BTreeMap<String, String> {
    let mut sorted: Vec<&str> = titles.into_iter().collect();
    sorted.sort_unstable();
    sorted.dedup();
    let mut taken = std::collections::HashSet::new();
    let mut out = std::collections::BTreeMap::new();
    for title in sorted {
        let base = naming::sanitize(title, 120);
        let mut n = 1;
        let stem = loop {
            let candidate = if n == 1 { base.clone() } else { format!("{base} ({n})") };
            if taken.insert(crate::vpath::fold(&candidate)) {
                break candidate;
            }
            n += 1;
        };
        out.insert(title.to_owned(), stem);
    }
    out
}

/// `folder/name.md`, with `name` made safe for any disk.
pub fn md_path(folder: &VPath, name: &str) -> Result<VPath> {
    folder.join(&format!("{}.md", naming::sanitize(name, 120)))
}

/// `name`, or for the second and later things with that name `name (2)`, `name (3)`… (a long name
/// is shortened first, so the number always survives). Imports and live syncs number same-named
/// playlists this way.
pub fn numbered(name: &str, n: usize) -> String {
    if n <= 1 {
        return name.to_owned();
    }
    let mut cut = name.len().min(100);
    while !name.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{} ({n})", name[..cut].trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writing_the_same_document_twice_changes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        let path = VPath::parse("/personal/spotify/me/library.md").expect("path");
        let doc = Doc { fields: vec![("service", "Spotify".into())], title: "Library".into(), body: "- a".into() };
        let mut report = Report::default();
        put_doc(&drive, &path, &doc, None, &mut report).expect("write");
        put_doc(&drive, &path, &doc, None, &mut report).expect("write");
        let changed = Doc { body: "- a\n- b".into(), ..doc };
        put_doc(&drive, &path, &changed, None, &mut report).expect("write");
        assert_eq!((report.added, report.unchanged, report.updated), (1, 1, 1));
        let text = fs::read_to_string(drive.os_path(&path)).expect("read");
        assert!(text.starts_with("---\nservice: \"Spotify\"\n---\n\n# Library\n\n- a\n- b\n"), "{text}");
    }
}
