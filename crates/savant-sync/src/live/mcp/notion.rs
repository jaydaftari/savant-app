//! A Notion workspace, read live: pages are found with `notion-search` and read with
//! `notion-fetch`. Every page is a file at the account's top, `<title> <page id>.md`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use savant_core::Error;
use savant_core::live::{LiveDoc, LiveEntry, LiveHit, LiveQuery, LiveSource};
use serde_json::{Value, json};

use super::client::{Mcp, Tool};
use super::{ABOUT, call, pick, queries, shorten, text_at, tools};

const ABOUT_TEXT: &str = "\
# Your Notion workspace, read live

Nothing of Notion is copied to this computer: Savant asks Notion every time.

- grep finds pages: it asks Notion's search, then shows the lines of each page that match.
- ls shows the pages found or read lately (Notion can't list everything at once).
- cat reads a page as Markdown. Each file name ends with the page's id.
";

/// Pages remembered at most, for `ls`.
const REMEMBER: usize = 500;

/// A page seen in a search or a read.
#[derive(Debug, Clone, Default)]
struct Page {
    url: Option<String>,
    modified: Option<String>,
}

pub(crate) struct NotionSource {
    account: String,
    mcp: Arc<Mcp>,
    /// File name → what's known of the page.
    seen: Mutex<BTreeMap<String, Page>>,
}

impl NotionSource {
    pub(crate) fn new(account: String, mcp: Arc<Mcp>) -> Self {
        Self { account, mcp, seen: Mutex::new(BTreeMap::new()) }
    }

    fn remember(&self, name: &str, page: Page) {
        if let Ok(mut seen) = self.seen.lock() {
            if seen.len() >= REMEMBER && !seen.contains_key(name) {
                return;
            }
            let known = seen.entry(name.to_owned()).or_default();
            if page.url.is_some() {
                known.url = page.url;
            }
            if page.modified.is_some() {
                known.modified = page.modified;
            }
        }
    }

    fn known(&self, name: &str) -> Page {
        self.seen.lock().ok().and_then(|s| s.get(name).cloned()).unwrap_or_default()
    }
}

impl LiveSource for NotionSource {
    fn cache_lists(&self) -> bool {
        false
    }

    fn name(&self) -> String {
        format!("notion {}", self.account)
    }

    fn list(&self, rel: &[String]) -> savant_core::Result<Vec<LiveEntry>> {
        match rel {
            [] => {
                let mut out = vec![LiveEntry::file(ABOUT, Some(ABOUT_TEXT.len() as u64), None)];
                if let Ok(seen) = self.seen.lock() {
                    out.extend(
                        seen.iter().map(|(name, page)| LiveEntry::file(name.clone(), None, page.modified.clone())),
                    );
                }
                Ok(out)
            }
            [name] if name == ABOUT || page_id_of(name).is_some() => Err(Error::NotAFolder(rel.join("/"))),
            _ => Err(Error::NotFound(rel.join("/"))),
        }
    }

    fn stat(&self, rel: &[String]) -> savant_core::Result<LiveEntry> {
        match rel {
            [] => Ok(LiveEntry::folder("")),
            [name] if name == ABOUT => Ok(LiveEntry::file(ABOUT, Some(ABOUT_TEXT.len() as u64), None)),
            [name] if page_id_of(name).is_some() => Ok(LiveEntry::file(name.clone(), None, self.known(name).modified)),
            _ => Err(Error::NotFound(rel.join("/"))),
        }
    }

    fn read(&self, rel: &[String]) -> savant_core::Result<LiveDoc> {
        let [name] = rel else { return Err(Error::NotFound(rel.join("/"))) };
        if name == ABOUT {
            return Ok(LiveDoc { text: ABOUT_TEXT.to_owned(), ..Default::default() });
        }
        let id = page_id_of(name).ok_or_else(|| Error::NotFound(rel.join("/")))?;
        let answer = call(&self.mcp, "notion-fetch", json!({ "id": id }))?;
        let page = answer.json().filter(Value::is_object);
        let (title, body, url, modified) = match &page {
            Some(p) => (
                text_at(p, &["title"]).map(str::to_owned),
                text_at(p, &["text", "content", "markdown"]).map(str::to_owned).unwrap_or_else(|| answer.text.clone()),
                text_at(p, &["url"]).map(str::to_owned),
                text_at(p, &["page_last_edited_at", "last_edited_time", "timestamp"]).map(str::to_owned),
            ),
            None => (None, answer.text.clone(), None, None),
        };
        let text = match &title {
            Some(title) if !body.trim_start().starts_with('#') => format!("# {title}\n\n{body}"),
            _ => body,
        };
        let url = url.or_else(|| self.known(name).url).unwrap_or_else(|| format!("https://www.notion.so/{id}"));
        self.remember(name, Page { url: Some(url.clone()), modified: modified.clone() });
        let mut headers = BTreeMap::new();
        if let Some(title) = title {
            headers.insert("title".to_owned(), Value::String(title));
        }
        Ok(LiveDoc {
            size: Some(text.len() as u64),
            text,
            headers,
            modified,
            file_type: Some("text/markdown".into()),
            link: Some(url),
        })
    }

    fn search(&self, query: &LiveQuery) -> savant_core::Result<Vec<LiveHit>> {
        // Every page is at the top: there's nothing to search below it.
        if !query.within.is_empty() {
            return Ok(Vec::new());
        }
        let tools = tools(&self.mcp)?;
        let search = pick(&tools, &["notion-search"], |n| n.contains("search") && !n.contains("ai-search"))
            .map_or("notion-search", |t| t.name.as_str())
            .to_owned();
        let size_argument = tools
            .iter()
            .find(|t| t.name == search)
            .and_then(|t: &Tool| ["limit", "page_size"].into_iter().find(|a| t.arguments.iter().any(|x| x == a)));
        let mut hits: Vec<LiveHit> = Vec::new();
        for text in queries(&query.terms, false) {
            let mut arguments = json!({ "query": text });
            if let Some(size) = size_argument {
                arguments[size] = json!(query.limit.clamp(1, 50));
            }
            let answer = call(&self.mcp, &search, arguments)?;
            for found in found_pages(&answer.json().unwrap_or(Value::Null)) {
                let name = page_file(&found.title, &found.id);
                if hits.len() >= query.limit || hits.iter().any(|h| h.rel[0] == name) {
                    continue;
                }
                self.remember(&name, Page { url: found.url, modified: found.modified });
                hits.push(LiveHit { rel: vec![name], text: None });
            }
        }
        Ok(hits)
    }
}

/// The account's name: the Notion user's email (or name), else what the sign-in said.
pub(super) async fn account(mcp: &Mcp, tools: &[Tool], answer: &Value) -> String {
    if tools.iter().any(|t| t.name == "notion-get-users")
        && let Ok(found) = mcp.call("notion-get-users", json!({ "user_id": "self" })).await
        && let Some((name, email)) = found.json().as_ref().and_then(person)
    {
        return email.map_or(name, |e| e.to_lowercase());
    }
    text_at(answer, &["workspace_name", "email_domain", "workspace_id"]).unwrap_or("Notion").to_owned()
}

/// The first person in an answer: their name and email.
fn person(value: &Value) -> Option<(String, Option<String>)> {
    match value {
        Value::Object(map) => {
            let email = text_at(value, &["email"]).map(str::to_owned);
            let name = text_at(value, &["name"]).map(str::to_owned);
            if email.is_some() || (name.is_some() && map.get("type").and_then(Value::as_str) == Some("person")) {
                let name = name.or_else(|| email.clone()).unwrap_or_default();
                return Some((name, email));
            }
            map.values().find_map(person)
        }
        Value::Array(items) => items.iter().find_map(person),
        _ => None,
    }
}

/// A page a search found.
#[derive(Debug, Clone, PartialEq)]
struct Found {
    id: String,
    title: String,
    url: Option<String>,
    modified: Option<String>,
}

/// The pages in a search answer (`{"results": [{"id", "title", "url", "timestamp"…}]}`).
fn found_pages(answer: &Value) -> Vec<Found> {
    let results = answer.get("results").or_else(|| answer.get("pages")).unwrap_or(answer);
    let Some(results) = results.as_array() else { return Vec::new() };
    results
        .iter()
        .filter(|r| r.get("object").and_then(Value::as_str) != Some("user"))
        .filter_map(|r| {
            let url = text_at(r, &["url"]).map(str::to_owned);
            let id = text_at(r, &["id"]).and_then(page_id).or_else(|| url.as_deref().and_then(page_id))?;
            Some(Found {
                id,
                title: text_at(r, &["title"]).unwrap_or("Untitled").to_owned(),
                url,
                modified: text_at(r, &["timestamp", "last_edited_time", "page_last_edited_at"]).map(str::to_owned),
            })
        })
        .collect()
}

/// A Notion id (32 hex digits, without dashes) in an id or a page's address.
fn page_id(text: &str) -> Option<String> {
    let plain: String = text.chars().filter(|c| *c != '-').collect();
    plain
        .split(|c: char| !c.is_ascii_hexdigit())
        .rfind(|run| run.len() >= 32)
        .map(|run| run[run.len() - 32..].to_ascii_lowercase())
}

/// The file a page shows up as: `<title> <id>.md`.
fn page_file(title: &str, id: &str) -> String {
    let title = if title.trim().is_empty() { "Untitled" } else { title.trim() };
    format!("{} {id}.md", shorten(&savant_core::ingest::safe_name(title), 80))
}

/// The page id at the end of a file name.
fn page_id_of(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".md")?;
    let id = stem.rsplit(' ').next()?;
    (id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit())).then(|| id.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_files_carry_the_page_id() {
        let id = "1a2b3c4d5e6f708192a3b4c5d6e7f809";
        assert_eq!(page_id("1a2b3c4d-5e6f-7081-92a3-b4c5d6e7f809"), Some(id.to_owned()));
        assert_eq!(page_id(&format!("https://www.notion.so/acme/Cafe-face-{id}?pvs=4")), Some(id.to_owned()));
        assert_eq!(page_id("not an id"), None);
        let name = page_file("Q3: plans / ideas", id);
        assert_eq!(name, format!("Q3 plans ideas {id}.md"));
        assert_eq!(page_id_of(&name), Some(id.to_owned()));
        assert_eq!(page_file("  ", id), format!("Untitled {id}.md"));
        assert_eq!(page_id_of("Notes.md"), None);
    }

    #[test]
    fn search_answers_become_pages() {
        let answer = json!({ "type": "workspace_search", "results": [
            { "id": "1a2b3c4d-5e6f-7081-92a3-b4c5d6e7f809", "title": "Plan", "url": "https://www.notion.so/x", "timestamp": "2026-09-01" },
            { "object": "user", "id": "1a2b3c4d5e6f708192a3b4c5d6e7f800", "name": "Alex" },
            { "title": "From the address", "url": "https://www.notion.so/From-the-address-00000000000000000000000000000abc" },
        ]});
        let pages = found_pages(&answer);
        assert_eq!(pages.len(), 2);
        assert_eq!((pages[0].title.as_str(), pages[0].modified.as_deref()), ("Plan", Some("2026-09-01")));
        assert_eq!(pages[1].id, "00000000000000000000000000000abc");
        assert_eq!(
            person(&json!({ "results": [{ "type": "person", "name": "Alex", "email": "Alex@Acme.com" }] })),
            Some(("Alex".into(), Some("Alex@Acme.com".into())))
        );
    }
}
