//! EPUB ebooks: the title, then each chapter's text in reading order. An EPUB is a zip whose
//! `META-INF/container.xml` names the package file, which lists the chapters (its "spine").

use quick_xml::events::Event;

use super::html_to_text;
use super::office::{Package, attr, each_element, push_reference, reader, resolve};
use crate::ingest::doc::one_line;

/// The most text one book gives.
const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;

pub(super) fn text(bytes: &[u8]) -> Result<String, String> {
    let mut book = Package::open(bytes)?;
    // Fonts may be obscured too; only locked chapters stop us.
    if book.part("META-INF/encryption.xml")?.is_some_and(|e| e.contains("html")) {
        return Err("it's locked with DRM, so its text can't be read".into());
    }
    let mut out = String::new();
    // Each chapter's place in the zip, in reading order.
    let chapters: Vec<String> = match book.part("META-INF/container.xml")? {
        Some(container) => {
            let (title, chapters) = reading_order(&mut book, &container)?;
            if let Some(title) = title {
                out.push_str(&format!("{title}\n\n"));
            }
            chapters
        }
        // Some tools leave the container out: every page in the zip, in the order stored.
        None => book
            .names()
            .into_iter()
            .filter(|n| [".xhtml", ".html", ".htm"].iter().any(|ext| n.to_ascii_lowercase().ends_with(ext)))
            .collect(),
    };
    if chapters.is_empty() {
        return Err("not an ebook".into());
    }
    for chapter in chapters {
        let Some(page) = book.part_bytes(&chapter)? else {
            continue;
        };
        let text = html_to_text(&super::decode_text(&page), 400);
        if !text.trim().is_empty() {
            out.push_str(text.trim());
            out.push_str("\n\n");
        }
        if out.len() >= MAX_TEXT_BYTES {
            break;
        }
    }
    Ok(out)
}

/// The title and chapters the package file named in `container` lists.
fn reading_order(book: &mut Package<'_>, container: &str) -> Result<(Option<String>, Vec<String>), String> {
    let mut package_path = None;
    each_element(container, |name, e| {
        if name == "rootfile" && package_path.is_none() {
            package_path = attr(e, "full-path");
        }
    });
    let package_path = package_path.ok_or("the ebook is damaged (no package file)")?;
    let package = book.part(&package_path)?.ok_or("the ebook is damaged (no package file)")?;
    let folder = package_path.rsplit_once('/').map_or("", |(folder, _)| folder);

    // Each item's id, where it is and what kind, and the reading order by id.
    let mut items: Vec<(String, String, String)> = Vec::new();
    let mut spine: Vec<String> = Vec::new();
    each_element(&package, |name, e| match name {
        "item" => {
            if let (Some(id), Some(href)) = (attr(e, "id"), attr(e, "href")) {
                items.push((id, href, attr(e, "media-type").unwrap_or_default()));
            }
        }
        "itemref" => spine.extend(attr(e, "idref")),
        _ => {}
    });
    let is_page = |media: &str| media.contains("html");
    let hrefs: Vec<&String> = if spine.is_empty() {
        items.iter().filter(|(_, _, media)| is_page(media)).map(|(_, href, _)| href).collect()
    } else {
        spine
            .iter()
            .filter_map(|id| items.iter().find(|(item, _, media)| item == id && is_page(media)))
            .map(|(_, href, _)| href)
            .collect()
    };
    // A link to a part of a page, and spaces written as %20.
    let chapters = hrefs
        .into_iter()
        .map(|href| resolve(folder, &percent_decoded(href.split('#').next().unwrap_or_default())))
        .collect();
    Ok((title(&package), chapters))
}

/// The book's title, from the package file's `dc:title`.
fn title(package: &str) -> Option<String> {
    let mut reader = reader(package);
    let (mut inside, mut title) = (false, String::new());
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) if e.local_name().as_ref() == "title" => inside = true,
            Ok(Event::End(e)) if inside && e.local_name().as_ref() == "title" => break,
            Ok(Event::Text(t)) if inside => title.push_str(&t),
            Ok(Event::GeneralRef(r)) if inside => push_reference(&mut title, &r),
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    Some(one_line(&title)).filter(|t| !t.is_empty())
}

/// `Chapter%201.xhtml` → `Chapter 1.xhtml`.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
        match (bytes[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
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

    #[test]
    fn ebooks_give_their_title_and_chapters_in_reading_order() {
        let epub = zip_of(&[
            ("mimetype", "application/epub+zip"),
            (
                "META-INF/container.xml",
                r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "OEBPS/content.opf",
                r#"<package><metadata><dc:title>Zero &amp; One</dc:title></metadata><manifest>
                <item id="c2" href="text/Chapter%202.xhtml" media-type="application/xhtml+xml"/>
                <item id="c1" href="text/one.xhtml" media-type="application/xhtml+xml"/>
                <item id="css" href="style.css" media-type="text/css"/>
                </manifest><spine><itemref idref="c1"/><itemref idref="c2"/></spine></package>"#,
            ),
            ("OEBPS/text/one.xhtml", "<html><body><h1>Start</h1><p>Monopoly is the condition.</p></body></html>"),
            ("OEBPS/text/Chapter 2.xhtml", "<html><body><p>Secrets.</p></body></html>"),
        ]);
        assert_eq!(
            text(&epub).expect("text").trim(),
            "Zero & One\n\n# Start\n\nMonopoly is the condition.\n\nSecrets."
        );
    }

    #[test]
    fn ebooks_locked_with_drm_say_so() {
        let epub = zip_of(&[
            ("META-INF/encryption.xml", r#"<encryption><CipherReference URI="OEBPS/one.xhtml"/></encryption>"#),
            ("META-INF/container.xml", "<container/>"),
        ]);
        assert_eq!(text(&epub).expect_err("locked"), "it's locked with DRM, so its text can't be read");
    }
}
