//! Web access: reaching this Savant from AI apps on the web (Claude, ChatGPT), which connect from
//! their own servers, not from this computer. Savant's HTTP server ([`crate::http`]) listens on
//! this computer only; a tunnel gives it a public HTTPS address, by the `web_access` feature:
//!
//! - `"ngrok"`: through the person's own ngrok account (their token, kept in the keychain). The
//!   address is their account's free development domain, the same every time.
//! - `"relay"`: through a Savant relay (`relay_url`), for when there is one.
//!
//! Each AI app gets a link of its own with its key in it, `https://<address>/mcp/<key>`, since web
//! connectors can't always send a key in a header. While it's open, the address is noted in the drive
//! ([`crate::files::web_address`]), so Claude Desktop's own Savant can hand out upload links to it.
//! Dropping a [`WebAccess`] closes the tunnel and stops the server: nothing outside this computer
//! can reach the drive any more.

use std::net::SocketAddr;

use ngrok::config::ForwarderBuilder;
use ngrok::prelude::*;
use savant_core::Drive;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use url::Url;

/// What went wrong opening web access, in plain words.
#[derive(Debug, thiserror::Error)]
pub enum WebError {
    #[error("ngrok didn't accept that token — copy it again from dashboard.ngrok.com/get-started/your-authtoken")]
    BadToken,
    #[error(
        "ngrok says this account already has a tunnel open elsewhere (the free plan allows a few) — close the others, then try again"
    )]
    TooMany,
    #[error("couldn't reach ngrok: {0}")]
    Ngrok(String),
    #[error("the Savant relay isn't set up yet: set relay_url with `savant features set relay_url <address>`")]
    NoRelay,
    #[error("couldn't start Savant's web server on this computer: {0}")]
    Local(#[from] std::io::Error),
}

/// Web access while it's open.
pub struct WebAccess {
    /// The public address, e.g. `https://example-name.ngrok-free.app`.
    pub url: String,
    /// Where Savant's web server listens on this computer.
    pub local: SocketAddr,
    drive: Drive,
    server: JoinHandle<anyhow::Result<()>>,
    tunnel: Option<Tunnel>,
}

enum Tunnel {
    Ngrok { session: ngrok::Session, forwarder: ngrok::forwarder::Forwarder<ngrok::tunnel::HttpTunnel> },
}

impl WebAccess {
    /// Opens web access through the person's own ngrok account.
    pub async fn start_ngrok(drive: Drive, authtoken: &str) -> Result<WebAccess, WebError> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let local = listener.local_addr()?;
        let server = tokio::spawn(crate::http::serve_on(listener, drive.clone()));
        let opened = async {
            let session = ngrok::Session::builder()
                .authtoken(authtoken.trim())
                .metadata("Savant")
                .connect()
                .await
                .map_err(|e| ngrok_error(&e.to_string()))?;
            let to = Url::parse(&format!("http://{local}")).map_err(|e| WebError::Ngrok(e.to_string()))?;
            let forwarder = session
                .http_endpoint()
                .metadata("Savant web access")
                .listen_and_forward(to)
                .await
                .map_err(|e| ngrok_error(&e.to_string()))?;
            Ok::<_, WebError>((session, forwarder))
        }
        .await;
        match opened {
            Ok((session, forwarder)) => {
                let url = forwarder.url().trim_end_matches('/').to_owned();
                crate::files::set_web_address(&drive, Some(&url));
                Ok(WebAccess { url, local, drive, server, tunnel: Some(Tunnel::Ngrok { session, forwarder }) })
            }
            Err(e) => {
                server.abort();
                Err(e)
            }
        }
    }

    /// The link an AI app connects with: its key in the path.
    pub fn link(&self, key: &str) -> String {
        link(&self.url, key)
    }

    /// Closes the tunnel and stops the server.
    pub async fn stop(mut self) {
        if let Some(Tunnel::Ngrok { mut session, mut forwarder }) = self.tunnel.take() {
            let _ = forwarder.close().await;
            let _ = session.close().await;
        }
        crate::files::set_web_address(&self.drive, None);
        self.server.abort();
    }
}

impl Drop for WebAccess {
    fn drop(&mut self) {
        crate::files::set_web_address(&self.drive, None);
        self.server.abort();
    }
}

/// An AI app's link: `https://<address>/mcp/<key>`.
pub fn link(base: &str, key: &str) -> String {
    format!("{}/mcp/{}", base.trim_end_matches('/'), key.trim())
}

fn ngrok_error(message: &str) -> WebError {
    let m = message.to_lowercase();
    if m.contains("authtoken")
        || m.contains("err_ngrok_105")
        || m.contains("err_ngrok_107")
        || m.contains("authentication failed")
    {
        WebError::BadToken
    } else if m.contains("err_ngrok_108") || m.contains("simultaneous") || m.contains("limited to") {
        WebError::TooMany
    } else {
        WebError::Ngrok(message.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_carry_the_apps_key() {
        assert_eq!(link("https://a.ngrok-free.app/", " svk_abc "), "https://a.ngrok-free.app/mcp/svk_abc");
    }

    #[test]
    fn ngrok_failures_read_plainly() {
        assert!(matches!(
            ngrok_error("ERR_NGROK_105: The authtoken you specified does not look like a proper ngrok authtoken."),
            WebError::BadToken
        ));
        assert!(matches!(
            ngrok_error("ERR_NGROK_108: Your account is limited to 3 simultaneous ngrok agent sessions."),
            WebError::TooMany
        ));
        assert!(matches!(ngrok_error("connection reset"), WebError::Ngrok(_)));
    }
}
