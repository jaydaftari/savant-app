//! The keychain, read once per secret while the app runs. macOS asks before an app reads a keychain
//! item it didn't create, and the app reads some secrets each time a page refreshes (is an ngrok
//! token saved? a ChatGPT sign-in?), so going to the keychain every time can mean a prompt every
//! time. Each secret is fetched once and remembered in memory; what the app saves or deletes goes
//! to the keychain and is remembered as it is.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use savant_sync::secrets::{Keychain, SecretStore};

static KNOWN: LazyLock<Mutex<HashMap<String, Option<String>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn known() -> MutexGuard<'static, HashMap<String, Option<String>>> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The keychain, through the in-memory copy (see the module docs).
#[derive(Clone, Copy, Debug, Default)]
pub struct Secrets;

impl SecretStore for Secrets {
    fn get(&self, key: &str) -> savant_sync::Result<Option<String>> {
        if let Some(value) = known().get(key) {
            return Ok(value.clone());
        }
        let value = Keychain.get(key)?;
        known().insert(key.to_owned(), value.clone());
        Ok(value)
    }

    fn set(&self, key: &str, value: &str) -> savant_sync::Result<()> {
        Keychain.set(key, value)?;
        known().insert(key.to_owned(), Some(value.to_owned()));
        Ok(())
    }

    fn delete(&self, key: &str) -> savant_sync::Result<()> {
        Keychain.delete(key)?;
        known().insert(key.to_owned(), None);
        Ok(())
    }
}
