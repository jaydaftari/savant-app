//! Counting, the drive's `sort | uniq -c`: how many emails, messages, plays or visits there are,
//! grouped by who, when or where, and optionally adding up amounts. Every file kept in the drive
//! is read, so the answer is exact — an AI app can say "Sarah, 42 emails" instead of guessing from
//! the first page of a search. Like the other tools it only reads what the caller may see.
//!
//! Chats and histories are bullet lists Savant writes itself, one entry per line under a day
//! heading (`## Friday 1 May`, then `- 09:14 · **Sarah Chen**: Did you see the term sheet?`), so
//! their entries can be counted one by one and dated by day and hour.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use regex::{Regex, RegexBuilder};
use serde::Serialize;
use serde_json::Value;

use crate::extract::{self, TextKind};
use crate::tools::{self, FileFilter, Sort};
use crate::{Access, Drive, Error, Result, VPath, frontmatter, live};

/// Biggest text read from one file.
const MAX_TEXT_BYTES: u64 = 16 * 1024 * 1024;

/// What to group by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupBy {
    /// A header of emails, chats and notes: `from`, `to`, `labels`, `people`… Lists count each item.
    Field(String),
    /// Who wrote each message of a chat (`**Sarah Chen**: …`).
    Sender,
    Year,
    Month,
    Day,
    /// Monday to Sunday.
    Weekday,
    /// Hour of the day, 00 to 23.
    Hour,
    /// Each folder or file directly inside the folder counted in (each service, account or chat).
    Folder,
    /// The text the pattern captures (its first group), e.g. the artist of each play.
    Match,
    /// Each entry on its own, with its day: with `sum`, the biggest first ("my largest payments",
    /// "my longest runs").
    Entry,
}

impl GroupBy {
    pub fn parse(text: &str) -> Result<GroupBy> {
        let text = text.trim().to_lowercase();
        Ok(match text.as_str() {
            "sender" | "speaker" | "author_of_message" => GroupBy::Sender,
            "year" | "years" => GroupBy::Year,
            "month" | "months" => GroupBy::Month,
            "day" | "date" | "days" => GroupBy::Day,
            "weekday" | "day_of_week" => GroupBy::Weekday,
            "hour" | "hour_of_day" | "time" => GroupBy::Hour,
            "folder" | "item" | "service" | "account" => GroupBy::Folder,
            "match" | "capture" => GroupBy::Match,
            "entry" | "entries" | "line" | "each" => GroupBy::Entry,
            "" => return Err(Error::Pattern("say what to group by, e.g. \"from\" or \"month\"".to_owned())),
            field if field.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') => {
                GroupBy::Field(field.to_owned())
            }
            other => return Err(Error::Pattern(format!("can't group by {other:?}"))),
        })
    }

    fn by_date(&self) -> bool {
        matches!(self, GroupBy::Year | GroupBy::Month | GroupBy::Day | GroupBy::Weekday | GroupBy::Hour)
    }

    fn describe(&self) -> String {
        match self {
            GroupBy::Field(field) => field.clone(),
            GroupBy::Sender => "sender".to_owned(),
            GroupBy::Year => "year".to_owned(),
            GroupBy::Month => "month".to_owned(),
            GroupBy::Day => "day".to_owned(),
            GroupBy::Weekday => "weekday".to_owned(),
            GroupBy::Hour => "hour".to_owned(),
            GroupBy::Folder => "folder".to_owned(),
            GroupBy::Match => "match".to_owned(),
            GroupBy::Entry => "entry".to_owned(),
        }
    }
}

/// What one counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Unit {
    /// Each file once: an email, a chat, a document.
    Files,
    /// Each entry of a chat or history (a message, a play, a visit — its `- ` lines), or with a
    /// pattern each matching line.
    Lines,
}

impl Unit {
    pub fn parse(text: &str) -> Result<Unit> {
        match text.trim().to_lowercase().as_str() {
            "files" | "file" | "emails" | "documents" => Ok(Unit::Files),
            "lines" | "line" | "entries" | "messages" => Ok(Unit::Lines),
            other => Err(Error::Pattern(format!("count is \"files\" or \"lines\", not {other:?}"))),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TallyOptions {
    /// Include archived items in AI counts (owners always see them).
    pub include_archive: bool,
    /// Folder (or one file) to count in.
    pub path: VPath,
    /// Only files whose name matches this glob (`message.md` for emails).
    pub glob: Option<String>,
    /// Only files (or lines) with this text; with [`GroupBy::Match`], what to capture.
    pub pattern: Option<String>,
    pub regex: bool,
    /// `None` = smart case, as in grep.
    pub case_sensitive: Option<bool>,
    pub filter: FileFilter,
    pub by: Option<GroupBy>,
    /// `None`: files, except lines for [`GroupBy::Sender`] and [`GroupBy::Match`].
    pub unit: Option<Unit>,
    /// A regular expression whose first group is a number to add up (`Total:? \$([0-9.,]+)`): in
    /// each file (its last match, as receipts give the total last) or each line counted.
    pub sum: Option<String>,
    /// Most groups returned.
    pub limit: usize,
}

impl Default for TallyOptions {
    fn default() -> Self {
        TallyOptions {
            include_archive: false,
            path: VPath::root(),
            glob: None,
            pattern: None,
            regex: false,
            case_sensitive: None,
            filter: FileFilter::default(),
            by: None,
            unit: None,
            sum: None,
            limit: 25,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Group {
    pub key: String,
    pub count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sum: Option<f64>,
    /// The newest file counted in this group, to open or cite.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub example: Option<VPath>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TallyResult {
    pub path: VPath,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    pub unit: Unit,
    /// Groups shown: biggest first, or in date order when grouped by date.
    pub groups: Vec<Group>,
    /// How many different groups there are in all.
    pub distinct: usize,
    /// Files or lines counted.
    pub total: u64,
    /// Of those, how many had nothing to group by (an email without `cc`).
    pub without: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sum: Option<f64>,
    pub files_searched: usize,
    pub files_counted: usize,
    /// Accounts in the folder that are read live from their service: they can be searched but not
    /// counted, as only what's kept in the drive can be read in full.
    pub not_counted: Vec<VPath>,
    pub chronological: bool,
}

#[derive(Default)]
struct Bucket {
    label: String,
    count: u64,
    sum: f64,
    summed: bool,
    example: Option<(std::time::SystemTime, VPath)>,
}

pub fn tally(drive: &Drive, access: &Access, opts: &TallyOptions) -> Result<TallyResult> {
    let by = opts.by.clone();
    let unit = match &by {
        Some(GroupBy::Sender | GroupBy::Match | GroupBy::Entry) => Unit::Lines,
        _ => opts.unit.unwrap_or(Unit::Files),
    };
    let pattern = opts.pattern.as_deref().filter(|p| !p.is_empty());
    if by == Some(GroupBy::Match) && pattern.is_none() {
        return Err(Error::Pattern(
            "grouping by match needs a pattern with a group to capture, e.g. \"— ([^·(]+)\" for artists".to_owned(),
        ));
    }
    let matcher = pattern.map(|p| line_regex(p, opts.regex, opts.case_sensitive)).transpose()?;
    let sum = opts
        .sum
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| RegexBuilder::new(s).case_insensitive(true).build().map_err(|e| Error::Pattern(e.to_string())))
        .transpose()?;
    let glob = opts.glob.as_deref().map(compile_glob).transpose()?;
    let files = match tools::candidate_files(
        drive,
        access,
        &opts.path,
        glob.as_ref(),
        &opts.filter,
        Sort::Path,
        opts.include_archive,
    ) {
        Ok(files) => files,
        // Only read live (nothing of it kept): nothing to count, said below.
        Err(Error::NotFound(_))
            if live::live_path(drive, &opts.path).is_some_and(|l| access.can_see_in(drive, &l.path)) =>
        {
            Vec::new()
        }
        Err(e) => return Err(e),
    };
    let start = tools::resolve(drive, &opts.path).unwrap_or_else(|| opts.path.clone());

    let mut buckets: HashMap<String, Bucket> = HashMap::new();
    let mut total = 0u64;
    let mut without = 0u64;
    let mut sum_total: Option<f64> = None;
    let mut files_searched = 0usize;
    let mut files_counted = 0usize;

    let _reading = crate::whole_mac::reading();
    let skipped = crate::whole_mac::deferred();
    for (path, os, meta) in files {
        let needs_text = unit == Unit::Lines || matcher.is_some() || sum.is_some();
        let needs_headers = matches!(by, Some(GroupBy::Field(_)));
        let headers = if needs_headers || unit == Unit::Lines { tools::file_headers(&os) } else { None };
        // Grouping by a header counts only files that have headers (emails, not their attachments).
        if needs_headers && headers.is_none() {
            continue;
        }
        let text = if needs_text {
            match file_text(drive, &path, &os) {
                Some(text) => Some(text),
                None => continue,
            }
        } else {
            None
        };
        files_searched += 1;
        let modified = meta.modified().ok();
        let file_time: Option<NaiveDateTime> = modified.map(|t| chrono::DateTime::<Local>::from(t).naive_local());
        let mut counted_here = false;

        let mut add = |keys: Vec<(String, String)>, amount: Option<f64>, total: &mut u64, without: &mut u64| {
            *total += 1;
            if let Some(amount) = amount {
                *sum_total.get_or_insert(0.0) += amount;
            }
            if by.is_some() && keys.is_empty() {
                *without += 1;
            }
            for (key, label) in keys {
                let bucket = buckets.entry(key).or_insert_with(|| Bucket { label, ..Bucket::default() });
                bucket.count += 1;
                if let Some(amount) = amount {
                    bucket.sum += amount;
                    bucket.summed = true;
                }
                if let Some(time) = modified
                    && bucket.example.as_ref().is_none_or(|(t, _)| time >= *t)
                {
                    bucket.example = Some((time, path.clone()));
                }
            }
        };

        match unit {
            Unit::Files => {
                let text = text.as_deref().unwrap_or_default();
                if let Some(m) = &matcher
                    && !text.lines().any(|line| m.is_match(line))
                {
                    continue;
                }
                // Receipts give the total last (after any subtotal), so a file's last amount counts.
                let amount = sum.as_ref().and_then(|s| last_amount(s, text));
                let keys = match &by {
                    None => Vec::new(),
                    Some(GroupBy::Field(field)) => field_keys(headers.as_ref(), field),
                    Some(GroupBy::Folder) => folder_key(&start, &path),
                    Some(date) => file_time.map(|t| date_key(date, t)).into_iter().collect(),
                };
                add(keys, amount, &mut total, &mut without);
                counted_here = true;
            }
            Unit::Lines => {
                let text = text.as_deref().unwrap_or_default();
                let mut dater = LineDater::new(&path, headers.as_ref(), file_time);
                let body = frontmatter::parse(text).map_or(text, |(_, body)| body);
                for line in body.lines() {
                    if dater.heading(line) {
                        continue;
                    }
                    let sender = matches!(by, Some(GroupBy::Sender)).then(|| sender_of(line)).flatten();
                    let counted = match (&by, &matcher) {
                        (Some(GroupBy::Sender), Some(m)) => sender.is_some() && m.is_match(line),
                        (Some(GroupBy::Sender), None) => sender.is_some(),
                        (_, Some(m)) => m.is_match(line),
                        (_, None) => is_entry(line),
                    };
                    if !counted {
                        continue;
                    }
                    // Dates count line by line: a month's history holds the whole month.
                    if (opts.filter.after.is_some() || opts.filter.before.is_some())
                        && !opts.filter.dates_ok(dater.when(line).0.map(|t| t.date()))
                    {
                        continue;
                    }
                    let amount = sum.as_ref().and_then(|s| last_amount(s, line));
                    let keys = match &by {
                        None => Vec::new(),
                        Some(GroupBy::Sender) => sender.map(|s| (s.to_lowercase(), s.to_owned())).into_iter().collect(),
                        Some(GroupBy::Match) => matcher
                            .as_ref()
                            .and_then(|m| captured(m, line))
                            .map(|c| normalize(&c))
                            .into_iter()
                            .collect(),
                        Some(GroupBy::Field(field)) => field_keys(headers.as_ref(), field),
                        Some(GroupBy::Folder) => folder_key(&start, &path),
                        Some(GroupBy::Entry) => {
                            let day = dater.when(line).0.map(|t| t.format("%Y-%m-%d ").to_string()).unwrap_or_default();
                            let entry = format!("{day}{}", line.trim().trim_start_matches("- "));
                            vec![(format!("{path}\u{1f}{entry}"), entry)]
                        }
                        Some(date) => {
                            let (when, timed) = dater.when(line);
                            // An entry without a time of day has no hour.
                            if *date == GroupBy::Hour && !timed {
                                Vec::new()
                            } else {
                                when.map(|t| date_key(date, t)).into_iter().collect()
                            }
                        }
                    };
                    add(keys, amount, &mut total, &mut without);
                    counted_here = true;
                }
            }
        }
        if counted_here {
            files_counted += 1;
        }
    }

    // Live accounts without a folder index cannot be counted in full: say which.
    let mut not_counted: Vec<VPath> = live::mounts_below(drive, &start)
        .into_iter()
        .map(|m| m.at)
        .filter(|at| {
            access.can_search_in(drive, at, opts.include_archive) && !crate::whole_mac::indexed_mount(drive, at)
        })
        .collect();
    if let Some(live) =
        live::live_path(drive, &start).filter(|l| access.can_search_in(drive, &l.path, opts.include_archive))
        && !crate::whole_mac::indexed_mount(drive, &live.mount.at)
    {
        not_counted.push(live.mount.at);
    }
    // Documents in linked folders not read yet (the background reads them): say where.
    if crate::whole_mac::deferred() > skipped {
        not_counted.extend(crate::whole_mac::folders_around(drive, access, &start, opts.include_archive));
    }
    not_counted.sort();
    not_counted.dedup();

    let distinct = buckets.len();
    let chronological = by.as_ref().is_some_and(GroupBy::by_date);
    let mut groups: Vec<(String, Bucket)> = buckets.into_iter().collect();
    let limit = opts.limit.clamp(1, 500);
    if chronological {
        groups.sort_by(|a, b| a.0.cmp(&b.0));
        // The most recent ones, when there are more than asked for.
        if groups.len() > limit {
            groups.drain(..groups.len() - limit);
        }
    } else {
        let summing = sum.is_some();
        groups.sort_by(|a, b| {
            let (x, y) = (&a.1, &b.1);
            let by_amount = if summing { y.sum.total_cmp(&x.sum) } else { std::cmp::Ordering::Equal };
            by_amount.then(y.count.cmp(&x.count)).then_with(|| a.1.label.cmp(&b.1.label))
        });
        groups.truncate(limit);
    }
    let groups = groups
        .into_iter()
        .map(|(_, b)| Group {
            key: b.label,
            count: b.count,
            sum: b.summed.then_some(round(b.sum)),
            example: b.example.map(|(_, p)| p),
        })
        .collect();

    Ok(TallyResult {
        path: start,
        by: by.as_ref().map(GroupBy::describe),
        unit,
        groups,
        distinct,
        total,
        without,
        sum: sum_total.map(round),
        files_searched,
        files_counted,
        not_counted,
        chronological,
    })
}

fn round(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn compile_glob(pattern: &str) -> Result<globset::GlobMatcher> {
    globset::GlobBuilder::new(pattern)
        .case_insensitive(true)
        .literal_separator(true)
        .build()
        .map(|g| g.compile_matcher())
        .map_err(|e| Error::Pattern(e.to_string()))
}

/// A pattern as grep reads it: plain text unless `regex`, smart case unless told otherwise.
fn line_regex(pattern: &str, regex: bool, case_sensitive: Option<bool>) -> Result<Regex> {
    let source = if regex { pattern.to_owned() } else { regex::escape(pattern) };
    let insensitive = match case_sensitive {
        Some(sensitive) => !sensitive,
        None => !pattern.chars().any(char::is_uppercase),
    };
    RegexBuilder::new(&source).case_insensitive(insensitive).build().map_err(|e| Error::Pattern(e.to_string()))
}

/// A file's text: its own, or what was extracted from it (PDF, Word…).
fn file_text(drive: &Drive, path: &VPath, os: &Path) -> Option<String> {
    let (target, _) = tools::text_target(drive, path, os)?;
    let mut bytes = Vec::new();
    fs::File::open(target).ok()?.take(MAX_TEXT_BYTES).read_to_end(&mut bytes).ok()?;
    // A file that only looked like text (binary inside) has nothing to count.
    if matches!(extract::classify(os), TextKind::Plain | TextKind::MaybeText) && extract::is_binary(&bytes) {
        return None;
    }
    Some(extract::decode_text(&bytes).into_owned())
}

/// What `pattern` captured in `line`: its first group, else the whole match.
fn captured(pattern: &Regex, line: &str) -> Option<String> {
    let caps = pattern.captures(line)?;
    let text = caps.get(1).or_else(|| caps.get(0))?.as_str();
    let text = text.trim().trim_matches(|c: char| c == '*' || c == '_').trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The amount in the first group of `sum` (or its whole match), at its last match in `text`.
fn last_amount(sum: &Regex, text: &str) -> Option<f64> {
    sum.captures_iter(text).filter_map(|caps| parse_amount(caps.get(1).or_else(|| caps.get(0))?.as_str())).last()
}

/// "1,234.50", "1.234,50", "$12", "-3" → a number.
pub(crate) fn parse_amount(text: &str) -> Option<f64> {
    let kept: String = text.chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '-')).collect();
    let negative = kept.starts_with('-');
    let digits = kept.trim_start_matches('-');
    if !digits.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let (comma, dot) = (digits.rfind(','), digits.rfind('.'));
    let plain = match (comma, dot) {
        // Whichever comes last is the decimal point.
        (Some(c), Some(d)) if c > d => digits.replace('.', "").replace(',', "."),
        (Some(_), Some(_)) => digits.replace(',', ""),
        // A comma with exactly two digits after it is a decimal comma; otherwise it groups thousands.
        (Some(c), None) if digits.len() - c - 1 == 2 && digits.matches(',').count() == 1 => digits.replace(',', "."),
        (Some(_), None) => digits.replace(',', ""),
        _ => digits.to_owned(),
    };
    let value: f64 = plain.trim_matches('.').parse().ok()?;
    Some(if negative { -value } else { value })
}

/// A header's values as groups. Email addresses group by the address, whatever name came with it.
fn field_keys(headers: Option<&BTreeMap<String, Value>>, field: &str) -> Vec<(String, String)> {
    let Some(value) = headers.and_then(|h| h.get(field)) else { return Vec::new() };
    let mut keys: Vec<(String, String)> = tools::header_values(value).iter().map(|v| normalize(v)).collect();
    keys.sort();
    keys.dedup_by(|a, b| a.0 == b.0);
    keys
}

static ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*?)\s*<([^<>\s]+@[^<>\s]+)>\s*$").expect("a valid pattern"));

/// (group key, how it's shown): "Sarah Chen <Sarah@x.vc>" → ("sarah@x.vc", "Sarah Chen <Sarah@x.vc>").
pub(crate) fn normalize(value: &str) -> (String, String) {
    let value = value.trim();
    match ADDRESS.captures(value).and_then(|c| c.get(2)) {
        Some(address) => (address.as_str().to_lowercase(), value.to_owned()),
        None => (value.to_lowercase(), value.to_owned()),
    }
}

/// The folder or file directly inside `start` that `path` is in.
fn folder_key(start: &VPath, path: &VPath) -> Vec<(String, String)> {
    let depth = start.parts().len();
    match path.parts().get(depth) {
        Some(name) => vec![(crate::vpath::fold(name), name.clone())],
        None => Vec::new(),
    }
}

const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// The group a date falls in; keys sort in date order.
fn date_key(by: &GroupBy, when: NaiveDateTime) -> (String, String) {
    let key = match by {
        GroupBy::Year => when.format("%Y").to_string(),
        GroupBy::Month => when.format("%Y-%m").to_string(),
        GroupBy::Weekday => {
            let i = when.weekday().num_days_from_monday() as usize;
            return (i.to_string(), WEEKDAYS[i].to_owned());
        }
        GroupBy::Hour => {
            let h = when.hour();
            return (format!("{h:02}"), format!("{h:02}:00–{h:02}:59"));
        }
        _ => when.format("%Y-%m-%d").to_string(),
    };
    (key.clone(), key)
}

/// An entry of a chat or history: a `- ` line.
pub(crate) fn is_entry(line: &str) -> bool {
    line.starts_with("- ")
}

static TIMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^- (\d{1,2}):(\d{2}) · ").expect("a valid pattern"));
static SENDER: LazyLock<Regex> = LazyLock::new(|| {
    // "- 09:14 · **Sarah Chen**: …", "**@alexm**: …", or an AI chat's "**You** · 10:31".
    Regex::new(r"^(?:- (?:\d{1,2}:\d{2} · )?)?\*\*([^*\n]{1,80}?)\*\*(?::| · )").expect("a valid pattern")
});

/// Who wrote a chat message line.
pub(crate) fn sender_of(line: &str) -> Option<&str> {
    let name = SENDER.captures(line)?.get(1)?.as_str().trim();
    (!name.is_empty() && !name.ends_with(':')).then_some(name)
}

/// The day of each line of a chat or history (by the heading above it), when it has day
/// headings; `None` for any other text. Line `n` (1-based) is at `n - 1`.
pub(crate) fn line_days(path: &VPath, text: &str) -> Option<Vec<Option<NaiveDate>>> {
    let headers = frontmatter::parse(text).map(|(h, _)| h);
    let mut dater = LineDater::new(path, headers.as_ref(), None);
    let mut any = false;
    let days = text
        .lines()
        .map(|line| {
            if dater.heading(line) {
                any = true;
            }
            dater.day
        })
        .collect();
    any.then_some(days)
}

const MONTHS: [&str; 12] = [
    "january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november",
    "december",
];

/// Dates the lines of a chat or history by the day heading above them (`## Friday 1 May`) and the
/// time they start with (`- 09:14 · `). The year comes from the heading when it has one, else
/// from the file: its `year` or `month` header, its name (`2026-05.md`), its folders, its date.
pub(crate) struct LineDater {
    year: Option<i32>,
    file_time: Option<NaiveDateTime>,
    day: Option<NaiveDate>,
}

impl LineDater {
    pub(crate) fn new(
        path: &VPath,
        headers: Option<&BTreeMap<String, Value>>,
        file_time: Option<NaiveDateTime>,
    ) -> Self {
        let from_header = headers.and_then(|h| {
            h.get("year")
                .and_then(|y| y.as_i64().map(|y| y as i32).or_else(|| y.as_str().and_then(|s| s.parse().ok())))
                .or_else(|| h.get("month").and_then(Value::as_str).and_then(|m| m.get(..4)?.parse().ok()))
        });
        let from_name = path.name().and_then(|n| n.get(..4)).and_then(|y| y.parse::<i32>().ok());
        let from_folders =
            path.parts().iter().rev().find_map(|p| (p.len() == 4).then(|| p.parse::<i32>().ok()).flatten());
        let year = from_header
            .or(from_name)
            .or(from_folders)
            .filter(|y| (1900..=2200).contains(y))
            .or_else(|| file_time.map(|t| t.year()));
        LineDater { year, file_time, day: None }
    }

    /// Takes in a day heading; true if `line` is one.
    pub(crate) fn heading(&mut self, line: &str) -> bool {
        let Some(rest) = line.strip_prefix("## ") else { return false };
        let words: Vec<&str> = rest.split_whitespace().collect();
        let [weekday, day, month, more @ ..] = words.as_slice() else { return false };
        let Some(weekday) = WEEKDAYS.iter().position(|w| w.eq_ignore_ascii_case(weekday)) else { return false };
        let Ok(day) = day.parse::<u32>() else { return false };
        let Some(month) = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(month)) else { return false };
        let year = more.first().and_then(|y| y.parse::<i32>().ok()).or(self.year);
        let Some(year) = year else { return false };
        // The heading names its weekday, which settles a year guessed from the file.
        let date = [year, year - 1, year + 1]
            .into_iter()
            .filter_map(|y| NaiveDate::from_ymd_opt(y, month as u32 + 1, day))
            .find(|d| d.weekday().num_days_from_monday() as usize == weekday)
            .or_else(|| NaiveDate::from_ymd_opt(year, month as u32 + 1, day));
        self.day = date;
        date.is_some()
    }

    /// When a line happened, and whether it says the time of day.
    pub(crate) fn when(&self, line: &str) -> (Option<NaiveDateTime>, bool) {
        let time = TIMED.captures(line).and_then(|c| {
            NaiveTime::from_hms_opt(c.get(1)?.as_str().parse().ok()?, c.get(2)?.as_str().parse().ok()?, 0)
        });
        match (self.day, time) {
            (Some(day), Some(time)) => (Some(day.and_time(time)), true),
            (Some(day), None) => (Some(day.and_time(NaiveTime::MIN)), false),
            (None, _) => (self.file_time, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_read_in_either_style() {
        assert_eq!(parse_amount("$1,234.50"), Some(1234.5));
        assert_eq!(parse_amount("1.234,50 €"), Some(1234.5));
        assert_eq!(parse_amount("12,50"), Some(12.5));
        assert_eq!(parse_amount("1,000"), Some(1000.0));
        assert_eq!(parse_amount("-3"), Some(-3.0));
        assert_eq!(parse_amount("free"), None);
    }

    #[test]
    fn senders_come_from_message_lines_only() {
        assert_eq!(sender_of("- 09:14 · **Sarah Chen**: Did you see the term sheet?"), Some("Sarah Chen"));
        assert_eq!(sender_of("**@alexm**: Pricing is here"), Some("@alexm"));
        assert_eq!(sender_of("**You** · 10:31"), Some("You"));
        assert_eq!(sender_of("- 21:02 · **Holocene** — Bon Iver"), None);
        assert_eq!(sender_of("**Note:** The most famous opening line."), None);
        assert_eq!(sender_of("  It's on page 3."), None);
    }

    #[test]
    fn email_addresses_group_whatever_name_came_with_them() {
        assert_eq!(normalize("Sarah Chen <Sarah@Northstar.vc>").0, "sarah@northstar.vc");
        assert_eq!(normalize("S. Chen <sarah@northstar.vc>").0, "sarah@northstar.vc");
        assert_eq!(normalize("Inbox").0, "inbox");
    }

    #[test]
    fn day_headings_date_the_lines_below_them() {
        let path = VPath::parse("/personal/whatsapp/me/Sarah Chen/2026.md").expect("path");
        let mut dater = LineDater::new(&path, None, None);
        assert!(dater.heading("## Tuesday 12 May"));
        let (when, timed) = dater.when("- 09:14 · **Sarah Chen**: hi");
        assert!(timed);
        assert_eq!(when.map(|w| w.to_string()), Some("2026-05-12 09:14:00".to_owned()));
        assert!(!dater.heading("## Seed round"));
    }
}
