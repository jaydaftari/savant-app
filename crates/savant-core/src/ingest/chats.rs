//! Chat history exported from ChatGPT (Settings → Data controls → Export data) and Claude
//! (Settings → Privacy → Export data), read however it arrived: the downloaded `.zip`, the folder
//! it unzipped to, the files of a multi-part download together in one folder, or a single file.
//! Each conversation becomes one file, filed by the day it started:
//!
//! ```text
//! /personal/chatgpt/alex@gmail.com/2026/05/16 Startup notes.md
//! ```
//!
//! Both are written the same way as Grok's and DeepSeek's conversations
//! (`grok::file_conversation`): a conversation keeps its file when a newer export updates it (even
//! one that names the account differently), and importing the same export again changes nothing.

pub mod chatgpt;
pub mod claude;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::connectors::{Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{link, one_line};
use crate::ingest::grok::{Conversation, file_conversation};
use crate::ingest::{Report, source_folder};
use crate::state::SourceState;
use crate::{Drive, Error, Result, VPath};

/// Files every conversation that has something in it where `places` says (where it was filed
/// before, or under the account of the export it came from), remembering where each went. One
/// that can't be written is skipped with a warning; a drive that was locked stops it.
pub(crate) fn file_all(
    drive: &Drive,
    places: &Places,
    connector: &Connector,
    conversations: Vec<(Conversation, Option<String>)>,
    report: &mut Report,
) -> Result<()> {
    let mut accounts: BTreeMap<(VPath, String), Vec<Conversation>> = BTreeMap::new();
    for (conversation, email) in conversations {
        if !conversation.messages.is_empty() {
            let place = places.of(Some(&conversation.id), email.as_deref(), connector.id);
            accounts.entry(place).or_default().push(conversation);
        }
    }
    for ((base, key), list) in accounts {
        let mut state = SourceState::load(drive, &key)?;
        for conversation in &list {
            match file_conversation(drive, &base, connector.name, conversation, &mut state, &key, report) {
                Err(Error::Closed) => return Err(Error::Closed),
                Err(e) => report.warnings.push(format!("{:?}: {e}", conversation.title)),
                Ok(()) => {}
            }
        }
        state.save(drive, &key)?;
    }
    Ok(())
}

/// One conversation per id, with what came with it (the account of its export). The same
/// conversation can be in two files (an older export next to a newer one in the folder you
/// picked): the copy updated last is kept, so importing again picks the same one and changes
/// nothing.
pub(crate) fn newest_copies<T>(conversations: Vec<(Conversation, T)>) -> Vec<(Conversation, T)> {
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut kept: Vec<(Conversation, T)> = Vec::new();
    for copy in conversations {
        match index.get(&copy.0.id) {
            Some(&i) => {
                if copy.0.updated > kept[i].0.updated {
                    kept[i] = copy;
                }
            }
            None => {
                index.insert(copy.0.id.clone(), kept.len());
                kept.push(copy);
            }
        }
    }
    kept
}

/// The accounts an export's account files (`user.json`, `users.json`) name, and the folder each
/// file is in, so what's in a zip or folder is filed under that export's account, even with two
/// accounts' exports in the folder you picked.
pub(crate) struct AccountFiles(Vec<AccountFile>);

/// An account as an account file lists it: (id, email).
pub(crate) type Account = (Option<String>, String);

struct AccountFile {
    /// The folder it's in (`personal.zip`), or "" at the top of the export.
    folder: String,
    /// When it's in one of the zips of a 2026 Claude download (`work/light_metadata-000.zip`), the
    /// folder those zips are in (`work`): it's the account of the zips next to it too.
    download: Option<String>,
    /// Each account it lists.
    users: Vec<Account>,
}

impl AccountFile {
    /// How near it is to a file in the export (`name`) when it's the account file of the export
    /// that file came in (in its folder, one above, or a zip of the same download): the longer
    /// the folder they share, the nearer.
    fn reach(&self, name: &str) -> Option<usize> {
        if self.folder.is_empty() || name.strip_prefix(self.folder.as_str()).is_some_and(|rest| rest.starts_with('/')) {
            return Some(self.folder.len());
        }
        self.download.as_deref().filter(|d| download_folder(name) == Some(d)).map(str::len)
    }

    /// The account with this id, when it lists it.
    fn listing(&self, id: &str) -> Option<&Account> {
        self.users.iter().find(|u| u.0.as_deref() == Some(id))
    }
}

/// The zips of a 2026 Claude download, side by side in one folder (or the folders they unzipped to).
const DOWNLOAD_PARTS: &[&str] = &["conversations-", "projects-", "memories-", "light_metadata-"];

/// The folder a 2026 Claude download's zips are in, for a file in one of them: `work` for
/// `work/memories-000.zip/memories/m-2.json`.
fn download_folder(name: &str) -> Option<&str> {
    let folders = archive::parent(name);
    let mut start = 0;
    for part in folders.split('/') {
        let zip =
            |prefix: &&str| numbered_part(part, prefix, ".zip").or_else(|| numbered_part(part, prefix, "")).is_some();
        if DOWNLOAD_PARTS.iter().any(zip) {
            return Some(folders[..start].strip_suffix('/').unwrap_or_default());
        }
        start += part.len() + 1;
    }
    None
}

impl AccountFiles {
    /// Every file called `file_name` (lowercase) in the export, read with `users`.
    pub fn read(export: &Archive, file_name: &str, users: impl Fn(&Value) -> Vec<Account>) -> Self {
        let files = export
            .matching(|n| archive::file_name(n) == file_name)
            .into_iter()
            .filter_map(|name| {
                let json = export.read_json(name).ok()?;
                Some(AccountFile {
                    folder: archive::parent(name).to_owned(),
                    download: download_folder(name).map(str::to_owned),
                    users: users(&json),
                })
            })
            .collect();
        Self(files)
    }

    /// The email of the account a file in the export (`name`) belongs to (see `account`).
    pub fn email(&self, name: &str, id: Option<&str>) -> Option<String> {
        self.account(name, id).map(|u| u.1.clone())
    }

    /// The account a file in the export (`name`) belongs to: the account `id` it names, wherever
    /// that's listed (the nearest listing first); else the first account of the account file
    /// nearest to it (see `AccountFile::reach`); else the only account the export names, unless
    /// `id` names another (its id isn't listed, so an account whose id is known isn't it). None
    /// when the export doesn't say.
    pub fn account(&self, name: &str, id: Option<&str>) -> Option<&Account> {
        let mut near: Vec<(usize, &AccountFile)> = self.0.iter().filter_map(|f| Some((f.reach(name)?, f))).collect();
        near.sort_by_key(|(reach, _)| std::cmp::Reverse(*reach));
        near.iter()
            .map(|(_, f)| *f)
            .chain(&self.0)
            .find_map(|f| f.listing(id?))
            .or_else(|| near.first().and_then(|(_, f)| f.users.first()))
            .or_else(|| {
                let firsts: Vec<&Account> = self.0.iter().filter_map(|f| f.users.first()).collect();
                let first = *firsts.first()?;
                let known = firsts.iter().any(|u| u.0.is_some());
                (firsts.iter().all(|u| u.1 == first.1) && !(id.is_some() && known)).then_some(first)
            })
    }
}

/// Where an import files things. What was filed before (in any account's folder of the service
/// in this vault) keeps its file and is updated in place, whatever account the files picked this
/// time name: a part picked without `user.json`, then the whole .zip, files nothing twice. Ids
/// are the services' own UUIDs (a memory's names its account too), so one id is one
/// conversation, project or memory.
pub(crate) struct Places {
    vault: String,
    /// Each id filed before: the account folder it's in and the key of the state that has it.
    filed: HashMap<String, (VPath, String)>,
    /// The account new things from an export go under, and its folder, by the email the export
    /// names (None when it doesn't).
    accounts: HashMap<Option<String>, (String, VPath)>,
    fallback: (String, VPath),
}

impl Places {
    /// Given (id, email of its export) for each conversation in the import, and the email alone
    /// for anything else. An export's new things go under the account typed in; else where its
    /// conversations filed before are, when that's one account; else the account it names; else
    /// the one earlier imports used, when they used just one; else "me". (Only conversations are
    /// followed: a project can be shared with another account.)
    pub fn new<'a>(
        drive: &Drive,
        target: &Target<'_>,
        connector: &Connector,
        items: impl IntoIterator<Item = (Option<&'a str>, Option<&'a str>)>,
    ) -> Result<Self> {
        let filed = filed_before(drive, target.vault, connector)?;
        let mut before: BTreeMap<Option<String>, BTreeSet<&VPath>> = BTreeMap::new();
        for (id, email) in items {
            let folders = before.entry(email.map(str::to_owned)).or_default();
            if let Some((folder, _)) = id.and_then(|id| filed.get(id)) {
                folders.insert(folder);
            }
        }
        let mut used = filed.values().map(|(folder, _)| folder);
        let only = used.next().filter(|first| used.all(|f| f == *first)).and_then(VPath::name).map(str::to_owned);
        let folder = |account: String| -> Result<(String, VPath)> {
            let base = source_folder(drive, target.vault, connector.service, &account)?;
            Ok((account, base))
        };
        let mut accounts = HashMap::new();
        for (email, folders) in before {
            let earlier = folders.first().filter(|_| folders.len() == 1).and_then(|f| f.name()).map(str::to_owned);
            let account = target.account(earlier.or_else(|| email.clone()).or_else(|| only.clone()));
            accounts.insert(email, folder(account)?);
        }
        let fallback = folder(target.account(only))?;
        Ok(Self { vault: target.vault.to_owned(), filed, accounts, fallback })
    }

    /// Where something goes, as (account folder, state key): where it was filed before (by `id`),
    /// or else under the account of the export it came from (`email`), in the state `kind` starts
    /// the key of ("chatgpt", "claude projects", "claude memories").
    pub fn of(&self, id: Option<&str>, email: Option<&str>, kind: &str) -> (VPath, String) {
        if let Some(found) = id.and_then(|id| self.filed.get(id)) {
            return found.clone();
        }
        let (account, base) = self.accounts.get(&email.map(str::to_owned)).unwrap_or(&self.fallback);
        (base.clone(), format!("{kind} {} {account}", self.vault))
    }

    /// Whether something with this id was filed before.
    pub fn knows(&self, id: &str) -> bool {
        self.filed.contains_key(id)
    }
}

/// Every id earlier imports of `connector` filed under `/<vault>/<service>/`, whichever account's
/// folder it's in, with the key of the state that has it. Its states are keyed `<id> …`
/// (`claude projects personal alex@gmail.com`).
fn filed_before(drive: &Drive, vault: &str, connector: &Connector) -> Result<HashMap<String, (VPath, String)>> {
    let folder = VPath::root().join(vault)?.join(connector.service)?;
    let prefix = format!("{} ", connector.id);
    let mut keys = BTreeSet::new();
    for entry in fs::read_dir(drive.state_dir()).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // `<key>.json`, or only `<key>.journal` when an import stopped before saving.
        if let Some(key) = name.strip_suffix(".json").or_else(|| name.strip_suffix(".journal"))
            && key.starts_with(&prefix)
        {
            keys.insert(key.to_owned());
        }
    }
    let mut filed = HashMap::new();
    for key in keys {
        // A state that can't be read can't say where anything is.
        let Ok(state) = SourceState::load(drive, &key) else { continue };
        for (id, item) in state.items {
            let Ok(path) = VPath::parse(&item.path) else { continue };
            if path.starts_with(&folder)
                && let Some(account) = path.parts().get(folder.parts().len())
            {
                filed.insert(id, (folder.join(account)?, key.clone()));
            }
        }
    }
    Ok(filed)
}

/// A message in a conversation tree, before the branch you were on is picked.
pub(crate) struct Node<'a> {
    pub id: Option<&'a str>,
    pub parent: Option<&'a str>,
    pub at: Option<DateTime<Utc>>,
}

/// The conversation as you last left it, as indices into `nodes`. Each message names the one it
/// follows, so edits and retries make branches: follow the newest leaf (ties go to the one later
/// in the export) back to the start. Without those links the messages are simply in order. When
/// `nodes` are in the order they were said (`in_order`, as Claude's are), a message that names
/// none follows the one before it: older exports only link the later messages.
pub(crate) fn newest_branch(nodes: &[Node<'_>], in_order: bool) -> Vec<usize> {
    let index: HashMap<&str, usize> = nodes.iter().enumerate().filter_map(|(i, n)| n.id.map(|id| (id, i))).collect();
    let parents: HashSet<&str> = nodes.iter().filter_map(|n| n.parent).filter(|p| index.contains_key(p)).collect();
    if parents.is_empty() {
        return (0..nodes.len()).collect();
    }
    let unlinked = |i: usize| in_order && i > 0 && nodes[i].parent.is_none();
    let leaf = nodes
        .iter()
        .enumerate()
        .filter(|(i, n)| n.id.is_none_or(|id| !parents.contains(id)) && !(i + 1 < nodes.len() && unlinked(i + 1)))
        .max_by_key(|(i, n)| (n.at, *i))
        .map(|(i, _)| i);
    let mut seen = vec![false; nodes.len()];
    let mut chain = Vec::new();
    let mut next = leaf;
    while let Some(i) = next {
        if seen[i] {
            break; // a malformed export with a cycle
        }
        seen[i] = true;
        chain.push(i);
        next = if unlinked(i) { Some(i - 1) } else { nodes[i].parent.and_then(|p| index.get(p)).copied() };
    }
    chain.reverse();
    chain
}

/// Text as a fenced code block, with a fence longer than any run of backticks inside it.
pub(crate) fn fenced(language: &str, text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{}\n{}\n{fence}", one_line(language), text.trim_matches('\n').trim_end())
}

/// The language to show code in, from a file name, a language name or a MIME-like type.
pub(crate) fn language_of(hint: &str) -> &'static str {
    let hint = hint.trim().to_ascii_lowercase();
    let ext = hint.rsplit(['.', '/']).next().unwrap_or_default();
    match ext {
        "py" | "python" => "python",
        "js" | "javascript" | "mjs" => "javascript",
        "ts" | "typescript" => "typescript",
        "jsx" | "react" => "jsx",
        "tsx" => "tsx",
        "html" | "htm" => "html",
        "css" => "css",
        "svg" | "svg+xml" => "svg",
        "md" | "markdown" | "document" => "markdown",
        "json" => "json",
        "rs" | "rust" => "rust",
        "sh" | "bash" => "bash",
        "sql" => "sql",
        "mermaid" => "mermaid",
        _ => "",
    }
}

/// Web pages a reply cited, without repeats, as (title, address).
#[derive(Default)]
pub(crate) struct Sources(Vec<(String, String)>);

impl Sources {
    pub fn add(&mut self, title: &str, url: &str) {
        let url = clean_url(url);
        if url.is_empty() {
            return;
        }
        let title = one_line(title);
        match self.0.iter_mut().find(|(_, u)| *u == url) {
            Some(existing) => {
                if existing.0.is_empty() {
                    existing.0 = title;
                }
            }
            None => self.0.push((title, url)),
        }
    }

    pub fn extend(&mut self, other: Sources) {
        for (title, url) in other.0 {
            self.add(&title, &url);
        }
    }

    /// Gives untitled pages the title another part of the reply knew them by.
    pub fn name_from(&mut self, titles: &HashMap<String, String>) {
        for (title, url) in &mut self.0 {
            if title.is_empty()
                && let Some(t) = titles.get(url.as_str())
            {
                *title = one_line(t);
            }
        }
    }

    /// "Sources:" and a numbered list of links, after a reply that cited the web.
    pub fn render(&self) -> Option<String> {
        if self.0.is_empty() {
            return None;
        }
        let list: Vec<String> = self
            .0
            .iter()
            .enumerate()
            .map(|(i, (title, url))| format!("{}. {}", i + 1, link(if title.is_empty() { url } else { title }, url)))
            .collect();
        Some(format!("Sources:\n\n{}", list.join("\n")))
    }
}

/// A web address without the tracking ChatGPT adds (`?utm_source=chatgpt.com`).
pub(crate) fn clean_url(url: &str) -> String {
    let url = url.trim();
    let Some((base, query)) = url.split_once('?') else { return url.to_owned() };
    let (query, fragment) = query.split_once('#').map_or((query, None), |(q, f)| (q, Some(f)));
    let kept: Vec<&str> = query.split('&').filter(|p| !p.is_empty() && !p.starts_with("utm_source=")).collect();
    let mut out = base.to_owned();
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(f) = fragment {
        out.push('#');
        out.push_str(f);
    }
    out
}

/// "[attached: a.pdf, b.png]" for files whose contents aren't in the export, leaving out blank names.
pub(crate) fn attached_line(names: &[String]) -> Option<String> {
    let names: Vec<String> = names.iter().map(|n| one_line(n)).filter(|n| !n.is_empty()).collect();
    (!names.is_empty()).then(|| format!("[attached: {}]", names.join(", ")))
}

/// Text that came with a message (a pasted note, a PDF's text) folded away under its name and
/// quoted, so it reads apart from the message and is still found by search.
pub(crate) fn folded(label: &str, text: &str) -> String {
    let label = one_line(label).replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let quoted: Vec<String> =
        text.trim().lines().map(|l| if l.trim().is_empty() { ">".to_owned() } else { format!("> {l}") }).collect();
    format!("<details>\n<summary>{label}</summary>\n\n{}\n\n</details>", quoted.join("\n"))
}

/// The pieces of a message, joined by blank lines, leaving out empty ones.
pub(crate) fn join_pieces(pieces: &[String]) -> String {
    pieces.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// NNN when the file is called `<prefix>NNN<suffix>` (`conversations-003.json`).
pub(crate) fn numbered_part(name: &str, prefix: &str, suffix: &str) -> Option<u32> {
    let file = archive::file_name(name).to_ascii_lowercase();
    let digits = file.strip_prefix(prefix)?.strip_suffix(suffix)?;
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Whether a file called `file_name` (e.g. `conversations-001.zip`) is in the export: as itself,
/// or as the folder it was unzipped to.
pub(crate) fn has_part(export: &Archive, file_name: &str) -> bool {
    let want = file_name.trim().to_lowercase();
    let stem = want.strip_suffix(".zip").unwrap_or(&want).to_owned();
    export.names().any(|n| n.split('/').map(str::to_lowercase).any(|part| part == want || part == stem))
}

/// "a, b and c" for a few names, or "a, b, c, d and 2 more".
pub(crate) fn name_list(names: &[String]) -> String {
    first_names(names, names.len())
}

/// Like `name_list`, given only the first few of `total` names.
pub(crate) fn first_names(first: &[String], total: usize) -> String {
    let shown = &first[..first.len().min(4)];
    match shown.len() {
        0 => String::new(),
        n if n < total => format!("{} and {} more", shown.join(", "), total - n),
        1 => shown[0].clone(),
        n => format!("{} and {}", shown[..n - 1].join(", "), shown[n - 1]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_keeps_its_backticks_inside_a_longer_fence() {
        assert_eq!(fenced("python", "print(1)\n"), "```python\nprint(1)\n```");
        assert_eq!(fenced("markdown", "```js\nx\n```"), "````markdown\n```js\nx\n```\n````");
    }

    #[test]
    fn chatgpt_tracking_is_dropped_from_links() {
        assert_eq!(clean_url("https://a.com/x?utm_source=chatgpt.com"), "https://a.com/x");
        assert_eq!(clean_url("https://a.com/x?id=1&utm_source=chatgpt.com#top"), "https://a.com/x?id=1#top");
        let mut sources = Sources::default();
        sources.add("", "https://a.com/x?utm_source=chatgpt.com");
        sources.add("A page", "https://a.com/x");
        assert_eq!(sources.render().as_deref(), Some("Sources:\n\n1. [A page](https://a.com/x)"));
    }

    #[test]
    fn the_newest_retry_is_the_branch_kept() {
        let at = |s: i64| DateTime::from_timestamp(s, 0);
        let nodes = [
            Node { id: Some("q"), parent: Some("root-not-in-export"), at: at(10) },
            Node { id: Some("a1"), parent: Some("q"), at: at(20) },
            Node { id: Some("a2"), parent: Some("q"), at: at(30) },
        ];
        assert_eq!(newest_branch(&nodes, false), [0, 2]);
        let flat = [Node { id: Some("x"), parent: None, at: None }, Node { id: None, parent: None, at: None }];
        assert_eq!(newest_branch(&flat, false), [0, 1]);
    }

    #[test]
    fn messages_without_links_follow_the_one_before_when_in_order() {
        let nodes = [
            Node { id: Some("a"), parent: None, at: None },
            Node { id: Some("b"), parent: None, at: None },
            Node { id: Some("c"), parent: Some("b"), at: None },
            Node { id: Some("d"), parent: Some("c"), at: None },
        ];
        assert_eq!(newest_branch(&nodes, true), [0, 1, 2, 3]);
        // A mapping (ChatGPT's) isn't in order: its root names nothing and starts the branch.
        assert_eq!(newest_branch(&nodes, false), [1, 2, 3]);
    }

    #[test]
    fn pasted_text_is_folded_and_quoted() {
        assert_eq!(
            folded("Attached: <deck>.pdf", "Line one\n\nLine two"),
            "<details>\n<summary>Attached: &lt;deck&gt;.pdf</summary>\n\n> Line one\n>\n> Line two\n\n</details>"
        );
        assert_eq!(attached_line(&[" ".into(), "deck.pdf".into()]).as_deref(), Some("[attached: deck.pdf]"));
        assert_eq!(attached_line(&[String::new()]), None);
    }

    #[test]
    fn parts_are_numbered_files() {
        assert_eq!(numbered_part("x/conversations-003.json", "conversations-", ".json"), Some(3));
        assert_eq!(numbered_part("conversations.json", "conversations-", ".json"), None);
        assert_eq!(numbered_part("conversations-abc.json", "conversations-", ".json"), None);
        assert_eq!(name_list(&["a".into(), "b".into(), "c".into()]), "a, b and c");
        assert_eq!(name_list(&(0..6).map(|i| i.to_string()).collect::<Vec<_>>()), "0, 1, 2, 3 and 2 more");
        assert_eq!(first_names(&["a".into(), "b".into()], 20), "a, b and 18 more");
    }
}
