//! OpenDocument files (LibreOffice; Google Docs, Sheets and Slides downloads): a text document's
//! paragraphs, then its headers and footers; a spreadsheet's sheets row by row; a presentation's
//! slides, each with its speaker notes. All are zips with the content in `content.xml`.

use quick_xml::events::Event;

use super::office::{Package, Rows, add_section, attr, number, push_reference, reader};
use crate::ingest::doc::one_line;

/// The most text one file gives.
const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;
/// A row or cell repeated more times than this is written this many times (a sheet's empty tail
/// is often one row "repeated 1,048,000 times").
const MAX_REPEAT: usize = 1_000;

pub(super) fn text(bytes: &[u8]) -> Result<String, String> {
    let mut doc = Package::open(bytes)?;
    if doc.part("META-INF/manifest.xml")?.is_some_and(|m| m.contains("encryption-data")) {
        return Err("it's protected with a password".into());
    }
    let content = doc.part("content.xml")?.ok_or("not an OpenDocument file")?;
    let mut walk = Walk::default();
    walk.read(&content);
    let mut out = String::new();
    add_section(&mut out, None, &walk.body);
    for (label, text) in &walk.sections {
        add_section(&mut out, Some(label), text);
    }
    // Headers and footers are kept with the page styles.
    if let Some(styles) = doc.part("styles.xml")? {
        let mut pages = Walk { only_headers: true, ..Walk::default() };
        pages.read(&styles);
        add_section(&mut out, Some("Headers and footers"), &pages.body);
    }
    Ok(out)
}

#[derive(Default)]
struct Walk {
    body: String,
    /// Sheets and slides, in order: their label and text.
    sections: Vec<(String, String)>,
    table: Option<Table>,
    cell: Option<Cell>,
    slide: Option<Slide>,
    /// How deep inside paragraphs and headings (text is only ever in them).
    paragraph: usize,
    skipping: usize,
    in_spreadsheet: bool,
    slides: usize,
    /// Read only what's in headers and footers (for styles.xml).
    only_headers: bool,
    in_header: usize,
}

struct Table {
    name: String,
    rows: Rows,
    row: Vec<(usize, String)>,
    row_repeat: usize,
    column: usize,
    /// Tables inside this one's cells, read as text of the cell.
    nested: usize,
}

struct Cell {
    text: String,
    /// The value, for numbers, dates and the like: the same whatever format shows it.
    value: Option<String>,
    repeat: usize,
}

#[derive(Default)]
struct Slide {
    text: String,
    notes: String,
    in_notes: bool,
}

const HEADERS: [&str; 6] = ["header", "footer", "header-left", "footer-left", "header-first", "footer-first"];

/// How often an element is repeated (`number-rows-repeated="3"`), from 1.
fn repeat(e: &quick_xml::events::BytesStart<'_>, name: &str) -> usize {
    attr(e, name).and_then(|n| n.trim().parse().ok()).unwrap_or(1usize).max(1)
}

impl Walk {
    /// Where text being read goes: the cell, the slide (or its notes), or the body.
    fn target(&mut self) -> &mut String {
        if let Some(cell) = self.cell.as_mut() {
            return &mut cell.text;
        }
        match self.slide.as_mut() {
            Some(slide) if slide.in_notes => &mut slide.notes,
            Some(slide) => &mut slide.text,
            None => &mut self.body,
        }
    }

    fn reading_text(&self) -> bool {
        self.paragraph > 0 && self.skipping == 0 && (!self.only_headers || self.in_header > 0)
    }

    fn size(&self) -> usize {
        self.body.len() + self.sections.iter().map(|(_, t)| t.len()).sum::<usize>()
    }

    fn read(&mut self, xml: &str) {
        let mut reader = reader(xml);
        while self.size() < MAX_TEXT_BYTES {
            match reader.read_event() {
                Ok(Event::Start(e)) => {
                    let name = e.local_name();
                    let name: &str = name.as_ref();
                    if self.skipping > 0 || matches!(name, "tracked-changes" | "note-citation" | "forms" | "scripts") {
                        self.skipping += 1;
                        continue;
                    }
                    match name {
                        "spreadsheet" => self.in_spreadsheet = true,
                        name if HEADERS.contains(&name) => self.in_header += 1,
                        "p" | "h" => self.paragraph += 1,
                        "s" if self.reading_text() => {
                            let spaces = attr(&e, "c").and_then(|c| c.parse().ok()).unwrap_or(1usize).min(100);
                            self.target().push_str(&" ".repeat(spaces));
                        }
                        "tab" if self.reading_text() => self.target().push('\t'),
                        "line-break" if self.reading_text() => self.target().push('\n'),
                        "page" if !self.only_headers => {
                            self.slides += 1;
                            self.slide = Some(Slide::default());
                        }
                        "notes" => {
                            if let Some(slide) = self.slide.as_mut() {
                                slide.in_notes = true;
                            }
                        }
                        "table" => match self.table.as_mut() {
                            Some(table) => table.nested += 1,
                            None => {
                                self.table = Some(Table {
                                    name: attr(&e, "name").unwrap_or_default(),
                                    rows: Rows::default(),
                                    row: Vec::new(),
                                    row_repeat: 1,
                                    column: 0,
                                    nested: 0,
                                });
                            }
                        },
                        "table-row" => {
                            if let Some(table) = self.table.as_mut().filter(|t| t.nested == 0) {
                                table.row.clear();
                                table.column = 0;
                                table.row_repeat = repeat(&e, "number-rows-repeated");
                            }
                        }
                        "table-cell" | "covered-table-cell" if self.table.as_ref().is_some_and(|t| t.nested == 0) => {
                            self.cell = Some(Cell {
                                text: String::new(),
                                value: cell_value(&e),
                                repeat: repeat(&e, "number-columns-repeated"),
                            });
                        }
                        _ => {}
                    }
                }
                Ok(Event::End(e)) => {
                    if self.skipping > 0 {
                        self.skipping -= 1;
                        continue;
                    }
                    match e.local_name().as_ref() {
                        name if HEADERS.contains(&name) => self.in_header = self.in_header.saturating_sub(1),
                        "p" | "h" => {
                            let reading = self.reading_text();
                            self.paragraph = self.paragraph.saturating_sub(1);
                            if reading {
                                let end = if self.cell.is_some() { ' ' } else { '\n' };
                                self.target().push(end);
                            }
                        }
                        "notes" => {
                            if let Some(slide) = self.slide.as_mut() {
                                slide.in_notes = false;
                            }
                        }
                        "page" => {
                            if let Some(slide) = self.slide.take() {
                                let mut text = slide.text.trim_end().to_owned();
                                if !slide.notes.trim().is_empty() {
                                    text.push_str(&format!("\n[Notes]\n{}", slide.notes.trim()));
                                }
                                self.sections.push((format!("Slide {}", self.slides), text));
                            }
                        }
                        "table-cell" | "covered-table-cell" => self.end_cell(),
                        "table-row" => self.end_row(),
                        "table" => self.end_table(),
                        _ => {}
                    }
                }
                Ok(Event::Text(t)) if self.reading_text() => {
                    let text = t.replace(['\n', '\r'], " ");
                    self.target().push_str(&text);
                }
                Ok(Event::GeneralRef(r)) if self.reading_text() => {
                    let mut text = String::new();
                    push_reference(&mut text, &r);
                    self.target().push_str(&text);
                }
                Ok(Event::Eof) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }

    fn end_cell(&mut self) {
        let (Some(cell), Some(table)) = (self.cell.take(), self.table.as_mut()) else {
            return;
        };
        let text = cell.value.unwrap_or_else(|| cell.text.trim().to_owned());
        if !text.is_empty() {
            for n in 0..cell.repeat.min(MAX_REPEAT) {
                table.row.push((table.column + n, text.clone()));
            }
        }
        table.column = table.column.saturating_add(cell.repeat);
    }

    fn end_row(&mut self) {
        let Some(table) = self.table.as_mut().filter(|t| t.nested == 0) else {
            return;
        };
        if table.row.is_empty() {
            return;
        }
        for _ in 0..table.row_repeat.min(MAX_REPEAT) {
            for (column, text) in &table.row {
                table.rows.cell(*column, text);
            }
            table.rows.end_row();
        }
        table.row.clear();
    }

    fn end_table(&mut self) {
        match self.table.as_mut() {
            Some(table) if table.nested > 0 => table.nested -= 1,
            Some(_) => {
                let Some(table) = self.table.take() else {
                    return;
                };
                let rows = table.rows.finish();
                if self.in_spreadsheet {
                    self.sections.push((format!("Sheet: {}", one_line(&table.name)), rows));
                } else {
                    // A table in a document or on a slide: its rows, where it stands.
                    let target = self.target();
                    target.push_str(&rows);
                    target.push('\n');
                }
            }
            None => {}
        }
    }
}

/// A cell's value as Savant writes it everywhere: numbers plain, dates as `2026-03-14`, times as
/// `09:30`. `None` for text, which is read from the cell's paragraphs.
fn cell_value(e: &quick_xml::events::BytesStart<'_>) -> Option<String> {
    let kind = attr(e, "value-type")?;
    let number_value = || attr(e, "value").and_then(|v| v.trim().parse::<f64>().ok());
    match kind.as_str() {
        "float" | "currency" => number_value().map(number),
        "percentage" => number_value().map(|v| format!("{}%", number(v * 100.0))),
        "boolean" => attr(e, "boolean-value").map(|b| if b == "true" { "TRUE" } else { "FALSE" }.to_owned()),
        // 2026-03-14 or 2026-03-14T09:30:00
        "date" => attr(e, "date-value").map(|d| {
            let d = d.replace('T', " ");
            let d = d.strip_suffix(" 00:00:00").unwrap_or(&d);
            d.strip_suffix(":00").filter(|t| t.len() > 10).unwrap_or(d).to_owned()
        }),
        // PT09H30M00S
        "time" => attr(e, "time-value").and_then(|t| {
            let t = t.strip_prefix("PT")?;
            let (hours, rest) = t.split_once('H')?;
            let (minutes, rest) = rest.split_once('M')?;
            let seconds = rest.trim_end_matches('S').split('.').next().unwrap_or("0");
            let (h, m, s): (u64, u64, u64) = (hours.parse().ok()?, minutes.parse().ok()?, seconds.parse().ok()?);
            Some(if s == 0 { format!("{h:02}:{m:02}") } else { format!("{h:02}:{m:02}:{s:02}") })
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn zip_of(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut buf);
        for (name, body) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).expect("start");
            zip.write_all(body.as_bytes()).expect("write");
        }
        zip.finish().expect("finish");
        buf.into_inner()
    }

    const NS: &str =
        r#"xmlns:office="o" xmlns:text="t" xmlns:table="tb" xmlns:draw="d" xmlns:presentation="p" xmlns:style="s""#;

    #[test]
    fn opendocument_text_gives_paragraphs_tables_and_headers() {
        let odt = zip_of(&[
            (
                "content.xml",
                &format!(
                    r#"<office:document-content {NS}><office:body><office:text>
                    <text:h>Plan</text:h><text:p>Raise<text:s text:c="2"/>seed<text:tab/>Q3<text:line-break/>Hire &amp; grow</text:p>
                    <text:tracked-changes><text:p>deleted words</text:p></text:tracked-changes>
                    <text:p>See note<text:note><text:note-citation>1</text:note-citation><text:note-body><text:p>A footnote</text:p></text:note-body></text:note></text:p>
                    <table:table table:name="T1"><table:table-row><table:table-cell><text:p>Item</text:p></table:table-cell><table:table-cell office:value-type="float" office:value="1200.50"><text:p>$1,200.50</text:p></table:table-cell></table:table-row></table:table>
                    </office:text></office:body></office:document-content>"#
                ),
            ),
            (
                "styles.xml",
                &format!(
                    r#"<office:document-styles {NS}><office:master-styles><style:master-page><style:header><text:p>Confidential</text:p></style:header></style:master-page></office:master-styles></office:document-styles>"#
                ),
            ),
        ]);
        assert_eq!(
            text(&odt).expect("text"),
            "Plan\nRaise  seed\tQ3\nHire & grow\nSee noteA footnote\n\nItem\t1200.5\n\n[Headers and footers]\nConfidential\n"
        );
    }

    #[test]
    fn opendocument_spreadsheets_give_sheets_without_their_endless_empty_tail() {
        let ods = zip_of(&[(
            "content.xml",
            &format!(
                r#"<office:document-content {NS}><office:body><office:spreadsheet>
                <table:table table:name="Budget">
                <table:table-row><table:table-cell office:value-type="string"><text:p>Month</text:p></table:table-cell><table:table-cell table:number-columns-repeated="2"/><table:table-cell><text:p>Paid</text:p></table:table-cell></table:table-row>
                <table:table-row><table:table-cell office:value-type="date" office:date-value="2026-03-14"><text:p>14/03/26</text:p></table:table-cell><table:table-cell office:value-type="percentage" office:value="0.15"><text:p>15.00%</text:p></table:table-cell><table:table-cell/><table:table-cell office:value-type="boolean" office:boolean-value="true"><text:p>TRUE</text:p></table:table-cell></table:table-row>
                <table:table-row table:number-rows-repeated="1048000"><table:table-cell table:number-columns-repeated="1024"/></table:table-row>
                </table:table></office:spreadsheet></office:body></office:document-content>"#
            ),
        )]);
        assert_eq!(text(&ods).expect("text"), "[Sheet: Budget]\nMonth\t\t\tPaid\n2026-03-14\t15%\t\tTRUE\n");
    }

    #[test]
    fn opendocument_presentations_give_slides_with_their_notes() {
        let odp = zip_of(&[(
            "content.xml",
            &format!(
                r#"<office:document-content {NS}><office:body><office:presentation>
                <draw:page draw:name="page1"><draw:frame><draw:text-box><text:p>Why now</text:p></draw:text-box></draw:frame>
                <presentation:notes><draw:frame><draw:text-box><text:p>Mention the market</text:p></draw:text-box></draw:frame></presentation:notes></draw:page>
                <draw:page draw:name="page2"><draw:frame><draw:text-box><text:p>Team</text:p></draw:text-box></draw:frame></draw:page>
                </office:presentation></office:body></office:document-content>"#
            ),
        )]);
        assert_eq!(text(&odp).expect("text"), "[Slide 1]\nWhy now\n[Notes]\nMention the market\n\n[Slide 2]\nTeam\n");
    }

    #[test]
    fn locked_opendocument_files_say_so() {
        let odt = zip_of(&[
            ("META-INF/manifest.xml", "<manifest:file-entry><manifest:encryption-data/></manifest:file-entry>"),
            ("content.xml", "binary"),
        ]);
        assert_eq!(text(&odt).expect_err("locked"), "it's protected with a password");
    }
}
