//! Goodreads, from My Books → Import and export → Export library (`goodreads_library_export.csv`):
//!
//! ```text
//! /personal/goodreads/me/shelves/read.md                one document per shelf
//! /personal/goodreads/me/shelves/to-read.md
//! /personal/goodreads/me/shelves/currently-reading.md
//! /personal/goodreads/me/shelves/favourites.md          your own shelves too
//! /personal/goodreads/me/reviews.md                     every review and private note
//! ```
//!
//! The export is a snapshot of your library, so each import rewrites the shelves that changed.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use regex::Regex;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, csv_records, one_line, put_doc, unescape_html, unique_stems};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "goodreads",
    name: "Goodreads",
    category: Category::Media,
    service: "goodreads",
    brings: "Your shelves, ratings and reviews.",
    steps: &[
        "On goodreads.com open My Books → Import and export (under Tools) → Export library.",
        "Download goodreads_library_export.csv when the link appears, and import it.",
    ],
    url: Some("https://www.goodreads.com/review/import"),
    accepts: &["csv"],
    live: None,
    default_vault: "personal",
    unit: ("book", "books"),
};

type Row = HashMap<String, String>;

struct Book {
    title: String,
    /// The author, then anyone who wrote it with them.
    author: String,
    year: String,
    /// 1–5, or 0 when you didn't rate it.
    rating: u8,
    /// YYYY-MM-DD, or empty.
    read: String,
    added: String,
    read_count: u32,
    /// The exclusive shelf (read, to-read…) first, then your own shelves.
    shelves: Vec<String>,
    review: String,
    notes: String,
    spoiler: bool,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    let mut recognised = false;

    // Keyed by Goodreads' book id, so the same export twice (or two copies of it) doesn't double.
    let mut books: BTreeMap<String, Book> = BTreeMap::new();
    for name in export.matching(|n| n.ends_with(".csv")) {
        let rows = csv_records(&export.read_text(name)?, "Book Id");
        let named = archive::file_name(name).to_lowercase().starts_with("goodreads_library_export");
        if !named && !rows.first().is_some_and(|r| r.contains_key("exclusive shelf")) {
            continue;
        }
        recognised = true;
        for row in &rows {
            let Some(book) = book_from_row(row) else { continue };
            let id = field(row, &["book id"]).unwrap_or_else(|| format!("{}|{}", book.title, book.author));
            books.insert(id, book);
        }
    }
    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a Goodreads export: pick goodreads_library_export.csv from My Books → Import and export"
                .into(),
        ));
    }

    let mut sorted: Vec<&Book> = books.values().collect();
    sorted.sort_by(|a, b| b.read.cmp(&a.read).then_with(|| b.added.cmp(&a.added)).then_with(|| a.title.cmp(&b.title)));

    let mut shelves: BTreeMap<&str, Vec<&Book>> = BTreeMap::new();
    for book in &sorted {
        for shelf in &book.shelves {
            shelves.entry(shelf.as_str()).or_default().push(book);
        }
    }
    let folder = base.join("shelves")?;
    let stems = unique_stems(shelves.keys().copied());
    for (shelf, list) in &shelves {
        let lines: Vec<String> = list.iter().map(|b| book_line(b)).collect();
        let doc = Doc {
            fields: vec![("service", INFO.name.into()), ("shelf", (*shelf).into()), ("books", lines.len().into())],
            title: shelf_title(shelf),
            body: lines.join("\n"),
        };
        let stem = stems.get(*shelf).cloned().unwrap_or_else(|| (*shelf).to_owned());
        put_doc(drive, &folder.join(&format!("{stem}.md"))?, &doc, None, &mut report)?;
    }

    let reviewed: Vec<&Book> = sorted.iter().copied().filter(|b| !b.review.is_empty() || !b.notes.is_empty()).collect();
    if !reviewed.is_empty() {
        let doc = Doc {
            fields: vec![("service", INFO.name.into()), ("reviews", reviewed.len().into())],
            title: "Goodreads reviews".into(),
            body: reviewed.iter().map(|b| review_section(b)).collect(),
        };
        put_doc(drive, &base.join("reviews.md")?, &doc, None, &mut report)?;
    }
    Ok(report)
}

/// The first of `keys` (lowercased headers) the row has a value for.
fn field(row: &Row, keys: &[&str]) -> Option<String> {
    keys.iter().filter_map(|k| row.get(*k)).map(|v| v.trim()).find(|v| !v.is_empty()).map(str::to_owned)
}

fn book_from_row(row: &Row) -> Option<Book> {
    let title = one_line(&field(row, &["title"])?);
    let mut author = field(row, &["author"]).map(|a| one_line(&a)).unwrap_or_default();
    if let Some(more) = field(row, &["additional authors"]) {
        author = if author.is_empty() { one_line(&more) } else { format!("{author}, {}", one_line(&more)) };
    }
    let mut shelves: Vec<String> = Vec::new();
    let exclusive = field(row, &["exclusive shelf"]);
    let others = field(row, &["bookshelves"]).unwrap_or_default();
    for shelf in exclusive.iter().map(String::as_str).chain(others.split(',')) {
        let shelf = shelf.trim();
        if !shelf.is_empty() && !shelves.iter().any(|s| s == shelf) {
            shelves.push(shelf.to_owned());
        }
    }
    Some(Book {
        title,
        author,
        year: field(row, &["original publication year", "year published"]).unwrap_or_default(),
        rating: field(row, &["my rating"]).and_then(|r| r.parse().ok()).filter(|r| *r <= 5).unwrap_or(0),
        read: field(row, &["date read"]).map(|d| tidy_date(&d)).unwrap_or_default(),
        added: field(row, &["date added"]).map(|d| tidy_date(&d)).unwrap_or_default(),
        read_count: field(row, &["read count"]).and_then(|c| c.parse().ok()).unwrap_or(0),
        shelves,
        review: field(row, &["my review"]).map(|r| html_to_text(&r)).unwrap_or_default(),
        notes: field(row, &["private notes"]).map(|r| html_to_text(&r)).unwrap_or_default(),
        spoiler: field(row, &["spoiler"]).is_some_and(|s| s.eq_ignore_ascii_case("true")),
    })
}

/// "2017/11/12" → "2017-11-12" (anything else is kept as it is).
fn tidy_date(text: &str) -> String {
    NaiveDate::parse_from_str(text.trim(), "%Y/%m/%d")
        .or_else(|_| NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d"))
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|_| text.trim().to_owned())
}

/// "read", "to-read" and "currently-reading" read better as "Read", "To read"…; your own shelves
/// keep the name you gave them.
fn shelf_title(shelf: &str) -> String {
    match shelf {
        "read" => "Read".into(),
        "to-read" => "To read".into(),
        "currently-reading" => "Currently reading".into(),
        other => other.to_owned(),
    }
}

fn book_line(book: &Book) -> String {
    let mut line = format!("- **{}**", book.title);
    if !book.year.is_empty() {
        line.push_str(&format!(" ({})", book.year));
    }
    if !book.author.is_empty() {
        line.push_str(&format!(" — {}", book.author));
    }
    if book.rating > 0 {
        line.push_str(&format!(" · rated {}/5", book.rating));
    }
    if !book.read.is_empty() {
        line.push_str(&format!(" · read {}", book.read));
    }
    if book.read_count > 1 {
        line.push_str(&format!(" · read {} times", book.read_count));
    }
    if !book.added.is_empty() {
        line.push_str(&format!(" · added {}", book.added));
    }
    if !book.review.is_empty() {
        line.push_str(" · reviewed");
    }
    line
}

fn review_section(book: &Book) -> String {
    let mut out = format!("## {}", book.title);
    if !book.author.is_empty() {
        out.push_str(&format!(" — {}", book.author));
    }
    out.push_str("\n\n");
    let mut about = Vec::new();
    if book.rating > 0 {
        about.push(format!("rated {}/5", book.rating));
    }
    if !book.read.is_empty() {
        about.push(format!("read {}", book.read));
    }
    if book.spoiler {
        about.push("contains spoilers".to_owned());
    }
    if !about.is_empty() {
        out.push_str(&format!("{}\n\n", about.join(" · ")));
    }
    if !book.review.is_empty() {
        out.push_str(&format!("{}\n\n", book.review));
    }
    if !book.notes.is_empty() {
        out.push_str(&format!("Private notes: {}\n\n", book.notes));
    }
    out
}

/// Plain text from the bit of HTML exports put in reviews and messages: line breaks and
/// paragraphs kept, every other tag dropped, entities undone.
pub(crate) fn html_to_text(html: &str) -> String {
    if !html.contains('<') {
        return unescape_html(html).trim().to_owned();
    }
    let (Ok(hidden), Ok(breaks), Ok(tags), Ok(gaps)) = (
        Regex::new(r"(?is)<(script|style)[^>]*>.*?</(script|style)>"),
        Regex::new(r"(?i)<br\s*/?>|</?(p|div|li|ul|ol|blockquote|h[1-6]|tr)(\s[^>]*)?>"),
        Regex::new(r"<[^>]*>"),
        Regex::new(r"\n[ \t]*\n(\s*\n)+"),
    ) else {
        return html.to_owned();
    };
    let text = hidden.replace_all(html, "");
    let text = breaks.replace_all(&text, "\n");
    let text = tags.replace_all(&text, "");
    let text = unescape_html(&text);
    let text: String = text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    gaps.replace_all(&text, "\n\n").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_reads_its_shelves_rating_and_review() {
        let csv = "Book Id,Title,Author,Author l-f,Additional Authors,ISBN,ISBN13,My Rating,Average Rating,Publisher,Binding,Number of Pages,Year Published,Original Publication Year,Date Read,Date Added,Bookshelves,Bookshelves with positions,Exclusive Shelf,My Review,Spoiler,Private Notes,Read Count,Owned Copies\n\
                   34220725,Never Use Futura,Doug Thomas,\"Thomas, Doug\",Ellen Lupton,\"=\"\"1616895721\"\"\",\"=\"\"9781616895723\"\"\",4,4.29,Princeton Architectural Press,Paperback,208,2017,,2017/11/12,2017/07/09,design,design (#1),read,\"Pretty good!<br/><br/>Gorgeous &amp; useful.\",,,2,0\n";
        let rows = csv_records(csv, "Book Id");
        let book = book_from_row(&rows[0]).expect("book");
        assert_eq!(book.shelves, ["read", "design"]);
        assert_eq!((book.rating, book.read.as_str(), book.read_count), (4, "2017-11-12", 2));
        assert_eq!(book.author, "Doug Thomas, Ellen Lupton");
        assert_eq!(book.review, "Pretty good!\n\nGorgeous & useful.");
        assert_eq!(
            book_line(&book),
            "- **Never Use Futura** (2017) — Doug Thomas, Ellen Lupton · rated 4/5 · read 2017-11-12 · read 2 times · added 2017-07-09 · reviewed"
        );
    }

    #[test]
    fn review_html_becomes_plain_paragraphs() {
        let html = "<p>First <i>thought</i>.</p><p>Second &#8212; <a href=\"https://x\">link</a></p><style>p{}</style>";
        assert_eq!(html_to_text(html), "First thought.\n\nSecond — link");
        assert_eq!(html_to_text("no tags &amp; fine"), "no tags & fine");
    }
}
