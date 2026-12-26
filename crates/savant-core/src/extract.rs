//! Getting searchable text out of files. Text files are searched as they are; for PDFs, Office
//! documents, web pages, saved emails, ebooks and zips the text is extracted once, at import, and
//! stored in the hidden `.savant/text` folder, as is a UTF-8 copy of text saved in another encoding.
//! The original is never changed.

mod compound;
mod ebook;
mod iwork;
mod legacy;
mod office;
mod opendoc;
mod rtf;
mod zipped;

use std::borrow::Cow;
use std::fs;
use std::io::Read;
use std::path::Path;

use mail_parser::{MessageParser, MimeHeaders};

/// Files larger than this are kept but not extracted.
pub const MAX_EXTRACT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKind {
    /// Already text: search the file itself.
    Plain,
    /// Text must be extracted first.
    Extractable(Format),
    /// A kind Savant doesn't know (a README, a Makefile, notes.text): searched as it is if it turns
    /// out to be text (see [`looks_like_text`]).
    MaybeText,
    /// Never text, and no text we can get at (images, audio, video…).
    Opaque,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Pdf,
    Docx,
    Pptx,
    Xlsx,
    Html,
    Eml,
    Rtf,
    /// Word 97–2003 (`.doc`).
    Doc,
    /// PowerPoint 97–2003 (`.ppt`).
    Ppt,
    /// Excel 97–2003 (`.xls`).
    Xls,
    /// Excel's binary workbook (`.xlsb`).
    Xlsb,
    /// An Outlook message (`.msg`).
    Msg,
    /// OpenDocument text, spreadsheet or presentation (LibreOffice, Google Docs downloads).
    OpenDocument,
    Epub,
    /// Pages, Numbers or Keynote.
    IWork,
    /// A page saved by Safari.
    WebArchive,
    /// The files in a zip, each read as its kind.
    Zip,
    /// A photo, screenshot or scan: its text read by macOS's Vision.
    Picture,
    /// Audio or video: what's said, written down by macOS's speech recognition when allowed.
    Recording,
}

const PLAIN_EXTENSIONS: &[&str] = &[
    "txt", "md", "markdown", "csv", "tsv", "json", "jsonl", "ndjson", "yaml", "yml", "toml", "xml", "log", "ini",
    "cfg", "conf", "env", "tex", "srt", "vtt", "ics", "vcf", "org", "rst", "adoc", "rs", "ts", "tsx", "js", "jsx",
    "mjs", "cjs", "py", "rb", "go", "java", "kt", "swift", "c", "h", "cc", "cpp", "hpp", "cs", "php", "sh", "zsh",
    "bash", "ps1", "sql", "css", "scss", "less", "vue", "svelte", "graphql", "proto", "lua", "r", "dart", "scala",
    "ex", "exs", "erl", "hs", "ml", "clj", "pl", "gradle", "properties", "dockerfile", "makefile", "svg", "ipynb",
];

/// Files that are never text: not even opened to check.
const BINARY_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "heic", "heif", "avif", "webp", "bmp", "tif", "tiff", "ico", "icns", "raw", "cr2",
    "nef", "dng", "psd", "ai", "sketch", "fig", "mov", "mp4", "m4v", "avi", "mkv", "webm", "mpg", "mpeg", "mp3", "m4a",
    "aac", "wav", "flac", "ogg", "opus", "aiff", "gz", "tgz", "bz2", "xz", "7z", "rar", "dmg", "iso", "pkg", "exe",
    "dll", "so", "dylib", "o", "a", "class", "jar", "pyc", "wasm", "sqlite", "db", "woff", "woff2", "ttf", "otf",
];

/// How to get at a file's text, by its extension (any case).
pub fn classify(path: &Path) -> TextKind {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    let format = match ext.as_str() {
        "pdf" => Format::Pdf,
        // Macro-enabled files and templates are the same formats.
        "docx" | "docm" | "dotx" | "dotm" => Format::Docx,
        "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" => Format::Pptx,
        "xlsx" | "xlsm" | "xltx" | "xltm" => Format::Xlsx,
        "html" | "htm" | "xhtml" => Format::Html,
        "eml" => Format::Eml,
        "rtf" => Format::Rtf,
        "doc" => Format::Doc,
        "ppt" | "pps" => Format::Ppt,
        "xls" | "xlt" => Format::Xls,
        "xlsb" => Format::Xlsb,
        "msg" => Format::Msg,
        "odt" | "ott" | "ods" | "ots" | "odp" | "otp" => Format::OpenDocument,
        "epub" => Format::Epub,
        "pages" | "numbers" | "key" => Format::IWork,
        "webarchive" => Format::WebArchive,
        "zip" => Format::Zip,
        // Read by Apple's engines on macOS; elsewhere these have no text Savant can get at.
        "jpg" | "jpeg" | "png" | "heic" | "heif" | "avif" | "tif" | "tiff" | "gif" | "webp" | "bmp"
            if savant_apple::AVAILABLE =>
        {
            Format::Picture
        }
        "mp3" | "m4a" | "wav" | "aiff" | "aif" | "aac" | "caf" | "mp4" | "m4v" | "mov" if savant_apple::AVAILABLE => {
            Format::Recording
        }
        e if PLAIN_EXTENSIONS.contains(&e) => return TextKind::Plain,
        e if BINARY_EXTENSIONS.contains(&e) => return TextKind::Opaque,
        _ => return TextKind::MaybeText,
    };
    TextKind::Extractable(format)
}

/// Whether a file of a kind Savant doesn't know is text (see [`is_binary`]).
pub fn looks_like_text(path: &Path) -> bool {
    let mut head = Vec::new();
    fs::File::open(path).and_then(|f| f.take(8192).read_to_end(&mut head)).is_ok() && !is_binary(&head)
}

/// Whether the file itself is the text to search: a text kind, or an unknown kind that turns out
/// to be text.
pub fn is_text(path: &Path) -> bool {
    match classify(path) {
        TextKind::Plain => true,
        TextKind::MaybeText => looks_like_text(path),
        TextKind::Extractable(_) | TextKind::Opaque => false,
    }
}

/// Whether the start of a file is binary: a NUL byte, which binary formats have early on and text
/// never does, except text saved as UTF-16 (marked so at its start).
pub fn is_binary(head: &[u8]) -> bool {
    let head = &head[..head.len().min(8192)];
    head.contains(&0) && !matches!(encoding_rs::Encoding::for_bom(head), Some((e, _)) if e != encoding_rs::UTF_8)
}

/// The extension a file's contents show it to have ("png", "pdf", "docx"…), for files that come
/// without a name; "txt" for text, "bin" when they show nothing known.
pub fn guess_extension(bytes: &[u8]) -> &'static str {
    let starts = |magic: &[u8]| bytes.starts_with(magic);
    if starts(b"\x89PNG\r\n\x1a\n") {
        return "png";
    }
    if starts(&[0xFF, 0xD8, 0xFF]) {
        return "jpg";
    }
    if starts(b"GIF87a") || starts(b"GIF89a") {
        return "gif";
    }
    if starts(b"RIFF") {
        match bytes.get(8..12) {
            Some(b"WEBP") => return "webp",
            Some(b"WAVE") => return "wav",
            _ => {}
        }
    }
    if starts(b"%PDF") {
        return "pdf";
    }
    if starts(b"{\\rtf") {
        return "rtf";
    }
    if bytes.get(4..8) == Some(b"ftyp") {
        return match bytes.get(8..12) {
            Some(b"heic" | b"heix" | b"hevc" | b"mif1" | b"msf1") => "heic",
            Some(b"avif") => "avif",
            Some(b"qt  ") => "mov",
            Some(b"M4A ") => "m4a",
            _ => "mp4",
        };
    }
    if starts(b"ID3") || starts(&[0xFF, 0xFB]) || starts(&[0xFF, 0xF3]) {
        return "mp3";
    }
    if starts(b"PK\x03\x04") {
        // Office documents and ebooks are zips: told apart by what's inside.
        let Ok(zip) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else {
            return "zip";
        };
        let has = |name: &str| zip.index_for_name(name).is_some();
        return if has("word/document.xml") {
            "docx"
        } else if has("xl/workbook.xml") {
            "xlsx"
        } else if has("ppt/presentation.xml") {
            "pptx"
        } else if has("META-INF/container.xml") {
            "epub"
        } else {
            "zip"
        };
    }
    if let Some(file) = compound::Compound::open(bytes) {
        return if file.exists("/WordDocument") {
            "doc"
        } else if file.exists("/Workbook") || file.exists("/Book") {
            "xls"
        } else if file.exists("/PowerPoint Document") {
            "ppt"
        } else if file.exists("/__properties_version1.0") {
            "msg"
        } else {
            "bin"
        };
    }
    if !is_binary(bytes) {
        return "txt";
    }
    "bin"
}

/// Text in whatever encoding it was saved in: UTF-8; UTF-16, which starts with a mark saying so;
/// or else Windows-1252, what older Windows and Mac apps wrote (Latin-1 and then some).
pub fn decode_text(bytes: &[u8]) -> Cow<'_, str> {
    if let Some((encoding, mark)) = encoding_rs::Encoding::for_bom(bytes) {
        return encoding.decode_without_bom_handling(&bytes[mark..]).0;
    }
    if older_encoding(bytes) {
        return encoding_rs::WINDOWS_1252.decode_without_bom_handling(bytes).0;
    }
    String::from_utf8_lossy(bytes)
}

/// Whether text must be converted to read right: UTF-16, or an older encoding.
pub fn needs_decoding(bytes: &[u8]) -> bool {
    match encoding_rs::Encoding::for_bom(bytes) {
        Some((encoding, _)) => encoding != encoding_rs::UTF_8,
        None => older_encoding(bytes),
    }
}

/// Bytes that aren't UTF-8 and show no sign of it: nothing but plain ASCII before the first bad
/// byte. UTF-8 with a few bad bytes (or cut off inside a character) stays UTF-8.
fn older_encoding(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).is_err_and(|e| !bytes[..e.valid_up_to()].iter().any(|b| *b >= 0x80))
}

/// The text of `bytes` in `format`. Errors are plain-language reasons, kept in import reports.
pub fn extract(bytes: &[u8], format: Format) -> Result<String, String> {
    let text = match format {
        Format::Pdf => pdf_or_scan_text(bytes)?,
        Format::Docx => office::word(bytes)?,
        Format::Pptx => office::slides(bytes)?,
        Format::Xlsx => office::sheets(bytes)?,
        Format::Html => html_to_text(&decode_text(bytes), 400),
        Format::Eml => {
            let message = MessageParser::default().parse(bytes).ok_or("could not read the email")?;
            email_text(&message)
        }
        Format::Rtf => rtf::text(bytes),
        Format::Doc => legacy::word(bytes)?,
        Format::Ppt => legacy::slides(bytes)?,
        Format::Xls => legacy::sheets(bytes)?,
        Format::Xlsb => legacy::binary_sheets(bytes)?,
        Format::Msg => legacy::message(bytes)?,
        Format::OpenDocument => opendoc::text(bytes)?,
        Format::Epub => ebook::text(bytes)?,
        Format::IWork => iwork::text(bytes)?,
        Format::WebArchive => web_archive_text(bytes)?,
        Format::Zip => zipped::text(bytes)?,
        Format::Picture => savant_apple::picture_text(bytes)?,
        Format::Recording => return Err("a recording is read from its file".into()),
    };
    Ok(text.trim().to_owned())
}

/// A Safari web archive: a property list holding the page's HTML (and its frames').
fn web_archive_text(bytes: &[u8]) -> Result<String, String> {
    let archive = plist::Value::from_reader(std::io::Cursor::new(bytes))
        .map_err(|e| format!("could not read the web archive: {e}"))?;
    let mut out = String::new();
    let mut pending = vec![&archive];
    while let Some(archive) = pending.pop() {
        let Some(archive) = archive.as_dictionary() else {
            continue;
        };
        if let Some(main) = archive.get("WebMainResource").and_then(plist::Value::as_dictionary)
            && let Some(data) = main.get("WebResourceData").and_then(plist::Value::as_data)
        {
            let label = main.get("WebResourceTextEncodingName").and_then(plist::Value::as_string);
            let html = match label.and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes())) {
                Some(encoding) => encoding.decode(data).0,
                None => decode_text(data),
            };
            out.push_str(&html_to_text(&html, 400));
            out.push('\n');
        }
        // Frames inside the page.
        if let Some(frames) = archive.get("WebSubframeArchives").and_then(plist::Value::as_array) {
            pending.extend(frames.iter().rev());
        }
    }
    Ok(out)
}

/// HTML nested deeper than this takes the converter far too long (pages people make nest a few
/// dozen levels); past it, the tags are simply stripped.
const MAX_HTML_DEPTH: usize = 200;

/// The text of an HTML page or email, wrapped at `width`.
pub fn html_to_text(html: &str, width: usize) -> String {
    if nesting_depth(html) > MAX_HTML_DEPTH {
        return strip_tags(html);
    }
    html2text::from_read(html.as_bytes(), width).unwrap_or_else(|_| strip_tags(html))
}

/// How deeply the tags nest (roughly: void elements and self-closing tags don't count).
fn nesting_depth(html: &str) -> usize {
    const VOID: [&str; 14] =
        ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
    let (mut depth, mut deepest) = (0usize, 0usize);
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        let tag = &rest[start + 1..];
        let end = tag.find('>').unwrap_or(tag.len());
        let inside = &tag[..end];
        if let Some(closing) = inside.strip_prefix('/') {
            if !closing.is_empty() {
                depth = depth.saturating_sub(1);
            }
        } else if !inside.starts_with(['!', '?']) && !inside.ends_with('/') {
            let name: String =
                inside.chars().take_while(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
            if !name.is_empty() && !VOID.contains(&name.as_str()) {
                depth += 1;
                deepest = deepest.max(depth);
            }
        }
        rest = &tag[(end + 1).min(tag.len())..];
    }
    deepest
}

/// Text with the tags removed and entities decoded, one line per line of text.
fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    crate::ingest::doc::unescape_html(&out)
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Headers and body of an email as plain text (also used when filing attachments).
pub fn email_text(message: &mail_parser::Message<'_>) -> String {
    let addresses = |a: Option<&mail_parser::Address<'_>>| {
        a.map(|a| a.iter().map(format_address).collect::<Vec<_>>().join(", ")).unwrap_or_default()
    };
    let mut out = String::new();
    out.push_str(&format!("From: {}\n", addresses(message.from())));
    out.push_str(&format!("To: {}\n", addresses(message.to())));
    if let Some(date) = message.date() {
        out.push_str(&format!("Date: {}\n", date.to_rfc3339()));
    }
    out.push_str(&format!("Subject: {}\n\n", message.subject().unwrap_or_default()));
    out.push_str(&message_body(message));
    for part in message.attachments() {
        if let Some(name) = part.attachment_name() {
            out.push_str(&format!("\n[attachment: {name}]"));
        }
    }
    out
}

/// The readable body of an email: the plain-text part, or the HTML part converted to text.
pub fn message_body(message: &mail_parser::Message<'_>) -> String {
    if let Some(text) = message.body_text(0) {
        return text.into_owned();
    }
    message.body_html(0).map(|html| html_to_text(&html, 400)).unwrap_or_default()
}

pub fn format_address(addr: &mail_parser::Addr<'_>) -> String {
    match (addr.name.as_deref(), addr.address.as_deref()) {
        (Some(name), Some(email)) => format!("{name} <{email}>"),
        (Some(name), None) => name.to_owned(),
        (None, Some(email)) => email.to_owned(),
        (None, None) => String::new(),
    }
}

/// The most pages of a scanned PDF read as pictures.
const MAX_SCANNED_PAGES: usize = 200;
/// How long one recording may take to write down.
const TRANSCRIPT_TIME: std::time::Duration = std::time::Duration::from_secs(20 * 60);

/// Set when a recording was left as it is because speech recognition isn't allowed yet, so the
/// desktop app knows to ask macOS (only an app can).
static SPEECH_WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this program has met a recording it couldn't transcribe for want of permission.
pub fn speech_wanted() -> bool {
    SPEECH_WANTED.load(std::sync::atomic::Ordering::Relaxed)
}

/// The text of the file at `path` in `format`: recordings are transcribed from the file itself
/// (they're often far bigger than documents), everything else is read and extracted.
pub fn extract_file(path: &Path, format: Format) -> Result<String, String> {
    if format == Format::Recording {
        if savant_apple::AVAILABLE && !savant_apple::speech_allowed() {
            SPEECH_WANTED.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        return savant_apple::transcript(path, TRANSCRIPT_TIME).map(|t| t.unwrap_or_default().trim().to_owned());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(MAX_EXTRACT_BYTES).read_to_end(&mut bytes))
        .map_err(|e| format!("could not read it: {e}"))?;
    extract(&bytes, format)
}

/// The text of a document that can be read at once, or `None` when it takes a while: recordings,
/// pictures, archives (which can hold either) and scanned PDFs, whose text has to be recognized.
pub fn quick_text(path: &Path, format: Format) -> Option<Result<String, String>> {
    match format {
        // Each can hold scans or pictures (an archive's files, an email's attachments, a Pages
        // file's preview) whose text Vision has to recognize: the background reads them.
        Format::Recording | Format::Picture | Format::Zip | Format::Msg | Format::IWork => None,
        Format::Pdf => {
            let mut bytes = Vec::new();
            if let Err(e) = fs::File::open(path).and_then(|f| f.take(MAX_EXTRACT_BYTES).read_to_end(&mut bytes)) {
                return Some(Err(format!("could not read it: {e}")));
            }
            match pdf_text(&bytes) {
                // A scan (or a PDF only Vision can read): that takes a while, so the background.
                Ok(text) if text.trim().is_empty() && savant_apple::AVAILABLE => None,
                Err(_) if savant_apple::AVAILABLE => None,
                text => Some(text.map(|t| t.trim().to_owned())),
            }
        }
        _ => Some(extract_file(path, format)),
    }
}

/// A PDF's text; a scan (pages that are only pictures) is read by macOS's Vision instead.
fn pdf_or_scan_text(bytes: &[u8]) -> Result<String, String> {
    let text = pdf_text(bytes);
    if text.as_ref().is_ok_and(|t| !t.trim().is_empty()) || !savant_apple::AVAILABLE {
        return text;
    }
    match savant_apple::pdf_page_text(bytes, MAX_SCANNED_PAGES) {
        Ok(scanned) if !scanned.trim().is_empty() => Ok(scanned),
        _ => text,
    }
}

fn pdf_text(bytes: &[u8]) -> Result<String, String> {
    // The PDF library can panic on damaged files; one bad PDF must not stop an import.
    match std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(bytes)) {
        Ok(Ok(text)) => Ok(text),
        Ok(Err(e)) => Err(format!("could not read the PDF: {e}")),
        Err(_) => Err("could not read the PDF (damaged or unsupported)".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_classified_by_extension() {
        assert_eq!(classify(Path::new("notes.MD")), TextKind::Plain);
        assert_eq!(classify(Path::new("Investor_Agreement.pdf")), TextKind::Extractable(Format::Pdf));
        assert_eq!(classify(Path::new("song.flac")), TextKind::Opaque);
        let photo = if savant_apple::AVAILABLE { TextKind::Extractable(Format::Picture) } else { TextKind::Opaque };
        assert_eq!(classify(Path::new("IMG_0001.HEIC")), photo);
        assert_eq!(classify(Path::new("Makefile")), TextKind::MaybeText);
        assert_eq!(classify(Path::new("Budget.XLSM")), TextKind::Extractable(Format::Xlsx));
    }

    #[test]
    fn nameless_files_are_named_by_what_their_contents_show() {
        assert_eq!(guess_extension(b"\x89PNG\r\n\x1a\nrest"), "png");
        assert_eq!(guess_extension(&[0xFF, 0xD8, 0xFF, 0xE0]), "jpg");
        assert_eq!(guess_extension(b"RIFF\0\0\0\0WEBPVP8 "), "webp");
        assert_eq!(guess_extension(b"\0\0\0\x18ftypheic\0\0"), "heic");
        assert_eq!(guess_extension(b"%PDF-1.7"), "pdf");
        assert_eq!(guess_extension(b"plain notes"), "txt");
        assert_eq!(guess_extension(b"\0\x01\x02 binary"), "bin");
        let mut docx = std::io::Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut docx);
        zip.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).expect("start");
        zip.finish().expect("finish");
        assert_eq!(guess_extension(docx.get_ref()), "docx");
    }

    #[test]
    fn unknown_kinds_are_text_only_when_they_turn_out_to_be_text() {
        let dir = tempfile::tempdir().expect("dir");
        let readme = dir.path().join("README");
        let blob = dir.path().join("data.bin2");
        let photo = dir.path().join("photo.jpg");
        fs::write(&readme, "Start here").expect("write");
        fs::write(&blob, b"\x7fELF\x02\x01\x00\x00 binary").expect("write");
        fs::write(&photo, "not really a photo").expect("write");
        assert!(is_text(&readme));
        assert!(!is_text(&blob));
        // Known binary kinds are never opened to check.
        assert!(!is_text(&photo));
        assert!(!is_text(&dir.path().join("missing")));
    }

    #[test]
    fn web_pages_lose_their_markup() {
        let text =
            extract(b"<html><body><h1>Lisbon</h1><p>Flight TP 1351 on <b>June 3</b></p></body></html>", Format::Html)
                .expect("text");
        assert!(text.contains("Lisbon") && text.contains("June 3") && !text.contains("<b>"), "{text}");
    }

    #[test]
    fn a_damaged_pdf_is_reported_not_fatal() {
        assert!(extract(b"%PDF-1.4 garbage", Format::Pdf).is_err());
    }

    #[test]
    fn deeply_nested_html_is_read_quickly() {
        let html = format!("<html>{}Hello <b>there</b>{}</html>", "<div>".repeat(50_000), "</div>".repeat(50_000));
        let started = std::time::Instant::now();
        let text = extract(html.as_bytes(), Format::Html).expect("text");
        assert_eq!(text, "Hello there");
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
        // Ordinary pages still go through the full converter.
        assert_eq!(html_to_text("<p>One</p><p>Two &amp; three</p>", 80).trim(), "One\n\nTwo & three");
    }
}
