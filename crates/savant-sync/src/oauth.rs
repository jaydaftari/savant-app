//! Signing in with Google on this computer — the "installed app" flow. Savant opens the browser at
//! Google's consent page and listens on a one-time local address (127.0.0.1, random port) for the
//! answer. PKCE ties the answer to this sign-in, and a random `state` rejects anything else. Only
//! read-only scopes are requested.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

use crate::{Endpoints, Error, Result};
use savant_core::GoogleApp;

pub const GMAIL_SCOPE: &str = "https://www.googleapis.com/auth/gmail.readonly";
pub const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive.readonly";
pub const CALENDAR_SCOPE: &str = "https://www.googleapis.com/auth/calendar.readonly";
pub const CONTACTS_SCOPE: &str = "https://www.googleapis.com/auth/contacts.readonly";
pub const YOUTUBE_SCOPE: &str = "https://www.googleapis.com/auth/youtube.readonly";

/// The read-only permission a Google service needs.
pub fn google_scope(service: &str) -> Option<&'static str> {
    Some(match service {
        "gmail" => GMAIL_SCOPE,
        "drive" => DRIVE_SCOPE,
        "calendar" => CALENDAR_SCOPE,
        "contacts" => CONTACTS_SCOPE,
        "youtube" => YOUTUBE_SCOPE,
        _ => return None,
    })
}

/// How long to wait for the person to finish in the browser.
pub(crate) const SIGN_IN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

#[derive(Debug, Clone)]
pub struct SignIn {
    /// The account's email address.
    pub account: String,
    pub refresh_token: String,
    pub scopes: Vec<String>,
}

#[derive(Deserialize)]
pub(crate) struct TokenResponse {
    pub access_token: String,
    #[serde(default)]
    pub expires_in: Option<u64>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub id_token: Option<String>,
}

/// Runs the whole sign-in: `open` is called with the consent page URL (open it in the browser).
pub async fn sign_in(
    http: &reqwest::Client,
    app: &GoogleApp,
    endpoints: &Endpoints,
    scopes: &[&str],
    open: impl FnOnce(&str) -> std::io::Result<()>,
) -> Result<SignIn> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let redirect = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
    let (verifier, challenge) = pkce();
    let state = random_token(16);
    let scope = std::iter::once("openid email").chain(scopes.iter().copied()).collect::<Vec<_>>().join(" ");

    let mut url = Url::parse(&endpoints.auth).map_err(|e| Error::SignIn(e.to_string()))?;
    url.query_pairs_mut()
        .append_pair("client_id", &app.client_id)
        .append_pair("redirect_uri", &redirect)
        .append_pair("response_type", "code")
        .append_pair("scope", &scope)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &state)
        .append_pair("access_type", "offline")
        // The account chooser always comes first, so a second account can be added: without it
        // Google goes straight to the one account the browser is signed in to.
        .append_pair("prompt", "select_account consent")
        .append_pair("include_granted_scopes", "true");
    open(url.as_str()).map_err(|e| Error::SignIn(format!("couldn't open the browser: {e}")))?;

    let code = tokio::time::timeout(SIGN_IN_TIMEOUT, wait_for_code(&listener, &state, "/"))
        .await
        .map_err(|_| Error::SignIn("no answer from the browser within 5 minutes".into()))??
        .map_err(Error::SignIn)?;

    let response = http
        .post(&endpoints.token)
        .form(&[
            ("code", code.as_str()),
            ("client_id", app.client_id.as_str()),
            ("client_secret", app.client_secret.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("grant_type", "authorization_code"),
            ("code_verifier", verifier.as_str()),
        ])
        .send()
        .await?;
    if !response.status().is_success() {
        return Err(Error::SignIn(google_error(response).await));
    }
    let tokens: TokenResponse = response.json().await?;
    let refresh_token = tokens
        .refresh_token
        .ok_or_else(|| Error::SignIn("Google didn't return a long-lived sign-in; try again".into()))?;
    let account = tokens
        .id_token
        .as_deref()
        .and_then(email_from_id_token)
        .ok_or_else(|| Error::SignIn("Google didn't say which account signed in".into()))?;
    let scopes = tokens.scope.unwrap_or_default().split_whitespace().map(str::to_owned).collect();
    Ok(SignIn { account, refresh_token, scopes })
}

/// A PKCE pair: the secret verifier (43 characters) and its S256 challenge.
pub(crate) fn pkce() -> (String, String) {
    let verifier = random_token(32);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

/// The answer the browser brought back: the code, or why there isn't one ("you declined").
pub(crate) type Answer = std::result::Result<String, String>;

/// Accepts browser requests on the loopback address until one to `path` carries our `state` and a
/// code (or a refusal).
pub(crate) async fn wait_for_code(listener: &TcpListener, state: &str, path: &str) -> Result<Answer> {
    // Each connection is handled on its own, with a short read limit, so a silent connection (a
    // browser's speculative pre-connect, another program) can't hold up the real answer.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Answer>(1);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let (tx, state, path) = (tx.clone(), state.to_owned(), path.to_owned());
                tokio::spawn(async move {
                    if let Ok(Some(outcome)) = tokio::time::timeout(READ_LIMIT, handle(stream, &state, &path)).await {
                        let _ = tx.send(outcome).await;
                    }
                });
            }
            Some(outcome) = rx.recv() => return Ok(outcome),
        }
    }
}

/// How long one browser connection may take to send its request.
const READ_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// One request to the loopback address: `Some` when it carried the answer (a code or a refusal).
async fn handle(mut stream: tokio::net::TcpStream, state: &str, path: &str) -> Option<Answer> {
    let mut buf = vec![0u8; 8192];
    let mut len = 0;
    // Read just the request head.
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
    if url.path() != path {
        respond(&mut stream, 404, "Not found").await;
        return None;
    }
    let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    if param("state").as_deref() != Some(state) {
        respond(&mut stream, 400, "This sign-in link has expired. Go back to Savant and try again.").await;
        return None;
    }
    if let Some(error) = param("error") {
        respond(&mut stream, 200, "Sign-in was cancelled. You can close this tab.").await;
        return Some(Err(if error == "access_denied" { "you declined".into() } else { error }));
    }
    if let Some(code) = param("code") {
        respond(&mut stream, 200, "You're signed in to Savant. You can close this tab and go back to the app.").await;
        return Some(Ok(code));
    }
    respond(&mut stream, 400, "Bad request").await;
    None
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

/// A fresh access token for a stored refresh token.
pub(crate) async fn refresh(
    http: &reqwest::Client,
    app: &GoogleApp,
    endpoints: &Endpoints,
    refresh_token: &str,
) -> Result<TokenResponse> {
    let response = http
        .post(&endpoints.token)
        .form(&[
            ("client_id", app.client_id.as_str()),
            ("client_secret", app.client_secret.as_str()),
            ("refresh_token", refresh_token),
            ("grant_type", "refresh_token"),
        ])
        .send()
        .await?;
    if response.status().is_success() {
        return Ok(response.json().await?);
    }
    let message = google_error(response).await;
    if message.contains("invalid_grant") {
        return Err(Error::SignInExpired);
    }
    Err(Error::Api(message))
}

/// The email claim of an ID token received directly from Google's token endpoint over TLS.
pub(crate) fn email_from_id_token(id_token: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    claims.get("email")?.as_str().map(str::to_lowercase)
}

pub(crate) async fn google_error(response: reqwest::Response) -> String {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    error_text(status, &body)
}

/// A service's error answer in a few words: `400 Bad Request: invalid_grant …` or the `message`.
pub(crate) fn error_text(status: reqwest::StatusCode, body: &str) -> String {
    let detail = serde_json::from_str::<serde_json::Value>(body).ok().and_then(|v| match v.get("error") {
        Some(serde_json::Value::String(code)) => {
            let description = v.get("error_description").and_then(|d| d.as_str()).unwrap_or_default();
            Some(format!("{code} {description}").trim().to_owned())
        }
        Some(other) => Some(other.get("message").and_then(|m| m.as_str()).unwrap_or_default().to_owned()),
        // GitHub: `{"message": …}`.
        None => v.get("message").and_then(|m| m.as_str()).map(str::to_owned),
    });
    format!("{status}: {}", detail.as_deref().unwrap_or(body)).chars().take(300).collect()
}

pub(crate) fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::fill(&mut buf[..]);
    URL_SAFE_NO_PAD.encode(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_account_comes_from_the_id_token() {
        let claims = URL_SAFE_NO_PAD.encode(br#"{"email":"Alex@Gmail.com","sub":"1"}"#);
        assert_eq!(email_from_id_token(&format!("h.{claims}.s")).as_deref(), Some("alex@gmail.com"));
        assert_eq!(email_from_id_token("not-a-token"), None);
    }

    #[test]
    fn tokens_are_long_and_url_safe() {
        let token = random_token(32);
        assert_eq!(token.len(), 43);
        assert!(token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert_ne!(token, random_token(32));
    }
}
