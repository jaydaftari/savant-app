//! Gemini, from Google Takeout's My Activity → "Gemini Apps" (once "Bard"), in JSON or HTML. The
//! activity log has your prompts and Gemini's answers but doesn't say which conversation each
//! belongs to, so it's filed one document per day:
//!
//! ```text
//! /personal/gemini/me/2026/05/12.md                          every prompt that day, with its answer
//! /personal/gemini/me/2026/05/12 files/Term Sheet-ff41.pdf   files you attached, or Gemini made
//! ```
//!
//! A whole Takeout works too: everything but Gemini's activity is ignored. Days merge across
//! imports, so a newer Takeout adds to what's there and nothing older is lost (Gemini deletes
//! activity after 18 months unless you change that).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, link, one_line, put_doc, unescape_html};
use crate::ingest::whatsapp::Attachments;
use crate::ingest::{Report, date_parts, dates, source_folder};
use crate::{Drive, Error, Result, VPath, naming};

pub const INFO: Connector = Connector {
    id: "gemini",
    name: "Gemini",
    category: Category::Ai,
    service: "gemini",
    brings: "Your prompts and Gemini's answers, by day.",
    steps: &[
        "Go to takeout.google.com and choose only My Activity. In its options, keep just Gemini Apps (pick JSON under Multiple formats if you like; HTML works too).",
        "Download it and import the .zip.",
    ],
    url: Some("https://takeout.google.com/"),
    accepts: &["zip", "json", "html"],
    live: None,
    default_vault: "personal",
    unit: ("day", "days"),
};

/// One prompt and its answer.
struct Prompt {
    at: DateTime<Utc>,
    prompt: String,
    /// The activity's whole title ("Gefragt Wie groß…").
    title: String,
    /// Markdown.
    answer: String,
    /// Files attached or made, as the export names them (they sit next to the activity file).
    files: Vec<String>,
    /// The export folder the activity file is in.
    folder: String,
}

impl Prompt {
    /// The same prompt in JSON (with milliseconds) and HTML (without) gets the same id.
    fn id(&self) -> String {
        id_of(self.at, &self.prompt)
    }

    /// The id earlier versions gave it, when that's another: they knew only the English verbs and
    /// kept any other title whole ("Gefragt Wie groß…").
    fn earlier_id(&self) -> Option<String> {
        let title = self.title.as_str();
        let prompt = ["Prompted", "Said", "Asked", "Branched", "Answered"]
            .iter()
            .find_map(|verb| title.strip_prefix(verb).filter(|r| r.is_empty() || r.starts_with(char::is_whitespace)))
            .map_or(title, str::trim);
        Some(id_of(self.at, prompt)).filter(|id| *id != self.id())
    }
}

fn id_of(at: DateTime<Utc>, prompt: &str) -> String {
    format!("{}|{:016x}", at.timestamp(), naming::stable_hash(one_line(prompt).as_bytes()))
}

/// A prompt as kept between imports: when, and the Markdown shown for it.
#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    at: i64,
    text: String,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let lone = export.names().count() == 1;
    let candidates =
        export.matching(|n| (n.ends_with(".json") || n.ends_with(".html")) && (lone || in_gemini_folder(n)));
    let mut prompts: BTreeMap<String, Prompt> = BTreeMap::new();
    let mut recognised = false;
    let mut unreadable = 0;
    let mut warnings = Vec::new();
    // JSON first: its times are exact, so its entries win over the same ones in HTML.
    for name in candidates.iter().filter(|n| n.to_lowercase().ends_with(".json")) {
        let activity_folder = is_activity_folder(name);
        let json = match export.read_json(name) {
            Ok(json) => json,
            // Files you attached sit next to the activity file and can be any JSON at all.
            Err(e) if archive::file_name(name).to_lowercase().contains("activ") => {
                warnings.push(e.to_string());
                continue;
            }
            Err(_) => continue,
        };
        let Some(records) = json.as_array() else { continue };
        recognised |= activity_folder || records.iter().any(is_gemini);
        for record in records.iter().filter(|r| activity_folder || is_gemini(r)) {
            if let Some(p) = prompt_from_json(record, archive::parent(name)) {
                prompts.entry(p.id()).or_insert(p);
            }
        }
    }
    for name in candidates.iter().filter(|n| n.to_lowercase().ends_with(".html")) {
        let html = export.read_text(name)?;
        if !html.contains("outer-cell") {
            continue;
        }
        let (found, skipped) = prompts_from_html(&html, archive::parent(name));
        recognised |= is_activity_folder(name) || !found.is_empty();
        unreadable += skipped;
        for p in found {
            prompts.entry(p.id()).or_insert(p);
        }
    }
    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a Gemini export: on takeout.google.com choose My Activity, and keep Gemini Apps in its options"
                .into(),
        ));
    }

    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let key = format!("gemini {} {account}", target.vault);
    let mut files = Attachments::new(export);
    let mut report = Report { warnings, ..Report::default() };
    if unreadable > 0 {
        report.warnings.push(format!("{unreadable} activity entries couldn't be read and were skipped"));
    }
    // Each prompt joins its month's saved prompts, and its day is written again.
    let mut months: BTreeMap<String, BTreeMap<String, Saved>> = BTreeMap::new();
    let mut days: BTreeSet<NaiveDate> = BTreeSet::new();
    // Saved by earlier versions under another id: replaced by the same prompt's new one.
    let mut earlier: BTreeSet<String> = BTreeSet::new();
    for (id, p) in &prompts {
        let day = p.at.with_timezone(&Local).date_naive();
        let text = entry_text(drive, p, &base, day, &mut files, &mut report)?;
        months.entry(month_of(day)).or_default().insert(id.clone(), Saved { at: p.at.timestamp(), text });
        days.insert(day);
        earlier.extend(p.earlier_id().filter(|e| !prompts.contains_key(e)));
    }
    for (month, entries) in months {
        let file = drive.state_dir().join(format!("gemini {} {month}.json", naming::sanitize(&key, 150)));
        let mut all: BTreeMap<String, Saved> = match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => BTreeMap::new(),
        };
        all.retain(|id, _| !earlier.contains(id));
        all.extend(entries);
        drive.ensure_open()?;
        let json = serde_json::to_vec(&all).map_err(|e| Error::Import(e.to_string()))?;
        crate::drive::write_atomic(&file, &json)?;
        for day in days.iter().filter(|d| month_of(**d) == month) {
            write_day(drive, &base, *day, &all, &mut report)?;
        }
    }
    Ok(report)
}

fn month_of(day: NaiveDate) -> String {
    format!("{:04}-{:02}", day.year(), day.month())
}

/// Somewhere under a folder named for Gemini (or Bard): `Takeout/My Activity/Gemini Apps/…`.
fn in_gemini_folder(lowercase_name: &str) -> bool {
    let parent = archive::parent(lowercase_name);
    parent.split('/').any(|part| part.contains("gemini") || part.contains("bard"))
}

/// Right in My Activity's Gemini folder ("Gemini Apps", "Bard", or the same in another language),
/// not the separate "Gemini" product, which holds Gems.
fn is_activity_folder(name: &str) -> bool {
    let folder = archive::file_name(archive::parent(name)).to_lowercase();
    (folder.contains("gemini") || folder.contains("bard")) && folder != "gemini"
}

/// An activity entry from Gemini (or Bard), whatever the account's language.
fn is_gemini(record: &Value) -> bool {
    let named = |s: &str| {
        let s = s.to_lowercase();
        s.contains("gemini") || s.contains("bard")
    };
    record.get("header").and_then(Value::as_str).is_some_and(named)
        || record
            .get("products")
            .and_then(Value::as_array)
            .is_some_and(|p| p.iter().filter_map(Value::as_str).any(named))
}

/// The prompt in an activity title ("Prompted How do I…"), or `None` for other activity ("Used
/// Gemini Apps", "Gave feedback…") unless it came with an answer or files. Exports in other
/// languages mostly keep "Prompted"; the translated verbs seen are read too, and any other title
/// that came with an answer is kept whole.
fn prompt_of(title: &str, has_more: bool) -> Option<String> {
    const VERBS: &[&str] = &[
        "Prompted",
        "Said",
        "Asked",
        "Branched",
        "Answered",
        "Prompt gesendet",
        "Eingegebener Prompt",
        "Eingegeben",
        "Gefragt",
        "Consultaste",
        "Escribiste",
        "Preguntaste",
        "Requête envoyée",
        "Vous avez demandé",
        "Hai chiesto",
        "Prompt inviato",
        "Você perguntou",
        "Perguntou",
        "Prompt verzonden",
        "Gevraagd",
    ];
    let title = title.replace('\u{a0}', " ");
    let title = title.trim();
    for verb in VERBS {
        if let Some(rest) = title.strip_prefix(verb)
            && (rest.is_empty() || rest.starts_with(char::is_whitespace) || rest.starts_with(':'))
        {
            return Some(rest.trim_start_matches(':').trim().to_owned());
        }
    }
    has_more.then(|| title.to_owned())
}

/// One entry of `MyActivity.json`: `{"header": "Gemini Apps", "title": "Prompted …", "time":
/// "2026-05-12T16:14:00.123Z", "safeHtmlItem": [{"html": "<p>the answer</p>"}], "attachedFiles":
/// ["Term Sheet-ff41.pdf"]}`.
fn prompt_from_json(record: &Value, folder: &str) -> Option<Prompt> {
    let at = DateTime::parse_from_rfc3339(record.get("time")?.as_str()?.trim()).ok()?.with_timezone(&Utc);
    let html: Vec<&str> = record
        .get("safeHtmlItem")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("html").and_then(Value::as_str).or_else(|| item.as_str()))
        .collect();
    let answer = html_to_markdown(&html.join("\n"));
    let mut files: Vec<String> = Vec::new();
    for key in ["attachedFiles", "imageFile"] {
        match record.get(key) {
            Some(Value::String(name)) => files.push(name.trim().to_owned()),
            Some(Value::Array(list)) => files.extend(
                list.iter()
                    .filter_map(|f| f.as_str().or_else(|| f.get("name").and_then(Value::as_str)))
                    .map(|name| name.trim().to_owned()),
            ),
            _ => {}
        }
    }
    files.retain(|f| !f.is_empty());
    files.dedup();
    let title = record.get("title")?.as_str()?;
    let prompt = prompt_of(title, !answer.is_empty() || !files.is_empty())?;
    Some(Prompt { at, prompt, title: title.trim().to_owned(), answer, files, folder: folder.to_owned() })
}

static HEADER_CELL: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?s)class="header-cell[^"]*"[^>]*>\s*<p[^>]*>(.*?)<"#).ok());
static TAG: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?s)<[^>]*>").ok());

/// Takeout's HTML: an `outer-cell` per entry with the product in its header, then
/// `Prompted&nbsp;the prompt<br>May 12, 2026, 9:14:00 AM PDT<br><p>the answer…</p>` in its first
/// content cell. Returns the prompts found, and how many entries couldn't be read.
fn prompts_from_html(html: &str, folder: &str) -> (Vec<Prompt>, usize) {
    const BODY: &str = "mdl-typography--body-1\">";
    // Each prompt with its date as written.
    let mut found: Vec<(String, Prompt)> = Vec::new();
    let mut unreadable = 0;
    for block in html.split("<div class=\"outer-cell").skip(1) {
        let header = HEADER_CELL.as_ref().and_then(|re| re.captures(block)).map(|c| unescape_html(&c[1]));
        if !header.is_some_and(|h| {
            let h = h.to_lowercase();
            h.contains("gemini") || h.contains("bard")
        }) {
            continue;
        }
        let Some(start) = block.find(BODY).map(|i| i + BODY.len()) else {
            unreadable += 1;
            continue;
        };
        let rest = &block[start..];
        let mut cell = &rest[..rest.find("<div class=\"content-cell").unwrap_or(rest.len())];
        while let Some(inner) = cell.trim_end().strip_suffix("</div>") {
            cell = inner;
        }
        // The date, on a line of its own, splits the prompt from the answer.
        let mut offset = 0;
        let mut split = None;
        for piece in cell.split("<br>") {
            let date = if piece.contains('<') { String::new() } else { unescape_html(piece) };
            if let Some(at) = dates::activity_time(&date) {
                split = Some((date, at, offset, offset + piece.len()));
                break;
            }
            offset += piece.len() + "<br>".len();
        }
        let Some((date, at, from, to)) = split else {
            unreadable += 1;
            continue;
        };
        let answer = html_to_markdown(cell.get(to + "<br>".len()..).unwrap_or_default());
        let title = cell[..from].replace("<br>", "\n");
        let title = unescape_html(&TAG.as_ref().map_or(title.clone(), |re| re.replace_all(&title, "").into_owned()));
        if let Some(prompt) = prompt_of(&title, !answer.is_empty()) {
            let title = title.trim().to_owned();
            found.push((date, Prompt { at, prompt, title, answer, files: Vec::new(), folder: folder.to_owned() }));
        }
    }
    // "IST" is Irish summer time when the page's own dates also say plain "GMT".
    let irish = dates::irish_time(found.iter().map(|(date, _)| date.as_str()));
    let found = found
        .into_iter()
        .map(|(date, mut prompt)| {
            if irish && let Some(at) = dates::activity_time_in(&date, true) {
                prompt.at = at;
            }
            prompt
        })
        .collect();
    (found, unreadable)
}

static PRE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?is)<pre\b[^>]*>(.*?)</pre>").ok());
static LANGUAGE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"class="[^"]*\blanguage-([A-Za-z0-9_+-]+)"#).ok());

/// Gemini's answer, from Takeout's HTML to Markdown.
fn html_to_markdown(html: &str) -> String {
    if html.trim().is_empty() {
        return String::new();
    }
    // html2text writes code as plain lines: set code blocks aside and put them back fenced.
    let mut blocks = Vec::new();
    let marked = match PRE.as_ref() {
        Some(pre) => pre
            .replace_all(html, |caps: &regex::Captures<'_>| {
                let inner = &caps[1];
                let language = LANGUAGE
                    .as_ref()
                    .and_then(|re| re.captures(inner))
                    .map_or("", |c| c.get(1).map_or("", |m| m.as_str()));
                let code =
                    unescape_html(&TAG.as_ref().map_or(inner.to_owned(), |re| re.replace_all(inner, "").into_owned()));
                blocks.push(format!("```{language}\n{}\n```", code.trim_end_matches(['\n', '\r'])));
                format!("<p>\u{e000}{}\u{e000}</p>", blocks.len() - 1)
            })
            .into_owned(),
        None => html.to_owned(),
    };
    let marked = limit_nesting(&marked).into_owned();
    // Wide enough that paragraphs stay on one line (searching for a phrase never meets a break).
    let mut text =
        html2text::from_read(marked.as_bytes(), 10_000).map(|text| text.trim().to_owned()).unwrap_or_else(|_| {
            let text = TAG.as_ref().map_or(marked.clone(), |re| re.replace_all(&marked, " ").into_owned());
            one_line(&unescape_html(&text))
        });
    for (i, block) in blocks.iter().enumerate() {
        text = text.replace(&format!("\u{e000}{i}\u{e000}"), block);
    }
    text
}

/// How deep elements may nest before html2text is given the HTML.
const MAX_NESTING: usize = 200;

/// The HTML with no element nested more than `MAX_NESTING` deep: tags deeper than that are dropped
/// and their text kept. html2text takes far longer than linear time on deeply nested HTML (40,000
/// nested `<div>`s take seconds), and an export can contain anything. Shared with Evernote.
pub(crate) fn limit_nesting(html: &str) -> std::borrow::Cow<'_, str> {
    const VOID: &[&str] = &[
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
    ];
    if html.bytes().filter(|b| *b == b'<').count() <= MAX_NESTING {
        return std::borrow::Cow::Borrowed(html);
    }
    let mut out = String::with_capacity(html.len());
    let mut depth = 0usize;
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let from_tag = &rest[start..];
        let Some(end) = from_tag.find('>') else {
            out.push_str(from_tag);
            return std::borrow::Cow::Owned(out);
        };
        let tag = &from_tag[..=end];
        let inner = &tag[1..tag.len() - 1];
        let name: String =
            inner.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        let keep = if inner.starts_with('/') {
            let kept = depth <= MAX_NESTING;
            depth = depth.saturating_sub(1);
            kept
        } else if inner.starts_with(['!', '?'])
            || inner.ends_with('/')
            || VOID.contains(&name.to_ascii_lowercase().as_str())
        {
            true
        } else {
            depth += 1;
            depth <= MAX_NESTING
        };
        if keep {
            out.push_str(tag);
        }
        rest = &from_tag[end + 1..];
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// The prompt and its answer as Markdown (the time goes in the heading). Files attached to it are
/// saved into `DD files/` beside the day's document and linked.
fn entry_text(
    drive: &Drive,
    p: &Prompt,
    base: &VPath,
    day: NaiveDate,
    files: &mut Attachments<'_>,
    report: &mut Report,
) -> Result<String> {
    let mut text = if p.prompt.trim().is_empty() { "_(no text)_".to_owned() } else { p.prompt.trim().to_owned() };
    if !p.files.is_empty() {
        let (year, month, dd) = date_parts(day);
        let into = base.join(&year)?.join(&month)?.join(&format!("{dd} files"))?;
        let mut links = Vec::new();
        for name in &p.files {
            links.push(match files.find(&p.folder, name) {
                Some(entry) => match files.save(drive, entry, &into, Some(p.at.timestamp()), report)? {
                    Some(saved) => link(name, &format!("{dd} files/{saved}")),
                    None => format!("{name} (left out)"),
                },
                // Saved by an earlier import whose Takeout had it.
                None => {
                    let saved = naming::sanitize(archive::file_name(name), 150);
                    if drive.os_path(&into.join(&saved)?).is_file() {
                        link(name, &format!("{dd} files/{saved}"))
                    } else {
                        format!("{name} (not in the export)")
                    }
                }
            });
        }
        text.push_str(&format!("\n\nFiles: {}", links.join(", ")));
    }
    if !p.answer.trim().is_empty() {
        text.push_str(&format!("\n\n**Gemini**\n\n{}", p.answer.trim()));
    }
    Ok(text)
}

/// Writes `base/YYYY/MM/DD.md` from every prompt saved for that day, in time order.
fn write_day(
    drive: &Drive,
    base: &VPath,
    day: NaiveDate,
    all: &BTreeMap<String, Saved>,
    report: &mut Report,
) -> Result<()> {
    let mut entries: Vec<(DateTime<Local>, &Saved)> = all
        .values()
        .filter_map(|s| Local.timestamp_opt(s.at, 0).single().map(|t| (t, s)))
        .filter(|(t, _)| t.date_naive() == day)
        .collect();
    entries.sort_by(|a, b| a.1.at.cmp(&b.1.at).then_with(|| a.1.text.cmp(&b.1.text)));
    let mut body = String::new();
    for (at, saved) in &entries {
        body.push_str(&format!("**You** · {}\n\n{}\n\n", at.format("%H:%M"), saved.text.trim()));
    }
    let (year, month, dd) = date_parts(day);
    let doc = Doc {
        fields: vec![
            ("service", INFO.name.into()),
            ("date", day.format("%Y-%m-%d").to_string().into()),
            ("prompts", json!(entries.len())),
        ],
        title: format!("Gemini — {}", day.format("%A %-d %B %Y")),
        body,
    };
    let path = base.join(&year)?.join(&month)?.join(&format!("{dd}.md"))?;
    put_doc(drive, &path, &doc, entries.last().map(|e| e.1.at), report)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: &str = r#"<div class="outer-cell mdl-cell mdl-cell--12-col mdl-shadow--2dp"><div class="mdl-grid"><div class="header-cell mdl-cell mdl-cell--12-col"><p class="mdl-typography--title">Gemini Apps<br></p></div><div class="content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1">Prompted&nbsp;How do I price a seed round &amp; keep 80%?<br>May 2, 2026, 9:14:00&#8239;AM PDT<br><p>Start from <b>dilution</b>.</p><ul><li>Raise 18–24 months of runway</li></ul></div><div class="content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1 mdl-typography--text-right"></div><div class="content-cell mdl-cell mdl-cell--12-col mdl-typography--caption"><b>Products:</b><br>&emsp;Gemini Apps<br></div></div></div>"#;

    #[test]
    fn html_activity_reads_the_prompt_its_time_and_answer() {
        let used = BLOCK
            .replace("Prompted&nbsp;How do I price a seed round &amp; keep 80%?", "Used Gemini Apps")
            .replace("<p>Start from <b>dilution</b>.</p><ul><li>Raise 18–24 months of runway</li></ul>", "");
        let youtube = BLOCK.replace(">Gemini Apps<br></p>", ">YouTube<br></p>");
        let (found, unreadable) =
            prompts_from_html(&format!("{BLOCK}{used}{youtube}"), "Takeout/My Activity/Gemini Apps");
        assert_eq!((found.len(), unreadable), (1, 0), "other activity and other products are skipped");
        assert_eq!(found[0].prompt, "How do I price a seed round & keep 80%?");
        assert_eq!(found[0].at, DateTime::parse_from_rfc3339("2026-05-02T16:14:00Z").expect("time"));
        assert!(
            found[0].answer.contains("**dilution**") && found[0].answer.contains("Raise 18–24 months"),
            "{}",
            found[0].answer
        );
    }

    #[test]
    fn an_answer_that_says_gmt_doesnt_make_india_time_irish() {
        let block = BLOCK
            .replace("May 2, 2026, 9:14:00&#8239;AM PDT", "12 May 2026, 14:05:33 IST")
            .replace("<p>Start from <b>dilution</b>.</p>", "<p>The match starts at 9:30 GMT</p>");
        let (found, _) = prompts_from_html(&block, "Takeout/My Activity/Gemini Apps");
        assert_eq!(found[0].at.to_rfc3339(), "2026-05-12T08:35:33+00:00");
        let winter = BLOCK.replace("May 2, 2026, 9:14:00&#8239;AM PDT", "12 Jan 2026, 14:05:33 GMT");
        let (irish, _) = prompts_from_html(&format!("{winter}{block}"), "Takeout/My Activity/Gemini Apps");
        assert_eq!(irish[1].at.to_rfc3339(), "2026-05-12T13:05:33+00:00");
    }

    #[test]
    fn code_in_answers_stays_a_fenced_block() {
        let html = "<p>Use <a href=\"https://docs.rs\">this</a>:</p><pre><code class=\"language-python\">if a &lt; b:\n    print(&quot;hi&quot;)\n</code></pre><p>Done.</p>";
        let text = html_to_markdown(html);
        assert!(text.contains("```python\nif a < b:\n    print(\"hi\")\n```"), "{text}");
        assert!(
            text.contains("[this][1]") && text.contains("[1]: https://docs.rs") && text.contains("Done."),
            "{text}"
        );
    }

    #[test]
    fn dates_keep_the_zone_they_name() {
        let utc = |s: &str| DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&Utc));
        let html_date = dates::activity_time;
        assert_eq!(html_date("May 12, 2026, 9:14:00 AM PDT"), utc("2026-05-12T16:14:00Z"));
        assert_eq!(html_date("12 May 2026, 09:14:00 BST"), utc("2026-05-12T08:14:00Z"));
        assert_eq!(html_date("May 12, 2026, 9:14:00\u{202f}PM GMT+05:30"), utc("2026-05-12T15:44:00Z"));
        assert_eq!(html_date("12.05.2026, 09:14:00 MESZ"), utc("2026-05-12T07:14:00Z"));
        assert!(html_date("May 12, 2026, 9:14:00 AM").is_some(), "no zone: this computer's");
        assert_eq!(html_date("Prompted something"), None);
        // An absurd offset is refused, not overflowed.
        assert_eq!(html_date("May 12, 2026, 9:14:00 AM GMT+99999999"), None);
        assert_eq!(html_date("May 12, 2026, 9:14:00 AM GMT+99:00"), None);
    }

    #[test]
    fn json_activity_reads_prompts_answers_and_files_and_skips_the_rest() {
        let record = json!({ "header": "Gemini Apps", "title": "Prompted Summarise this", "time": "2026-05-12T16:14:00.359Z",
            "products": ["Gemini Apps"], "safeHtmlItem": [{ "html": "<p>It&#39;s a SAFE.</p>" }],
            "attachedFiles": ["Term Sheet-ff413d00619dec91.pdf"] });
        let p = prompt_from_json(&record, "Takeout/My Activity/Gemini Apps").expect("a prompt");
        assert_eq!((p.prompt.as_str(), p.answer.as_str()), ("Summarise this", "It's a SAFE."));
        assert_eq!(p.files, ["Term Sheet-ff413d00619dec91.pdf"]);
        let used = json!({ "header": "Gemini Apps", "title": "Used Gemini Apps", "time": "2026-05-12T16:15:00Z" });
        assert!(prompt_from_json(&used, "").is_none());
        assert!(is_gemini(&json!({ "header": "Bard" })) && !is_gemini(&json!({ "header": "YouTube" })));
        assert!(is_activity_folder("Takeout/My Activity/Gemini Apps/MyActivity.json"));
        assert!(!is_activity_folder("Takeout/Gemini/gems.json"), "the Gems product isn't activity");
    }
}
