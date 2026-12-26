//! WhatsApp for Mac on this computer: what it has to bring in, connecting it, and opening it in
//! the background so it keeps receiving messages (see `savant_core::ingest::whatsapp_mac`, which
//! does the reading). Nothing here signs in to WhatsApp or talks to its servers.
//!
//! WhatsApp only writes down messages while its own app is running. With "background" chosen for
//! the connection, Savant starts WhatsApp hidden before a sync when it's closed (it doesn't come
//! to the front, and is left running, as if opened at login). That's the one program the app
//! starts: Apple's `open` and `pgrep`, by their full paths, with fixed arguments.

use savant_core::ingest::whatsapp_mac::{self, Found};
use serde::Serialize;
use tauri::{AppHandle, State};

use crate::{AppState, CmdResult, blocking, err, sync_accounts};

/// What the Connect screen shows for WhatsApp.
#[derive(Serialize)]
pub struct Status {
    /// Whether this computer can have WhatsApp read at all: only a Mac, for now.
    supported: bool,
    /// Whether WhatsApp for Mac is installed.
    installed: bool,
    /// What it has, once it's been opened and linked to a phone.
    found: Option<Found>,
    /// Why its chats couldn't be read (macOS hasn't allowed Savant to, say).
    problem: Option<String>,
}

fn status() -> Status {
    let Some(folder) = whatsapp_mac::folder() else {
        return Status { supported: false, installed: false, found: None, problem: None };
    };
    let installed = std::path::Path::new("/Applications/WhatsApp.app").exists()
        || std::env::home_dir().is_some_and(|home| home.join("Applications/WhatsApp.app").exists());
    match whatsapp_mac::look(&folder) {
        Ok(found) => Status { supported: true, installed: installed || found.is_some(), found, problem: None },
        Err(e) => Status { supported: true, installed, found: None, problem: Some(e.to_string()) },
    }
}

/// What WhatsApp for Mac on this computer has to bring in.
#[tauri::command]
pub async fn whatsapp_status() -> CmdResult<Status> {
    blocking(|| Ok(status())).await
}

/// Remembers WhatsApp on this computer as an account that syncs on its own, then runs the first
/// sync. `services` are any of "chats", "groups" and "background".
#[tauri::command]
pub async fn connect_whatsapp(
    app: AppHandle,
    state: State<'_, AppState>,
    vault: String,
    services: Vec<String>,
) -> CmdResult<String> {
    let drive = state.drive()?;
    let connection =
        savant_sync::Syncer::new(&drive, &crate::Secrets).connect_whatsapp(&vault, &services).map_err(err)?;
    let _ = savant_core::activity::record(
        &drive,
        savant_core::activity::Event::owner(
            "connect",
            "Connected WhatsApp on this Mac".to_owned(),
            &[&savant_core::VPath::root().join(&connection.vault).map_err(err)?],
        ),
    );
    let _guard = state.syncing.lock().await;
    Ok(sync_accounts(&app, &drive, Some(connection.key())).await?.join("\n"))
}

/// Before a sync, for a connection with "background": starts WhatsApp hidden when it's closed,
/// and gives it a moment to fetch what it missed. Does nothing when WhatsApp is already running.
pub async fn wake() {
    let Some(folder) = whatsapp_mac::folder() else { return };
    let before = whatsapp_mac::stamp(&folder);
    let started = tauri::async_runtime::spawn_blocking(start_hidden).await.unwrap_or(false);
    if !started {
        return;
    }
    // WhatsApp fetches what it missed in its first seconds: wait until it has written something
    // and then gone quiet, half a minute at most.
    let (mut last, mut quiet) = (before.clone(), 0);
    for _ in 0..30 {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let now = whatsapp_mac::stamp(&folder);
        quiet = if now == last { quiet + 1 } else { 0 };
        last = now;
        if last != before && quiet >= 3 {
            break;
        }
    }
}

/// Starts WhatsApp without bringing it to the front. `false` when it was running already, or
/// couldn't be started.
#[cfg(target_os = "macos")]
fn start_hidden() -> bool {
    use std::process::{Command, Stdio};
    let quiet = |command: &mut Command| {
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    };
    if quiet(Command::new("/usr/bin/pgrep").args(["-x", "WhatsApp"])) {
        return false;
    }
    // -g: not to the front; -j: hidden; -b: by what the app is, wherever it's installed.
    quiet(Command::new("/usr/bin/open").args(["-g", "-j", "-b", "net.whatsapp.WhatsApp"]))
}

#[cfg(not(target_os = "macos"))]
fn start_hidden() -> bool {
    false
}
