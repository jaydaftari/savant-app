//! The code in your GitHub repos, read live and searched with GitHub's code search (it's never
//! copied):
//!
//! ```text
//! /work/github/octocat/code/<owner>/<repo>/src/main.rs
//! ```
//!
//! Repos are the ones you own or work on; their files come from the git tree of the default
//! branch (or, in a repo too big for GitHub to give its whole tree at once, folder by folder from
//! the contents API). A search covers the repos of every owner listed here. Code search allows only
//! about ten searches a minute: past that (or when GitHub says to slow down) a search finds nothing
//! here and the rest of the search goes on.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures::StreamExt;
use savant_core::ingest::safe_name;
use savant_core::live::{LiveDoc, LiveEntry, LiveHit, LiveQuery, LiveSource, Mount, Terms};
use savant_core::{Connection, VPath};
use serde_json::Value;

use super::{LiveProvider, block_on, http, live_error};
use crate::github::GitHub;
use crate::secrets::{SecretStore, secret_key};
use crate::{Endpoints, Error};

type LiveResult<T> = savant_core::Result<T>;

/// GitHub's code search allows 10 searches a minute; one is kept spare.
const SEARCHES_PER_MINUTE: usize = 9;
/// Files larger than this are left on GitHub (the contents API gives up past it too).
const MAX_FILE: u64 = 1024 * 1024;
const MAX_REPOS: usize = 1000;
/// Owners a search covers at most (each is a qualifier, and a search can only be so long).
const MAX_OWNERS: usize = 10;
/// How long the repos and their trees are used before GitHub is asked again.
const KEEP_FOR: Duration = Duration::from_secs(5 * 60);

pub(crate) fn mounts(provider: &LiveProvider, connection: &Connection) -> Vec<Mount> {
    if !connection.services.iter().any(|s| s == "code") {
        return Vec::new();
    }
    let at =
        || VPath::root().join(&connection.vault)?.join("github")?.join(&safe_name(&connection.account))?.join("code");
    let Ok(at) = at() else {
        return Vec::new();
    };
    let inner = CodeInner {
        secrets: provider.secrets.clone(),
        endpoints: provider.endpoints.clone(),
        login: connection.account.clone(),
        client: Mutex::default(),
        repos: Mutex::default(),
        trees: Mutex::default(),
        searches: Mutex::default(),
    };
    vec![Mount { at, source: Arc::new(Code(Arc::new(inner))) }]
}

struct Code(Arc<CodeInner>);

struct CodeInner {
    secrets: Arc<dyn SecretStore>,
    endpoints: Endpoints,
    login: String,
    client: Mutex<Option<Arc<GitHub>>>,
    /// The repos, and when they were listed.
    repos: Mutex<Option<(Instant, Arc<Vec<Repo>>)>>,
    /// Each repo's files, by `owner/name`, and when they were listed.
    trees: Mutex<HashMap<String, (Instant, Arc<Tree>)>>,
    /// When the last searches were made, for the per-minute limit.
    searches: Mutex<VecDeque<Instant>>,
}

#[derive(Clone)]
struct Repo {
    owner: String,
    /// The owner is an organization (searched with `org:`, a person with `user:`).
    org: bool,
    name: String,
    branch: String,
}

/// A repo's files and folders, by path in the repo.
#[derive(Default)]
struct Tree {
    folders: HashMap<Vec<String>, Vec<LiveEntry>>,
    files: HashMap<Vec<String>, Option<u64>>,
    /// GitHub gave only part of it (a very big repo): folders are listed one at a time instead.
    truncated: bool,
}

/// What's at a path in a repo.
enum Entry {
    File(Option<u64>),
    Folder,
}

impl LiveSource for Code {
    fn name(&self) -> String {
        format!("github code {}", self.0.login)
    }

    fn list(&self, rel: &[String]) -> LiveResult<Vec<LiveEntry>> {
        let (inner, rel) = (self.0.clone(), rel.to_vec());
        block_on(async move { inner.list(&rel).await })
    }

    fn read(&self, rel: &[String]) -> LiveResult<LiveDoc> {
        let (inner, rel) = (self.0.clone(), rel.to_vec());
        block_on(async move { inner.read(&rel).await })
    }

    fn search(&self, query: &LiveQuery) -> LiveResult<Vec<LiveHit>> {
        let (inner, query) = (self.0.clone(), query.clone());
        block_on(async move { inner.search(&query).await })
    }

    fn stat(&self, rel: &[String]) -> LiveResult<LiveEntry> {
        let (inner, rel) = (self.0.clone(), rel.to_vec());
        block_on(async move { inner.stat(&rel).await })
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn not_found(rel: &[String]) -> savant_core::Error {
    savant_core::Error::NotFound(rel.join("/"))
}

/// A GitHub error for `savant_core`: "not found" stays that, for the path asked about.
fn core_error(e: Error, rel: &[String]) -> savant_core::Error {
    match e {
        Error::Missing(_) => not_found(rel),
        e => live_error(e),
    }
}

impl CodeInner {
    fn client(&self) -> LiveResult<Arc<GitHub>> {
        let mut client = lock(&self.client);
        if let Some(client) = client.as_ref() {
            return Ok(client.clone());
        }
        let token = self.secrets.get(&secret_key("github", &self.login)).map_err(live_error)?;
        let token = token.ok_or_else(|| live_error(Error::Expired("GitHub")))?;
        let fresh = Arc::new(GitHub::new(http(), &self.endpoints.github, token).impatient());
        *client = Some(fresh.clone());
        Ok(fresh)
    }

    async fn list(&self, rel: &[String]) -> LiveResult<Vec<LiveEntry>> {
        let repos = self.repos().await?;
        match rel {
            [] => {
                let mut owners: Vec<&str> = repos.iter().map(|r| r.owner.as_str()).collect();
                owners.sort_unstable();
                owners.dedup();
                Ok(owners.into_iter().map(LiveEntry::folder).collect())
            }
            [owner] => {
                let found: Vec<LiveEntry> = repos
                    .iter()
                    .filter(|r| r.owner.eq_ignore_ascii_case(owner))
                    .map(|r| LiveEntry::folder(r.name.clone()))
                    .collect();
                if found.is_empty() { Err(not_found(rel)) } else { Ok(found) }
            }
            [owner, name, rest @ ..] => {
                let repo = find(&repos, owner, name).ok_or_else(|| not_found(rel))?;
                let tree = self.tree(&repo).await.map_err(|e| core_error(e, rel))?;
                if tree.files.contains_key(rest) {
                    return Err(savant_core::Error::NotAFolder(rel.join("/")));
                }
                if !tree.truncated {
                    return tree.folders.get(rest).cloned().ok_or_else(|| not_found(rel));
                }
                // Only part of the tree is known: the folder as GitHub has it now.
                let client = self.client()?;
                match contents(&client, &repo, rest).await.map_err(|e| core_error(e, rel))? {
                    Value::Array(items) => Ok(items.iter().filter_map(folder_entry).collect()),
                    _ => Err(savant_core::Error::NotAFolder(rel.join("/"))),
                }
            }
        }
    }

    /// One item: an owner or a repo from the list of repos, anything in a repo from what's at
    /// its path (not its folder's listing, which in a big repo is a call of its own).
    async fn stat(&self, rel: &[String]) -> LiveResult<LiveEntry> {
        let Some((last, parent)) = rel.split_last() else {
            return Ok(LiveEntry::folder(""));
        };
        let [owner, name, path @ ..] = rel else {
            let found = self.list(parent).await?.into_iter().find(|e| e.name.eq_ignore_ascii_case(last));
            return found.ok_or_else(|| not_found(rel));
        };
        let repos = self.repos().await?;
        let repo = find(&repos, owner, name).ok_or_else(|| not_found(rel))?;
        if path.is_empty() {
            return Ok(LiveEntry::folder(repo.name));
        }
        let tree = self.tree(&repo).await.map_err(|e| core_error(e, rel))?;
        match self.entry(&repo, &tree, path).await.map_err(|e| core_error(e, rel))? {
            Some(Entry::File(size)) => Ok(LiveEntry::file(last.clone(), size, None)),
            Some(Entry::Folder) => Ok(LiveEntry::folder(last.clone())),
            None => Err(not_found(rel)),
        }
    }

    /// What's at a path in a repo: from its tree, or else (a tree GitHub gave only part of, or one
    /// from before the file was added) from GitHub itself, so any path a search found reads.
    async fn entry(&self, repo: &Repo, tree: &Tree, path: &[String]) -> Result<Option<Entry>, Error> {
        if let Some(size) = tree.files.get(path) {
            return Ok(Some(Entry::File(*size)));
        }
        if tree.folders.contains_key(path) {
            return Ok(Some(Entry::Folder));
        }
        let client = self.client().map_err(|e| Error::Service(e.to_string()))?;
        match contents(&client, repo, path).await {
            Ok(Value::Array(_)) => Ok(Some(Entry::Folder)),
            Ok(found) => Ok(match found.get("type").and_then(Value::as_str) {
                Some("file" | "symlink") => Some(Entry::File(found.get("size").and_then(Value::as_u64))),
                Some("dir") => Some(Entry::Folder),
                _ => None, // a submodule
            }),
            Err(Error::Missing(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn read(&self, rel: &[String]) -> LiveResult<LiveDoc> {
        let [owner, name, path @ ..] = rel else {
            return Err(savant_core::Error::IsAFolder(rel.join("/")));
        };
        let repos = self.repos().await?;
        let repo = find(&repos, owner, name).ok_or_else(|| not_found(rel))?;
        let tree = self.tree(&repo).await.map_err(|e| core_error(e, rel))?;
        let size = match self.entry(&repo, &tree, path).await.map_err(|e| core_error(e, rel))? {
            Some(Entry::File(size)) => size,
            Some(Entry::Folder) => return Err(savant_core::Error::IsAFolder(rel.join("/"))),
            None => return Err(not_found(rel)),
        };
        let client = self.client()?;
        let text = file_text(&client, &repo.owner, &repo.name, path, Some(&repo.branch), size)
            .await
            .map_err(|e| core_error(e, rel))?;
        Ok(LiveDoc {
            size: size.or(Some(text.len() as u64)),
            file_type: Some("text/plain".to_owned()),
            link: Some(format!(
                "{}/{}/{}/blob/{}/{}",
                web(&client.api),
                repo.owner,
                repo.name,
                repo.branch,
                path.join("/")
            )),
            text,
            ..Default::default()
        })
    }

    async fn search(&self, query: &LiveQuery) -> LiveResult<Vec<LiveHit>> {
        if !self.may_search() {
            return Ok(Vec::new());
        }
        let client = self.client()?;
        // Every word quoted, so none can act as a qualifier (`repo:x/y`, `NOT`…).
        let words: Vec<String> = query.terms.words().iter().map(|w| quoted(w)).collect();
        let mut q = match query.terms {
            Terms::All(_) => words.join(" "),
            Terms::Any(_) => words.join(" OR "),
        };
        // Repos listed here can belong to organizations and other people too.
        let repos = self.repos().await.unwrap_or_default();
        match query.within.as_slice() {
            [] => {
                let mut owners = vec![qualifier(&repos, &self.login)];
                for repo in repos.iter() {
                    let owner = qualifier(&repos, &repo.owner);
                    if owners.len() < MAX_OWNERS && !owners.contains(&owner) {
                        owners.push(owner);
                    }
                }
                q.push_str(&format!(" {}", owners.join(" ")));
            }
            [owner] => q.push_str(&format!(" {}", qualifier(&repos, owner))),
            [owner, name, path @ ..] => {
                q.push_str(&format!(" repo:{owner}/{name}"));
                if !path.is_empty() {
                    let path = path.join("/");
                    q.push_str(&format!(" path:{}", if path.contains(' ') { quoted(&path) } else { path }));
                }
            }
        }
        let per_page = query.limit.clamp(1, 100).to_string();
        let found = client.get_json(&format!("{}/search/code", client.api), &[("q", q), ("per_page", per_page)]).await;
        let found = match found {
            Ok(found) => found,
            // Too many searches, or not allowed: nothing found here, the rest of the search goes on.
            Err(Error::Service(_)) => return Ok(Vec::new()),
            Err(e) => return Err(live_error(e)),
        };
        let mut places = Vec::new();
        for item in found.get("items").and_then(Value::as_array).into_iter().flatten() {
            let (Some(full), Some(path)) = (
                item.pointer("/repository/full_name").and_then(Value::as_str),
                item.get("path").and_then(Value::as_str),
            ) else {
                continue;
            };
            let Some((owner, name)) = full.split_once('/') else { continue };
            let path: Vec<String> = path.split('/').map(str::to_owned).collect();
            let mut rel = vec![owner.to_owned(), name.to_owned()];
            rel.extend(path.iter().cloned());
            if rel.starts_with(&query.within) && places.len() < query.limit.max(1) {
                places.push((owner.to_owned(), name.to_owned(), path, rel));
            }
        }
        // Read what was found, so core needn't read each again.
        let client = &client;
        let mut reads = futures::stream::iter(places.into_iter().map(|(owner, name, path, rel)| async move {
            let text = file_text(client, &owner, &name, &path, None, None).await.ok();
            LiveHit { rel, text }
        }))
        .buffered(4);
        let mut hits = Vec::new();
        while let Some(hit) = reads.next().await {
            hits.push(hit);
        }
        Ok(hits)
    }

    /// Whether another search fits in this minute (and if so, counts it).
    fn may_search(&self) -> bool {
        let mut searches = lock(&self.searches);
        while searches.front().is_some_and(|at| at.elapsed() > Duration::from_secs(60)) {
            searches.pop_front();
        }
        if searches.len() >= SEARCHES_PER_MINUTE {
            return false;
        }
        searches.push_back(Instant::now());
        true
    }

    /// Repos you own or work on (in an organization, or as a collaborator).
    async fn repos(&self) -> LiveResult<Arc<Vec<Repo>>> {
        if let Some((at, repos)) = lock(&self.repos).clone()
            && at.elapsed() < KEEP_FOR
        {
            return Ok(repos);
        }
        let client = self.client()?;
        let query = [
            ("affiliation", "owner,collaborator,organization_member".to_owned()),
            ("per_page", "100".to_owned()),
            ("sort", "full_name".to_owned()),
        ];
        let listed = client.get_all(&format!("{}/user/repos", client.api), &query).await.map_err(live_error)?;
        let repos: Vec<Repo> = listed
            .iter()
            .filter_map(|r| {
                Some(Repo {
                    owner: r.pointer("/owner/login")?.as_str()?.to_owned(),
                    org: r.pointer("/owner/type").and_then(Value::as_str) == Some("Organization"),
                    name: r.get("name")?.as_str()?.to_owned(),
                    branch: r.get("default_branch").and_then(Value::as_str).unwrap_or("main").to_owned(),
                })
            })
            .take(MAX_REPOS)
            .collect();
        let repos = Arc::new(repos);
        *lock(&self.repos) = Some((Instant::now(), repos.clone()));
        Ok(repos)
    }

    /// A repo's files and folders, from the git tree of its default branch.
    async fn tree(&self, repo: &Repo) -> Result<Arc<Tree>, Error> {
        let key = format!("{}/{}", repo.owner, repo.name);
        if let Some((at, tree)) = lock(&self.trees).get(&key)
            && at.elapsed() < KEEP_FOR
        {
            return Ok(tree.clone());
        }
        let client = self.client().map_err(|e| Error::Service(e.to_string()))?;
        let url = api_url(&client.api, &["repos", &repo.owner, &repo.name, "git", "trees", &repo.branch])?;
        let mut tree = Tree::default();
        tree.folders.insert(Vec::new(), Vec::new());
        match client.get_json(&url, &[("recursive", "1".to_owned())]).await {
            Ok(answer) => {
                tree.truncated = answer.get("truncated").and_then(Value::as_bool) == Some(true);
                for entry in answer.get("tree").and_then(Value::as_array).into_iter().flatten() {
                    let Some(path) = entry.get("path").and_then(Value::as_str) else { continue };
                    let parts: Vec<String> = path.split('/').map(str::to_owned).collect();
                    let Some((name, parent)) = parts.split_last() else { continue };
                    match entry.get("type").and_then(Value::as_str) {
                        Some("tree") => tree.add_folder(&parts),
                        Some("blob") => {
                            let size = entry.get("size").and_then(Value::as_u64);
                            tree.add_folder(parent);
                            tree.files.insert(parts.clone(), size);
                            tree.folders.entry(parent.to_vec()).or_default().push(LiveEntry::file(
                                name.clone(),
                                size,
                                None,
                            ));
                        }
                        _ => {} // submodules
                    }
                }
            }
            // An empty repo has no tree yet.
            Err(Error::Missing(_)) => {}
            Err(Error::Service(m)) if m.contains("empty") => {}
            Err(e) => return Err(e),
        }
        let tree = Arc::new(tree);
        lock(&self.trees).insert(key, (Instant::now(), tree.clone()));
        Ok(tree)
    }
}

/// What the contents API says is at a path on the repo's default branch: a folder's items (an
/// array), or a file's details.
async fn contents(client: &GitHub, repo: &Repo, path: &[String]) -> Result<Value, Error> {
    let mut parts = vec!["repos", repo.owner.as_str(), repo.name.as_str(), "contents"];
    parts.extend(path.iter().map(String::as_str));
    client.get_json(&api_url(&client.api, &parts)?, &[("ref", repo.branch.clone())]).await
}

/// An item of a folder the contents API listed (submodules left out, as in the tree).
fn folder_entry(item: &Value) -> Option<LiveEntry> {
    let name = item.get("name").and_then(Value::as_str)?.to_owned();
    match item.get("type").and_then(Value::as_str)? {
        "dir" => Some(LiveEntry::folder(name)),
        "file" | "symlink" => Some(LiveEntry::file(name, item.get("size").and_then(Value::as_u64), None)),
        _ => None,
    }
}

/// A search word in quotes (a quote inside it can't be searched for: it's left out).
fn quoted(word: &str) -> String {
    format!("\"{}\"", word.replace('"', " ").trim())
}

/// How a search names an owner's repos: `org:` for an organization, `user:` for a person.
fn qualifier(repos: &[Repo], owner: &str) -> String {
    let org = repos.iter().any(|r| r.org && r.owner.eq_ignore_ascii_case(owner));
    format!("{}:{owner}", if org { "org" } else { "user" })
}

impl Tree {
    /// Adds a folder, and the folders above it that aren't there yet.
    fn add_folder(&mut self, parts: &[String]) {
        let Some((name, parent)) = parts.split_last() else { return };
        if self.folders.contains_key(parts) {
            return;
        }
        self.add_folder(parent);
        self.folders.insert(parts.to_vec(), Vec::new());
        self.folders.entry(parent.to_vec()).or_default().push(LiveEntry::folder(name.clone()));
    }
}

fn find(repos: &[Repo], owner: &str, name: &str) -> Option<Repo> {
    repos.iter().find(|r| r.owner.eq_ignore_ascii_case(owner) && r.name.eq_ignore_ascii_case(name)).cloned()
}

/// A file's text, or a line saying where to see it when it's too large or not text.
async fn file_text(
    client: &GitHub,
    owner: &str,
    name: &str,
    path: &[String],
    branch: Option<&str>,
    size: Option<u64>,
) -> Result<String, Error> {
    if let Some(size) = size.filter(|s| *s > MAX_FILE) {
        return Ok(format!("(file, {} — open it on GitHub)", savant_core::format::bytes(size)));
    }
    let mut parts = vec!["repos", owner, name, "contents"];
    parts.extend(path.iter().map(String::as_str));
    let query: Vec<(&str, String)> = branch.map(|b| ("ref", b.to_owned())).into_iter().collect();
    let bytes = client.get_raw(&api_url(&client.api, &parts)?, &query).await?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return Ok(format!("(binary file, {} — open it on GitHub)", savant_core::format::bytes(bytes.len() as u64)));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// An address under the API, each part escaped (file names can have spaces, `#`, `?`…).
fn api_url(api: &str, parts: &[&str]) -> Result<String, Error> {
    let mut url = url::Url::parse(api).map_err(|e| Error::Service(format!("GitHub's address: {e}")))?;
    url.path_segments_mut()
        .map_err(|()| Error::Service("GitHub's address can't have a path".into()))?
        .pop_if_empty()
        .extend(parts);
    Ok(url.to_string())
}

/// Where the repos are on the web, for links: github.com, or a GitHub Enterprise server.
fn web(api: &str) -> String {
    if api.contains("://api.github.com") {
        return "https://github.com".to_owned();
    }
    api.trim_end_matches('/').trim_end_matches("/api/v3").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_paths_are_escaped_under_the_api() {
        assert_eq!(
            api_url("https://api.github.com", &["repos", "o", "r", "contents", "my notes", "a#b.md"])
                .unwrap_or_default(),
            "https://api.github.com/repos/o/r/contents/my%20notes/a%23b.md"
        );
        assert_eq!(
            api_url("https://git.example.com/api/v3", &["repos", "o"]).unwrap_or_default(),
            "https://git.example.com/api/v3/repos/o"
        );
        assert_eq!(web("https://api.github.com"), "https://github.com");
        assert_eq!(web("https://git.example.com/api/v3"), "https://git.example.com");
    }

    #[test]
    fn search_words_are_quoted_and_owners_qualified() {
        assert_eq!(quoted("repo:x/y"), "\"repo:x/y\"");
        assert_eq!(quoted("say \"hi\""), "\"say  hi\"");
        let repo = |owner: &str, org| Repo { owner: owner.into(), org, name: "r".into(), branch: "main".into() };
        let repos = [repo("octocat", false), repo("acme", true)];
        assert_eq!(qualifier(&repos, "acme"), "org:acme");
        assert_eq!(qualifier(&repos, "octocat"), "user:octocat");
        assert_eq!(qualifier(&repos, "someone"), "user:someone");
    }
}
