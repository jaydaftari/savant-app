//! "Continue with ChatGPT": sign in with a ChatGPT account so answers inside Savant can use the
//! person's ChatGPT plan (Plus or Pro) instead of an API key. This is OpenAI's official Sign in with
//! ChatGPT for open-source and local apps:
//!
//! - The first sign-in registers this computer (`dynamic_agent_client` + a host id) and OpenAI
//!   issues a client id, kept for every later sign-in.
//! - Authorization code + PKCE on a one-time loopback address (`http://127.0.0.1:<port>/callback`),
//!   no client secret.
//! - Access tokens last an hour and are refreshed here; the refresh token and everything else lives
//!   in the system keychain, never in the drive.
//! - Plan usage only works when the token was granted `chatgpt.tokens.use.direct`.
//!
//! Signing in doesn't give Savant the person's ChatGPT conversations, and requests only carry what
//! the answer loop reads from the drive.

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use crate::secrets::SecretStore;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Sign in with ChatGPT didn't finish: {0}")]
    SignIn(String),
    #[error("sign in with ChatGPT in Settings to use your ChatGPT plan")]
    NotSignedIn,
    #[error("the ChatGPT sign-in has expired or was revoked — sign in with ChatGPT again")]
    Expired,
    #[error("OpenAI said: {0}")]
    Api(String),
    #[error("couldn't reach OpenAI: {0}")]
    Network(#[from] reqwest::Error),
    #[error("keychain: {0}")]
    Keychain(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl From<crate::Error> for Error {
    fn from(e: crate::Error) -> Self {
        Self::Keychain(e.to_string())
    }
}

pub const ISSUER: &str = "https://auth.openai.com";
pub const RESOURCE: &str = "https://api.openai.com/v1";
/// The permission to use the person's ChatGPT plan for requests.
pub const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// Where people see and limit what apps use of their plan.
pub const MANAGE_USAGE_URL: &str = "https://chatgpt.com/settings/usage";

/// Whether ChatGPT refused an answer because the plan no longer offers the model asked for
/// ("The 'gpt-5.5' model is not supported when using Codex with a ChatGPT account.").
pub fn model_unavailable(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("model")
        && ["not supported", "unsupported", "does not exist", "not found", "not available"]
            .iter()
            .any(|w| m.contains(w))
}

/// What to use instead of `old`, which the plan no longer offers: the same line of model
/// (`gpt-6-luna` → the newest `…-luna`), else the plan's first one. `models` is as the plan lists them.
pub fn replacement_model(old: &str, models: &[(String, String)]) -> Option<(String, String)> {
    let line = old.rsplit('-').next().filter(|l| l.chars().all(char::is_alphabetic) && !l.is_empty());
    let others = models.iter().filter(|(id, _)| id != old);
    line.and_then(|line| models.iter().filter(|(id, _)| id != old).find(|(id, _)| id.ends_with(&format!("-{line}"))))
        .or_else(|| others.clone().next())
        .cloned()
}
const KEYCHAIN_KEY: &str = "chatgpt:credentials";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

/// OpenAI's addresses — swappable so tests can point at a local fake.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub authorize: String,
    pub token: String,
    pub api: String,
    /// OpenID discovery: where the signing keys and the revocation endpoint are.
    pub discovery: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            authorize: format!("{ISSUER}/api/accounts/authorize"),
            token: format!("{ISSUER}/api/accounts/oauth/token"),
            api: RESOURCE.into(),
            discovery: format!("{ISSUER}/.well-known/openid-configuration"),
        }
    }
}

impl Endpoints {
    pub fn all_at(base: &str) -> Self {
        Self {
            authorize: format!("{base}/api/accounts/authorize"),
            token: format!("{base}/api/accounts/oauth/token"),
            api: format!("{base}/v1"),
            discovery: format!("{base}/.well-known/openid-configuration"),
        }
    }
}

/// Refreshes in this program run one at a time, so two at once never race a rotating token.
/// (Another program refreshing meanwhile is caught by reading the keychain again.)
static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// What's kept in the keychain. The registration (client id, host id) outlives signing out, so the
/// next sign-in reuses it as OpenAI asks.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Credentials {
    pub client_id: String,
    /// One per computer: `urn:uuid:…`.
    pub host_id: String,
    pub email: Option<String>,
    /// The account (`sub` of the ID token).
    pub subject: String,
    pub id_token: String,
    pub access_token: String,
    pub refresh_token: String,
    /// Unix seconds.
    pub expires_at: i64,
    pub scopes: Vec<String>,
}

impl Credentials {
    pub fn signed_in(&self) -> bool {
        !self.refresh_token.is_empty()
    }

    /// Whether requests can use the person's ChatGPT plan.
    pub fn can_use_plan(&self) -> bool {
        self.signed_in() && self.scopes.iter().any(|s| s == PLAN_SCOPE)
    }
}

/// What the app shows about the sign-in.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub signed_in: bool,
    pub email: Option<String>,
    pub plan: bool,
}

pub fn load(secrets: &dyn SecretStore) -> Result<Option<Credentials>> {
    let Some(json) = secrets.get(KEYCHAIN_KEY)? else { return Ok(None) };
    Ok(serde_json::from_str(&json).ok())
}

fn save(secrets: &dyn SecretStore, credentials: &Credentials) -> Result<()> {
    let json = serde_json::to_string(credentials).map_err(|e| Error::Keychain(e.to_string()))?;
    Ok(secrets.set(KEYCHAIN_KEY, &json)?)
}

pub fn status(secrets: &dyn SecretStore) -> Result<Status> {
    let credentials = load(secrets)?.unwrap_or_default();
    Ok(Status {
        signed_in: credentials.signed_in(),
        email: credentials.email.clone(),
        plan: credentials.can_use_plan(),
    })
}

/// Forgets the tokens but keeps the registration and the account, so signing in again (after the
/// sign-in expired or was revoked) goes straight back to the same account.
fn drop_tokens(secrets: &dyn SecretStore) -> Result<()> {
    if let Some(credentials) = load(secrets)? {
        let kept = Credentials {
            client_id: credentials.client_id,
            host_id: credentials.host_id,
            email: credentials.email,
            subject: credentials.subject,
            id_token: credentials.id_token,
            ..Default::default()
        };
        save(secrets, &kept)?;
    }
    Ok(())
}

pub struct ChatGpt<'a> {
    secrets: &'a dyn SecretStore,
    endpoints: Endpoints,
    http: reqwest::Client,
}

impl<'a> ChatGpt<'a> {
    pub fn new(secrets: &'a dyn SecretStore) -> Self {
        Self::with_endpoints(secrets, Endpoints::default())
    }

    pub fn with_endpoints(secrets: &'a dyn SecretStore, endpoints: Endpoints) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_default();
        Self { secrets, endpoints, http }
    }

    /// Opens the browser (through `open_browser`) at OpenAI's sign-in page and waits for the answer.
    /// `allow_plan` asks again for permission to use the plan (after it was declined once).
    ///
    /// The browser is sent to a one-time local address that forwards to OpenAI, so nothing in the
    /// sign-in request (like the saved ID token, used to skip the account picker) appears in the
    /// command that opens it.
    pub async fn sign_in(
        &self,
        app_name: &str,
        allow_plan: bool,
        open_browser: impl FnOnce(&str) -> std::result::Result<(), String>,
    ) -> Result<Status> {
        let saved = load(self.secrets)?.unwrap_or_default();
        let host_id = if saved.host_id.is_empty() { new_host_id() } else { saved.host_id.clone() };
        let registered = !saved.client_id.is_empty();
        // The same account again (its sign-in expired, or plan use is being allowed): go straight to it.
        let same_account = registered && !saved.id_token.is_empty();

        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let base = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
        let redirect_uri = format!("{base}/callback");
        let (state, nonce, verifier, start) = (random_token(32), random_token(32), random_token(48), random_token(16));
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));

        let mut url = Url::parse(&self.endpoints.authorize).map_err(|e| Error::SignIn(e.to_string()))?;
        {
            let mut q = url.query_pairs_mut();
            if registered {
                q.append_pair("client_id", &saved.client_id);
                if same_account {
                    q.append_pair("id_token_hint", &saved.id_token);
                    if let Some(email) = &saved.email {
                        q.append_pair("login_hint", email);
                    }
                }
            } else {
                q.append_pair("client_id", "dynamic_agent_client");
                q.append_pair("agent_name_hint", app_name);
            }
            if allow_plan {
                q.append_pair("prompt", "consent");
            }
            q.append_pair("ext_agent_host_id", &host_id)
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", &redirect_uri)
                .append_pair("scope", SCOPES)
                .append_pair("resource", RESOURCE)
                .append_pair("state", &state)
                .append_pair("nonce", &nonce)
                .append_pair("code_challenge_method", "S256")
                .append_pair("code_challenge", &challenge);
        }
        let flow = Flow { state: state.clone(), start: start.clone(), authorize: url.to_string() };
        open_browser(&format!("{base}/start?k={start}")).map_err(Error::SignIn)?;

        let callback = tokio::time::timeout(SIGN_IN_TIMEOUT, wait_for_callback(&listener, &flow))
            .await
            .map_err(|_| Error::SignIn("no answer from the browser within 5 minutes".into()))??;
        let client_id = match (callback.client_id, registered) {
            (Some(issued), true) if issued != saved.client_id => {
                return Err(Error::SignIn("OpenAI answered for a different app registration".into()));
            }
            (Some(issued), _) if issued != "dynamic_agent_client" => issued,
            (_, true) => saved.client_id.clone(),
            _ => return Err(Error::SignIn("OpenAI didn't register Savant on this computer".into())),
        };

        let tokens = self
            .token_request(&[
                ("grant_type", "authorization_code"),
                ("client_id", &client_id),
                ("code", &callback.code),
                ("code_verifier", &verifier),
                ("redirect_uri", &redirect_uri),
                ("resource", RESOURCE),
            ])
            .await?;
        let id_token = tokens.id_token.clone().ok_or_else(|| Error::SignIn("no ID token came back".into()))?;
        let claims = check_id_token(&id_token, &client_id, &nonce)?;
        self.check_signature(&id_token).await?;
        // Going back to a saved account must stay on that account.
        if same_account && !saved.subject.is_empty() && claims.subject != saved.subject {
            return Err(Error::SignIn("a different ChatGPT account signed in — sign out first to use another".into()));
        }
        let credentials = Credentials {
            client_id,
            host_id,
            email: claims.email,
            subject: claims.subject,
            id_token,
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token.ok_or_else(|| Error::SignIn("no refresh token came back".into()))?,
            expires_at: chrono::Utc::now().timestamp() + tokens.expires_in.unwrap_or(3600),
            scopes: tokens.scope.unwrap_or_default().split_whitespace().map(str::to_owned).collect(),
        };
        save(self.secrets, &credentials)?;
        Ok(Status { signed_in: true, email: credentials.email.clone(), plan: credentials.can_use_plan() })
    }

    /// Signs out: OpenAI is told to end the sign-in (the refresh token is revoked), then this computer
    /// forgets it, keeping only its own id — the next sign-in can be any account. Returns whether
    /// OpenAI confirmed; if it couldn't be reached, this computer forgets it anyway. (To stop Savant
    /// for good, people can also disconnect it in ChatGPT under Security and login → Sign in with.)
    pub async fn sign_out(&self) -> Result<bool> {
        let Some(saved) = load(self.secrets)? else { return Ok(true) };
        let mut revoked = saved.refresh_token.is_empty();
        if !revoked && let Ok(endpoint) = self.discover().await.map(|d| d.revocation_endpoint) {
            for attempt in 0..3 {
                let sent = self
                    .http
                    .post(&endpoint)
                    .form(&[
                        ("token", saved.refresh_token.as_str()),
                        ("token_type_hint", "refresh_token"),
                        ("client_id", saved.client_id.as_str()),
                    ])
                    .send()
                    .await;
                match sent {
                    Ok(response) => {
                        revoked = response.status().is_success();
                        break;
                    }
                    Err(_) if attempt < 2 => tokio::time::sleep(Duration::from_millis(500 << attempt)).await,
                    Err(_) => {}
                }
            }
        }
        save(self.secrets, &Credentials { host_id: saved.host_id, ..Default::default() })?;
        Ok(revoked)
    }

    /// A valid access token for requests that use the person's plan, refreshed when it's about to
    /// expire.
    pub async fn access_token(&self) -> Result<String> {
        self.access_token_for(Duration::from_secs(120)).await
    }

    /// The same, still valid for at least `valid_for` (an answer can take several minutes).
    pub async fn access_token_for(&self, valid_for: Duration) -> Result<String> {
        let margin = i64::try_from(valid_for.as_secs()).unwrap_or(i64::MAX);
        let fresh = |c: &Credentials| c.expires_at - chrono::Utc::now().timestamp() > margin;
        let check = |c: Option<Credentials>| -> Result<Credentials> {
            let c = c.filter(Credentials::signed_in).ok_or(Error::NotSignedIn)?;
            if !c.can_use_plan() {
                return Err(Error::Api(
                    "your ChatGPT account didn't allow using its plan here — choose Allow plan use in Settings, or use an Anthropic key"
                        .into(),
                ));
            }
            Ok(c)
        };
        let credentials = check(load(self.secrets)?)?;
        if fresh(&credentials) {
            return Ok(credentials.access_token);
        }
        let _one_at_a_time = REFRESH.lock().await;
        // Someone else may have refreshed while this waited.
        let mut credentials = check(load(self.secrets)?)?;
        if fresh(&credentials) {
            return Ok(credentials.access_token);
        }
        let used = credentials.refresh_token.clone();
        let refreshed = self
            .token_request(&[
                ("grant_type", "refresh_token"),
                ("client_id", &credentials.client_id),
                ("refresh_token", &used),
                ("resource", RESOURCE),
            ])
            .await;
        let tokens = match refreshed {
            Ok(tokens) => tokens,
            Err(Error::Expired) => {
                // Another program (the app and the command line) may have refreshed with the same
                // token a moment earlier: then its new one is in the keychain, and still good.
                if let Ok(Some(latest)) = load(self.secrets)
                    && latest.signed_in()
                    && latest.refresh_token != used
                {
                    return Ok(latest.access_token);
                }
                drop_tokens(self.secrets)?;
                return Err(Error::Expired);
            }
            Err(e) => return Err(e),
        };
        // Everything is replaced together, as OpenAI asks.
        credentials.access_token = tokens.access_token;
        credentials.expires_at = chrono::Utc::now().timestamp() + tokens.expires_in.unwrap_or(3600);
        if let Some(refresh) = tokens.refresh_token {
            credentials.refresh_token = refresh;
        }
        if let Some(scope) = tokens.scope {
            credentials.scopes = scope.split_whitespace().map(str::to_owned).collect();
        }
        save(self.secrets, &credentials)?;
        Ok(credentials.access_token)
    }

    /// OpenAI's published addresses for signing keys and revocation.
    async fn discover(&self) -> Result<Discovery> {
        let response = self.http.get(&self.endpoints.discovery).send().await?;
        if !response.status().is_success() {
            return Err(Error::Api(error_text(response).await));
        }
        Ok(response.json().await?)
    }

    /// Checks the ID token was signed by OpenAI, against the keys it publishes (RS256).
    async fn check_signature(&self, id_token: &str) -> Result<()> {
        let bad = |why: &str| Error::SignIn(format!("the sign-in couldn't be verified ({why})"));
        let jwks_uri = self.discover().await?.jwks_uri.ok_or_else(|| bad("OpenAI published no signing keys"))?;
        let response = self.http.get(&jwks_uri).send().await?;
        if !response.status().is_success() {
            return Err(Error::Api(error_text(response).await));
        }
        let keys: Value = response.json().await?;
        verify_rs256(id_token, &keys).map_err(bad)
    }

    /// The models this account may use, as (id, name), in OpenAI's order.
    pub async fn models(&self) -> Result<Vec<(String, String)>> {
        let token = self.access_token().await?;
        let response = self.http.get(format!("{}/models", self.endpoints.api)).bearer_auth(token).send().await?;
        if !response.status().is_success() {
            return Err(Error::Api(error_text(response).await));
        }
        let body: Value = response.json().await?;
        let list =
            body.get("models").or_else(|| body.get("data")).and_then(Value::as_array).cloned().unwrap_or_default();
        Ok(list
            .iter()
            .filter(|m| m.get("visibility").and_then(Value::as_str).is_none_or(|v| v == "list"))
            .filter_map(|m| {
                let id = m.get("slug").or_else(|| m.get("id"))?.as_str()?.to_owned();
                let name = m.get("display_name").and_then(Value::as_str).unwrap_or(&id).to_owned();
                Some((id, name))
            })
            .collect())
    }

    /// Where answers are requested.
    pub fn responses_url(&self) -> String {
        format!("{}/responses", self.endpoints.api)
    }

    async fn token_request(&self, form: &[(&str, &str)]) -> Result<TokenResponse> {
        let response = self.http.post(&self.endpoints.token).form(form).send().await?;
        if response.status().is_success() {
            return Ok(response.json().await?);
        }
        let text = error_text(response).await;
        const GONE: [&str; 6] = [
            "invalid_grant",
            "invalid_refresh_token",
            "token_expired",
            "refresh_token_expired",
            "refresh_token_invalidated",
            "refresh_token_reused",
        ];
        if GONE.iter().any(|code| text.contains(code)) {
            return Err(Error::Expired);
        }
        Err(Error::Api(text))
    }
}

#[derive(Deserialize)]
struct Discovery {
    jwks_uri: Option<String>,
    #[serde(default)]
    revocation_endpoint: String,
}

/// The DigestInfo prefix of a SHA-256 hash in a PKCS#1 v1.5 signature.
const SHA256_PREFIX: [u8; 19] =
    [0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20];

/// Verifies a JWT's RS256 signature against a JWKS (`{"keys": [{"kty": "RSA", "kid", "n", "e"}]}`).
fn verify_rs256(token: &str, jwks: &Value) -> std::result::Result<(), &'static str> {
    let mut parts = token.split('.');
    let (Some(head), Some(body), Some(sig), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err("malformed");
    };
    let decode = |part: &str| URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).map_err(|_| "malformed");
    let header: Value = serde_json::from_slice(&decode(head)?).map_err(|_| "malformed")?;
    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err("unexpected signature type");
    }
    let kid = header.get("kid").and_then(Value::as_str);
    let signature = decode(sig)?;
    let hashed = Sha256::digest(format!("{head}.{body}").as_bytes());
    let keys = jwks.get("keys").and_then(Value::as_array).ok_or("no signing keys")?;
    for key in keys {
        let text = |k: &str| key.get(k).and_then(Value::as_str);
        if text("kty") != Some("RSA") || kid.is_some_and(|kid| text("kid") != Some(kid)) {
            continue;
        }
        let (Some(Ok(n)), Some(Ok(e))) = (text("n").map(decode), text("e").map(decode)) else { continue };
        let Ok(public) = rsa::RsaPublicKey::new(rsa::BigUint::from_bytes_be(&n), rsa::BigUint::from_bytes_be(&e))
        else {
            continue;
        };
        let scheme = rsa::Pkcs1v15Sign { hash_len: Some(32), prefix: SHA256_PREFIX.into() };
        if public.verify(scheme, &hashed, &signature).is_ok() {
            return Ok(());
        }
    }
    Err("the signature doesn't match OpenAI's keys")
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    expires_in: Option<i64>,
    scope: Option<String>,
}

struct Claims {
    subject: String,
    email: Option<String>,
}

/// Checks the ID token's issuer, audience, expiry and nonce (its signature is checked separately,
/// against OpenAI's published keys).
fn check_id_token(id_token: &str, client_id: &str, nonce: &str) -> Result<Claims> {
    let bad = |why: &str| Error::SignIn(format!("the sign-in couldn't be verified ({why})"));
    let payload = id_token.split('.').nth(1).ok_or_else(|| bad("malformed"))?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).map_err(|_| bad("malformed"))?;
    let claims: Value = serde_json::from_slice(&bytes).map_err(|_| bad("malformed"))?;
    if claims.get("iss").and_then(Value::as_str) != Some(ISSUER) {
        return Err(bad("issuer"));
    }
    let audience_ok = match claims.get("aud") {
        Some(Value::String(aud)) => aud == client_id,
        Some(Value::Array(list)) => list.iter().any(|a| a.as_str() == Some(client_id)),
        _ => false,
    };
    if !audience_ok {
        return Err(bad("audience"));
    }
    if claims.get("exp").and_then(Value::as_i64).is_none_or(|exp| exp <= chrono::Utc::now().timestamp()) {
        return Err(bad("expired"));
    }
    if claims.get("nonce").and_then(Value::as_str) != Some(nonce) {
        return Err(bad("nonce"));
    }
    let subject = claims.get("sub").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or_else(|| bad("account"))?;
    Ok(Claims {
        subject: subject.to_owned(),
        email: claims.get("email").and_then(Value::as_str).map(str::to_lowercase),
    })
}

struct Callback {
    code: String,
    client_id: Option<String>,
}

/// One sign-in's loopback answers: the one-time start address and the expected `state`.
#[derive(Clone)]
struct Flow {
    state: String,
    start: String,
    authorize: String,
}

/// Accepts browser requests on the loopback address until one carries our `state`.
async fn wait_for_callback(listener: &TcpListener, flow: &Flow) -> Result<Callback> {
    // Each connection on its own, with a short read limit, so a silent one (a browser pre-connect)
    // can't hold up the real answer.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Callback>>(1);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let (tx, flow) = (tx.clone(), flow.clone());
                tokio::spawn(async move {
                    if let Ok(Some(outcome)) = tokio::time::timeout(Duration::from_secs(5), handle(stream, &flow)).await {
                        let _ = tx.send(outcome).await;
                    }
                });
            }
            Some(outcome) = rx.recv() => return outcome,
        }
    }
}

async fn handle(mut stream: tokio::net::TcpStream, flow: &Flow) -> Option<Result<Callback>> {
    let mut buf = vec![0u8; 16384];
    let mut len = 0;
    while len < buf.len() {
        let n = stream.read(&mut buf[len..]).await.ok()?;
        if n == 0 {
            break;
        }
        len += n;
        if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf[..len]);
    let target = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
    let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) else {
        respond(&mut stream, 400, "Bad request").await;
        return None;
    };
    let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    match url.path() {
        // The browser starts here and is sent on to OpenAI.
        "/start" if param("k").as_deref() == Some(flow.start.as_str()) => {
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                flow.authorize
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
            return None;
        }
        "/callback" => {}
        _ => {
            respond(&mut stream, 404, "Not found").await;
            return None;
        }
    }
    if param("state").as_deref() != Some(flow.state.as_str()) {
        respond(&mut stream, 400, "This sign-in link has expired. Go back to Savant and try again.").await;
        return None;
    }
    if let Some(error) = param("error") {
        respond(&mut stream, 200, "Sign-in was cancelled. You can close this tab.").await;
        let why = if error == "access_denied" {
            "it was cancelled, or ChatGPT plan use wasn't allowed for Savant (it needs Plus or Pro)".to_owned()
        } else {
            error
        };
        return Some(Err(Error::SignIn(why)));
    }
    let Some(code) = param("code") else {
        respond(&mut stream, 400, "Bad request").await;
        return None;
    };
    respond(&mut stream, 200, "You're signed in with ChatGPT. You can close this tab and go back to Savant.").await;
    Some(Ok(Callback { code, client_id: param("client_id") }))
}

async fn respond(stream: &mut tokio::net::TcpStream, status: u16, message: &str) {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>Savant</title>\
         <body style=\"font:16px -apple-system,system-ui,sans-serif;color:#0f1729;background:#f6f7f9;display:grid;place-items:center;height:90vh\">\
         <p>{message}</p></body>"
    );
    let reason = if status == 200 { "OK" } else { "Error" };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn error_text(response: reqwest::Response) -> String {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let detail = serde_json::from_str::<Value>(&body).ok().and_then(|v| {
        let error = v.get("error")?;
        Some(match error {
            Value::String(code) => {
                let description = v.get("error_description").and_then(Value::as_str).unwrap_or_default();
                format!("{code} {description}").trim().to_owned()
            }
            other => {
                let code = other.get("code").and_then(Value::as_str).unwrap_or_default();
                let message = other.get("message").and_then(Value::as_str).unwrap_or_default();
                format!("{code} {message}").trim().to_owned()
            }
        })
    });
    format!("{status}: {}", detail.unwrap_or(body)).chars().take(300).collect()
}

/// A random version-4 UUID as a URN, naming this computer to OpenAI.
fn new_host_id() -> String {
    let mut b = [0u8; 16];
    rand::fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("urn:uuid:{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::fill(&mut buf[..]);
    URL_SAFE_NO_PAD.encode(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retired_model_is_noticed_and_replaced_in_its_line() {
        assert!(model_unavailable(
            r#"{"detail":"The 'gpt-5.5' model is not supported when using Codex with a ChatGPT account."}"#
        ));
        assert!(!model_unavailable("rate limit reached"));
        let plan: Vec<(String, String)> = [("gpt-7-sol", "GPT-7-Sol"), ("gpt-7-luna", "GPT-7-Luna")]
            .iter()
            .map(|(a, b)| ((*a).into(), (*b).into()))
            .collect();
        assert_eq!(replacement_model("gpt-6-luna", &plan).map(|m| m.0), Some("gpt-7-luna".into()));
        assert_eq!(replacement_model("gpt-5.5", &plan).map(|m| m.0), Some("gpt-7-sol".into()));
        assert_eq!(replacement_model("gpt-7-sol", &plan[..1]), None);
    }

    fn token(claims: Value) -> String {
        format!("h.{}.s", URL_SAFE_NO_PAD.encode(claims.to_string()))
    }

    #[test]
    fn the_id_token_must_be_for_us_from_openai_and_this_sign_in() {
        let exp = chrono::Utc::now().timestamp() + 600;
        let good = json_claims("oaiapp_1", "n1", exp);
        assert_eq!(check_id_token(&token(good.clone()), "oaiapp_1", "n1").expect("ok").subject, "user-1");
        assert!(check_id_token(&token(good.clone()), "oaiapp_2", "n1").is_err(), "audience");
        assert!(check_id_token(&token(good), "oaiapp_1", "other").is_err(), "nonce");
        assert!(
            check_id_token(&token(json_claims("oaiapp_1", "n1", exp - 1200)), "oaiapp_1", "n1").is_err(),
            "expired"
        );
        let mut forged = json_claims("oaiapp_1", "n1", exp);
        forged["iss"] = "https://evil.example".into();
        assert!(check_id_token(&token(forged), "oaiapp_1", "n1").is_err(), "issuer");
    }

    fn json_claims(aud: &str, nonce: &str, exp: i64) -> Value {
        serde_json::json!({ "iss": ISSUER, "aud": aud, "exp": exp, "nonce": nonce, "sub": "user-1", "email": "Alex@Example.com" })
    }

    #[test]
    fn host_ids_are_uuid_urns() {
        let id = new_host_id();
        assert!(id.starts_with("urn:uuid:") && id.len() == 45, "{id}");
        assert_eq!(&id[23..24], "4");
        assert_ne!(id, new_host_id());
    }
}
