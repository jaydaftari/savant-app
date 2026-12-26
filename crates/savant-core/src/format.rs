//! Plain-text output for the tools, shared by the `savant` command and the MCP server so you and
//! an AI app see the same thing. Shaped like familiar shell output (`ls`, `rg --heading`).

use crate::VPath;
use crate::tally::{TallyResult, Unit};
use crate::tools::{CatResult, Entry, FindResult, GrepResult, Kind, Original, Stat};

pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn day(modified: Option<&String>) -> &str {
    modified.map_or("", |m| m.get(..10).unwrap_or(m))
}

pub fn entries(path: &VPath, entries: &[Entry]) -> String {
    if entries.is_empty() {
        return format!("{path} is empty.");
    }
    let width = entries.iter().map(|e| e.name.chars().count() + 1).max().unwrap_or(0).min(60);
    let mut out = String::new();
    for e in entries {
        match e.kind {
            Kind::Folder => out.push_str(&format!("{}/\n", e.name)),
            Kind::File => out.push_str(&format!(
                "{:<width$}  {:>8}  {}\n",
                e.name,
                bytes(e.size.unwrap_or(0)),
                day(e.modified.as_ref()),
            )),
        }
    }
    out
}

pub fn find(result: &FindResult) -> String {
    if result.entries.is_empty() {
        return "Nothing found.".to_owned();
    }
    let mut out = String::new();
    for e in &result.entries {
        match e.kind {
            Kind::Folder => out.push_str(&format!("{}/\n", e.path)),
            Kind::File => {
                out.push_str(&format!("{}  ({}, {})\n", e.path, bytes(e.size.unwrap_or(0)), day(e.modified.as_ref())));
                if let Some(photo) = &e.photo {
                    out.push_str(&format!("    {}\n", photo.describe()));
                }
            }
        }
    }
    if result.truncated {
        out.push_str("… more results not shown; narrow the folder, name or dates.\n");
    }
    out
}

pub fn grep(result: &GrepResult) -> String {
    let unread = if result.unread > 0 {
        format!(
            "\n{} document{} in linked folders not read yet (Savant reads them in the background): they may match too. cat one to read it now, or search again later.",
            result.unread,
            plural(result.unread)
        )
    } else {
        String::new()
    };
    if result.files_matched == 0 {
        return format!(
            "No matches (searched {} file{}). Try other wordings together (regex: a|b|c) or shorter words.{unread}",
            result.files_searched,
            plural(result.files_searched)
        );
    }
    let mut out = grep_found(result);
    if !unread.is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(unread.trim_start());
        out.push('\n');
    }
    out
}

fn grep_found(result: &GrepResult) -> String {
    let mut out = String::new();
    if !result.files.is_empty() {
        for f in &result.files {
            out.push_str(&format!(
                "{}  ({} line{}{})\n",
                f.path,
                f.lines,
                plural(f.lines),
                f.modified.as_ref().map(|m| format!(", {}", day(Some(m)))).unwrap_or_default()
            ));
        }
        out.push('\n');
    }
    let mut current: Option<&VPath> = None;
    let mut last_line = 0;
    for m in &result.matches {
        if current != Some(&m.path) {
            if current.is_some() {
                out.push('\n');
            }
            out.push_str(&format!("{}\n", m.path));
            current = Some(&m.path);
        } else if m.line > last_line + 1 && result.matches.iter().any(|m| m.context) {
            // Lines around separate matches, like rg -C.
            out.push_str("--\n");
        }
        last_line = m.line;
        out.push_str(&format!("{}{} {}\n", m.line, if m.context { "-" } else { ":" }, m.text));
    }
    if result.matches.is_empty() && result.files.is_empty() {
        // Only the totals were asked for.
        out.push_str(&format!(
            "{} matching line{} in {} file{} (searched {}).",
            count(result.lines_matched),
            plural(result.lines_matched),
            count(result.files_matched),
            plural(result.files_matched),
            count(result.files_searched),
        ));
    } else if !result.files.is_empty() {
        out.push_str(&format!(
            "{} file{} match ({} line{}; searched {}).",
            count(result.files_matched),
            plural(result.files_matched),
            count(result.lines_matched),
            plural(result.lines_matched),
            count(result.files_searched),
        ));
        if result.files.len() < result.files_matched {
            out.push_str(&format!(" The first {} are listed; narrow it, or sort by newest.", result.files.len()));
        }
    } else {
        let matches = result.matches.iter().filter(|m| !m.context).count();
        out.push_str(&format!(
            "\n{} match{} in {} file{} (searched {}).",
            matches,
            if matches == 1 { "" } else { "es" },
            result.files_matched,
            plural(result.files_matched),
            result.files_searched,
        ));
    }
    if result.truncated {
        out.push_str(if result.files.is_empty() && !result.matches.is_empty() {
            " Stopped early; there may be more — narrow the folder or pattern, or ask for files or count for exact totals."
        } else {
            " A live account stopped at its search limit, so there may be more there."
        });
    }
    out
}

/// What `tally` found, as a table: count (and amount), then the group, with a file to open.
pub fn tally(result: &TallyResult) -> String {
    let what = match result.unit {
        Unit::Files => "file",
        Unit::Lines => "line",
    };
    let mut out = format!(
        "{} {what}{} counted in {} ({} file{} looked at)",
        count(result.total as usize),
        plural(result.total as usize),
        result.path,
        count(result.files_searched),
        plural(result.files_searched),
    );
    if let Some(sum) = result.sum {
        out.push_str(&format!(", adding up to {}", amount(sum)));
    }
    match &result.by {
        Some(by) if result.distinct > 0 => {
            out.push_str(&format!(", by {by}: {} different.\n", count(result.distinct)));
        }
        Some(by) => out.push_str(&format!(", but none had a {by}.\n")),
        None => out.push_str(".\n"),
    }
    let width = result.groups.iter().map(|g| count(g.count as usize).len()).max().unwrap_or(1);
    let sum_width = result.groups.iter().filter_map(|g| g.sum).map(|s| amount(s).len()).max().unwrap_or(0);
    for g in &result.groups {
        out.push_str(&format!("{:>width$}  ", count(g.count as usize)));
        if sum_width > 0 {
            out.push_str(&format!("{:>sum_width$}  ", g.sum.map(amount).unwrap_or_default()));
        }
        out.push_str(&g.key);
        if !result.chronological
            && let Some(example) = &g.example
        {
            out.push_str(&format!("  — e.g. {example}"));
        }
        out.push('\n');
    }
    let shown = result.groups.len();
    if shown < result.distinct {
        let rest = result.distinct - shown;
        out.push_str(&if result.chronological {
            format!("… {rest} earlier not shown (they're in the total); narrow the dates to see them.\n")
        } else {
            format!("… {rest} more not shown (they're in the total).\n")
        });
    }
    if result.by.is_some() && result.without > 0 {
        out.push_str(&format!(
            "{} {what}{} had no {}.\n",
            count(result.without as usize),
            plural(result.without as usize),
            result.by.as_deref().unwrap_or_default()
        ));
    }
    if !result.not_counted.is_empty() {
        let list: Vec<String> = result.not_counted.iter().map(ToString::to_string).collect();
        out.push_str(&format!(
            "Not counted in full, as they're read live or have documents not read yet: {}. Search them with grep.\n",
            list.join(", ")
        ));
    }
    out
}

/// 1234567 → "1,234,567".
fn count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn amount(x: f64) -> String {
    let whole = x.trunc().abs() as usize;
    let cents = ((x.abs() - x.abs().trunc()) * 100.0).round() as usize;
    let (whole, cents) = if cents == 100 { (whole + 1, 0) } else { (whole, cents) };
    format!("{}{}.{cents:02}", if x < 0.0 { "-" } else { "" }, count(whole))
}

pub fn cat(result: &CatResult, numbered: bool) -> String {
    let mut out = String::new();
    if result.lines.is_empty() {
        out.push_str(&format!("{} has no text at line {}.\n", result.path, result.start_line));
    }
    for (i, line) in result.lines.iter().enumerate() {
        if numbered {
            out.push_str(&format!("{:>5}  {}\n", result.start_line + i, line));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    if result.truncated {
        let next = result.start_line + result.lines.len();
        out.push_str(&format!(
            "… lines {}–{} of {} not shown; read on with offset {next}.\n",
            next, result.total_lines, result.total_lines
        ));
    }
    out
}

pub fn stat(s: &Stat) -> String {
    let mut out = format!("{}\n", s.path);
    let mut row = |label: &str, value: String| out.push_str(&format!("  {label:<9} {value}\n"));
    row("kind", format!("{:?}", s.kind).to_lowercase());
    if let Some(vault) = &s.vault {
        row("vault", vault.clone());
    }
    if let Some(service) = &s.service {
        row("service", service.clone());
    }
    if let Some(account) = &s.account {
        row("account", account.clone());
    }
    if let Some(size) = s.size {
        row("size", bytes(size));
    }
    if let Some(items) = s.items {
        row("items", items.to_string());
    }
    if let Some(m) = &s.modified {
        row("modified", m.clone());
    }
    if let Some(t) = &s.file_type {
        row("type", t.clone());
    }
    if let Some(text) = s.text {
        row("text", format!("{text:?}").to_lowercase());
    }
    for (key, value) in &s.headers {
        let value = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
        row(key, value);
    }
    out
}

pub fn original(o: &Original) -> String {
    format!(
        "{}\n  type      {}\n  size      {}\n  file      {}\n  link      {}\n",
        o.path,
        o.file_type,
        bytes(o.size),
        o.local_path.display(),
        o.file_uri
    )
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::GrepMatch;

    #[test]
    fn a_search_that_left_documents_unread_says_so_even_with_no_matches() {
        let result = GrepResult {
            matches: Vec::new(),
            files: Vec::new(),
            files_searched: 40,
            files_matched: 0,
            lines_matched: 0,
            truncated: false,
            unread: 3,
        };
        let text = grep(&result);
        assert!(
            text.starts_with("No matches") && text.contains("3 documents in linked folders not read yet"),
            "{text}"
        );
    }

    #[test]
    fn sizes_read_like_the_app() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(412_000), "412 KB");
        assert_eq!(bytes(2_400_000), "2.4 MB");
        assert_eq!(bytes(18_400_000_000), "18.4 GB");
    }

    #[test]
    fn big_numbers_and_amounts_read_easily() {
        assert_eq!(count(1_234_567), "1,234,567");
        assert_eq!(count(999), "999");
        assert_eq!(amount(1234.5), "1,234.50");
        assert_eq!(amount(-0.999), "-1.00");
    }

    #[test]
    fn grep_output_groups_lines_under_each_file() {
        let p = |s: &str| VPath::parse(s).expect("path");
        let result = GrepResult {
            matches: vec![
                GrepMatch { path: p("/a.md"), line: 3, text: "seed round".into(), context: false },
                GrepMatch { path: p("/a.md"), line: 9, text: "seed investors".into(), context: false },
                GrepMatch { path: p("/b.md"), line: 1, text: "seed".into(), context: false },
            ],
            files: Vec::new(),
            files_searched: 5,
            files_matched: 2,
            lines_matched: 3,
            truncated: false,
            unread: 0,
        };
        assert_eq!(
            grep(&result),
            "/a.md\n3: seed round\n9: seed investors\n\n/b.md\n1: seed\n\n3 matches in 2 files (searched 5)."
        );
    }
}
