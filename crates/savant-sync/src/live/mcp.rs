//! Notion and Slack, read live through their own MCP servers (`https://mcp.notion.com/mcp`,
//! `https://mcp.slack.com/mcp`). Neither is ever copied: Slack's terms don't let other apps copy
//! messages, and a Notion workspace changes by the hour.
//!
//! An account shows up as a folder (`/<vault>/notion/<account>`, `/<vault>/slack/<workspace>`).
//! There's no listing of everything through MCP, so `grep` asks the service's search and `ls`
//! shows what searches and reads found lately, next to `About this folder.md`. File names carry
//! the service's ids (a Notion page id, a Slack channel id and message time), so any program can
//! read a path it was given, even one that found it in another run.
//!
//! - Notion: anyone can sign in (Savant registers itself with Notion's server); search is
//!   `notion-search`, reading `notion-fetch`.
//! - Slack: signs in with the person's own Slack app (Slack has no self-registration, and only
//!   apps made for a workspace or listed in the Slack Marketplace may use its MCP server); search
//!   is Slack's message search, reading `slack_read_thread`.

mod client;
mod notion;
mod slack;

use std::sync::Arc;

use savant_core::Config;
use savant_core::live::Mount;
use serde_json::Value;

use self::client::{Answer, Mcp, SignInOptions, Tokens, Tool};
use super::{LiveProvider, block_on, live_error};
use crate::secrets::{SecretStore, secret_key};
use crate::{Endpoints, Error, Result};

/// The file in each account's folder that says how it works.
pub(crate) const ABOUT: &str = "About this folder.md";

/// A service read through its MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    Notion,
    Slack,
}

/// What Savant asks Slack for: reading and searching messages, and names of people and channels.
/// Nothing that writes.
pub const SLACK_SCOPES: &[&str] = &[
    "search:read.public",
    "search:read.private",
    "search:read.mpim",
    "search:read.im",
    "channels:history",
    "groups:history",
    "mpim:history",
    "im:history",
    "users:read",
    "users:read.email",
];

impl Service {
    fn from_provider(provider: &str) -> Option<Self> {
        match provider {
            "notion" => Some(Self::Notion),
            "slack" => Some(Self::Slack),
            _ => None,
        }
    }

    /// The connection's provider: "notion" or "slack".
    pub fn provider(self) -> &'static str {
        match self {
            Self::Notion => "notion",
            Self::Slack => "slack",
        }
    }

    /// The service as people know it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Notion => "Notion",
            Self::Slack => "Slack",
        }
    }

    /// What it brings in: "pages" or "messages" (always read live).
    pub fn services(self) -> &'static str {
        match self {
            Self::Notion => "pages",
            Self::Slack => "messages",
        }
    }

    fn server(self, endpoints: &Endpoints) -> &str {
        match self {
            Self::Notion => &endpoints.notion_mcp,
            Self::Slack => &endpoints.slack_mcp,
        }
    }
}

/// Signs in to the service's MCP server in the browser, keeps the sign-in in the keychain, and
/// returns the account's name: the Notion user's email, or the Slack workspace's name. Signing in
/// to the workspace of a connection again keeps its name; another workspace that would have the
/// same name gets the workspace added to it ("alex@acme.com (Side project)", "Acme (T0123)"), so it
/// never replaces the first.
pub(crate) async fn connect(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    secrets: &dyn SecretStore,
    config: &Config,
    service: Service,
    open: impl FnOnce(&str) -> std::io::Result<()>,
) -> Result<String> {
    let label = service.label();
    let server = service.server(endpoints);
    let opts = match service {
        Service::Notion => SignInOptions {
            service: label,
            server,
            port: endpoints.notion_port,
            redirect_host: "127.0.0.1",
            scopes: &[],
            app: None,
        },
        Service::Slack => {
            let app = config.slack.clone().ok_or(Error::NoSlackApp)?;
            SignInOptions {
                service: label,
                server,
                port: endpoints.slack_port,
                // Slack treats only localhost addresses as an app on this computer (PKCE).
                redirect_host: "localhost",
                scopes: SLACK_SCOPES,
                app: Some((app.client_id, app.client_secret)),
            }
        }
    };
    let signed_in = client::sign_in(http, secrets, opts, open).await?;
    let mcp = Mcp::new(http.clone(), server, label, Some(signed_in.tokens.clone()), None);
    // Signed in, but can the server be used? (Slack refuses apps it doesn't allow MCP for.)
    let tools = mcp.tools().await.map_err(|e| match (e, service) {
        (e @ Error::Expired(_), _) => e,
        (e, Service::Slack) => Error::SignInAt(
            label,
            format!(
                "signed in, but Slack's MCP server didn't answer ({e}). Only apps made for your workspace or listed in the Slack Marketplace may use it, once a workspace admin approves them"
            ),
        ),
        (e, Service::Notion) => Error::SignInAt(label, format!("signed in, but Notion's MCP server didn't answer ({e})")),
    })?;
    let base = match service {
        Service::Notion => notion::account(&mcp, &tools, &signed_in.answer).await,
        Service::Slack => slack::account(&mcp, &tools, &signed_in.answer).await,
    };
    let (workspace, label) = workspace_of(service, &signed_in.answer);
    // The connections already made, and the workspace each is for (when it's known).
    let taken: Vec<(String, Option<String>)> = config
        .connections
        .iter()
        .filter(|c| c.provider == service.provider())
        .map(|c| {
            let saved = Tokens::load(secrets, &secret_key(service.provider(), &c.account)).ok().flatten();
            (c.account.clone(), saved.and_then(|t| t.workspace))
        })
        .collect();
    let account = account_name(base.trim(), label.as_deref(), workspace.as_deref(), &taken);
    let mut tokens = mcp.tokens().await.unwrap_or(signed_in.tokens);
    tokens.workspace = workspace;
    tokens.save(secrets, &secret_key(service.provider(), &account))?;
    savant_core::live::clear_cache();
    Ok(account)
}

/// Which workspace a sign-in is for (Notion's workspace id, Slack's team id), and how to tell it
/// apart in a name (its name for Notion; for Slack, whose name is the account already, its id).
fn workspace_of(service: Service, answer: &Value) -> (Option<String>, Option<String>) {
    match service {
        Service::Notion => {
            let id = text_at(answer, &["workspace_id"]).map(str::to_owned);
            (id.clone(), text_at(answer, &["workspace_name"]).map(str::to_owned).or(id))
        }
        Service::Slack => {
            let team = answer.get("team").unwrap_or(&Value::Null);
            let id = text_at(team, &["id"]).map(str::to_owned);
            (id.clone(), text_at(team, &["domain"]).map(str::to_owned).or(id))
        }
    }
}

/// The name for a new sign-in's connection: the one already made for the same workspace, else
/// `base` while no other connection has it, else `base (label)` (and the workspace id too, if
/// that's taken as well). A connection kept by an older version, whose workspace isn't known, is
/// never taken over.
fn account_name(
    base: &str,
    label: Option<&str>,
    workspace: Option<&str>,
    taken: &[(String, Option<String>)],
) -> String {
    let safe = |name: &str| savant_core::ingest::safe_name(name.trim());
    if let Some(workspace) = workspace
        && let Some((same, _)) = taken.iter().find(|(_, w)| w.as_deref() == Some(workspace))
    {
        return same.clone();
    }
    let free = |name: &String| !taken.iter().any(|(t, _)| t.eq_ignore_ascii_case(name));
    let mut candidates = vec![safe(base)];
    if let Some(label) = label {
        candidates.push(safe(&format!("{base} ({label})")));
    }
    if let Some(workspace) = workspace {
        candidates.push(safe(&format!("{base} ({}, {workspace})", label.unwrap_or(workspace))));
    }
    if let Some(name) = candidates.iter().find(|n| free(n)) {
        return name.clone();
    }
    let last = candidates.pop().unwrap_or_default();
    (2..).map(|n| format!("{last} {n}")).find(free).unwrap_or(last)
}

pub(crate) fn mounts(provider: &LiveProvider, connection: &savant_core::Connection) -> Vec<Mount> {
    let Some(service) = Service::from_provider(&connection.provider) else {
        return Vec::new();
    };
    if !connection.is_live(service.services()) {
        return Vec::new();
    }
    let Ok(at) = savant_core::VPath::root()
        .join(&connection.vault)
        .and_then(|p| p.join(service.provider()))
        .and_then(|p| p.join(&connection.account))
    else {
        return Vec::new();
    };
    let http = reqwest::Client::builder()
        .user_agent(concat!("Savant/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(client::CALL_TIMEOUT)
        .build()
        .unwrap_or_default();
    let key = secret_key(service.provider(), &connection.account);
    let mcp = Arc::new(Mcp::new(
        http,
        service.server(&provider.endpoints),
        service.label(),
        None,
        Some((provider.secrets.clone(), key)),
    ));
    let account = connection.account.clone();
    let source: Arc<dyn savant_core::live::LiveSource> = match service {
        Service::Notion => Arc::new(notion::NotionSource::new(account, mcp)),
        Service::Slack => Arc::new(slack::SlackSource::new(account, mcp)),
    };
    vec![Mount { at, source }]
}

// ---------------------------------------------------------------------------------------------
// Shared by both sources

/// Calls a tool from the (not async) tools.
fn call(mcp: &Arc<Mcp>, tool: &str, arguments: Value) -> savant_core::Result<Answer> {
    let (mcp, tool) = (mcp.clone(), tool.to_owned());
    block_on(async move { mcp.call(&tool, arguments).await }).map_err(live_error)
}

/// The server's tools (asked once per session).
fn tools(mcp: &Arc<Mcp>) -> savant_core::Result<Vec<Tool>> {
    let mcp = mcp.clone();
    block_on(async move { mcp.tools().await }).map_err(live_error)
}

/// The first of `names` the server offers, or else the first tool `fallback` accepts.
fn pick<'a>(tools: &'a [Tool], names: &[&str], fallback: impl Fn(&str) -> bool) -> Option<&'a Tool> {
    names.iter().find_map(|n| tools.iter().find(|t| t.name == *n)).or_else(|| tools.iter().find(|t| fallback(&t.name)))
}

/// The text a search asks for, one per search: every word at once, or each alternative on its own
/// (a few at most). Phrases are quoted when the service's search takes quotes.
fn queries(terms: &savant_core::live::Terms, quote: bool) -> Vec<String> {
    let quoted = |w: &String| if quote && w.contains(' ') { format!("\"{w}\"") } else { w.clone() };
    match terms {
        savant_core::live::Terms::All(words) => vec![words.iter().map(quoted).collect::<Vec<_>>().join(" ")],
        savant_core::live::Terms::Any(words) => words.iter().take(4).map(quoted).collect(),
    }
}

/// The first string among these keys of a JSON object.
fn text_at<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| value.get(*k).and_then(Value::as_str)).filter(|s| !s.trim().is_empty())
}

/// At most `max` characters of a name (on a character boundary), without trailing spaces.
fn shorten(name: &str, max: usize) -> String {
    name.chars().take(max).collect::<String>().trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn each_workspace_gets_a_connection_of_its_own() {
        let taken = |names: &[(&str, Option<&str>)]| -> Vec<(String, Option<String>)> {
            names.iter().map(|(n, w)| ((*n).to_owned(), w.map(str::to_owned))).collect()
        };
        // The first keeps the plain name; signing in to it again keeps it too.
        assert_eq!(account_name("alex@acme.com", Some("Acme"), Some("w1"), &[]), "alex@acme.com");
        let first = taken(&[("alex@acme.com", Some("w1"))]);
        assert_eq!(account_name("alex@acme.com", Some("Acme"), Some("w1"), &first), "alex@acme.com");
        // Another workspace gets its name added.
        assert_eq!(account_name("alex@acme.com", Some("Side"), Some("w2"), &first), "alex@acme.com (Side)");
        // A connection from before workspaces were kept is never taken over.
        let legacy = taken(&[("Acme", None)]);
        assert_eq!(account_name("Acme", Some("T2"), Some("T2"), &legacy), "Acme (T2)");
        // Same names all the way: the id makes it unique.
        let both = taken(&[("Acme", Some("T1")), ("Acme (acme)", Some("T3"))]);
        assert_eq!(account_name("Acme", Some("acme"), Some("T2"), &both), "Acme (acme, T2)");
        assert_eq!(
            workspace_of(Service::Slack, &json!({ "team": { "id": "T1", "name": "Acme" } })).1.as_deref(),
            Some("T1")
        );
        let notion = json!({ "workspace_id": "w1", "workspace_name": "Acme" });
        assert_eq!(workspace_of(Service::Notion, &notion), (Some("w1".into()), Some("Acme".into())));
    }
}
