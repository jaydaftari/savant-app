//! Search for people: type a question, get the files that best match it. Words that carry no
//! meaning ("what", "did", "about") are dropped, the rest are searched with the same engine as
//! `grep`, and files matching more of the question's words come first. AI apps use `grep`
//! directly and pick their own words; this is for the search box in the app.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::tools::{self, GrepMatch, GrepOptions};
use crate::{Access, Drive, Result, VPath};

const LINES_PER_HIT: usize = 3;

const STOPWORDS: &[&str] = &[
    "a", "about", "after", "again", "all", "also", "am", "an", "and", "any", "are", "as", "ask", "asked", "at", "be",
    "been", "before", "but", "by", "can", "could", "did", "do", "does", "doing", "find", "for", "from", "get", "give",
    "got", "had", "has", "have", "he", "her", "here", "him", "his", "how", "i", "if", "in", "into", "is", "it", "its",
    "just", "know", "last", "let", "like", "look", "me", "mentioned", "my", "need", "no", "not", "of", "on", "or",
    "original", "our", "out", "over", "please", "said", "say", "says", "see", "send", "sent", "she", "should", "show",
    "so", "some", "tell", "telling", "than", "that", "the", "their", "them", "then", "there", "these", "they", "this",
    "those", "to", "told", "up", "us", "was", "we", "were", "what", "when", "where", "which", "while", "who", "whom",
    "why", "will", "with", "would", "you", "your",
    // Asking for the latest of something, or naming the kind of thing, isn't a word to look for:
    // "find me the most recent email" matched every file that says "most" or "recent".
    "earliest", "email", "emails", "latest", "mail", "most", "newest", "oldest", "recent", "recently",
];

#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    /// The words that were searched for, as typed.
    pub terms: Vec<String>,
    /// What each word is matched by (its stem: "investors" → "investor"), for highlighting.
    pub stems: Vec<String>,
    pub hits: Vec<SearchHit>,
    pub files_searched: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub path: VPath,
    /// Which of the searched words this file contains (in its text or its path).
    pub terms_found: Vec<String>,
    /// The best matching lines.
    pub lines: Vec<GrepMatch>,
}

pub fn search(drive: &Drive, access: &Access, query: &str, limit: usize) -> Result<SearchResult> {
    search_with_archive(drive, access, query, limit, false)
}

/// Quick search uses the same archive and exclusion rules for both contents and filenames.
pub fn search_with_archive(
    drive: &Drive,
    access: &Access,
    query: &str,
    limit: usize,
    include_archive: bool,
) -> Result<SearchResult> {
    let words = terms(query);
    if words.is_empty() {
        return Ok(SearchResult { terms: words, stems: Vec::new(), hits: Vec::new(), files_searched: 0 });
    }
    // Matched by stem, so "investors" finds "investor" and (by prefix) the other way round.
    let terms: Vec<String> = words.iter().map(|w| stem(w).to_owned()).collect();
    // Prefix match from the start of a word, so "investor" also finds "investors".
    let alternatives: Vec<String> = terms
        .iter()
        .map(|t| if t.starts_with(char::is_alphanumeric) { format!(r"\b{}", escape(t)) } else { escape(t) })
        .collect();
    let pattern = format!("(?:{})", alternatives.join("|"));
    let mut opts = GrepOptions::new(pattern);
    opts.include_archive = include_archive;
    opts.regex = true;
    opts.case_sensitive = Some(false);
    opts.max_matches = 20_000;
    opts.max_per_file = 40;
    // Whole lines, so every word on a long line counts; display snippets are cut below.
    opts.line_chars = 4_000;
    let grep = tools::grep(drive, access, &opts)?;

    let mut by_file: BTreeMap<VPath, Vec<GrepMatch>> = BTreeMap::new();
    for m in grep.matches {
        by_file.entry(m.path.clone()).or_default().push(m);
    }
    // Files whose name matches count too, even when their text doesn't (or they have no text, like photos).
    for (path, _, meta) in tools::walk(drive, access, &VPath::root()) {
        if meta.is_file() && access.can_search_in(drive, &path, include_archive) && !by_file.contains_key(&path) {
            let name = path.to_string().to_lowercase();
            if terms.iter().any(|t| name.contains(t.as_str())) {
                by_file.insert(path, Vec::new());
            }
        }
    }
    // Rank by how much of the question a file covers, counting rare words for more than common
    // ones (a file with "acquisition" beats hundreds that only say "meeting"); then words in its
    // name (an email's subject and sender, a chat's title); then how often they appear.
    let scored: Vec<Scored> = by_file
        .into_iter()
        .map(|(path, mut lines)| {
            let path_text = path.to_string().to_lowercase();
            let mut found = BTreeSet::new();
            let mut in_name = 0;
            for term in &terms {
                let named = path_text.contains(term.as_str());
                in_name += usize::from(named);
                if named || lines.iter().any(|l| l.text.to_lowercase().contains(term.as_str())) {
                    found.insert(term.clone());
                }
            }
            let total = lines.len();
            // Show the lines that contain the most different words first, then in file order.
            lines.sort_by_key(|l| {
                let text = l.text.to_lowercase();
                (std::cmp::Reverse(terms.iter().filter(|t| text.contains(t.as_str())).count()), l.line)
            });
            lines.truncate(LINES_PER_HIT);
            lines.sort_by_key(|l| l.line);
            let terms_found: Vec<String> = terms.iter().filter(|t| found.contains(*t)).cloned().collect();
            // Cut long lines to a readable window around the first word found.
            for line in &mut lines {
                let lower = line.text.to_lowercase();
                let at = if lower.len() == line.text.len() {
                    terms.iter().filter_map(|t| lower.find(t.as_str())).min().unwrap_or(0)
                } else {
                    0
                };
                line.text = tools::snippet(&line.text, at, 300);
            }
            Scored { terms_found, in_name, total, path, lines }
        })
        .collect();
    let files = scored.len().max(1) as f64;
    let weight: BTreeMap<&str, f64> = terms
        .iter()
        .map(|t| {
            let df = scored.iter().filter(|s| s.terms_found.contains(t)).count().max(1) as f64;
            (t.as_str(), (1.0 + files / df).ln())
        })
        .collect();
    let mut hits: Vec<(f64, usize, usize, SearchHit)> = scored
        .into_iter()
        .map(|s| {
            let score = s.terms_found.iter().map(|t| weight.get(t.as_str()).copied().unwrap_or(0.0)).sum();
            // Report the words as the person typed them.
            let terms_found = s
                .terms_found
                .iter()
                .filter_map(|t| terms.iter().position(|x| x == t).map(|i| words[i].clone()))
                .collect();
            (score, s.in_name, s.total, SearchHit { path: s.path, terms_found, lines: s.lines })
        })
        .collect();
    hits.sort_by(|a, b| {
        b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)).then(b.2.cmp(&a.2)).then_with(|| a.3.path.cmp(&b.3.path))
    });
    let hits = hits.into_iter().take(limit.max(1)).map(|(_, _, _, hit)| hit).collect();
    Ok(SearchResult { terms: words, stems: terms, hits, files_searched: grep.files_searched })
}

/// One file's match before ranking.
struct Scored {
    terms_found: Vec<String>,
    in_name: usize,
    total: usize,
    path: VPath,
    lines: Vec<GrepMatch>,
}

/// The meaningful words of a question, lowercased, without repeats. Text in quotes is kept as one phrase.
pub fn terms(query: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    let mut push = |t: String| {
        if !t.is_empty() && !terms.contains(&t) {
            terms.push(t);
        }
    };
    let mut rest = query;
    while let Some(open) = rest.find('"') {
        let Some(close) = rest[open + 1..].find('"') else { break };
        words(&rest[..open]).into_iter().for_each(&mut push);
        push(rest[open + 1..open + 1 + close].trim().to_lowercase());
        rest = &rest[open + close + 2..];
    }
    words(rest).into_iter().for_each(&mut push);
    terms
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | '\'' | '$')))
        .map(|w| w.trim_matches(|c: char| matches!(c, '.' | '-' | '\'')).to_lowercase())
        .map(|w| w.strip_suffix("'s").map(str::to_owned).unwrap_or(w))
        .filter(|w| w.chars().count() >= 2 && !STOPWORDS.contains(&w.as_str()))
        .collect()
}

/// The part of a word used for matching: a plural's singular ("investors" → "investor").
pub(crate) fn stem(word: &str) -> &str {
    if word.len() > 4 && word.ends_with('s') && !word.ends_with("ss") && !word.ends_with("us") && !word.contains(' ') {
        &word[..word.len() - 1]
    } else {
        word
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_search_applies_archive_scope_and_exclusion_to_contents_and_names() {
        use crate::modes::{self, Mode};
        let tmp = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(&tmp.path().join("drive")).expect("drive");
        drive.add_vault("Work").expect("vault");
        for (path, text) in [
            ("/personal/local/current.txt", "needle"),
            ("/personal/local/old/letter.txt", "needle"),
            ("/personal/local/old/needle.bin", "no content match"),
            ("/personal/local/kept.txt", "needle"),
            ("/personal/local/secret/needle.txt", "needle"),
            ("/personal/local/denied/needle.txt", "needle"),
            ("/work/needle.txt", "needle"),
        ] {
            let path = VPath::parse(path).expect("path").to_os(drive.root());
            std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            std::fs::write(path, text).expect("file");
        }
        for (path, mode) in [("/personal/local/old", Mode::Archive), ("/personal/local/secret", Mode::Excluded)] {
            modes::set_mode(&drive, &VPath::parse(path).expect("path"), mode).expect("mode");
        }
        let access = Access::Client {
            id: "you".into(),
            name: "You".into(),
            allow: vec![VPath::parse("/personal").expect("path")],
            deny: vec![VPath::parse("/personal/local/denied").expect("path")],
        };
        for include_archive in [false, true] {
            let result = search_with_archive(&drive, &access, "needle", 25, include_archive).expect("search");
            let paths: BTreeSet<_> = result.hits.iter().map(|hit| hit.path.to_string()).collect();
            assert!(paths.contains("/personal/local/current.txt"));
            assert!(paths.contains("/personal/local/kept.txt"));
            assert_eq!(paths.contains("/personal/local/old/letter.txt"), include_archive);
            assert_eq!(paths.contains("/personal/local/old/needle.bin"), include_archive);
            assert_eq!(paths.len(), if include_archive { 4 } else { 2 });
            if include_archive {
                let letter =
                    result.hits.iter().find(|hit| hit.path.to_string().ends_with("letter.txt")).expect("letter");
                assert!(letter.lines.iter().any(|line| line.text.contains("needle")));
            }
        }
        assert_eq!(search(&drive, &access, "needle", 25).expect("default excludes archive").hits.len(), 2);
        assert_eq!(search_with_archive(&drive, &Access::Owner, "needle", 25, false).expect("owner").hits.len(), 7);
    }

    #[test]
    fn questions_become_their_meaningful_words() {
        assert_eq!(terms("What did Sarah tell me about fundraising?"), ["sarah", "fundraising"]);
        assert_eq!(terms("Give me the original investor agreement."), ["investor", "agreement"]);
        assert_eq!(terms("Which restaurants did friends recommend?"), ["restaurants", "friends", "recommend"]);
        assert_eq!(stem("restaurants"), "restaurant");
        assert_eq!(stem("status"), "status");
    }

    #[test]
    fn quoted_phrases_stay_together() {
        assert_eq!(terms(r#"emails about "seed round" from Sarah"#), ["seed round", "sarah"]);
    }

    #[test]
    fn addresses_and_amounts_survive() {
        assert_eq!(terms("alex@savant.ai $2.5M"), ["alex@savant.ai", "$2.5m"]);
    }

    #[test]
    fn regex_characters_are_escaped() {
        assert_eq!(escape("$2.5M (seed)"), r"\$2\.5M \(seed\)");
    }
}
