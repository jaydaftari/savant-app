//! Calling Google APIs for one signed-in account: keeps a fresh access token, retries politely when
//! Google says "slow down", and turns errors into plain messages.

use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use tokio::sync::Mutex;

use crate::oauth::{self, error_text};
use crate::{Endpoints, Error, Result};
use savant_core::GoogleApp;

const MAX_ATTEMPTS: u32 = 6;

pub struct Google {
    http: reqwest::Client,
    pub(crate) endpoints: Endpoints,
    app: GoogleApp,
    refresh_token: String,
    access: Mutex<Option<(String, Instant)>>,
}

impl Google {
    pub fn new(http: reqwest::Client, endpoints: Endpoints, app: GoogleApp, refresh_token: String) -> Self {
        Self { http, endpoints, app, refresh_token, access: Mutex::new(None) }
    }

    async fn token(&self, force_refresh: bool) -> Result<String> {
        let mut access = self.access.lock().await;
        if !force_refresh
            && let Some((token, expires)) = access.as_ref()
            && Instant::now() < *expires
        {
            return Ok(token.clone());
        }
        let fresh = oauth::refresh(&self.http, &self.app, &self.endpoints, &self.refresh_token).await?;
        // Refresh a minute early so a token never expires mid-request.
        let lifetime = Duration::from_secs(fresh.expires_in.unwrap_or(3600).saturating_sub(60));
        *access = Some((fresh.access_token.clone(), Instant::now() + lifetime));
        Ok(fresh.access_token)
    }

    pub async fn get_json<T: DeserializeOwned>(&self, url: &str, query: &[(&str, String)]) -> Result<T> {
        Ok(self.send(url, query).await?.json().await?)
    }

    pub async fn get_bytes(&self, url: &str, query: &[(&str, String)]) -> Result<Vec<u8>> {
        Ok(self.send(url, query).await?.bytes().await?.to_vec())
    }

    async fn send(&self, url: &str, query: &[(&str, String)]) -> Result<reqwest::Response> {
        let mut refreshed = false;
        for attempt in 0..MAX_ATTEMPTS {
            let token = self.token(false).await?;
            let response = self.http.get(url).query(query).bearer_auth(&token).send().await?;
            let status = response.status();
            if status.is_success() {
                return Ok(response);
            }
            if status == reqwest::StatusCode::UNAUTHORIZED && !refreshed {
                refreshed = true;
                self.token(true).await?;
                continue;
            }
            let body = response.text().await.unwrap_or_default();
            let message = error_text(status, &body);
            if status == reqwest::StatusCode::NOT_FOUND {
                return Err(Error::NotFound(message));
            }
            // The saved sync point is too old: Calendar answers 410, Contacts EXPIRED_SYNC_TOKEN.
            if status == reqwest::StatusCode::GONE || body.contains("EXPIRED_SYNC_TOKEN") {
                return Err(Error::Gone(message));
            }
            let slow_down = status == reqwest::StatusCode::TOO_MANY_REQUESTS
                || status.is_server_error()
                || (status == reqwest::StatusCode::FORBIDDEN && message.to_lowercase().contains("rate limit"));
            if slow_down && attempt + 1 < MAX_ATTEMPTS {
                tokio::time::sleep(backoff(attempt)).await;
                continue;
            }
            return Err(Error::Api(message));
        }
        Err(Error::Api("Google kept saying to slow down; try again later".into()))
    }
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_millis((250u64 << attempt).min(16_000))
}
