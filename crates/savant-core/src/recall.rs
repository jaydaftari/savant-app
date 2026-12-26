//! Ranked messages and passages from the files the caller may search. Nothing is indexed or changed.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::AtomicUsize;

use chrono::{Local, NaiveDate, NaiveDateTime};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

use crate::tools::{self, FileFilter, Sort};
use crate::{Access, Drive, Error, Result, VPath, frontmatter, live, search, tally};

// BM25 term-frequency saturation.
const K1: f64 = 1.8;
// BM25 length normalization.
const B: f64 = 0.9;
// Prefer the person's statements over repetitions by an assistant.
const OWN_WORDS_BOOST: f64 = 2.5;
// Most tokens of text shown from an ordinary match.
const WINDOW_TOKENS: usize = 200;
// Most tokens shown from each of the best matches.
const TOP_WINDOW_TOKENS: usize = 800;
// Number of best matches given the larger window.
const TOP_WINDOWS: usize = 5;
// Entries returned on each side of a matching line-entry message.
const CONTEXT_ENTRIES: usize = 2;
// A partner normally receives this fraction of its match's window.
const CONTEXT_WINDOW_DIVISOR: usize = 2;
// Default budget for passage headers and text.
pub const DEFAULT_MAX_TOKENS: usize = 8_000;
// Default maximum number of matches returned, excluding context.
pub const DEFAULT_LIMIT: usize = 100;
// Estimate tokens without a model-specific tokenizer.
const CHARS_PER_TOKEN: usize = 4;
// Merge ordinary paragraphs up to roughly this many words.
const PARAGRAPH_WORDS: usize = 200;
// Recall removes only the first eligible ending, in this order.
const ENDINGS: &[(&str, &str)] = &[
    ("ies", "y"),
    ("ied", "y"),
    ("ings", ""),
    ("ing", ""),
    ("edly", ""),
    ("ed", ""),
    ("ly", ""),
    ("ments", ""),
    ("ment", ""),
    ("ness", ""),
    ("ations", "ate"),
    ("ation", "ate"),
    ("ers", ""),
    ("er", ""),
    ("es", ""),
    ("s", ""),
];
// Questions about an assistant's words give the partner the full window.
static ASSISTANT_QUESTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\byou (?:\w+ )?(?:told|suggested|recommended|mentioned|said|gave|provided|listed|explained|shared|proposed|advised|described|outlined|helped)\b|\b(?:remind me|you were|your (?:suggestion|recommendation|advice|answer))\b")
        .expect("a valid pattern")
});

#[derive(Debug, Clone)]
pub struct RecallOptions {
    pub query: String,
    pub path: VPath,
    pub after: Option<NaiveDate>,
    pub before: Option<NaiveDate>,
    pub max_tokens: usize,
    pub limit: usize,
    pub include_archive: bool,
}

impl RecallOptions {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            path: VPath::root(),
            after: None,
            before: None,
            max_tokens: DEFAULT_MAX_TOKENS,
            limit: DEFAULT_LIMIT,
            include_archive: false,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct RecallHit {
    pub path: VPath,
    pub line: usize,
    pub date: Option<String>,
    pub sender: Option<String>,
    pub score: f64,
    pub context: bool,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct RecallResult {
    pub passages: Vec<RecallHit>,
    pub passages_searched: usize,
    pub passages_matched: usize,
    pub not_searched: Vec<VPath>,
}

struct Passage<'a> {
    line: usize,
    text: &'a str,
    date: Option<String>,
    sender: Option<String>,
    own: bool,
    kind: PassageKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PassageKind {
    Ai,
    Entry,
    Other,
}

struct Candidate {
    hit: RecallHit,
    kind: PassageKind,
    context: Vec<RecallHit>,
}

// The worst retained match is the heap's maximum, ready to be replaced.
impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> Ordering {
        self.hit.rank_cmp(&other.hit)
    }
}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Candidate {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Candidate {}

impl RecallHit {
    fn rank_cmp(&self, other: &Self) -> Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| other.date.cmp(&self.date))
            .then_with(|| self.path.cmp(&other.path))
            .then(self.line.cmp(&other.line))
    }
}

pub fn recall(drive: &Drive, access: &Access, opts: &RecallOptions) -> Result<RecallResult> {
    let resolved = tools::resolve(drive, &opts.path);
    let live_mount = live::mount_of(drive, &opts.path);
    let live_start = live_mount
        .as_ref()
        .map(|(mount, rel)| rel.iter().try_fold(mount.at.clone(), |path, name| path.join(name)))
        .transpose()?;
    let start = resolved.clone().or(live_start).unwrap_or_else(|| opts.path.clone());
    if !access.can_see_in(drive, &start) {
        return Err(Error::NotFound(opts.path.to_string()));
    }
    // A live-only path must not trigger stat, listing or reads from its service.
    let live_only = resolved.is_none()
        && live_mount.as_ref().is_some_and(|(mount, _)| !crate::whole_mac::indexed_mount(drive, &mount.at));
    // Do not filter by the file's date: messages within it can have different dates.
    let files = if live_only {
        Vec::new()
    } else {
        tools::candidate_files(drive, access, &start, None, &FileFilter::default(), Sort::Path, opts.include_archive)?
    };
    let mut not_searched: Vec<VPath> = live::mounts_below(drive, &start)
        .into_iter()
        .map(|m| m.at)
        .filter(|at| {
            access.can_search_in(drive, at, opts.include_archive) && !crate::whole_mac::indexed_mount(drive, at)
        })
        .collect();
    if let Some((mount, _)) = live_mount
        && access.can_search_in(drive, &start, opts.include_archive)
        && !crate::whole_mac::indexed_mount(drive, &mount.at)
    {
        not_searched.push(mount.at);
    }
    let terms = search::terms(&opts.query.replace('|', " "));
    let words: Vec<String> = terms.iter().flat_map(|t| tokens(t)).collect::<BTreeSet<_>>().into_iter().collect();
    let phrases: Vec<_> = terms.iter().filter(|t| t.contains(char::is_whitespace)).collect();
    let phrase_words: Vec<Vec<usize>> =
        phrases.iter().map(|p| tokens(p).iter().filter_map(|w| words.iter().position(|t| t == w)).collect()).collect();
    let filter = FileFilter { after: opts.after, before: opts.before, ..Default::default() };
    let roots = query_roots(&words);
    let any_root = any_root(&words, &roots);
    let in_range = |p: &Passage<'_>| {
        let day = p.date.as_deref().and_then(|d| d.get(..10)).and_then(|d| tools::parse_day(d).ok());
        filter.dates_ok(day)
    };
    // First every passage's length and which words it has; only files with one of the words are
    // read again to score their passages.
    let everything: Vec<_> = files.iter().collect();
    let (counted, mut deferred) = scan(drive, &everything, &|_, file_passages| {
        let mut file = FileCounts { df: vec![0; words.len()], ..FileCounts::default() };
        for p in file_passages.iter().filter(|p| in_range(p)) {
            // Unmatched passages still contribute to N and average length, without full tokenization.
            file.passages += 1;
            let (length, counts) = passage_counts(p.text, &words, &roots, any_root.as_ref());
            file.length += length;
            for (df, count) in file.df.iter_mut().zip(counts) {
                *df += usize::from(count > 0);
            }
        }
        file
    });
    let mut df = vec![0usize; words.len()];
    let mut passages_searched = 0;
    let mut total_length = 0;
    let mut matching = Vec::new();
    for (file, counts) in files.iter().zip(&counted) {
        let Some(counts) = counts else { continue };
        passages_searched += counts.passages;
        total_length += counts.length;
        for (df, file_df) in df.iter_mut().zip(&counts.df) {
            *df += file_df;
        }
        if counts.df.iter().any(|&n| n > 0) {
            matching.push(file);
        }
    }
    let average = (total_length as f64 / passages_searched.max(1) as f64).max(1.0);
    let idf: Vec<_> = df
        .iter()
        .map(|&frequency| {
            let frequency = frequency as f64;
            (1.0 + (passages_searched as f64 - frequency + 0.5) / (frequency + 0.5)).ln()
        })
        .collect();
    // Each selected match can consume at most this many ranked passages, including its context.
    let capacity = opts.limit.saturating_mul(1 + 2 * CONTEXT_ENTRIES);
    // Each file keeps its best matches the way the whole search does, so merging them keeps
    // exactly the matches one pass over every file would.
    let (scored, deferred_again) = scan(drive, &matching, &|path, file_passages| {
        let mut candidates: BinaryHeap<Candidate> = BinaryHeap::new();
        let mut passages_matched = 0;
        for (position, p) in file_passages.iter().enumerate().filter(|(_, p)| in_range(p)) {
            let (length, counts) = passage_counts(p.text, &words, &roots, any_root.as_ref());
            if counts.iter().all(|&count| count == 0) {
                continue;
            }
            let lower = p.text.to_lowercase();
            let scores: Vec<f64> = counts
                .iter()
                .zip(&idf)
                .map(|(&tf, &idf)| {
                    let tf = tf as f64;
                    idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * length as f64 / average))
                })
                .collect();
            let mut score = scores.iter().sum::<f64>();
            for (phrase, indices) in phrases.iter().zip(&phrase_words) {
                if contains_phrase(&lower, phrase) {
                    score += indices.iter().map(|&i| scores[i]).sum::<f64>();
                }
            }
            if p.own {
                score *= OWN_WORDS_BOOST;
            }
            if score <= 0.0 {
                continue;
            }
            passages_matched += 1;
            if capacity == 0 {
                continue;
            }
            let mut hit = passage_hit(path, p);
            hit.score = score;
            if !fits(&candidates, capacity, &hit) {
                continue;
            }
            let context = context_indices(file_passages, position)
                .into_iter()
                .map(|i| &file_passages[i])
                .filter(|p| in_range(p))
                .map(|p| passage_hit(path, p))
                .collect();
            keep(&mut candidates, capacity, Candidate { hit, kind: p.kind, context });
        }
        (candidates, passages_matched)
    });
    let mut candidates: BinaryHeap<Candidate> = BinaryHeap::new();
    let mut passages_matched = 0;
    for (file_candidates, matched) in scored.into_iter().flatten() {
        passages_matched += matched;
        for candidate in file_candidates {
            if fits(&candidates, capacity, &candidate.hit) {
                keep(&mut candidates, capacity, candidate);
            }
        }
    }
    deferred += deferred_again;
    let passages = select(&candidates.into_sorted_vec(), &words, opts);
    // Documents in linked folders not read yet (the background reads them): say where.
    if deferred > 0 {
        not_searched.extend(crate::whole_mac::folders_around(drive, access, &start, opts.include_archive));
    }
    not_searched.sort();
    not_searched.dedup();
    Ok(RecallResult { passages, passages_searched, passages_matched, not_searched })
}

/// One file's share of what the ranking needs: its passages, their total length, and in how many
/// of them each word is.
#[derive(Default)]
struct FileCounts {
    passages: usize,
    length: usize,
    df: Vec<usize>,
}

type File = (VPath, PathBuf, Metadata);

/// What `visit` makes of each file's passages, in the files' order (None for a file with no text
/// to read), and how many documents were skipped because they aren't read yet. Files are read on
/// every core; only one file's passages per thread are in memory at a time.
fn scan<T: Send>(
    drive: &Drive,
    files: &[&File],
    visit: &(dyn Fn(&VPath, &[Passage<'_>]) -> T + Sync),
) -> (Vec<Option<T>>, usize) {
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(1, usize::from).clamp(1, files.len().max(1));
    let mut found: Vec<Option<T>> = std::iter::repeat_with(|| None).take(files.len()).collect();
    let mut deferred = 0;
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    // Keeps this thread's connection to the index of documents read open until it's done.
                    let _reading = crate::whole_mac::reading();
                    let mut out = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((path, os, meta)) = files.get(i) else { break };
                        if let Some(text) = file_text(drive, path, os) {
                            let file_time =
                                meta.modified().ok().map(|t| chrono::DateTime::<Local>::from(t).naive_local());
                            out.push((i, visit(path, &split(path, &text, file_time))));
                        }
                    }
                    (out, crate::whole_mac::deferred())
                })
            })
            .collect();
        for worker in workers {
            let (out, skipped) = worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            deferred += skipped;
            for (i, result) in out {
                found[i] = Some(result);
            }
        }
    });
    (found, deferred)
}

/// A file's text, as search reads it; none for a binary file or one with nothing to read.
fn file_text(drive: &Drive, path: &VPath, os: &Path) -> Option<String> {
    let (target, _) = tools::text_target(drive, path, os)?;
    let bytes = std::fs::read(target).ok()?;
    if matches!(crate::extract::classify(os), crate::extract::TextKind::Plain | crate::extract::TextKind::MaybeText)
        && crate::extract::is_binary(&bytes)
    {
        return None;
    }
    Some(crate::extract::decode_text(&bytes).into_owned())
}

/// Whether `hit` would be among the best `capacity` matches kept so far.
fn fits(candidates: &BinaryHeap<Candidate>, capacity: usize, hit: &RecallHit) -> bool {
    !(candidates.len() == capacity && candidates.peek().is_some_and(|worst| hit.rank_cmp(&worst.hit).is_ge()))
}

/// Keeps a match that [`fits`], in place of the worst one when the heap is full.
fn keep(candidates: &mut BinaryHeap<Candidate>, capacity: usize, candidate: Candidate) {
    if candidates.len() == capacity {
        *candidates.peek_mut().expect("a full heap") = candidate;
    } else {
        candidates.push(candidate);
    }
}

/// Finds any of the roots in ASCII text, ignoring case, for questions whose words are all ASCII.
fn any_root(words: &[String], roots: &[&str]) -> Option<regex::bytes::Regex> {
    if !words.iter().all(|w| w.is_ascii()) {
        return None;
    }
    let alternatives: Vec<String> = roots.iter().map(|root| regex::escape(root)).collect();
    regex::bytes::Regex::new(&format!("(?i-u:{})", alternatives.join("|"))).ok()
}

/// What [`query_counts`] says of a passage. An ASCII passage with none of the roots, nearly every
/// passage of a search, gets the same answer without a lowercase copy of its text.
fn passage_counts(
    text: &str,
    words: &[String],
    roots: &[&str],
    any_root: Option<&regex::bytes::Regex>,
) -> (usize, Vec<usize>) {
    if let Some(any_root) = any_root
        && text.is_ascii()
        && !any_root.is_match(text.as_bytes())
    {
        return (token_parts(text).count(), vec![0; words.len()]);
    }
    query_counts(text, &text.to_lowercase(), words, roots)
}

fn select(candidates: &[Candidate], words: &[String], opts: &RecallOptions) -> Vec<RecallHit> {
    let full_partner_window = ASSISTANT_QUESTION.is_match(&opts.query);
    let mut remaining = opts.max_tokens.saturating_mul(CHARS_PER_TOKEN);
    let mut passages = Vec::new();
    let mut returned = BTreeSet::new();
    let mut matches = 0;
    for (rank, c) in candidates.iter().enumerate() {
        if matches == opts.limit {
            break;
        }
        if returned.contains(&(&c.hit.path, c.hit.line)) {
            continue;
        }
        let window = if rank < TOP_WINDOWS { TOP_WINDOW_TOKENS } else { WINDOW_TOKENS } * CHARS_PER_TOKEN;
        let Some(hit) = bounded_hit(&c.hit, words, window, false, &mut remaining) else { break };
        passages.push(hit);
        returned.insert((&c.hit.path, c.hit.line));
        matches += 1;
        // A partner gets half an ordinary window, even next to a top match, so context never crowds out matches.
        let partner_window = if c.kind == PassageKind::Ai && full_partner_window {
            window
        } else {
            WINDOW_TOKENS * CHARS_PER_TOKEN / CONTEXT_WINDOW_DIVISOR
        };
        for partner in &c.context {
            if returned.contains(&(&partner.path, partner.line)) {
                continue;
            }
            if let Some(hit) = bounded_hit(partner, words, partner_window, true, &mut remaining) {
                passages.push(hit);
                returned.insert((&partner.path, partner.line));
            }
        }
    }
    passages
}

fn passage_hit(path: &VPath, p: &Passage<'_>) -> RecallHit {
    RecallHit {
        path: path.clone(),
        line: p.line,
        date: p.date.clone(),
        sender: p.sender.clone(),
        score: 0.0,
        context: false,
        text: p.text.to_owned(),
    }
}

// Stemming only removes endings, except for ies/ied → y and ations/ation → ate.
// These prefixes allow false positives, but must never skip a word with a matching stem.
fn query_roots(words: &[String]) -> Vec<&str> {
    words.iter().map(|word| word.strip_suffix('y').or_else(|| word.strip_suffix("ate")).unwrap_or(word)).collect()
}

fn query_counts(text: &str, lower: &str, words: &[String], roots: &[&str]) -> (usize, Vec<usize>) {
    let mut counts = vec![0; words.len()];
    // Unicode lowercase can depend on surrounding letters (e.g. Greek sigma). Keep its exact
    // per-token behavior by using the full tokenizer for questions with non-ASCII words.
    if words.iter().all(|w| w.is_ascii()) && !roots.iter().any(|root| lower.contains(root)) {
        return (token_parts(text).count(), counts);
    }
    // ASCII lowercasing preserves token boundaries. Reuse the passage's lowercase text and
    // stem only tokens with a possible root, counting length in the same traversal.
    if text.is_ascii() {
        let mut length = 0;
        for word in token_parts(lower) {
            length += 1;
            if !roots.iter().any(|root| word.starts_with(root)) {
                continue;
            }
            let word = stem(word.strip_suffix("'s").unwrap_or(word));
            if let Ok(i) = words.binary_search(&word) {
                counts[i] += 1;
            }
        }
        return (length, counts);
    }
    let mut length = 0;
    for word in token_parts(text) {
        length += 1;
        // Chats usually contain Unicode separators but mostly lowercase ASCII words. Their
        // tokens can still borrow the text; Unicode words keep per-token lowercase semantics.
        let lower = if word.is_ascii() && !word.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Borrowed(word)
        } else {
            Cow::Owned(word.to_lowercase())
        };
        if !roots.iter().any(|root| lower.starts_with(root)) {
            continue;
        }
        let word = stem(lower.strip_suffix("'s").unwrap_or(&lower));
        if let Ok(i) = words.binary_search(&word) {
            counts[i] += 1;
        }
    }
    (length, counts)
}

// Positions are from before date filtering, so a removed entry never changes who its neighbors are.
fn context_indices(passages: &[Passage<'_>], i: usize) -> Vec<usize> {
    let p = &passages[i];
    (i.saturating_sub(CONTEXT_ENTRIES)..(i + CONTEXT_ENTRIES + 1).min(passages.len()))
        .filter(|&j| {
            if j == i {
                return false;
            }
            let partner = &passages[j];
            match p.kind {
                PassageKind::Ai if p.own => j == i + 1 && !partner.own,
                PassageKind::Ai => j + 1 == i && partner.own,
                PassageKind::Entry => true,
                PassageKind::Other => false,
            }
        })
        .collect()
}

fn bounded_hit(
    source: &RecallHit,
    words: &[String],
    budget: usize,
    context: bool,
    remaining: &mut usize,
) -> Option<RecallHit> {
    let header_chars = if context { context_header(source) } else { header(source) }.chars().count() + 3;
    let available = remaining.saturating_sub(header_chars).min(budget);
    let text = window(&source.text, words, available);
    if text.is_empty() {
        return None;
    }
    *remaining -= header_chars + text.chars().count();
    Some(RecallHit {
        path: source.path.clone(),
        line: source.line,
        date: source.date.clone(),
        sender: source.sender.clone(),
        text,
        context,
        score: if context { 0.0 } else { source.score },
    })
}

fn contains_phrase(text: &str, phrase: &str) -> bool {
    text.match_indices(phrase).any(|(at, _)| {
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '\'');
        !text[..at].chars().next_back().is_some_and(word) && !text[at + phrase.len()..].chars().next().is_some_and(word)
    })
}

fn tokens(text: &str) -> Vec<String> {
    token_parts(text)
        .map(|word| {
            let lower = word.to_lowercase();
            stem(lower.strip_suffix("'s").unwrap_or(&lower))
        })
        .collect()
}

// The same token boundaries and trimming as the tokenizer, without allocating lowercase strings.
fn token_parts(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !token_character(c)).map(|w| w.trim_matches(['.', '-', '\''])).filter(|w| !w.is_empty())
}

fn token_character(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | '\'' | '$')
}

fn stem(word: &str) -> String {
    if word.chars().count() <= 4 || !word.chars().all(char::is_alphabetic) {
        return search::stem(word).to_owned();
    }
    for &(suffix, replacement) in ENDINGS {
        if suffix == "s" && (word.ends_with("ss") || word.ends_with("us")) {
            continue;
        }
        let Some(base) =
            word.strip_suffix(suffix).filter(|base| base.chars().count() + replacement.chars().count() >= 3)
        else {
            continue;
        };
        let mut result = base.to_owned();
        if matches!(suffix, "ing" | "ed" | "er" | "ers") && result.chars().count() > 3 {
            let mut end = result.chars().rev();
            if let Some(last) = end.next()
                && end.next() == Some(last)
                && !matches!(last, 'a' | 'e' | 'i' | 'o' | 'u' | 'l' | 's' | 'z')
            {
                result.pop();
            }
        }
        result.push_str(replacement);
        return result;
    }
    word.to_owned()
}

fn date(text: &str) -> Option<String> {
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(text.trim()) {
        return Some(t.naive_local().format("%Y-%m-%dT%H:%M:%S").to_string());
    }
    for format in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M"] {
        if let Ok(t) = NaiveDateTime::parse_from_str(text.trim(), format) {
            return Some(t.format("%Y-%m-%dT%H:%M:%S").to_string());
        }
    }
    tools::parse_day(text).ok().map(|d| d.to_string())
}

fn ai_header(line: &str) -> Option<(&str, Option<String>)> {
    let rest = line.strip_prefix("**")?;
    let (sender, time) = rest.split_once("** · ")?;
    Some((sender, date(time)))
}

fn split<'a>(path: &VPath, text: &'a str, file_time: Option<NaiveDateTime>) -> Vec<Passage<'a>> {
    let parsed = frontmatter::parse(text);
    let headers = parsed.as_ref().map(|(h, _)| h);
    let body = parsed.as_ref().map_or(text, |(_, body)| *body);
    let offset = text.len() - body.len();
    let first_line = text[..offset].bytes().filter(|&b| b == b'\n').count() + 1;
    let field = |name: &str| headers.and_then(|h| h.get(name)).and_then(Value::as_str);
    let file_date =
        field("date").and_then(date).or_else(|| file_time.map(|t| t.format("%Y-%m-%dT%H:%M:%S").to_string()));
    let account = path.parts().get(2).map(String::as_str);
    let own = |sender: &str| {
        account.is_some_and(|a| {
            tally::normalize(sender).0.trim_start_matches('@').eq_ignore_ascii_case(a.trim_start_matches('@'))
        })
    };
    if path.name() == Some("message.md") {
        let sender = field("from").map(str::to_owned);
        return vec![Passage {
            line: 1,
            text,
            date: file_date,
            own: sender.as_deref().is_some_and(own),
            sender,
            kind: PassageKind::Other,
        }];
    }
    let mut lines = Vec::new();
    let mut byte = 0;
    for (i, line) in body.split_inclusive('\n').enumerate() {
        lines.push((first_line + i, byte, line.trim_end_matches(['\r', '\n'])));
        byte += line.len();
    }
    let ai = lines.iter().any(|(_, _, l)| ai_header(l).is_some());
    let mut dater = tally::LineDater::new(path, headers, file_time);
    let entries = !ai
        && lines.iter().any(|(_, _, l)| tally::is_entry(l))
        && lines.iter().any(|(_, _, l)| dater.heading(l) || tally::sender_of(l).is_some());
    let mut out = Vec::new();
    if ai || entries {
        let mut dater = tally::LineDater::new(path, headers, file_time);
        let mut pending: Option<Passage<'_>> = None;
        for &(line, byte, value) in &lines {
            let heading = !ai && dater.heading(value);
            let start = if ai { ai_header(value).is_some() } else { tally::is_entry(value) };
            if (heading || start)
                && let Some(mut passage) = pending.take()
            {
                let begin = body.len() - passage.text.len();
                passage.text = body[begin..byte].trim_end();
                out.push(passage);
            }
            if start {
                let (sender, date, mine) = if let Some((sender, time)) = ai_header(value).filter(|_| ai) {
                    (Some(sender.to_owned()), time.or_else(|| file_date.clone()), sender == "You")
                } else {
                    let sender = tally::sender_of(value).map(str::to_owned);
                    let (when, timed) = dater.when(value);
                    let date = when
                        .map(|t| if timed { t.format("%Y-%m-%dT%H:%M:%S").to_string() } else { t.date().to_string() });
                    let mine = sender.as_deref().is_some_and(own);
                    (sender, date, mine)
                };
                pending = Some(Passage {
                    line,
                    text: &body[byte..],
                    date,
                    sender,
                    own: mine,
                    kind: if ai { PassageKind::Ai } else { PassageKind::Entry },
                });
            }
        }
        if let Some(mut passage) = pending {
            passage.text = passage.text.trim_end();
            out.push(passage);
        }
    } else {
        let mut paragraphs = Vec::new();
        let mut begin = None;
        for &(line, byte, value) in &lines {
            if value.trim().is_empty() {
                if let Some((line, start)) = begin.take() {
                    paragraphs.push((line, start, byte));
                }
            } else {
                begin.get_or_insert((line, byte));
            }
        }
        if let Some((line, start)) = begin {
            paragraphs.push((line, start, body.len()));
        }
        let mut merged: Option<(usize, usize, usize, usize)> = None;
        for (line, start, end) in paragraphs {
            let words = body[start..end].split_whitespace().count();
            if let Some((_, _, _, count)) = merged
                && count + words > PARAGRAPH_WORDS
            {
                let (line, start, end, _) = merged.take().expect("a pending paragraph");
                out.push(Passage {
                    line,
                    text: body[start..end].trim_end(),
                    date: file_date.clone(),
                    sender: None,
                    own: false,
                    kind: PassageKind::Other,
                });
            }
            merged = Some(match merged {
                Some((line, start, _, count)) => (line, start, end, count + words),
                None => (line, start, end, words),
            });
        }
        if let Some((line, start, end, _)) = merged {
            out.push(Passage {
                line,
                text: body[start..end].trim_end(),
                date: file_date,
                sender: None,
                own: false,
                kind: PassageKind::Other,
            });
        }
    }
    out
}

/// Keep the strongest lines and their neighbors, restoring file order and marking omissions.
fn window(text: &str, words: &[String], budget: usize) -> String {
    if text.chars().count() <= budget {
        return text.to_owned();
    }
    if budget < 3 {
        return String::new();
    }
    let lines: Vec<_> = text.lines().collect();
    let mut ranked: Vec<_> = lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let terms: BTreeSet<_> = tokens(line).into_iter().collect();
            (words.iter().filter(|w| terms.contains(*w)).count(), i)
        })
        .filter(|(count, _)| *count > 0)
        .collect();
    ranked.sort_by_key(|&(count, i)| (std::cmp::Reverse(count), i));
    // Context need not contain a query word; show its beginning when there is no matching line.
    if ranked.is_empty() {
        return text.chars().take(budget - 1).chain(std::iter::once('…')).collect();
    }
    let mut selected = BTreeMap::new();
    for (_, i) in ranked {
        if selected.contains_key(&i) {
            continue;
        }
        let mut trial = selected.clone();
        for (j, line) in lines.iter().enumerate().take((i + 2).min(lines.len())).skip(i.saturating_sub(1)) {
            trial.insert(j, (*line).to_owned());
        }
        if render_lines(&trial, lines.len()).chars().count() <= budget {
            selected = trial;
        } else if selected.is_empty() {
            // Reserve omission markers and line separators, then share space with the neighbors.
            let available = budget.saturating_sub(8);
            let neighbor_budget = available / 4;
            for j in [i.checked_sub(1), (i + 1 < lines.len()).then_some(i + 1)].into_iter().flatten() {
                if neighbor_budget >= 3 {
                    selected.insert(
                        j,
                        tools::snippet(lines[j], if j < i { lines[j].len() } else { 0 }, neighbor_budget - 2),
                    );
                }
            }
            let used: usize = selected.values().map(|s| s.chars().count()).sum();
            let length = available.saturating_sub(used).saturating_sub(2);
            if length == 0 {
                return String::new();
            }
            selected.insert(i, tools::snippet(lines[i], match_offset(lines[i], words), length));
        }
    }
    render_lines(&selected, lines.len()).chars().take(budget).collect()
}

// Match whole stems, keeping original byte offsets even when lowercasing or an ending changes length.
fn match_offset(line: &str, words: &[String]) -> usize {
    let mut offset = 0;
    for part in line.split_inclusive(|c| !token_character(c)) {
        if tokens(part).iter().any(|word| words.contains(word)) {
            return offset;
        }
        offset += part.len();
    }
    0
}

fn render_lines(lines: &BTreeMap<usize, String>, total: usize) -> String {
    let mut out = Vec::new();
    let mut next = 0;
    for (&i, line) in lines {
        if i > next {
            out.push("…".to_owned());
        }
        out.push(line.clone());
        next = i + 1;
    }
    if next < total {
        out.push("…".to_owned());
    }
    out.join("\n")
}

fn header(hit: &RecallHit) -> String {
    let mut head = format!("{}:{}", hit.path, hit.line);
    if let Some(date) = &hit.date {
        head.push_str(&format!(" · {date}"));
    }
    if let Some(sender) = &hit.sender {
        head.push_str(&format!(" · {sender}"));
    }
    head
}

// A context passage sits under its match, in the same file, so its header leaves the path out.
fn context_header(hit: &RecallHit) -> String {
    let mut head = format!("↳ line {}", hit.line);
    if let Some(date) = &hit.date {
        head.push_str(&format!(" · {date}"));
    }
    if let Some(sender) = &hit.sender {
        head.push_str(&format!(" · {sender}"));
    }
    head
}

/// Plain output shared by the CLI and AI tools.
pub fn format(result: &RecallResult) -> String {
    let mut out = String::new();
    for hit in &result.passages {
        if !out.is_empty() && !hit.context {
            out.push('\n');
        }
        let head = if hit.context { context_header(hit) } else { header(hit) };
        out.push_str(&format!("{head}\n{}\n", hit.text));
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out.push_str(&format!(
        "{} passages searched, {} matched; {} shown.\n",
        result.passages_searched,
        result.passages_matched,
        result.passages.len()
    ));
    for path in &result.not_searched {
        out.push_str(&format!("Not searched in full (read live, or documents not read yet): {path}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::{self, Mode};
    use std::fs;

    fn shown_header(hit: &RecallHit) -> String {
        if hit.context { context_header(hit) } else { header(hit) }
    }

    fn fixture() -> (tempfile::TempDir, Drive) {
        let dir = tempfile::tempdir().expect("test fixture");
        let drive = Drive::init(&dir.path().join("drive")).expect("test fixture");
        (dir, drive)
    }

    fn put(drive: &Drive, path: &str, text: &str) -> VPath {
        let path = VPath::parse(path).expect("test fixture");
        let os = path.to_os(drive.root());
        fs::create_dir_all(os.parent().expect("test fixture")).expect("test fixture");
        fs::write(os, text).expect("test fixture");
        path
    }

    fn app() -> Access {
        Access::Client {
            id: "test".into(),
            name: "Test".into(),
            allow: vec![VPath::parse("/personal").expect("test fixture")],
            deny: vec![VPath::parse("/personal/denied").expect("test fixture")],
        }
    }

    fn run(drive: &Drive, query: &str) -> RecallResult {
        recall(drive, &app(), &RecallOptions::new(query)).expect("test fixture")
    }

    // Deliberately retain all passages and fully tokenize them, like the original one-pass ranking.
    fn one_pass_reference(drive: &Drive, opts: &RecallOptions) -> RecallResult {
        let terms = search::terms(&opts.query.replace('|', " "));
        let words: Vec<_> = terms.iter().flat_map(|t| tokens(t)).collect::<BTreeSet<_>>().into_iter().collect();
        let phrases: Vec<_> = terms.iter().filter(|t| t.contains(char::is_whitespace)).collect();
        let filter = FileFilter { after: opts.after, before: opts.before, ..Default::default() };
        let in_range = |p: &Passage<'_>| {
            filter.dates_ok(p.date.as_deref().and_then(|d| d.get(..10)).and_then(|d| tools::parse_day(d).ok()))
        };
        let mut records = Vec::new();
        for (path, os, meta) in tools::candidate_files(
            drive,
            &app(),
            &opts.path,
            None,
            &FileFilter::default(),
            Sort::Path,
            opts.include_archive,
        )
        .expect("test fixture")
        {
            let (target, _) = tools::text_target(drive, &path, &os).expect("test fixture");
            let bytes = fs::read(target).expect("test fixture");
            let text = crate::extract::decode_text(&bytes);
            let time = meta.modified().ok().map(|t| chrono::DateTime::<Local>::from(t).naive_local());
            let passages = split(&path, &text, time);
            for (i, p) in passages.iter().enumerate().filter(|(_, p)| in_range(p)) {
                let context = context_indices(&passages, i)
                    .into_iter()
                    .map(|j| &passages[j])
                    .filter(|p| in_range(p))
                    .map(|p| passage_hit(&path, p))
                    .collect();
                let candidate = Candidate { hit: passage_hit(&path, p), kind: p.kind, context };
                records.push((candidate, tokens(p.text), p.own));
            }
        }
        let passages_searched = records.len();
        let average = (records.iter().map(|(_, tokens, _)| tokens.len()).sum::<usize>() as f64
            / passages_searched.max(1) as f64)
            .max(1.0);
        let idf: Vec<_> = words
            .iter()
            .map(|word| {
                let df = records.iter().filter(|(_, tokens, _)| tokens.contains(word)).count() as f64;
                (1.0 + (passages_searched as f64 - df + 0.5) / (df + 0.5)).ln()
            })
            .collect();
        let mut candidates = Vec::new();
        for (mut c, tokens, own) in records {
            let scores: Vec<_> = words
                .iter()
                .zip(&idf)
                .map(|(word, &idf)| {
                    let tf = tokens.iter().filter(|t| *t == word).count() as f64;
                    idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * tokens.len() as f64 / average))
                })
                .collect();
            c.hit.score = scores.iter().sum::<f64>();
            for phrase in &phrases {
                if contains_phrase(&c.hit.text.to_lowercase(), phrase) {
                    let indices: Vec<_> =
                        super::tokens(phrase).iter().filter_map(|w| words.iter().position(|t| t == w)).collect();
                    c.hit.score += indices.iter().map(|&i| scores[i]).sum::<f64>();
                }
            }
            if own {
                c.hit.score *= OWN_WORDS_BOOST;
            }
            if c.hit.score > 0.0 {
                candidates.push(c);
            }
        }
        // Keep this independent of the heap's comparator, including all four tie breakers.
        candidates.sort_by(|a, b| {
            b.hit
                .score
                .total_cmp(&a.hit.score)
                .then_with(|| b.hit.date.cmp(&a.hit.date))
                .then_with(|| a.hit.path.cmp(&b.hit.path))
                .then(a.hit.line.cmp(&b.hit.line))
        });
        RecallResult {
            passages: select(&candidates, &words, opts),
            passages_searched,
            passages_matched: candidates.len(),
            not_searched: Vec::new(),
        }
    }

    #[test]
    fn two_pass_recall_returns_the_same_passages_as_one_pass_ranking_with_many_matches() {
        let (_dir, drive) = fixture();
        // Repeated dates, scores and file contents exercise date, path and line ties at the heap boundary.
        for name in ["a", "b"] {
            let mut entries = String::from("## Friday 1 May\n");
            let mut ai = String::new();
            for i in 0..360 {
                let words = match i % 4 {
                    0 => "unrelated orchard".to_owned(),
                    1 => "companies planning ".repeat(5),
                    2 => "zephyr quota ".repeat(if i < 8 { 700 } else { 3 }),
                    _ => "quota zephyr companies".to_owned(),
                };
                entries.push_str(&format!("- 09:00 · **Alex**: {words}\n"));
                let sender = if i % 2 == 0 { "You" } else { "ChatGPT" };
                ai.push_str(&format!("**{sender}** · 2026-05-{:02} 08:00\n{words}\n", i % 3 + 1));
            }
            put(&drive, &format!("/personal/whatsapp/me/{name}/2026.md"), &entries);
            put(&drive, &format!("/personal/chatgpt/me/{name}.md"), &ai);
        }
        put(&drive, "/personal/note.txt", "---\ndate: 2026-05-02\n---\nzephyr quota companies");
        for query in ["quota", "company", "\"zephyr quota\" company", "What you recommended for quota", "absent"] {
            for (limit, max_tokens) in [(0, 8000), (1, 8000), (7, 60), (100, 8_000), (100, 1_000_000)] {
                let opts = RecallOptions { limit, max_tokens, ..RecallOptions::new(query) };
                let result = recall(&drive, &app(), &opts).expect("test fixture");
                let expected = one_pass_reference(&drive, &opts);
                assert_eq!(
                    serde_json::to_string(&result).expect("test fixture"),
                    serde_json::to_string(&expected).expect("test fixture"),
                    "{query}, {limit}, {max_tokens}"
                );
                if query != "absent" {
                    assert!(result.passages_matched > DEFAULT_LIMIT * (1 + 2 * CONTEXT_ENTRIES));
                    if max_tokens == 1_000_000 {
                        assert_eq!(result.passages.iter().filter(|p| !p.context).count(), limit);
                    }
                }
            }
        }
        let opts = RecallOptions {
            after: Some(tools::parse_day("2026-05-02").expect("test fixture")),
            before: Some(tools::parse_day("2026-05-02").expect("test fixture")),
            ..RecallOptions::new("quota company")
        };
        assert_eq!(
            serde_json::to_string(&recall(&drive, &app(), &opts).expect("test fixture")).expect("test fixture"),
            serde_json::to_string(&one_pass_reference(&drive, &opts)).expect("test fixture")
        );
    }

    #[test]
    fn counting_and_prefiltering_agree_with_full_tokenization() {
        // Keep the original tokenizer here as a reference for both boundaries and normalization.
        let reference = |text: &str| -> Vec<String> {
            text.split(|c: char| !token_character(c))
                .map(|w| w.trim_matches(['.', '-', '\'']).to_lowercase())
                .filter(|w| !w.is_empty())
                .map(|w| stem(w.strip_suffix("'s").unwrap_or(&w)))
                .collect()
        };
        let mut texts = vec![
            "... -- '' a's 's PLAN'S Company's $42.00 alex@example.com foo_bar x-y".to_owned(),
            "İ İSTANBUL KELVIN ΟΣ ΟΣ.Α Σ雪 CAFÉS café's naïve １２３".to_owned(),
            "noise unrelated punctuation!? \n\t".to_owned(),
            String::new(),
        ];
        for base in ["plan", "plann", "compan", "rel", "try", "stop", "stopp", "class", "café"] {
            for ending in std::iter::once("").chain(ENDINGS.iter().map(|&(suffix, _)| suffix)) {
                let word = format!("{base}{ending}");
                texts.push(format!("...{word}... {} {word}'s unrelated", word.to_uppercase()));
            }
        }
        let words: Vec<_> = texts.iter().flat_map(|t| reference(t)).collect::<BTreeSet<_>>().into_iter().collect();
        for text in &texts {
            let expected = reference(text);
            assert_eq!(token_parts(text).count(), expected.len(), "{text}");
            assert_eq!(tokens(text), expected, "{text}");
            // Check each word separately so an unrelated root cannot hide a false negative.
            for word in &words {
                let query = vec![word.clone()];
                assert_eq!(
                    query_counts(text, &text.to_lowercase(), &query, &query_roots(&query)),
                    (expected.len(), vec![expected.iter().filter(|w| *w == word).count()]),
                    "{word}: {text}"
                );
            }
            let (length, counts) = query_counts(text, &text.to_lowercase(), &words, &query_roots(&words));
            assert_eq!(length, expected.len());
            assert_eq!(
                counts,
                words.iter().map(|word| expected.iter().filter(|w| *w == word).count()).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn unmatched_passages_still_contribute_their_full_lengths_to_ranking() {
        let (_dir, drive) = fixture();
        put(&drive, "/personal/a.txt", "quota");
        put(&drive, "/personal/b.txt", &"unrelated ".repeat(9));
        let result = run(&drive, "quota");
        assert_eq!((result.passages_searched, result.passages_matched), (2, 1));
        // N=2, df=1, tf=1, length=1, average=5; the unmatched passage still affects BM25.
        let expected = 2f64.ln() * (K1 + 1.0) / (1.0 + K1 * (1.0 - B + B / 5.0));
        assert!((result.passages[0].score - expected).abs() < 1e-10);
    }

    #[test]
    fn sparse_matches_keep_their_original_neighbors_and_do_not_expand_the_query() {
        let (_dir, drive) = fixture();
        let chat = (0..12)
            .map(|i| {
                let text = if i == 2 || i == 9 { "companies orchard" } else { "orchard unrelated" };
                format!("- 09:{i:02} · **Alex**: {text}\n")
            })
            .collect::<String>();
        put(&drive, "/personal/whatsapp/me/2026.md", &format!("## Friday 1 May\n{chat}"));
        put(&drive, "/personal/other.txt", "orchard unrelated");
        let result = run(&drive, "company");
        assert_eq!((result.passages_searched, result.passages_matched), (13, 2));
        assert_eq!(result.passages.iter().map(|p| p.line).collect::<Vec<_>>(), [11, 9, 10, 12, 13, 4, 2, 3, 5, 6]);
        assert!(result.passages.iter().enumerate().all(|(i, p)| p.context == (i != 0 && i != 5)));
    }

    #[test]
    fn planning_and_planned_match_plan_and_companies_matches_company() {
        let (_dir, drive) = fixture();
        for word in ["plan", "planning", "planned", "company", "companies"] {
            put(&drive, &format!("/personal/{word}.txt"), word);
        }
        for query in ["plan", "planning", "planned"] {
            assert_eq!(run(&drive, query).passages.len(), 3);
        }
        for query in ["company", "companies"] {
            assert_eq!(run(&drive, query).passages.len(), 2);
        }
        for (word, expected) in [
            ("tried", "try"),
            ("meetings", "meet"),
            ("markedly", "mark"),
            ("stopped", "stop"),
            ("slowly", "slow"),
            ("payments", "pay"),
            ("payment", "pay"),
            ("kindness", "kind"),
            ("formations", "formate"),
            ("formation", "formate"),
            ("runners", "run"),
            ("runner", "run"),
            ("boxes", "box"),
            ("boats", "boat"),
            ("glass", "glass"),
            ("cactus", "cactus"),
            ("filled", "fill"),
            ("passed", "pass"),
            ("buzzed", "buzz"),
            ("sing", "sing"),
            ("ties", "ties"),
            ("part-time-jobs", "part-time-job"),
            ("雪雪ing", "雪雪ing"),
        ] {
            assert_eq!(stem(word), expected, "{word}");
        }
        assert_eq!(search::stem("planning"), "planning");
        assert_eq!(search::stem("companies"), "companie");
    }

    #[test]
    fn a_reply_next_to_the_matching_chat_message_comes_back_with_it() {
        let (_dir, drive) = fixture();
        let path = put(
            &drive,
            "/personal/whatsapp/me/2026.md",
            "## Friday 1 May
- 09:10 · **Alex**: Earlier
- 09:11 · **Sarah**: Before
- 09:12 · **Alex**: Closest
- 09:13 · **Sarah**: zephyr
- 09:14 · **Alex**: Forty two
- 09:15 · **Sarah**: Thanks
- 09:16 · **Alex**: Later",
        );
        put(&drive, "/personal/whatsapp/me/other.md", "## Friday 1 May\n- 09:14 · **Alex**: Elsewhere");
        let opts = RecallOptions { limit: 1, ..RecallOptions::new("zephyr") };
        let result = recall(&drive, &app(), &opts).expect("test fixture");
        assert_eq!(result.passages.iter().map(|p| p.line).collect::<Vec<_>>(), [5, 3, 4, 6, 7]);
        assert!(result.passages.iter().all(|p| p.path == path));
        assert!(!result.passages[0].context);
        assert!(result.passages[1..].iter().all(|p| p.context && p.score == 0.0));
        assert_eq!(serde_json::to_value(&result).expect("serialize")["passages"][1]["context"], true);
        let plain = format(&result);
        for pair in result.passages.windows(2) {
            assert!(plain.contains(&format!("{}\n{}", pair[0].text, shown_header(&pair[1]))));
        }
    }

    #[test]
    fn an_ai_chat_answer_comes_back_with_the_question_that_asked_for_it() {
        let (_dir, drive) = fixture();
        put(
            &drive,
            "/personal/chatgpt/me/chat.md",
            "**You** · 2024-03-15 08:00\nWhat is the value?\n**ChatGPT** · 2024-03-15 08:01\nzephyr quota is 42",
        );
        let result = recall(&drive, &app(), &RecallOptions { limit: 1, ..RecallOptions::new("zephyr quota") })
            .expect("test fixture");
        assert_eq!(result.passages.len(), 2);
        assert_eq!(result.passages[0].sender.as_deref(), Some("ChatGPT"));
        assert_eq!(result.passages[1].sender.as_deref(), Some("You"));
        assert!(result.passages[1].context);
    }

    #[test]
    fn a_long_answer_gets_the_full_window_when_the_question_asks_what_the_assistant_said() {
        let (_dir, drive) = fixture();
        put(
            &drive,
            "/personal/chatgpt/me/chat.md",
            &format!(
                "**You** · 2024-03-15 08:00\nzephyr\n**ChatGPT** · 2024-03-15 08:01\n{}",
                "Detailed instructions follow. ".repeat(200)
            ),
        );
        for (query, budget) in
            [("zephyr", WINDOW_TOKENS / CONTEXT_WINDOW_DIVISOR), ("What YOU RECOMMENDED for zephyr", TOP_WINDOW_TOKENS)]
        {
            let result =
                recall(&drive, &app(), &RecallOptions { limit: 1, ..RecallOptions::new(query) }).expect("test fixture");
            assert_eq!(result.passages.len(), 2);
            let partner = &result.passages[1];
            assert!(partner.context);
            assert_eq!(partner.sender.as_deref(), Some("ChatGPT"));
            assert!(partner.text.chars().count() <= budget * CHARS_PER_TOKEN);
            assert!(partner.text.chars().count() > (budget - 50) * CHARS_PER_TOKEN);
        }
        for query in ["you told", "YOU ONCE SUGGESTED", "remind me", "you were", "your advice", "your answer"] {
            assert!(ASSISTANT_QUESTION.is_match(query), "{query}");
        }
        for query in ["they suggested", "your answers", "you often once said"] {
            assert!(!ASSISTANT_QUESTION.is_match(query), "{query}");
        }
    }

    #[test]
    fn context_passages_are_not_repeated_and_count_against_the_token_budget() {
        let (_dir, drive) = fixture();
        let chat = (0..8).map(|i| format!("- 09:{i:02} · **Alex**: zephyr reply {i}\n")).collect::<String>();
        put(&drive, "/personal/whatsapp/me/2026.md", &format!("## Friday 1 May\n{chat}"));
        let opts = RecallOptions { limit: 2, ..RecallOptions::new("zephyr") };
        let result = recall(&drive, &app(), &opts).expect("test fixture");
        assert_eq!(result.passages.iter().filter(|p| !p.context).count(), 2);
        assert_eq!(result.passages.len(), 6);
        assert_eq!(
            result.passages.iter().map(|p| (&p.path, p.line)).collect::<BTreeSet<_>>().len(),
            result.passages.len()
        );
        assert!(format(&result).contains(&format!(
            "{}\n\n{}",
            result.passages[2].text,
            shown_header(&result.passages[3])
        )));
        for max_tokens in [1, 30, 60, 100, 200] {
            let result = recall(&drive, &app(), &RecallOptions { max_tokens, ..opts.clone() }).expect("test fixture");
            let used: usize =
                result.passages.iter().map(|p| shown_header(p).chars().count() + p.text.chars().count() + 3).sum();
            assert!(used <= max_tokens * CHARS_PER_TOKEN);
            if max_tokens == 100 {
                assert!(result.passages.iter().any(|p| p.context));
                assert!(result.passages.len() < 6);
            }
        }
    }

    #[test]
    fn the_five_best_passages_get_the_larger_window() {
        let (_dir, drive) = fixture();
        for i in 0..7 {
            put(&drive, &format!("/personal/{i}.txt"), &"zephyr ".repeat(700));
        }
        let result = recall(&drive, &app(), &RecallOptions { max_tokens: 20_000, ..RecallOptions::new("zephyr") })
            .expect("test fixture");
        assert_eq!(result.passages.len(), 7);
        for (i, passage) in result.passages.iter().enumerate() {
            let budget = if i < 5 { TOP_WINDOW_TOKENS } else { WINDOW_TOKENS } * CHARS_PER_TOKEN;
            assert!(passage.text.chars().count() <= budget);
            assert!(passage.text.chars().count() > budget - 50);
        }
    }

    #[test]
    fn context_respects_dates_without_pairing_across_filtered_messages() {
        let (_dir, drive) = fixture();
        put(
            &drive,
            "/personal/chatgpt/me/chat.md",
            "**You** · 2026-05-02 08:00\nzephyr\n**ChatGPT** · 2026-05-03 08:00\nOutside\n**ChatGPT** · 2026-05-02 08:02\nUnrelated",
        );
        put(
            &drive,
            "/personal/whatsapp/me/2026.md",
            "## Friday 1 May\n- 08:00 · **Alex**: Outside\n## Saturday 2 May\n- 08:01 · **Sarah**: zephyr\n- 08:02 · **Alex**: In range\n## Sunday 3 May\n- 08:00 · **Alex**: Outside",
        );
        let opts = RecallOptions {
            after: Some(tools::parse_day("2026-05-02").expect("test fixture")),
            before: Some(tools::parse_day("2026-05-02").expect("test fixture")),
            ..RecallOptions::new("zephyr")
        };
        let result = recall(&drive, &app(), &opts).expect("test fixture");
        assert_eq!(result.passages.len(), 3);
        assert_eq!(result.passages.iter().filter(|p| p.context).count(), 1);
        assert!(result.passages.iter().all(|p| !p.text.contains("Outside") && !p.text.contains("Unrelated")));
    }

    #[test]
    fn a_message_with_the_questions_rare_words_ranks_above_many_with_only_common_ones() {
        let (_dir, drive) = fixture();
        let mut chat = String::new();
        for _ in 0..150 {
            chat.push_str("**You** · 2024-03-15 08:00\n\nThe daily quota changed today.\n\n");
        }
        chat.push_str("**You** · 2024-03-16 08:00\n\nThe daily quota for the zephyr API key is 42.\n");
        put(&drive, "/personal/chatgpt/me/chat.md", &chat);
        let result = run(&drive, "What is the daily quota for the zephyr API key?");
        assert_eq!((result.passages_searched, result.passages_matched), (151, 151));
        assert!(result.passages[0].text.contains("42"));
        assert_eq!(result.passages.len(), 100);
    }

    #[test]
    fn the_persons_own_message_ranks_above_the_assistant_repeating_the_same_words() {
        let (_dir, drive) = fixture();
        put(
            &drive,
            "/personal/chatgpt/me/chat.md",
            "**You** · 2024-03-15 08:00\n\nquota limits\n\n**ChatGPT** · 2024-03-16 08:00\n\nquota limits",
        );
        let result = run(&drive, "quota limits");
        assert_eq!(result.passages[0].sender.as_deref(), Some("You"));
        assert!(result.passages[0].score > 0.0);
        assert!(result.passages[1].context);
        assert_eq!(result.passages[1].score, 0.0);
        // Both words appear once in both equal-length passages: each contributes ln(1.2).
        assert!((result.passages[0].score - 2.0 * 1.2f64.ln() * OWN_WORDS_BOOST).abs() < 1e-10);
    }

    #[test]
    fn emails_and_known_chat_accounts_prefer_the_owners_words() {
        let (_dir, drive) = fixture();
        put(
            &drive,
            "/personal/gmail/alex@example.com/one/message.md",
            "---\nfrom: Alex <alex@example.com>\ndate: 2024-03-15\n---\nquota limits",
        );
        put(
            &drive,
            "/personal/gmail/alex@example.com/two/message.md",
            "---\nfrom: Else <else@example.com>\ndate: 2024-03-16\n---\nquota limits",
        );
        let result = run(&drive, "quota limits");
        assert!(result.passages[0].path.to_string().contains("/one/"));
        let path = VPath::parse("/personal/telegram/Alex Morgan/chat/2024.md").expect("test fixture");
        let entries =
            split(&path, "## Friday 15 March\n- 08:00 · **Alex Morgan**: quota\n- 08:01 · **Sarah**: quota", None);
        assert!(entries[0].own && !entries[1].own);
    }

    #[test]
    fn results_stop_at_max_tokens_and_long_messages_show_matching_lines_with_neighbors() {
        let (_dir, drive) = fixture();
        let chat = format!(
            "**You** · 2024-03-15 08:00\n{}\nbefore the answer\nzephyr quota is 42\nafter the answer\n{}",
            "unrelated line\n".repeat(150),
            "more unrelated\n".repeat(150)
        );
        put(&drive, "/personal/chatgpt/me/chat.md", &chat);
        let opts = RecallOptions { max_tokens: 150, ..RecallOptions::new("zephyr quota") };
        let result = recall(&drive, &app(), &opts).expect("test fixture");
        assert_eq!(result.passages.len(), 1);
        let hit = &result.passages[0];
        assert!(hit.text.contains("before the answer\nzephyr quota is 42\nafter the answer"), "{}", hit.text);
        assert!(hit.text.contains('…'));
        assert!(hit.text.chars().count() <= WINDOW_TOKENS * CHARS_PER_TOKEN);
        assert!(
            result.passages.iter().map(|p| header(p).chars().count() + p.text.chars().count() + 3).sum::<usize>()
                <= 600
        );
        for (limit, max_tokens) in [(0, 8000), (100, 0), (100, 1)] {
            assert!(
                recall(&drive, &app(), &RecallOptions { limit, max_tokens, ..opts.clone() })
                    .expect("test fixture")
                    .passages
                    .is_empty()
            );
        }
    }

    #[test]
    fn a_long_unicode_line_keeps_its_match_inside_the_window() {
        for (query, matched) in [("zephyr quota", "zephyr quota"), ("company", "companies"), ("plan", "planned")] {
            let text = format!("{} {matched} {}", "İ雪 ".repeat(900), "İ雪 ".repeat(900));
            let snippet = window(&text, &tokens(query), 1000);
            assert!(snippet.contains(matched));
            assert!(snippet.chars().count() <= 1000);
            assert!(snippet.starts_with('…') && snippet.ends_with('…'));
        }
    }

    #[test]
    fn chats_emails_and_paragraphs_split_into_passages_with_dates_and_senders() {
        let time = NaiveDateTime::parse_from_str("2026-05-12 10:00", "%Y-%m-%d %H:%M").expect("test fixture");
        let path = VPath::parse("/personal/chatgpt/me/chat.md").expect("test fixture");
        let text = "---\nservice: ChatGPT\n---\n# Title\n\n**You** · 2024-03-15 08:00\n\nHello\n\n**ChatGPT** · 2024-03-15 08:01\n\nHi";
        let messages = split(&path, text, Some(time));
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].line, 6);
        assert_eq!(messages[0].date.as_deref(), Some("2024-03-15T08:00:00"));
        assert_eq!(messages[1].sender.as_deref(), Some("ChatGPT"));
        assert!(!messages[0].text.contains("ChatGPT"));
        let path = VPath::parse("/personal/whatsapp/me/Sarah/2026.md").expect("test fixture");
        let entries = split(
            &path,
            "## Friday 1 May\n\n- 09:14 · **Sarah Chen**: quota\n  continuation\n\n- 09:15 · **Alex**: limit\n\n## Saturday 2 May\n\n- 10:00 · **Sarah Chen**: changed",
            Some(time),
        );
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].date.as_deref(), Some("2026-05-01T09:14:00"));
        assert_eq!(entries[0].sender.as_deref(), Some("Sarah Chen"));
        assert!(entries[0].text.contains("continuation"));
        assert_eq!(entries[2].date.as_deref(), Some("2026-05-02T10:00:00"));
        let path = VPath::parse("/personal/gmail/me/one/message.md").expect("test fixture");
        let email = split(
            &path,
            "---\nfrom: Sarah <sarah@example.com>\ndate: 2024-03-15T08:00:00Z\n---\n\nHello\n\nAgain",
            Some(time),
        );
        assert_eq!(email.len(), 1);
        assert_eq!(email[0].sender.as_deref(), Some("Sarah <sarah@example.com>"));
        assert_eq!(email[0].date.as_deref(), Some("2024-03-15T08:00:00"));
        let path = VPath::parse("/personal/local/notes.txt").expect("test fixture");
        let text = format!("{}\n\nshort tail\n\nanother paragraph", "word ".repeat(200));
        let paragraphs = split(&path, &text, Some(time));
        assert_eq!(paragraphs.len(), 2);
        assert_eq!(paragraphs[1].line, 3);
        assert_eq!(paragraphs[1].text, "short tail\n\nanother paragraph");
        assert_eq!(paragraphs[1].date.as_deref(), Some("2026-05-12T10:00:00"));
        assert!(paragraphs[1].sender.is_none());
    }

    #[test]
    fn ordinary_dated_notes_stay_searchable_as_paragraphs() {
        let (_dir, drive) = fixture();
        put(&drive, "/personal/2026.md", "## Friday 1 May\n\nThe zephyr quota is 42.");
        let result = run(&drive, "zephyr quota");
        assert_eq!(result.passages.len(), 1);
        assert!(result.passages[0].text.contains("42"));
    }

    #[test]
    fn before_and_after_keep_only_passages_in_range_inside_each_chat_file() {
        let (_dir, drive) = fixture();
        put(
            &drive,
            "/personal/chatgpt/me/chat.md",
            "**You** · 2026-05-01 08:00\nquota one\n**You** · 2026-05-02 08:00\nquota two\n**You** · 2026-05-03 08:00\nquota three",
        );
        put(
            &drive,
            "/personal/whatsapp/me/2026.md",
            "## Friday 1 May\n- 08:00 · **Alex**: quota one\n## Saturday 2 May\n- 08:00 · **Alex**: quota two\n## Sunday 3 May\n- 08:00 · **Alex**: quota three",
        );
        let opts = RecallOptions {
            after: Some(tools::parse_day("2026-05-02").expect("test fixture")),
            before: Some(tools::parse_day("2026-05-02").expect("test fixture")),
            ..RecallOptions::new("quota")
        };
        let result = recall(&drive, &app(), &opts).expect("test fixture");
        assert_eq!(result.passages_searched, 2);
        assert_eq!(result.passages.len(), 2);
        assert!(
            result
                .passages
                .iter()
                .all(|p| p.text.contains("two") && !p.text.contains("three") && !p.text.contains("one"))
        );
    }

    #[test]
    fn excluded_and_hidden_folders_are_never_searched_and_apps_only_see_allowed_files() {
        let (_dir, drive) = fixture();
        drive.add_vault("Work").expect("test fixture");
        for name in [
            "/personal/current/a.txt",
            "/personal/old/a.txt",
            "/personal/excluded/a.txt",
            "/personal/denied/a.txt",
            "/work/a.txt",
        ] {
            put(&drive, name, "needle");
        }
        fs::create_dir_all(drive.root().join("personal/.hidden")).expect("test fixture");
        fs::write(drive.root().join("personal/.hidden/a.txt"), "needle").expect("test fixture");
        fs::write(drive.root().join(".savant/hidden.txt"), "needle").expect("test fixture");
        modes::set_mode(&drive, &VPath::parse("/personal/old").expect("test fixture"), Mode::Archive)
            .expect("test fixture");
        modes::set_mode(&drive, &VPath::parse("/personal/excluded").expect("test fixture"), Mode::Excluded)
            .expect("test fixture");
        for include_archive in [false, true] {
            let result = recall(&drive, &app(), &RecallOptions { include_archive, ..RecallOptions::new("needle") })
                .expect("test fixture");
            assert_eq!(result.passages_searched, if include_archive { 2 } else { 1 });
            assert_eq!(result.passages.len(), result.passages_searched);
        }
        for path in ["/personal/excluded", "/personal/denied", "/work", "/personal/missing"] {
            assert!(matches!(
                recall(
                    &drive,
                    &app(),
                    &RecallOptions {
                        path: VPath::parse(path).expect("test fixture"),
                        include_archive: true,
                        ..RecallOptions::new("needle")
                    }
                ),
                Err(Error::NotFound(_))
            ));
        }
        let owner = recall(&drive, &Access::Owner, &RecallOptions::new("needle")).expect("test fixture");
        assert_eq!(owner.passages_searched, 5);
    }

    #[cfg(unix)]
    #[test]
    fn links_are_never_followed_even_when_named_directly() {
        let (dir, drive) = fixture();
        let external = dir.path().join("external");
        fs::create_dir(&external).expect("test fixture");
        fs::write(external.join("secret.txt"), "needle").expect("test fixture");
        std::os::unix::fs::symlink(&external, drive.root().join("personal/shortcut")).expect("test fixture");
        assert_eq!(run(&drive, "needle").passages_searched, 0);
        assert!(matches!(
            recall(
                &drive,
                &app(),
                &RecallOptions {
                    path: VPath::parse("/personal/shortcut/secret.txt").expect("test fixture"),
                    ..RecallOptions::new("needle")
                }
            ),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn quota_or_limit_finds_passages_with_either_word_and_words_match_by_stem() {
        let (_dir, drive) = fixture();
        put(&drive, "/personal/quota.txt", "quota");
        put(&drive, "/personal/limit.txt", "limits");
        put(&drive, "/personal/other.txt", "unrelated");
        let result = run(&drive, "quota|limit");
        assert_eq!((result.passages_searched, result.passages_matched), (3, 2));
        assert_eq!(result.passages.len(), 2);
        assert!(run(&drive, "What did I say?").passages.is_empty());
    }

    #[test]
    fn an_exact_phrase_adds_its_words_scores_again_and_ties_go_to_newer_passages() {
        let (_dir, drive) = fixture();
        put(
            &drive,
            "/personal/chatgpt/me/chat.md",
            "**You** · 2024-03-15 08:00\nquota daily\n**You** · 2024-03-16 08:00\ndaily quota\n**You** · 2024-03-17 08:00\ndaily quota",
        );
        let result = run(&drive, "\"daily quota\"");
        assert_eq!(result.passages.len(), 3);
        assert_eq!(result.passages[0].date.as_deref(), Some("2024-03-17T08:00:00"));
        assert_eq!(result.passages[0].score, result.passages[1].score);
        assert_eq!(result.passages[0].score, result.passages[2].score * 2.0);
    }

    #[test]
    fn phrase_boosts_require_exact_words_while_stems_still_match() {
        let (_dir, drive) = fixture();
        put(&drive, "/personal/exact.txt", "daily quota");
        put(&drive, "/personal/plural.txt", "daily quotas");
        let result = run(&drive, "\"daily quota\"");
        assert_eq!(result.passages.len(), 2);
        assert_eq!(result.passages[0].score, result.passages[1].score * 2.0);
    }

    #[test]
    fn extracted_text_is_searched_using_the_original_path() {
        let (_dir, drive) = fixture();
        let path = put(&drive, "/personal/local/report.pdf", "%PDF fake original");
        let text = drive.text_path(&path);
        fs::create_dir_all(text.parent().expect("test fixture")).expect("test fixture");
        fs::write(text, "zephyr quota").expect("test fixture");
        let result = run(&drive, "zephyr");
        assert_eq!(result.passages.len(), 1);
        assert_eq!(result.passages[0].path, path);
        assert_eq!(result.passages[0].text, "zephyr quota");
    }

    #[test]
    fn statistics_include_unmatched_passages_in_the_same_scan() {
        let (_dir, drive) = fixture();
        put(&drive, "/personal/a.txt", "quota");
        put(&drive, "/personal/b.txt", "unrelated");
        let result = run(&drive, "quota");
        assert_eq!((result.passages_searched, result.passages_matched), (2, 1));
        // N=2, df=1, tf=1, length=average=1: BM25 is exactly ln(2).
        assert!((result.passages[0].score - 2f64.ln()).abs() < 1e-10);
    }

    #[test]
    fn live_accounts_are_reported_without_reading_them_or_revealing_hidden_accounts() {
        use crate::live::{LiveDoc, LiveEntry, LiveHit, LiveQuery, LiveSource, Mount, MountProvider};
        use std::sync::Arc;
        struct Source;
        impl LiveSource for Source {
            fn name(&self) -> String {
                "fake".into()
            }
            fn list(&self, _: &[String]) -> Result<Vec<LiveEntry>> {
                panic!("recall must not list live accounts")
            }
            fn read(&self, _: &[String]) -> Result<LiveDoc> {
                panic!("recall must not read live accounts")
            }
            fn search(&self, _: &LiveQuery) -> Result<Vec<LiveHit>> {
                panic!("recall must not search live accounts")
            }
        }
        struct Provider;
        impl MountProvider for Provider {
            fn mounts(&self, _: &Drive) -> Vec<Mount> {
                ["/personal/gmail/me", "/personal/old/me", "/personal/excluded/me", "/work/gmail/me"]
                    .into_iter()
                    .map(|at| Mount { at: VPath::parse(at).expect("test fixture"), source: Arc::new(Source) })
                    .collect()
            }
        }
        let (_dir, drive) = fixture();
        live::install(drive.root(), Arc::new(Provider));
        modes::set_mode(&drive, &VPath::parse("/personal/old").expect("test fixture"), Mode::Archive)
            .expect("test fixture");
        modes::set_mode(&drive, &VPath::parse("/personal/excluded").expect("test fixture"), Mode::Excluded)
            .expect("test fixture");
        let result = run(&drive, "quota");
        assert_eq!(result.not_searched, [VPath::parse("/personal/gmail/me").expect("test fixture")]);
        assert!(
            format(&result).contains("Not searched in full (read live, or documents not read yet): /personal/gmail/me")
        );
        let opts = RecallOptions {
            path: VPath::parse("/personal/gmail/me/2024").expect("test fixture"),
            ..RecallOptions::new("quota")
        };
        assert_eq!(recall(&drive, &app(), &opts).expect("test fixture").not_searched, result.not_searched);
        let result = recall(&drive, &app(), &RecallOptions { include_archive: true, ..RecallOptions::new("quota") })
            .expect("test fixture");
        assert_eq!(result.not_searched.len(), 2);
    }
}
