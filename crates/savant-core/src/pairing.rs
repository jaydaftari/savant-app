//! Owner-only, short-lived device pairing. The bucket receives only a wrapped drive key.
//! The caller supplies time so expiry tests never sleep. No code or unwrapped key is persisted.

use serde::{Deserialize, Serialize};

use crate::location::{self, ObjectStore};
use crate::{Error, Result};

const PREFIX: &str = "93b02fbe0a0cb948a4354ed071eb0039";
pub const LIFETIME_SECONDS: i64 = 15 * 60;

#[derive(Serialize)]
pub struct Invitation {
    pub code: String,
    pub expires: i64,
}
#[derive(Serialize, Deserialize)]
struct Wrapped {
    expires: i64,
    salt: [u8; 16],
    sealed: Vec<u8>,
}
fn problem() -> Error {
    Error::Import(
        "The pairing code is wrong, expired, or has already been used. Make a new code on the other Mac.".into(),
    )
}
fn name(drive_id: &str) -> Result<String> {
    if drive_id.len() != 32 || !drive_id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(Error::Import("Enter the cloud drive id from the other Mac.".into()));
    }
    Ok(format!("{PREFIX}{}", drive_id.to_ascii_lowercase()))
}
pub(crate) fn is_object(key: &str) -> bool {
    key.starts_with(PREFIX)
}
fn normalized(code: &str) -> Result<String> {
    let code: String = code.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    if code.len() != 32 || !code.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(problem());
    }
    Ok(code.to_ascii_lowercase())
}
fn context(name: &str, expires: i64) -> String {
    format!("Savant pairing v1:{name}:{expires}")
}
/// Replaces any older invitation. 128 random bits, never a human-chosen password.
pub fn create(store: &dyn ObjectStore, drive_id: &str, key: &[u8; 32], now: i64) -> Result<Invitation> {
    let name = name(drive_id)?;
    let code = location::hex(&location::random::<16>()?);
    let expires = now.checked_add(LIFETIME_SECONDS).ok_or_else(problem)?;
    let salt = location::random::<16>()?;
    let wrapping_key = location::passphrase_key(&code, &salt)?;
    let sealed = location::seal(&wrapping_key, context(&name, expires).as_bytes(), key)?;
    store.put(&name, &serde_json::to_vec(&Wrapped { expires, salt, sealed }).map_err(|_| problem())?)?;
    Ok(Invitation {
        code: code.as_bytes().chunks(4).map(|s| String::from_utf8_lossy(s)).collect::<Vec<_>>().join("-"),
        expires,
    })
}
/// Delete expired invitations on access and during the normal cloud sync loop.
pub fn expire(store: &dyn ObjectStore, drive_id: &str, now: i64) -> Result<()> {
    let name = name(drive_id)?;
    match store.get(&name) {
        Ok(bytes) => {
            let wrapped: Wrapped = serde_json::from_slice(&bytes).map_err(|_| problem())?;
            if now >= wrapped.expires {
                store.delete(&name)?;
            }
            Ok(())
        }
        Err(Error::NotFound(_)) => Ok(()),
        Err(e) => Err(e),
    }
}
/// Only a successful unwrap consumes an invitation. Deletion must succeed before returning a key.
pub fn redeem(store: &dyn ObjectStore, drive_id: &str, code: &str, now: i64) -> Result<[u8; 32]> {
    let name = name(drive_id)?;
    let bytes = store.get(&name).map_err(|_| problem())?;
    let wrapped: Wrapped = serde_json::from_slice(&bytes).map_err(|_| problem())?;
    if now >= wrapped.expires {
        store.delete(&name)?;
        return Err(problem());
    }
    let wrapping_key = location::passphrase_key(&normalized(code)?, &wrapped.salt)?;
    let plain = location::open(&wrapping_key, context(&name, wrapped.expires).as_bytes(), &wrapped.sealed)
        .map_err(|_| problem())?;
    let key = plain.try_into().map_err(|_| problem())?;
    store.delete(&name)?;
    Ok(key)
}
