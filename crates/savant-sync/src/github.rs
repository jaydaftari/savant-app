//! GitHub sync with a personal access token (fine-grained or classic), into the Work vault by
//! default:
//!
//! ```text
//! /work/github/<login>/repos/savant.md                     description, topics, language, stars, README
//! /work/github/<login>/starred.md
//! /work/github/<login>/issues/<owner>/<repo>/12 Title.md   issues you opened (one per issue)
//! /work/github/<login>/pull requests/<owner>/<repo>/34 Title.md
//! /work/github/<login>/gists/<description>/<file>          each gist's files as they are
//! ```
//!
//! Issues and pull requests are tracked by GitHub's node id, so a retitled one keeps its file; repos
//! by their id, so a renamed one's document moves to its new name.
//! Later runs only ask for issues and gists updated since last time, and READMEs only when a repo
//! was pushed to (and then with `If-None-Match`); repos and stars are read again, and documents
//! are only rewritten when they changed.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use chrono::{Datelike, Utc};
use savant_core::ingest::doc::{Doc, link, md_path, one_line, put_doc, put_file};
use savant_core::ingest::{self, Report};
use savant_core::state::{ItemState, SourceState};
use savant_core::{Drive, VPath};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::oauth::error_text;
use crate::{
    Error, ProgressFn, Result, UniquePaths, fingerprint, load_state, numbered, numbered_file, reporter, save_state,
    under_api,
};

const MAX_ATTEMPTS: u32 = 5;
/// The longest Savant waits for the hourly limit to reset, or a busy GitHub.
const MAX_WAIT: Duration = Duration::from_secs(60);
/// How long to wait when GitHub's secondary rate limit doesn't say (GitHub asks for at least a minute).
const SECONDARY_WAIT: Duration = Duration::from_secs(60);
/// The longest Savant waits for the secondary rate limit, and how many times.
const MAX_SECONDARY_WAIT: Duration = Duration::from_secs(5 * 60);
const SECONDARY_RETRIES: u32 = 3;
/// READMEs longer than this are cut (the rest is on GitHub).
const MAX_README: usize = 200_000;
/// Gist files larger than this are left on GitHub.
const MAX_GIST_FILE: u64 = 10 * 1000 * 1000;
/// GitHub's search gives at most this many results per query.
const SEARCH_CAP: u64 = 1000;

fn unreachable(e: reqwest::Error) -> Error {
    Error::Unreachable("GitHub", e.to_string())
}

/// What a request brought back.
struct Page {
    /// The answer read as JSON (`Null` for a raw download).
    body: Value,
    /// A raw download's bytes as they came (a README, a gist file).
    raw: Vec<u8>,
    next: Option<String>,
    etag: Option<String>,
}

enum Fetched {
    Fresh(Page),
    /// The `If-None-Match` version is still current.
    NotModified,
}

/// Calling GitHub's REST API with a personal access token. The token is only ever sent to the API
/// itself (see [`under_api`]).
pub struct GitHub {
    http: reqwest::Client,
    pub(crate) api: String,
    token: String,
    /// How long to wait when the secondary rate limit doesn't say.
    secondary_wait: Duration,
    /// Wait when GitHub says to slow down (a sync can; a live read gives up at once instead).
    patient: bool,
}

impl GitHub {
    pub fn new(http: reqwest::Client, api: &str, token: String) -> Self {
        Self { http, api: api.trim_end_matches('/').to_owned(), token, secondary_wait: SECONDARY_WAIT, patient: true }
    }

    /// For live reads: when GitHub says to slow down, don't wait, say so
    /// ([`Error::Service`]).
    pub(crate) fn impatient(mut self) -> Self {
        self.patient = false;
        self
    }

    /// One answer as JSON.
    pub(crate) async fn get_json(&self, url: &str, query: &[(&str, String)]) -> Result<Value> {
        self.json(url, query).await
    }

    /// A file's bytes as they are (the contents API, raw).
    pub(crate) async fn get_raw(&self, url: &str, query: &[(&str, String)]) -> Result<Vec<u8>> {
        match self.fetch(url, query, "application/vnd.github.raw+json", None).await? {
            Fetched::Fresh(page) => Ok(page.raw),
            Fetched::NotModified => Ok(Vec::new()),
        }
    }

    /// Every item of a paged list.
    pub(crate) async fn get_all(&self, url: &str, query: &[(&str, String)]) -> Result<Vec<Value>> {
        Ok(self.pages(url, query, "application/vnd.github+json", None).await?.0)
    }

    /// The token's account (its login). `Error::Expired` when GitHub doesn't accept the token.
    pub async fn login(&self) -> Result<String> {
        let user = self.json(&format!("{}/user", self.api), &[]).await?;
        user.get("login")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| Error::Service("GitHub didn't say whose token this is".into()))
    }

    async fn json(&self, url: &str, query: &[(&str, String)]) -> Result<Value> {
        match self.fetch(url, query, "application/vnd.github+json", None).await? {
            Fetched::Fresh(page) => Ok(page.body),
            Fetched::NotModified => Ok(Value::Null),
        }
    }

    async fn fetch(&self, url: &str, query: &[(&str, String)], accept: &str, etag: Option<&str>) -> Result<Fetched> {
        let mut secondary_waits = 0;
        for attempt in 0..MAX_ATTEMPTS {
            let mut request =
                self.http.get(url).query(query).header("Accept", accept).header("X-GitHub-Api-Version", "2022-11-28");
            let to_api = under_api(&self.api, url);
            if to_api {
                request = request.bearer_auth(&self.token);
            }
            if let Some(etag) = etag {
                request = request.header("If-None-Match", etag);
            }
            let response = request.send().await.map_err(unreachable)?;
            let status = response.status();
            if status == reqwest::StatusCode::NOT_MODIFIED {
                return Ok(Fetched::NotModified);
            }
            let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
            if status.is_success() {
                let next = header("link").as_deref().and_then(next_link).filter(|n| under_api(&self.api, n));
                let etag = header("etag");
                if accept.ends_with(".raw+json") || accept == "*/*" || !to_api {
                    let raw = response.bytes().await.map_err(unreachable)?.to_vec();
                    return Ok(Fetched::Fresh(Page { body: Value::Null, raw, next, etag }));
                }
                let text = response.text().await.map_err(unreachable)?;
                let body = if text.trim().is_empty() {
                    Value::Null
                } else {
                    serde_json::from_str(&text)
                        .map_err(|e| Error::Service(format!("GitHub sent something unreadable: {e}")))?
                };
                return Ok(Fetched::Fresh(Page { body, raw: Vec::new(), next, etag }));
            }
            let (retry_after, remaining, reset) =
                (header("retry-after"), header("x-ratelimit-remaining"), header("x-ratelimit-reset"));
            let retry_after = retry_after.and_then(|s| s.trim().parse::<u64>().ok()).map(Duration::from_secs);
            let message = error_text(status, &response.text().await.unwrap_or_default());
            let hourly = remaining.as_deref() == Some("0");
            let limited = status == reqwest::StatusCode::TOO_MANY_REQUESTS
                || (status == reqwest::StatusCode::FORBIDDEN
                    && (retry_after.is_some() || hourly || message.to_lowercase().contains("rate limit")));
            if limited && !self.patient {
                return Err(Error::Service(format!("GitHub asked to slow down ({message})")));
            }
            if limited && !hourly {
                // The secondary limit (too much at once). GitHub's guidance: wait as long as
                // Retry-After says, or else at least a minute, and only try a few more times.
                let wait = retry_after.unwrap_or(self.secondary_wait);
                if wait > MAX_SECONDARY_WAIT {
                    return Err(Error::Service(format!(
                        "GitHub asked to slow down — sync again in {} minutes",
                        wait.as_secs().div_ceil(60)
                    )));
                }
                if secondary_waits < SECONDARY_RETRIES && attempt + 1 < MAX_ATTEMPTS {
                    secondary_waits += 1;
                    tokio::time::sleep(wait).await;
                    continue;
                }
                return Err(Error::Service(
                    "GitHub kept asking to slow down (too many requests at once) — sync again in a few minutes".into(),
                ));
            }
            if limited || status.is_server_error() {
                let wait = retry_after
                    .or_else(|| {
                        let reset = reset?.trim().parse::<i64>().ok()?;
                        Some(Duration::from_secs(u64::try_from(reset - Utc::now().timestamp()).unwrap_or(0) + 1))
                    })
                    .unwrap_or(Duration::from_millis(500 << attempt));
                if wait > MAX_WAIT {
                    return Err(Error::Service(if limited {
                        format!(
                            "GitHub's hourly limit is used up — sync again in {} minutes",
                            wait.as_secs().div_ceil(60)
                        )
                    } else {
                        format!("GitHub said: {message} — sync again in {} minutes", wait.as_secs().div_ceil(60))
                    }));
                }
                if attempt + 1 < MAX_ATTEMPTS {
                    tokio::time::sleep(wait).await;
                    continue;
                }
            }
            return Err(match status {
                reqwest::StatusCode::UNAUTHORIZED => Error::Expired("GitHub"),
                reqwest::StatusCode::NOT_FOUND => Error::Missing(format!("GitHub couldn't find it ({message})")),
                reqwest::StatusCode::FORBIDDEN => {
                    Error::Service(format!("GitHub didn't allow it ({message}) — check what the token may read"))
                }
                _ => Error::Service(format!("GitHub said: {message}")),
            });
        }
        Err(Error::Service("GitHub kept saying to slow down; try again later".into()))
    }

    /// Every item of a paged list (following `Link: rel="next"`). `field` is where the items are
    /// (`items` for search), or `None` for a plain array.
    async fn pages(
        &self,
        url: &str,
        query: &[(&str, String)],
        accept: &str,
        field: Option<&str>,
    ) -> Result<(Vec<Value>, Value)> {
        let mut items = Vec::new();
        let mut first: Option<Value> = None;
        let mut next: Option<(String, Vec<(&str, String)>)> = Some((url.to_owned(), query.to_vec()));
        while let Some((url, query)) = next.take() {
            let Fetched::Fresh(page) = self.fetch(&url, &query, accept, None).await? else { break };
            let list = match field {
                Some(f) => page.body.get(f).cloned().unwrap_or_default(),
                None => page.body.clone(),
            };
            items.extend(list.as_array().into_iter().flatten().cloned());
            if first.is_none() {
                first = Some(page.body);
            }
            if items.len() < 50_000 {
                next = page.next.map(|n| (n, Vec::new()));
            }
        }
        Ok((items, first.unwrap_or_default()))
    }
}

/// The `rel="next"` address in a `Link` header.
fn next_link(header: &str) -> Option<String> {
    header.split(',').find_map(|part| {
        let (target, rel) = part.split_once(';')?;
        rel.contains("rel=\"next\"").then(|| target.trim().trim_start_matches('<').trim_end_matches('>').to_owned())
    })
}

#[derive(Default, Serialize, Deserialize)]
struct GitHubState {
    /// By GitHub's id (by `owner/name` when filed by older versions, until seen again).
    #[serde(default)]
    repos: BTreeMap<String, RepoInfo>,
    /// The day issues were last checked (searches ask from the day before).
    #[serde(default)]
    issues_checked: Option<String>,
    /// When gists were last checked (RFC 3339).
    #[serde(default)]
    gists_checked: Option<String>,
    #[serde(default)]
    gists: BTreeMap<String, GistInfo>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct RepoInfo {
    pushed_at: String,
    #[serde(default)]
    readme_etag: Option<String>,
    /// Fingerprint of the README in the repo's document (the text itself is only kept there);
    /// `None` until known.
    #[serde(default)]
    readme_hash: Option<String>,
    /// Where its document is.
    #[serde(default)]
    path: String,
    /// Its name when filed, to tell when it's renamed (empty for repos older versions filed).
    #[serde(default)]
    name: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct GistInfo {
    folder: String,
    updated_at: String,
    /// Where each file is, by its name in the gist.
    #[serde(default)]
    files: BTreeMap<String, String>,
}

/// One sync of one GitHub account.
pub struct Session<'s> {
    client: &'s GitHub,
    drive: &'s Drive,
    vault: &'s str,
    login: &'s str,
    base: VPath,
    key: String,
    state: GitHubState,
    progress: ProgressFn<'s>,
}

impl<'s> Session<'s> {
    pub fn open(
        client: &'s GitHub,
        drive: &'s Drive,
        vault: &'s str,
        login: &'s str,
        progress: ProgressFn<'s>,
    ) -> Result<Self> {
        let base = ingest::source_folder(drive, vault, "github", login)?;
        let key = format!("sync github {vault} {login}");
        let state = load_state(drive, &key)?;
        Ok(Self { client, drive, vault, login, base, key, state, progress })
    }

    /// Syncs one service: "repos", "starred", "issues" or "gists".
    pub async fn sync(&mut self, service: &str) -> Result<Report> {
        let result = match service {
            "repos" => self.repos().await,
            "starred" => self.starred().await,
            "issues" => self.issues().await,
            "gists" => self.gists().await,
            other => Err(Error::Service(format!("GitHub has nothing called {other:?}"))),
        };
        save_state(self.drive, &self.key, &self.state)?;
        result
    }

    pub fn finish(self) -> Result<()> {
        save_state(self.drive, &self.key, &self.state)
    }

    fn say(&self, phase: &str, done: usize, total: usize) {
        reporter(self.progress, self.login, "github")(phase, done, total);
    }

    /// Your own repositories, one document each with its README.
    async fn repos(&mut self) -> Result<Report> {
        self.say("Reading your repos", 0, 0);
        let api = &self.client.api;
        let query =
            [("affiliation", "owner".to_owned()), ("per_page", "100".to_owned()), ("sort", "full_name".to_owned())];
        let (mut repos, _) =
            self.client.pages(&format!("{api}/user/repos"), &query, "application/vnd.github+json", None).await?;
        // Names that are file names already go first, so `dotfiles` keeps `dotfiles.md` and
        // `.dotfiles` gets the next free name.
        repos.sort_by_key(|r| (ingest::safe_name(&text(r, "/name")) != text(r, "/name"), text(r, "/full_name")));
        let folder = self.base.join("repos")?;
        // Kept by id from now on: a repo older versions kept by name takes its id, document and all.
        for repo in &repos {
            let (id, full) = (repo_id(repo), text(repo, "/full_name"));
            if id != full
                && !self.state.repos.contains_key(&id)
                && let Some(info) = self.state.repos.remove(&full)
            {
                self.state.repos.insert(id, info);
            }
        }
        let mut paths = UniquePaths::new(self.state.repos.iter().map(|(id, info)| (id.clone(), info.path.clone())));
        let mut report = Report::default();
        let total = repos.len();
        for (done, repo) in repos.iter().enumerate() {
            let full = text(repo, "/full_name");
            let name = text(repo, "/name");
            if full.is_empty() || name.is_empty() {
                continue;
            }
            let id = repo_id(repo);
            let mut info = self.state.repos.get(&id).cloned().unwrap_or_default();
            // Renamed on GitHub: its document moves to the new name.
            let renamed = !info.name.is_empty() && info.name != name;
            if renamed {
                paths.forget(&id);
            }
            let path = paths.path_for(&id, |n| Ok(md_path(&folder, &numbered(&name, n))?))?;
            if renamed && !info.path.is_empty() && info.path != path.to_string() {
                let old = VPath::parse(&info.path)?;
                if self.drive.os_path(&old).exists() && !self.drive.os_path(&path).exists() {
                    ingest::move_file(self.drive, &old, &path)?;
                }
            }
            info.name = name.clone();
            let pushed = text(repo, "/pushed_at");
            // The README filed last time is in the document; only its fingerprint is kept here.
            let filed = readme_in(self.drive, &path).filter(|r| info.readme_hash.as_deref() == Some(&fingerprint(r)));
            let mut readme = filed.clone().unwrap_or_default();
            if filed.is_none() || info.pushed_at != pushed || info.pushed_at.is_empty() {
                // Only a push can change the README: ask again then (GitHub answers "not modified"
                // for free when it didn't, if Savant still has the one it filed).
                self.say(&format!("Reading {full}"), done, total);
                let url = format!("{api}/repos/{full}/readme");
                let etag = info.readme_etag.as_deref().filter(|_| filed.is_some());
                match self.client.fetch(&url, &[], "application/vnd.github.raw+json", etag).await {
                    Ok(Fetched::Fresh(page)) => {
                        readme = String::from_utf8_lossy(&page.raw).into_owned();
                        if readme.len() > MAX_README {
                            let cut = (0..=MAX_README).rev().find(|i| readme.is_char_boundary(*i)).unwrap_or(0);
                            readme.truncate(cut);
                            readme.push_str("\n\n(The rest of the README is on GitHub.)");
                        }
                        info.readme_etag = page.etag;
                    }
                    Ok(Fetched::NotModified) => {}
                    Err(Error::Missing(_)) => {
                        readme.clear();
                        info.readme_etag = None;
                    }
                    Err(e) if e.is_expired() => return Err(e),
                    Err(e) => {
                        report.warnings.push(format!("{full}: README: {e}"));
                        // Asked again next time (in full, unless the README filed is still there).
                        info.pushed_at.clear();
                        if filed.is_none() {
                            info.readme_etag = None;
                        }
                        self.file_repo(repo, &path, &readme, &mut info, &mut report)?;
                        self.state.repos.insert(id, info);
                        continue;
                    }
                }
                info.pushed_at = pushed;
            }
            self.file_repo(repo, &path, &readme, &mut info, &mut report)?;
            self.state.repos.insert(id, info);
        }
        Ok(report)
    }

    fn file_repo(
        &self,
        repo: &Value,
        path: &VPath,
        readme: &str,
        info: &mut RepoInfo,
        report: &mut Report,
    ) -> Result<()> {
        put_doc(self.drive, path, &repo_doc(repo, readme), None, report)?;
        info.readme_hash = Some(fingerprint(readme.trim()));
        info.path = path.to_string();
        Ok(())
    }

    /// Repos you starred, newest first, as `starred.md`.
    async fn starred(&mut self) -> Result<Report> {
        self.say("Reading your stars", 0, 0);
        let api = &self.client.api;
        let (stars, _) = self
            .client
            .pages(
                &format!("{api}/user/starred"),
                &[("per_page", "100".to_owned())],
                "application/vnd.github.star+json",
                None,
            )
            .await?;
        let lines: Vec<String> = stars
            .iter()
            .filter_map(|star| {
                // With the star media type each entry is {starred_at, repo}; without, the repo itself.
                let repo = star.get("repo").unwrap_or(star);
                let full = text(repo, "/full_name");
                if full.is_empty() {
                    return None;
                }
                let mut line = format!("- {}", link(&full, &text(repo, "/html_url")));
                let description = text(repo, "/description");
                if !description.is_empty() {
                    line.push_str(&format!(" — {description}"));
                }
                let language = text(repo, "/language");
                if !language.is_empty() {
                    line.push_str(&format!(" · {language}"));
                }
                let starred: String = text(star, "/starred_at").chars().take(10).collect();
                if !starred.is_empty() {
                    line.push_str(&format!(" · starred {starred}"));
                }
                Some(line)
            })
            .collect();
        let doc = Doc {
            fields: vec![("service", json!("GitHub")), ("repos", json!(lines.len()))],
            title: "Starred on GitHub".into(),
            body: lines.join("\n"),
        };
        let mut report = Report::default();
        put_doc(self.drive, &self.base.join("starred.md")?, &doc, None, &mut report)?;
        Ok(report)
    }

    /// Issues and pull requests you opened, anywhere on GitHub the token can see.
    async fn issues(&mut self) -> Result<Report> {
        let today = Utc::now().date_naive();
        // From the day before the last check, so nothing slips between runs (GitHub searches by day).
        let since = self
            .state
            .issues_checked
            .as_deref()
            .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
            .and_then(|d| d.pred_opt());
        let items_key = format!("github {} {} issues", self.vault, self.login);
        let mut filed = SourceState::load(self.drive, &items_key)?;
        let mut report = Report::default();
        for (qualifier, folder, what) in [("is:issue", "issues", "issues"), ("is:pr", "pull requests", "pull requests")]
        {
            self.say(&format!("Searching your {what}"), 0, 0);
            let mut query = format!("author:{} {qualifier}", self.login);
            if let Some(since) = since {
                query.push_str(&format!(" updated:>={}", since.format("%Y-%m-%d")));
            }
            let found = self.search(&query, since.is_none(), &mut report).await?;
            let total = found.len();
            for (done, item) in found.iter().enumerate() {
                let id = text(item, "/node_id");
                if id.is_empty() {
                    continue;
                }
                let version = Some(text(item, "/updated_at"));
                let known = filed.items.get(&id).cloned();
                let path = match &known {
                    Some(k) => {
                        let path = VPath::parse(&k.path)?;
                        if k.version == version && self.drive.os_path(&path).exists() {
                            report.unchanged += 1;
                            continue;
                        }
                        path
                    }
                    None => {
                        let repo = repo_of(item);
                        let mut place = self.base.join(folder)?;
                        for part in repo.split('/') {
                            place = place.join(&ingest::safe_name(part))?;
                        }
                        md_path(&place, &format!("{} {}", number(item), text(item, "/title")))?
                    }
                };
                put_doc(self.drive, &path, &issue_doc(item), None, &mut report)?;
                filed.record(self.drive, &items_key, id, ItemState { path: path.to_string(), version })?;
                if (done + 1) % 50 == 0 {
                    self.say(&format!("Saving your {what}"), done + 1, total);
                }
            }
        }
        filed.save(self.drive, &items_key)?;
        self.state.issues_checked = Some(today.format("%Y-%m-%d").to_string());
        Ok(report)
    }

    /// Every result of an issue search. GitHub stops at 1,000 per search, so a first sync with more
    /// than that searches one year at a time.
    async fn search(&self, query: &str, split_by_year: bool, report: &mut Report) -> Result<Vec<Value>> {
        let (items, total) = self.search_once(query).await?;
        if total <= SEARCH_CAP || !split_by_year {
            if total > SEARCH_CAP {
                report.warnings.push(format!("GitHub only lists the first {SEARCH_CAP} of {total} for “{query}”"));
            }
            return Ok(items);
        }
        let user = self.client.json(&format!("{}/user", self.client.api), &[]).await?;
        let first_year = text(&user, "/created_at").get(..4).and_then(|y| y.parse::<i32>().ok()).unwrap_or(2008);
        let mut all = Vec::new();
        let mut seen = BTreeSet::new();
        for year in first_year..=Utc::now().year() {
            let (items, total) = self.search_once(&format!("{query} created:{year}-01-01..{year}-12-31")).await?;
            if total > SEARCH_CAP {
                report
                    .warnings
                    .push(format!("GitHub only lists the first {SEARCH_CAP} of {total} for “{query}” in {year}"));
            }
            all.extend(items.into_iter().filter(|i| seen.insert(text(i, "/node_id"))));
        }
        Ok(all)
    }

    async fn search_once(&self, query: &str) -> Result<(Vec<Value>, u64)> {
        let params = [
            ("q", query.to_owned()),
            ("sort", "updated".to_owned()),
            ("order", "desc".to_owned()),
            ("per_page", "100".to_owned()),
        ];
        let (items, first) = self
            .client
            .pages(&format!("{}/search/issues", self.client.api), &params, "application/vnd.github+json", Some("items"))
            .await?;
        let total = first.get("total_count").and_then(Value::as_u64).unwrap_or(items.len() as u64);
        Ok((items, total))
    }

    /// Your gists, each as a folder of its files.
    async fn gists(&mut self) -> Result<Report> {
        self.say("Reading your gists", 0, 0);
        let api = self.client.api.clone();
        let started = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let mut query = vec![("per_page", "100".to_owned())];
        if let Some(since) = &self.state.gists_checked {
            query.push(("since", since.clone()));
        }
        let (gists, _) =
            self.client.pages(&format!("{api}/gists"), &query, "application/vnd.github+json", None).await?;
        let folder = self.base.join("gists")?;
        let mut report = Report::default();
        let mut complete = true;
        let total = gists.len();
        for (done, gist) in gists.iter().enumerate() {
            let id = text(gist, "/id");
            let updated = text(gist, "/updated_at");
            if id.is_empty() {
                continue;
            }
            if self.state.gists.get(&id).is_some_and(|g| g.updated_at == updated) {
                report.unchanged += 1;
                continue;
            }
            self.say("Saving gists", done, total);
            // The list leaves out file contents; the gist itself has them.
            let full = match self.client.json(&format!("{api}/gists/{id}"), &[]).await {
                Ok(full) => full,
                Err(e) if e.is_expired() => return Err(e),
                Err(e) => {
                    report.warnings.push(format!("gist {id}: {e} (will try again next time)"));
                    complete = false;
                    continue;
                }
            };
            let place = match self.state.gists.get(&id) {
                Some(known) => VPath::parse(&known.folder)?,
                None => {
                    let description = text(&full, "/description");
                    let first_file = full
                        .get("files")
                        .and_then(Value::as_object)
                        .and_then(|f| f.keys().next().cloned())
                        .unwrap_or_else(|| id.clone());
                    let title =
                        if description.is_empty() { first_file } else { description.chars().take(80).collect() };
                    ingest::unique_child(self.drive, &folder, &title)?
                }
            };
            let mut saved_all = true;
            let known = self.state.gists.get(&id).map(|g| g.files.clone()).unwrap_or_default();
            let mut paths = UniquePaths::new(known);
            let mut files: Vec<(&String, &Value)> =
                full.get("files").and_then(Value::as_object).into_iter().flatten().collect();
            // Names that are file names already go first (`env` keeps `env`; `.env` gets `env (2)`).
            files.sort_by_key(|(name, _)| (ingest::safe_name(name) != **name, (*name).clone()));
            for (name, file) in files {
                let path = paths.path_for(name, |n| Ok(place.join(&numbered_file(&ingest::safe_name(name), n))?))?;
                let content = file.get("content").and_then(Value::as_str);
                let truncated = file.get("truncated").and_then(Value::as_bool) == Some(true);
                let bytes = match (content, truncated) {
                    (Some(content), false) => content.as_bytes().to_vec(),
                    _ => {
                        let size = file.get("size").and_then(Value::as_u64).unwrap_or(0);
                        let raw = text(file, "/raw_url");
                        if size > MAX_GIST_FILE || raw.is_empty() {
                            report.warnings.push(format!("{name}: too large to copy; it stays on GitHub"));
                            continue;
                        }
                        match self.client.fetch(&raw, &[], "*/*", None).await {
                            // As it came: a gist can hold pictures and other files that aren't text.
                            Ok(Fetched::Fresh(page)) => page.raw,
                            Ok(Fetched::NotModified) => continue,
                            Err(e) => {
                                report.warnings.push(format!("{name}: {e} (will try again next time)"));
                                saved_all = false;
                                continue;
                            }
                        }
                    }
                };
                put_file(self.drive, &path, &bytes, None, &mut report)?;
            }
            if !saved_all {
                complete = false;
            }
            let updated_at = if saved_all { updated } else { String::new() };
            let files = paths.into_known();
            self.state.gists.insert(id, GistInfo { folder: place.to_string(), updated_at, files });
        }
        if complete {
            self.state.gists_checked = Some(started);
        }
        Ok(report)
    }
}

fn text(v: &Value, pointer: &str) -> String {
    v.pointer(pointer).and_then(Value::as_str).map(one_line).unwrap_or_default()
}

/// The README in a repo's document as filed ("" when it has none); `None` without a document.
fn readme_in(drive: &Drive, path: &VPath) -> Option<String> {
    const HEADING: &str = "\n## README\n\n";
    let text = std::fs::read_to_string(drive.os_path(path)).ok()?;
    Some(text.find(HEADING).map(|at| text[at + HEADING.len()..].trim().to_owned()).unwrap_or_default())
}

fn number(item: &Value) -> u64 {
    item.get("number").and_then(Value::as_u64).unwrap_or(0)
}

/// What a repo is kept by: GitHub's id, or its `owner/name` when GitHub doesn't say.
fn repo_id(repo: &Value) -> String {
    repo.get("id").and_then(Value::as_u64).map_or_else(|| text(repo, "/full_name"), |id| id.to_string())
}

/// "owner/repo" of a search result (from its `repository_url`).
fn repo_of(item: &Value) -> String {
    let url = text(item, "/repository_url");
    let parts: Vec<&str> = url.trim_end_matches('/').rsplit('/').take(2).collect();
    match parts.as_slice() {
        [repo, owner] => format!("{owner}/{repo}"),
        _ => "unknown".into(),
    }
}

fn repo_doc(repo: &Value, readme: &str) -> Doc<'static> {
    let topics: Vec<String> = repo
        .get("topics")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let flag = |k: &str| repo.get(k).and_then(Value::as_bool).unwrap_or(false);
    let mut body = String::new();
    let description = text(repo, "/description");
    if !description.is_empty() {
        body.push_str(&format!("{description}\n\n"));
    }
    let homepage = text(repo, "/homepage");
    if !homepage.is_empty() {
        body.push_str(&format!("Website: {homepage}\n\n"));
    }
    if !readme.trim().is_empty() {
        body.push_str(&format!("## README\n\n{}\n", readme.trim()));
    }
    Doc {
        fields: vec![
            ("service", json!("GitHub")),
            ("repo", json!(text(repo, "/full_name"))),
            ("url", json!(text(repo, "/html_url"))),
            ("language", json!(text(repo, "/language"))),
            ("topics", json!(topics)),
            ("stars", json!(repo.get("stargazers_count").and_then(Value::as_u64).unwrap_or(0))),
            ("private", json!(flag("private"))),
            ("fork", json!(flag("fork"))),
            ("archived", json!(flag("archived"))),
            ("created", json!(text(repo, "/created_at"))),
            ("pushed", json!(text(repo, "/pushed_at"))),
        ],
        title: text(repo, "/full_name"),
        body,
    }
}

fn issue_doc(item: &Value) -> Doc<'static> {
    let pull = item.get("pull_request").filter(|p| !p.is_null());
    let merged = pull.and_then(|p| p.get("merged_at")).and_then(Value::as_str).is_some();
    let state = if merged { "merged".to_owned() } else { text(item, "/state") };
    let labels: Vec<String> = item
        .get("labels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|l| l.get("name").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    let body = item.get("body").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    Doc {
        fields: vec![
            ("service", json!("GitHub")),
            ("kind", json!(if pull.is_some() { "pull request" } else { "issue" })),
            ("repo", json!(repo_of(item))),
            ("number", json!(number(item))),
            ("state", json!(state)),
            ("url", json!(text(item, "/html_url"))),
            ("labels", json!(labels)),
            ("created", json!(text(item, "/created_at"))),
            ("updated", json!(text(item, "/updated_at"))),
            ("closed", json!(text(item, "/closed_at"))),
        ],
        title: text(item, "/title"),
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_page_comes_from_the_link_header() {
        let header = r#"<https://api.github.com/user/repos?page=1>; rel="prev", <https://api.github.com/user/repos?page=3>; rel="next", <https://api.github.com/user/repos?page=9>; rel="last""#;
        assert_eq!(next_link(header).as_deref(), Some("https://api.github.com/user/repos?page=3"));
        assert_eq!(next_link(r#"<https://api.github.com/x?page=1>; rel="first""#), None);
    }

    #[test]
    fn a_merged_pull_request_says_so() {
        let item = json!({
            "node_id": "PR_1", "number": 34, "title": "Add live sync", "state": "closed", "body": "Adds Spotify.",
            "repository_url": "https://api.github.com/repos/savant-ai/savant", "html_url": "https://github.com/savant-ai/savant/pull/34",
            "pull_request": { "merged_at": "2026-05-12T10:00:00Z" }, "created_at": "2026-05-10T10:00:00Z", "updated_at": "2026-05-12T10:00:00Z"
        });
        let text = issue_doc(&item).render();
        assert!(text.contains("kind: \"pull request\"") && text.contains("state: \"merged\""), "{text}");
        assert!(text.contains("repo: \"savant-ai/savant\""), "{text}");
        assert!(text.ends_with("# Add live sync\n\nAdds Spotify.\n"), "{text}");
    }

    #[tokio::test]
    async fn a_secondary_rate_limit_without_retry_after_waits_and_tries_a_few_more_times() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        // GitHub always sends when the hourly limit resets; it says nothing about this limit.
        let limited = ResponseTemplate::new(403)
            .insert_header("x-ratelimit-remaining", "4321")
            .insert_header("x-ratelimit-reset", (Utc::now().timestamp() + 3000).to_string().as_str())
            .set_body_json(json!({ "message": "You have exceeded a secondary rate limit." }));
        Mock::given(method("GET"))
            .and(path("/user/starred"))
            .respond_with(limited.clone())
            .up_to_n_times(2)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/user/starred"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        let mut github = GitHub::new(reqwest::Client::new(), &server.uri(), "token".into());
        github.secondary_wait = Duration::from_millis(20);
        let url = format!("{}/user/starred", server.uri());
        assert_eq!(github.json(&url, &[]).await.expect("answer"), json!([]));

        // Still limited after a few waits: it stops, and says why.
        server.reset().await;
        let tries = u64::from(SECONDARY_RETRIES) + 1;
        Mock::given(method("GET")).respond_with(limited).expect(tries).mount(&server).await;
        let err = github.json(&url, &[]).await.expect_err("limited");
        assert!(err.to_string().contains("too many requests at once") && !err.to_string().contains("hourly"), "{err}");
    }
}
