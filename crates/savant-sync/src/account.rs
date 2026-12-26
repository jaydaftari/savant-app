//! A Savant account: sign up and log in with an email and password, served by Neon Auth (managed
//! Better Auth, with users and sessions in the Neon Postgres project).
//!
//! - Requests go from the app process, not the webview: the webview's `tauri://localhost` origin
//!   can't be a trusted origin and WebKit would treat the session cookie as third-party.
//! - Neon Auth's sessions are cookie-only (no bearer tokens), so the session cookie is kept as it
//!   was issued, in the system keychain, and sent back on every request.
//! - Requests carrying the cookie need a trusted `Origin`; [`ORIGIN`] is added to the branch with
//!   `neon neon-auth domain add https://tauri.localhost`.

use std::time::Duration;

use reqwest::header::{COOKIE, ORIGIN as ORIGIN_HEADER, SET_COOKIE};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::secrets::SecretStore;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Api(String),
    #[error("couldn't reach Savant accounts — check your connection")]
    Network(#[from] reqwest::Error),
    #[error("keychain: {0}")]
    Keychain(String),
}

impl From<crate::Error> for Error {
    fn from(e: crate::Error) -> Self {
        Self::Keychain(e.to_string())
    }
}

/// The origin the app sends; it must be in the branch's trusted domains.
pub const ORIGIN: &str = "https://tauri.localhost";
const KEY: &str = "account:session";

/// Who is signed in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
}

/// What Settings shows: signed out, or who is signed in.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Status {
    pub available: bool,
    pub user: Option<User>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    cookie: String,
    user: User,
}

pub struct Account<'a> {
    secrets: &'a dyn SecretStore,
    base: String,
    http: reqwest::Client,
}

impl<'a> Account<'a> {
    /// `base` is the branch's `NEON_AUTH_BASE_URL`.
    pub fn new(secrets: &'a dyn SecretStore, base: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { secrets, base: base.trim_end_matches('/').to_owned(), http })
    }

    pub async fn sign_up(&self, name: &str, email: &str, password: &str) -> Result<User> {
        let body = json!({ "name": name.trim(), "email": email.trim(), "password": password });
        self.start("sign-up/email", body).await
    }

    pub async fn sign_in(&self, email: &str, password: &str) -> Result<User> {
        self.start("sign-in/email", json!({ "email": email.trim(), "password": password })).await
    }

    /// Who is signed in, checked with Neon. A session Neon no longer knows is forgotten; when Neon
    /// can't be reached, the last known user is shown.
    pub async fn status(&self) -> Result<Status> {
        let Some(saved) = self.saved()? else { return Ok(Status { available: true, user: None }) };
        let response = match self
            .http
            .get(self.url("get-session"))
            .header(ORIGIN_HEADER, ORIGIN)
            .header(COOKIE, &saved.cookie)
            .send()
            .await
        {
            Ok(response) => response,
            Err(_) => return Ok(Status { available: true, user: Some(saved.user) }),
        };
        let body: Value = check(response).await?.1;
        match body.get("user").and_then(user) {
            Some(user) => Ok(Status { available: true, user: Some(user) }),
            None => {
                self.secrets.delete(KEY)?;
                Ok(Status { available: true, user: None })
            }
        }
    }

    /// Ends the session with Neon (if it can be reached) and forgets it here either way.
    pub async fn sign_out(&self) -> Result<()> {
        if let Some(saved) = self.saved()? {
            let _ = self
                .http
                .post(self.url("sign-out"))
                .header(ORIGIN_HEADER, ORIGIN)
                .header(COOKIE, &saved.cookie)
                .json(&json!({}))
                .send()
                .await;
        }
        self.secrets.delete(KEY)?;
        Ok(())
    }

    async fn start(&self, path: &str, body: Value) -> Result<User> {
        let response = self.http.post(self.url(path)).header(ORIGIN_HEADER, ORIGIN).json(&body).send().await?;
        let (cookie, body) = check(response).await?;
        let user = body
            .get("user")
            .and_then(user)
            .ok_or_else(|| Error::Api("Savant accounts sent an unexpected reply.".into()))?;
        // With "verify email at sign-up" on, Neon creates the user but starts no session.
        let cookie =
            cookie.ok_or_else(|| Error::Api("Check your email to confirm your address, then log in.".into()))?;
        let saved = Saved { cookie, user: user.clone() };
        self.secrets.set(KEY, &serde_json::to_string(&saved).map_err(|e| Error::Keychain(e.to_string()))?)?;
        Ok(user)
    }

    fn saved(&self) -> Result<Option<Saved>> {
        Ok(self.secrets.get(KEY)?.and_then(|text| serde_json::from_str(&text).ok()))
    }

    fn url(&self, path: &str) -> String {
        format!("{}/{path}", self.base)
    }
}

/// The session cookie (as `name=value`) and the JSON body, or Neon's own message on failure.
async fn check(response: reqwest::Response) -> Result<(Option<String>, Value)> {
    let status = response.status();
    let cookie = response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|v| v.split(';').next())
        .find(|pair| pair.split('=').next().is_some_and(|name| name.ends_with("session_token")) && !pair.ends_with('='))
        .map(str::to_owned);
    let body: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let message =
            body.get("message").and_then(Value::as_str).unwrap_or("Savant accounts couldn't do that right now.");
        return Err(Error::Api(message.to_owned()));
    }
    Ok((cookie, body))
}

fn user(value: &Value) -> Option<User> {
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    Some(User { id: text("id")?, email: text("email")?, name: text("name").unwrap_or_default() })
}
