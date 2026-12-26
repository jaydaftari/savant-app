//! Where sign-in tokens live (Google and Spotify refresh tokens, GitHub access tokens): the system
//! keychain (macOS Keychain, Windows Credential Manager), never the drive's settings file. Tests use
//! an in-memory store.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::{Error, Result};

const SERVICE: &str = "ai.savant.desktop";

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn set(&self, key: &str, value: &str) -> Result<()>;
    fn delete(&self, key: &str) -> Result<()>;
}

/// The key a Google account's refresh token is stored under.
pub fn google_key(account: &str) -> String {
    secret_key("google", account)
}

/// The key a connection's sign-in is stored under: `google:<email>` (refresh token),
/// `spotify:<account>` (refresh token), `github:<login>` (personal access token), `notion:<email>`
/// and `slack:<workspace>` (the MCP server's tokens, as JSON). Savant's registration with an MCP
/// server is kept apart, under `mcp-client:<server>`, so it outlives disconnecting.
pub fn secret_key(provider: &str, account: &str) -> String {
    format!("{provider}:{}", account.to_lowercase())
}

/// The operating system's keychain.
pub struct Keychain;

impl SecretStore for Keychain {
    fn get(&self, key: &str) -> Result<Option<String>> {
        let entry = keyring::Entry::new(SERVICE, key).map_err(keychain)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keychain(e)),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        keyring::Entry::new(SERVICE, key).map_err(keychain)?.set_password(value).map_err(keychain)
    }

    fn delete(&self, key: &str) -> Result<()> {
        match keyring::Entry::new(SERVICE, key).map_err(keychain)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keychain(e)),
        }
    }
}

fn keychain(e: keyring::Error) -> Error {
    Error::Keychain(e.to_string())
}

/// For tests: secrets kept in memory only.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, String>>);

impl SecretStore for MemoryStore {
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.lock().map_err(|_| Error::Keychain("poisoned".into()))?.get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.0.lock().map_err(|_| Error::Keychain("poisoned".into()))?.insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.0.lock().map_err(|_| Error::Keychain("poisoned".into()))?.remove(key);
        Ok(())
    }
}
