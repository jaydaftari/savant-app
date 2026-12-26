//! Live sources from connected accounts (see `savant_core::live`): the parts of an account read
//! through the service's own API and search instead of copied into the drive.
//!
//! - Gmail and Google Drive, when the connection reads them live (the default for new Google
//!   connections): `google`.
//! - GitHub code search: `github`.
//! - Notion and Slack, always live, through their own MCP servers: `mcp`.
//!
//! Folders and browsers linked in place come from `savant_core::links`. A program installs
//! [`LiveProvider`] once (`savant_core::live::install_global`) and every tool reads these like any
//! other folder.

pub mod github;
pub mod google;
pub mod mcp;

use std::future::Future;
use std::sync::{Arc, LazyLock};

use savant_core::Drive;
use savant_core::live::{Mount, MountProvider};

use crate::Endpoints;
use crate::secrets::SecretStore;

/// Gives a drive the live sources of its connections and links.
pub struct LiveProvider {
    pub(crate) secrets: Arc<dyn SecretStore>,
    pub(crate) endpoints: Endpoints,
}

impl LiveProvider {
    pub fn new(secrets: Arc<dyn SecretStore>) -> Self {
        Self::with_endpoints(secrets, Endpoints::default())
    }

    /// Against other addresses (tests).
    pub fn with_endpoints(secrets: Arc<dyn SecretStore>, endpoints: Endpoints) -> Self {
        Self { secrets, endpoints }
    }
}

impl MountProvider for LiveProvider {
    fn mounts(&self, drive: &Drive) -> Vec<Mount> {
        let Ok(config) = drive.config() else {
            return Vec::new();
        };
        let mut mounts = savant_core::links::mounts(drive, &config);
        for connection in &config.connections {
            mounts.extend(match connection.provider.as_str() {
                "google" => google::mounts(self, drive, &config, connection),
                "github" => github::mounts(self, connection),
                "notion" | "slack" => mcp::mounts(self, connection),
                _ => Vec::new(),
            });
        }
        mounts
    }
}

/// Savant's own runtime for live calls, so the tools (which aren't async) can make them from
/// anywhere: a terminal command, the app's worker threads, the MCP server.
static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("savant-live")
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("can't start the runtime for live sources: {e}"))
});

/// Runs `future` on Savant's runtime and waits for it.
pub fn block_on<F>(future: F) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let handle = RUNTIME.spawn(future);
    match futures::executor::block_on(handle) {
        Ok(output) => output,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

/// The HTTP client live calls share (made on first use, so sources stay cheap to make).
pub(crate) fn http() -> reqwest::Client {
    static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
        reqwest::Client::builder()
            .user_agent(concat!("Savant/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(std::time::Duration::from_secs(10))
            // An answer is waiting on this: a stalled service gives up rather than hang it.
            .read_timeout(std::time::Duration::from_secs(60))
            .build()
            .unwrap_or_default()
    });
    HTTP.clone()
}

/// A sync-side error from a live call, for `savant_core`.
pub(crate) fn live_error(e: impl std::fmt::Display) -> savant_core::Error {
    savant_core::Error::Live(e.to_string())
}
