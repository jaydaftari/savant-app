//! A small client for remote MCP servers (Notion's, Slack's): JSON-RPC 2.0 over streamable HTTP,
//! and signing in to them the way the MCP authorization spec says.
//!
//! - Sign-in: the server's protected-resource metadata names its authorization server, whose
//!   metadata gives the addresses. Savant registers itself there once (dynamic client registration,
//!   kept in the keychain per server) or uses the person's own app (Slack has no registration),
//!   then authorization code + PKCE on a one-time loopback address.
//! - Calls: `initialize` once per session (the server's `Mcp-Session-Id` is sent back with every
//!   later request), then `tools/list` and `tools/call`. Answers come as JSON or as a short event
//!   stream. An expired access token is refreshed once (refresh tokens rotate: the new one goes
//!   straight to the keychain); a lost session is started again once.

use std::sync::Arc;
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use url::Url;

use crate::oauth::{self, error_text};
use crate::secrets::SecretStore;
use crate::{Error, Result};

/// The protocol version Savant speaks (the server may answer with another it supports).
const PROTOCOL_VERSION: &str = "2025-06-18";

/// A sign-in to one MCP server, as kept in the keychain (as JSON, under the connection's key).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Tokens {
    /// The MCP server these are for (also the `resource` asked for).
    pub server: String,
    pub token_endpoint: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Unix seconds; 0 when the server didn't say.
    #[serde(default)]
    pub expires_at: i64,
    /// The workspace signed in to (Notion's workspace id, Slack's team id), so a second one gets a
    /// connection of its own. Unknown for sign-ins kept by older versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

impl Tokens {
    pub fn load(secrets: &dyn SecretStore, key: &str) -> Result<Option<Self>> {
        Ok(secrets.get(key)?.and_then(|json| serde_json::from_str(&json).ok()))
    }

    pub fn save(&self, secrets: &dyn SecretStore, key: &str) -> Result<()> {
        let json = serde_json::to_string(self).map_err(|e| Error::Keychain(e.to_string()))?;
        secrets.set(key, &json)
    }
}

/// An app registered with an authorization server, kept per server so it's registered only once.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Registration {
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
    redirect_uri: String,
}

fn registration_key(server: &str) -> String {
    format!("mcp-client:{server}")
}

/// Where to sign in, from the server's published metadata.
#[derive(Debug, Clone, Deserialize)]
struct AuthServer {
    authorization_endpoint: String,
    token_endpoint: String,
    #[serde(default)]
    registration_endpoint: Option<String>,
}

/// What a sign-in brought back: the tokens, and the token endpoint's whole answer (Slack names the
/// workspace there, Notion the workspace id).
pub(crate) struct SignedIn {
    pub tokens: Tokens,
    pub answer: Value,
}

/// How to sign in to one server.
pub(crate) struct SignInOptions<'a> {
    /// "Notion", "Slack": for messages.
    pub service: &'static str,
    pub server: &'a str,
    /// The loopback port to listen on (0: any free one).
    pub port: u16,
    /// The host in the redirect address: "127.0.0.1", or "localhost" where the service asks for it.
    pub redirect_host: &'static str,
    pub scopes: &'a [&'a str],
    /// The person's own app (client id, secret); `None` registers Savant with the server.
    pub app: Option<(String, Option<String>)>,
}

/// Runs the whole sign-in: `open` is called with the authorization page (open it in the browser).
pub(crate) async fn sign_in(
    http: &reqwest::Client,
    secrets: &dyn SecretStore,
    opts: SignInOptions<'_>,
    open: impl FnOnce(&str) -> std::io::Result<()>,
) -> Result<SignedIn> {
    let service = opts.service;
    let failed = |reason: String| Error::SignInAt(service, reason);
    let auth = discover(http, opts.server, service).await?;

    let listener = TcpListener::bind(("127.0.0.1", opts.port)).await.map_err(|e| {
        failed(format!(
            "Savant waits for {service}'s answer at 127.0.0.1:{}, but couldn't listen there ({e}) — close whatever uses that port and try again",
            opts.port
        ))
    })?;
    let redirect_uri = format!("http://{}:{}/callback", opts.redirect_host, listener.local_addr()?.port());

    let (client_id, client_secret) = match opts.app {
        Some(app) => app,
        None => {
            let registration = register(http, secrets, &auth, opts.server, &redirect_uri, service).await?;
            (registration.client_id, registration.client_secret)
        }
    };

    let (verifier, challenge) = oauth::pkce();
    let state = oauth::random_token(16);
    let mut url = Url::parse(&auth.authorization_endpoint).map_err(|e| failed(e.to_string()))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("client_id", &client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &challenge)
            .append_pair("state", &state)
            .append_pair("resource", opts.server);
        if !opts.scopes.is_empty() {
            q.append_pair("scope", &opts.scopes.join(" "));
        }
    }
    open(url.as_str()).map_err(|e| failed(format!("couldn't open the browser: {e}")))?;

    let code = tokio::time::timeout(oauth::SIGN_IN_TIMEOUT, oauth::wait_for_code(&listener, &state, "/callback"))
        .await
        .map_err(|_| failed("no answer from the browser within 5 minutes".into()))??
        .map_err(failed)?;

    let mut form = vec![
        ("grant_type", "authorization_code".to_owned()),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", client_id.clone()),
        ("code_verifier", verifier),
        ("resource", opts.server.to_owned()),
    ];
    if let Some(secret) = &client_secret {
        form.push(("client_secret", secret.clone()));
    }
    let answer = token_request(http, &auth.token_endpoint, &form, service).await.map_err(|e| match e {
        Error::Expired(_) => failed(format!("{service} didn't accept the sign-in; try again")),
        other => other,
    })?;
    let granted = Granted::from_answer(&answer).ok_or_else(|| failed(format!("{service} sent no access token")))?;
    let tokens = Tokens {
        server: opts.server.to_owned(),
        token_endpoint: auth.token_endpoint,
        client_id,
        client_secret,
        access_token: granted.access_token,
        refresh_token: granted.refresh_token,
        expires_at: granted.expires_at,
        workspace: None,
    };
    Ok(SignedIn { tokens, answer })
}

/// The tokens in a token endpoint's answer. Slack puts a user's under `authed_user`.
struct Granted {
    access_token: String,
    refresh_token: Option<String>,
    expires_at: i64,
}

impl Granted {
    fn from_answer(answer: &Value) -> Option<Self> {
        let from = if answer.get("access_token").and_then(Value::as_str).is_some() {
            answer
        } else {
            answer.get("authed_user")?
        };
        let access_token = from.get("access_token")?.as_str()?.to_owned();
        let refresh_token = from.get("refresh_token").and_then(Value::as_str).map(str::to_owned);
        let expires_at =
            from.get("expires_in").and_then(Value::as_i64).map_or(0, |s| chrono::Utc::now().timestamp() + s);
        Some(Self { access_token, refresh_token, expires_at })
    }
}

/// Posts to a token endpoint. A refused grant is [`Error::Expired`]; Slack answers errors with 200
/// and `"ok": false`.
async fn token_request(
    http: &reqwest::Client,
    endpoint: &str,
    form: &[(&str, String)],
    service: &'static str,
) -> Result<Value> {
    let response =
        http.post(endpoint).form(form).send().await.map_err(|e| Error::Unreachable(service, e.to_string()))?;
    let status = response.status();
    let body = response.text().await.map_err(|e| Error::Unreachable(service, e.to_string()))?;
    let answer: Option<Value> = serde_json::from_str(&body).ok();
    let code = answer.as_ref().and_then(|a| a.get("error")).and_then(Value::as_str).unwrap_or_default();
    let refused = matches!(code, "invalid_grant" | "invalid_refresh_token" | "token_revoked" | "token_expired");
    let failed =
        !status.is_success() || answer.as_ref().and_then(|a| a.get("ok")).and_then(Value::as_bool) == Some(false);
    if failed {
        if refused || status == StatusCode::UNAUTHORIZED {
            return Err(Error::Expired(service));
        }
        return Err(Error::Service(format!("{service} said: {}", error_text(status, &body))));
    }
    answer.ok_or_else(|| Error::Service(format!("{service}'s sign-in answer couldn't be read")))
}

/// A fresh access token for `tokens`, updated in place (the refresh token too, when it rotates).
pub(crate) async fn refresh(http: &reqwest::Client, tokens: &mut Tokens, service: &'static str) -> Result<()> {
    let refresh_token = tokens.refresh_token.clone().ok_or(Error::Expired(service))?;
    let mut form = vec![
        ("grant_type", "refresh_token".to_owned()),
        ("refresh_token", refresh_token),
        ("client_id", tokens.client_id.clone()),
        ("resource", tokens.server.clone()),
    ];
    if let Some(secret) = &tokens.client_secret {
        form.push(("client_secret", secret.clone()));
    }
    let answer = token_request(http, &tokens.token_endpoint, &form, service).await?;
    let granted =
        Granted::from_answer(&answer).ok_or_else(|| Error::Service(format!("{service} sent no access token")))?;
    tokens.access_token = granted.access_token;
    tokens.expires_at = granted.expires_at;
    if granted.refresh_token.is_some() {
        tokens.refresh_token = granted.refresh_token;
    }
    Ok(())
}

/// `/.well-known/<name>` for `base`: with its path after (as the specs say first), then without.
fn well_known(base: &str, name: &str) -> Vec<String> {
    let Ok(url) = Url::parse(base) else { return Vec::new() };
    let origin = url.origin().ascii_serialization();
    let path = url.path().trim_end_matches('/');
    let mut out = Vec::new();
    if !path.is_empty() {
        out.push(format!("{origin}/.well-known/{name}{path}"));
    }
    out.push(format!("{origin}/.well-known/{name}"));
    out
}

async fn get_json(http: &reqwest::Client, url: &str) -> Option<Value> {
    let response = http.get(url).header(ACCEPT, "application/json").send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    response.json().await.ok()
}

/// The authorization server of an MCP server, from its published metadata.
async fn discover(http: &reqwest::Client, server: &str, service: &'static str) -> Result<AuthServer> {
    let mut issuer = None;
    for url in well_known(server, "oauth-protected-resource") {
        if let Some(meta) = get_json(http, &url).await {
            issuer = meta.pointer("/authorization_servers/0").and_then(Value::as_str).map(str::to_owned);
            break;
        }
    }
    // Without the resource's metadata, the server's own address is where to sign in.
    let issuer = match issuer {
        Some(issuer) => issuer,
        None => Url::parse(server).map_err(|e| Error::SignInAt(service, e.to_string()))?.origin().ascii_serialization(),
    };
    let candidates = well_known(&issuer, "oauth-authorization-server")
        .into_iter()
        .chain(well_known(&issuer, "openid-configuration"));
    for url in candidates {
        if let Some(meta) = get_json(http, &url).await
            && let Ok(auth) = serde_json::from_value::<AuthServer>(meta)
        {
            return Ok(auth);
        }
    }
    Err(Error::SignInAt(service, format!("{service} didn't say where to sign in (no authorization server metadata)")))
}

/// The app Savant is registered as with this server: the one registered before (for the same
/// redirect address), or a new registration.
async fn register(
    http: &reqwest::Client,
    secrets: &dyn SecretStore,
    auth: &AuthServer,
    server: &str,
    redirect_uri: &str,
    service: &'static str,
) -> Result<Registration> {
    let key = registration_key(server);
    if let Some(saved) = secrets.get(&key)?.and_then(|json| serde_json::from_str::<Registration>(&json).ok())
        && saved.redirect_uri == redirect_uri
    {
        return Ok(saved);
    }
    let endpoint = auth
        .registration_endpoint
        .as_deref()
        .ok_or_else(|| Error::SignInAt(service, format!("{service} doesn't let apps register themselves")))?;
    let response = http
        .post(endpoint)
        .json(&json!({
            "client_name": "Savant",
            "redirect_uris": [redirect_uri],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        }))
        .send()
        .await
        .map_err(|e| Error::Unreachable(service, e.to_string()))?;
    let status = response.status();
    let body = response.text().await.map_err(|e| Error::Unreachable(service, e.to_string()))?;
    if !status.is_success() {
        return Err(Error::SignInAt(service, format!("registering Savant failed: {}", error_text(status, &body))));
    }
    let answer: Value = serde_json::from_str(&body).map_err(|e| Error::SignInAt(service, e.to_string()))?;
    let client_id = answer
        .get("client_id")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::SignInAt(service, format!("{service} registered Savant without a client id")))?;
    let registration = Registration {
        client_id: client_id.to_owned(),
        client_secret: answer.get("client_secret").and_then(Value::as_str).map(str::to_owned),
        redirect_uri: redirect_uri.to_owned(),
    };
    let json = serde_json::to_string(&registration).map_err(|e| Error::Keychain(e.to_string()))?;
    secrets.set(&key, &json)?;
    Ok(registration)
}

// ---------------------------------------------------------------------------------------------
// Calls

/// A tool the server offers, and the arguments it takes.
#[derive(Debug, Clone)]
pub(crate) struct Tool {
    pub name: String,
    pub arguments: Vec<String>,
}

/// What a tool answered: its text, and its structured answer when it gave one.
#[derive(Debug, Clone, Default)]
pub(crate) struct Answer {
    pub text: String,
    pub structured: Option<Value>,
}

impl Answer {
    /// The answer as JSON: the structured one, or the text when it is JSON.
    pub fn json(&self) -> Option<Value> {
        self.structured.clone().or_else(|| serde_json::from_str(self.text.trim()).ok())
    }
}

#[derive(Default)]
struct State {
    tokens: Option<Tokens>,
    session: Option<String>,
    /// The protocol version agreed on; `None` until initialized.
    protocol: Option<String>,
    tools: Option<Vec<Tool>>,
}

/// One MCP server, signed in.
pub(crate) struct Mcp {
    http: reqwest::Client,
    url: String,
    service: &'static str,
    /// Where the sign-in is kept (refreshed tokens are saved back); `None` while signing in.
    store: Option<(Arc<dyn SecretStore>, String)>,
    /// Calls go one at a time: it keeps the session and token refreshes simple, and these servers
    /// limit how fast they may be called anyway.
    state: tokio::sync::Mutex<State>,
    next_id: std::sync::atomic::AtomicU64,
}

impl Mcp {
    pub fn new(
        http: reqwest::Client,
        url: &str,
        service: &'static str,
        tokens: Option<Tokens>,
        store: Option<(Arc<dyn SecretStore>, String)>,
    ) -> Self {
        Self {
            http,
            url: url.to_owned(),
            service,
            store,
            state: tokio::sync::Mutex::new(State { tokens, ..Default::default() }),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }

    /// The tokens as they are now (refreshed, maybe).
    pub async fn tokens(&self) -> Option<Tokens> {
        self.state.lock().await.tokens.clone()
    }

    /// The tools the server offers (asked once per session).
    pub async fn tools(&self) -> Result<Vec<Tool>> {
        let mut st = self.state.lock().await;
        if let Some(tools) = &st.tools {
            return Ok(tools.clone());
        }
        let result = self.rpc(&mut st, "tools/list", json!({})).await?;
        let tools: Vec<Tool> = result
            .get("tools")
            .and_then(Value::as_array)
            .map(|tools| {
                tools
                    .iter()
                    .filter_map(|t| {
                        let name = t.get("name")?.as_str()?.to_owned();
                        let arguments = t
                            .pointer("/inputSchema/properties")
                            .and_then(Value::as_object)
                            .map(|p| p.keys().cloned().collect())
                            .unwrap_or_default();
                        Some(Tool { name, arguments })
                    })
                    .collect()
            })
            .unwrap_or_default();
        st.tools = Some(tools.clone());
        Ok(tools)
    }

    /// Calls a tool. A tool's own error comes back as an error, in its words.
    pub async fn call(&self, tool: &str, arguments: Value) -> Result<Answer> {
        let mut st = self.state.lock().await;
        let result = self.rpc(&mut st, "tools/call", json!({ "name": tool, "arguments": arguments })).await?;
        let text = result
            .get("content")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter(|i| i.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|i| i.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default();
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            return Err(if mentions_rate_limit(&text) {
                self.busy(None)
            } else {
                Error::Service(format!("{} said: {}", self.service, crate::excerpt(&text, 300)))
            });
        }
        let structured = result.get("structuredContent").filter(|v| !v.is_null()).cloned();
        Ok(Answer { text, structured })
    }

    fn busy(&self, retry_after: Option<u64>) -> Error {
        let when = match retry_after {
            Some(s) if s > 0 => format!("try again in {s} seconds"),
            _ => "try again in a few seconds".to_owned(),
        };
        Error::Service(format!("{} is getting too many requests just now — {when}", self.service))
    }

    /// One request and its answer, in a ready session.
    async fn rpc(&self, st: &mut State, method: &str, params: Value) -> Result<Value> {
        self.ready(st).await?;
        let id = self.next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let body = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut response = self.exchange(st, &body).await?;
        // The server forgot the session (it restarted, or it timed out): start a new one, once.
        if response.status() == StatusCode::NOT_FOUND && st.session.is_some() {
            st.session = None;
            st.protocol = None;
            st.tools = None;
            self.initialize(st).await?;
            response = self.exchange(st, &body).await?;
        }
        self.answer(response, id).await
    }

    /// Makes sure there are tokens, fresh ones, and a session.
    async fn ready(&self, st: &mut State) -> Result<()> {
        if st.tokens.is_none() {
            st.tokens = match &self.store {
                Some((secrets, key)) => Tokens::load(secrets.as_ref(), key)?,
                None => None,
            };
        }
        let tokens = st.tokens.as_ref().ok_or(Error::Expired(self.service))?;
        let stale = tokens.expires_at > 0 && tokens.expires_at - 60 <= chrono::Utc::now().timestamp();
        if stale && tokens.refresh_token.is_some() {
            self.refresh(st).await?;
        }
        if st.protocol.is_none() {
            self.initialize(st).await?;
        }
        Ok(())
    }

    async fn initialize(&self, st: &mut State) -> Result<()> {
        let id = self.next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0", "id": id, "method": "initialize",
            "params": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": { "name": "Savant", "version": env!("CARGO_PKG_VERSION") },
            },
        });
        let response = self.exchange(st, &body).await?;
        st.session = session_id(response.headers());
        let result = self.answer(response, id).await?;
        let protocol = result.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL_VERSION).to_owned();
        st.protocol = Some(protocol);
        let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        let response = self.exchange(st, &note).await?;
        if !response.status().is_success() {
            return Err(self.failure(response).await);
        }
        Ok(())
    }

    /// Posts one message; an access token the server no longer takes is refreshed, once.
    async fn exchange(&self, st: &mut State, body: &Value) -> Result<reqwest::Response> {
        let mut refreshed = false;
        loop {
            let tokens = st.tokens.as_ref().ok_or(Error::Expired(self.service))?;
            let mut request = self
                .http
                .post(&self.url)
                .bearer_auth(&tokens.access_token)
                .header(ACCEPT, "application/json, text/event-stream")
                .json(body);
            if let Some(session) = &st.session {
                request = request.header("Mcp-Session-Id", session);
            }
            if let Some(protocol) = &st.protocol {
                request = request.header("MCP-Protocol-Version", protocol);
            }
            let response = request.send().await.map_err(|e| Error::Unreachable(self.service, e.to_string()))?;
            if response.status() == StatusCode::UNAUTHORIZED {
                if refreshed || tokens.refresh_token.is_none() {
                    return Err(Error::Expired(self.service));
                }
                self.refresh(st).await?;
                refreshed = true;
                continue;
            }
            return Ok(response);
        }
    }

    /// Refreshes the access token and saves the new tokens. When the refresh token was already
    /// used (another program refreshed a moment earlier), that program's new tokens are taken.
    async fn refresh(&self, st: &mut State) -> Result<()> {
        let tokens = st.tokens.as_mut().ok_or(Error::Expired(self.service))?;
        let used = tokens.refresh_token.clone();
        match refresh(&self.http, tokens, self.service).await {
            Ok(()) => {
                if let Some((secrets, key)) = &self.store {
                    tokens.save(secrets.as_ref(), key)?;
                }
                Ok(())
            }
            Err(Error::Expired(service)) => {
                if let Some((secrets, key)) = &self.store
                    && let Ok(Some(latest)) = Tokens::load(secrets.as_ref(), key)
                    && latest.refresh_token != used
                {
                    *tokens = latest;
                    return Ok(());
                }
                Err(Error::Expired(service))
            }
            Err(e) => Err(e),
        }
    }

    /// The answer to request `id`, from a JSON body or an event stream.
    async fn answer(&self, response: reqwest::Response, id: u64) -> Result<Value> {
        if !response.status().is_success() {
            return Err(self.failure(response).await);
        }
        let streamed = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        let message = if streamed {
            self.read_stream(response, id).await?
        } else {
            let body = response.text().await.map_err(|e| Error::Unreachable(self.service, e.to_string()))?;
            let value: Value = serde_json::from_str(&body)
                .map_err(|_| Error::Service(format!("{} sent an answer Savant couldn't read", self.service)))?;
            match value {
                Value::Array(items) => items.into_iter().find(|m| is_answer(m, id)),
                one => Some(one).filter(|m| is_answer(m, id)),
            }
            .ok_or_else(|| Error::Service(format!("{} didn't answer the request", self.service)))?
        };
        if let Some(error) = message.get("error") {
            let text = error.get("message").and_then(Value::as_str).unwrap_or("an error").to_owned();
            let data = error.get("data").map(Value::to_string).unwrap_or_default();
            if mentions_rate_limit(&text) || mentions_rate_limit(&data) {
                return Err(self.busy(None));
            }
            return Err(Error::Service(format!("{} said: {}", self.service, crate::excerpt(&text, 300))));
        }
        Ok(message.get("result").cloned().unwrap_or(Value::Null))
    }

    /// Reads an event stream until the answer to `id` arrives (other messages are skipped).
    async fn read_stream(&self, mut response: reqwest::Response, id: u64) -> Result<Value> {
        let mut buffer = String::new();
        let mut pending = Vec::new();
        loop {
            // Whole events are separated by a blank line.
            while let Some(end) = buffer.find("\n\n") {
                let event: String = buffer.drain(..end + 2).collect();
                let data: Vec<&str> = event
                    .lines()
                    .filter_map(|l| l.strip_prefix("data:"))
                    .map(|d| d.strip_prefix(' ').unwrap_or(d))
                    .collect();
                if let Ok(message) = serde_json::from_str::<Value>(&data.join("\n"))
                    && is_answer(&message, id)
                {
                    return Ok(message);
                }
            }
            match response.chunk().await.map_err(|e| Error::Unreachable(self.service, e.to_string()))? {
                Some(chunk) => {
                    pending.extend_from_slice(&chunk);
                    // Only whole characters: a chunk can end inside one.
                    let upto = match std::str::from_utf8(&pending) {
                        Ok(_) => pending.len(),
                        Err(e) => e.valid_up_to(),
                    };
                    let text: Vec<u8> = pending.drain(..upto).collect();
                    buffer.push_str(&String::from_utf8_lossy(&text).replace("\r\n", "\n"));
                }
                None if !buffer.trim().is_empty() => buffer.push_str("\n\n"),
                None => return Err(Error::Service(format!("{} didn't answer the request", self.service))),
            }
        }
    }

    /// An error answer in plain words. Too many requests says so, with when to try again.
    async fn failure(&self, response: reqwest::Response) -> Error {
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            let after =
                response.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok());
            return self.busy(after);
        }
        let body = response.text().await.unwrap_or_default();
        if status == StatusCode::FORBIDDEN {
            return Error::Service(format!(
                "{} didn't allow this ({}) — the sign-in may not have the permission, or a workspace admin hasn't approved the app",
                self.service,
                error_text(status, &body)
            ));
        }
        Error::Service(format!("{} said: {}", self.service, error_text(status, &body)))
    }
}

fn session_id(headers: &HeaderMap) -> Option<String> {
    headers.get("mcp-session-id").and_then(|v| v.to_str().ok()).map(str::to_owned)
}

fn is_answer(message: &Value, id: u64) -> bool {
    message.get("id").and_then(Value::as_u64) == Some(id)
        && (message.get("result").is_some() || message.get("error").is_some())
}

fn mentions_rate_limit(text: &str) -> bool {
    let text = text.to_lowercase();
    text.contains("rate_limit")
        || text.contains("rate limit")
        || text.contains("ratelimit")
        || text.contains("too many requests")
}

/// How long one call to an MCP server may take.
pub(crate) const CALL_TIMEOUT: Duration = Duration::from_secs(60);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_is_looked_for_with_the_path_first() {
        assert_eq!(
            well_known("https://mcp.notion.com/mcp", "oauth-protected-resource"),
            [
                "https://mcp.notion.com/.well-known/oauth-protected-resource/mcp",
                "https://mcp.notion.com/.well-known/oauth-protected-resource"
            ]
        );
        assert_eq!(
            well_known("https://mcp.slack.com", "oauth-authorization-server"),
            ["https://mcp.slack.com/.well-known/oauth-authorization-server"]
        );
    }

    #[test]
    fn tokens_come_from_the_top_or_from_slacks_authed_user() {
        let notion = Granted::from_answer(&json!({ "access_token": "a", "refresh_token": "r", "expires_in": 60 }))
            .expect("tokens");
        assert_eq!((notion.access_token.as_str(), notion.refresh_token.as_deref()), ("a", Some("r")));
        assert!(notion.expires_at > 0);
        let slack =
            Granted::from_answer(&json!({ "ok": true, "authed_user": { "access_token": "xoxp" } })).expect("tokens");
        assert_eq!((slack.access_token.as_str(), slack.refresh_token, slack.expires_at), ("xoxp", None, 0));
        assert!(Granted::from_answer(&json!({ "ok": true })).is_none());
    }
}
