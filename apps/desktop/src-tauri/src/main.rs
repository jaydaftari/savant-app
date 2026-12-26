//! The Savant desktop app: a window onto your drive (Drive, Search, AI access, Storage,
//! Connections, Settings), built on `savant-core`.
//!
//! The same binary is also the MCP server AI apps launch: `Savant mcp --client <id>` serves the
//! drive over stdio instead of opening a window, so Claude Desktop can point at the installed app.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

mod connect;
mod linkedin;
mod whatsapp;

use savant_core::ingest::Report;
use savant_core::ingest::folder::import_folder;
use savant_core::search::{self, SearchResult};
use savant_core::tools::{self, CatResult, Entry, Stat, VaultUsage};
use savant_core::{Access, ClientDef, Drive, VPath, activity, config};
use savant_sync::secrets::SecretStore;

mod secrets;
use secrets::Secrets;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

type CmdResult<T> = Result<T, String>;

struct AppState {
    root: PathBuf,
    /// One sync at a time (a manual "Sync now" waits for the background one).
    syncing: tokio::sync::Mutex<()>,
    /// Files and folders the person chose in a file dialog: the only ones an import may read.
    picked: std::sync::Mutex<std::collections::HashSet<String>>,
    /// Web access while it's open, and why it couldn't open.
    web: tokio::sync::Mutex<WebState>,
    /// A Telegram sign-in between its steps (phone number, code, password).
    telegram: tokio::sync::Mutex<Option<savant_sync::telegram::SignIn>>,
    /// Wakes a sign-in that's waiting on the browser, when the person calls it off.
    signing_in: tokio::sync::Notify,
    /// Actions Ask asked to take, waiting for the person's Allow or Don't allow.
    approvals: savant_ask::Approvals,
    /// Ask conversations being answered now, by chat id, with the flag that stops each.
    answering: std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>>,
    /// Photos attached in Ask, by chat id: kept in memory for that conversation's follow-ups while
    /// the app is open, never written to the drive.
    chat_photos: std::sync::Mutex<std::collections::HashMap<String, Vec<savant_ask::Attachment>>>,
}

#[derive(Default)]
struct WebState {
    access: Option<savant_mcp::web::WebAccess>,
    error: Option<String>,
}

const ANTHROPIC_KEY: &str = "anthropic:api-key";
/// The person's own ngrok token, for web access.
const NGROK_TOKEN: &str = "ngrok:authtoken";

/// Where an AI app's web link key is kept.
fn web_key_name(app: &str) -> String {
    format!("web-link:{app}")
}
/// How often connected accounts sync while the app is open.
const SYNC_EVERY: std::time::Duration = std::time::Duration::from_secs(15 * 60);

impl AppState {
    fn drive(&self) -> CmdResult<Drive> {
        // An encrypted drive opens with the key from the keychain.
        savant_lock::ensure_unlocked(&self.root, &Secrets).map_err(err)?;
        Drive::open(&self.root).map_err(|e| e.to_string())
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn vpath(path: &str) -> CmdResult<VPath> {
    VPath::parse(path).map_err(err)
}

/// Runs blocking drive work off the UI thread.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> CmdResult<T> + Send + 'static) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(err)?
}

// ---------------------------------------------------------------------------------------------
// Drive

#[derive(Serialize)]
struct DriveStatus {
    root: String,
    exists: bool,
    /// Why an encrypted drive is closed: "you" (locked by you) or "no-key" (needs the recovery key).
    locked: Option<&'static str>,
    vaults: Vec<VaultUsage>,
    total_bytes: u64,
    total_files: u64,
}

#[tauri::command]
async fn drive_status(state: State<'_, AppState>) -> CmdResult<DriveStatus> {
    let root = state.root.clone();
    blocking(move || {
        let closed = |locked: Option<&'static str>| DriveStatus {
            root: root.display().to_string(),
            exists: false,
            locked,
            vaults: Vec::new(),
            total_bytes: 0,
            total_files: 0,
        };
        // An encrypted drive opens with the key in the keychain — unless it's locked on purpose.
        match savant_lock::ensure_unlocked(&root, &Secrets) {
            Err(savant_lock::Error::LockedByYou) => return Ok(closed(Some("you"))),
            // No key here, the one here no longer opens it, or the keychain refused: the recovery key does.
            Err(savant_lock::Error::NoKey | savant_lock::Error::WrongKey | savant_lock::Error::Sync(_)) => {
                return Ok(closed(Some("no-key")));
            }
            Err(e) => return Err(err(e)),
            Ok(()) => {}
        }
        let Ok(drive) = Drive::open(&root) else {
            return Ok(closed(None));
        };
        let vaults = tools::usage(&drive, &Access::Owner).map_err(err)?;
        Ok(DriveStatus {
            root: drive.root().display().to_string(),
            exists: true,
            locked: None,
            total_bytes: vaults.iter().map(|v| v.bytes).sum(),
            total_files: vaults.iter().map(|v| v.files).sum(),
            vaults,
        })
    })
    .await
}

#[tauri::command]
async fn create_drive(
    app: AppHandle,
    state: State<'_, AppState>,
    whole_mac: Option<bool>,
    photos: Option<bool>,
) -> CmdResult<()> {
    let root = state.root.clone();
    if savant_lock::image_path(&savant_core::drive::real_root(&root).map_err(err)?).exists() {
        return Err("An encrypted drive is here — unlock it instead of creating a new one.".into());
    }
    blocking(move || {
        let drive = Drive::create(&root).map_err(err)?;
        if whole_mac.unwrap_or(false) {
            read_whole_mac(app, drive, photos.unwrap_or(false))?;
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn list(state: State<'_, AppState>, path: String) -> CmdResult<Vec<Entry>> {
    let drive = state.drive()?;
    blocking(move || tools::ls(&drive, &Access::Owner, &vpath(&path)?).map_err(err)).await
}

#[tauri::command]
async fn read_text(
    state: State<'_, AppState>,
    path: String,
    offset: Option<usize>,
    limit: Option<usize>,
) -> CmdResult<CatResult> {
    let drive = state.drive()?;
    blocking(move || {
        tools::cat(&drive, &Access::Owner, &vpath(&path)?, offset.unwrap_or(1), limit.unwrap_or(0)).map_err(err)
    })
    .await
}

#[tauri::command]
async fn details(state: State<'_, AppState>, path: String) -> CmdResult<Stat> {
    let drive = state.drive()?;
    blocking(move || tools::stat(&drive, &Access::Owner, &vpath(&path)?).map_err(err)).await
}

#[tauri::command]
async fn search_drive(
    state: State<'_, AppState>,
    query: String,
    vaults: Option<Vec<String>>,
    include_archive: Option<bool>,
) -> CmdResult<SearchResult> {
    let drive = state.drive()?;
    blocking(move || {
        // "Search in: Personal, Startup" — limit to the chosen vaults when given.
        let access = match vaults.filter(|v| !v.is_empty()) {
            Some(vaults) => Access::Client {
                id: "you".into(),
                name: "You".into(),
                allow: vaults.iter().map(|v| VPath::root().join(v)).collect::<Result<_, _>>().map_err(err)?,
                deny: Vec::new(),
            },
            None => Access::Owner,
        };
        let result =
            search::search_with_archive(&drive, &access, &query, 25, include_archive.unwrap_or(false)).map_err(err);
        let _ = savant_core::live::save_timings(&drive);
        result
    })
    .await
}

/// File types that can run programs: shown in Finder rather than opened, since an email
/// attachment or a shared file could be anyone's.
#[rustfmt::skip]
const RUNNABLE: &[&str] = &[
    // macOS
    "app", "command", "sh", "zsh", "bash", "csh", "pkg", "mpkg", "dmg", "jar", "scpt", "applescript", "workflow",
    "terminal", "tool", "action", "osx", "url", "webloc", "fileloc", "inetloc", "mobileconfig", "prefpane", "kext",
    "plugin", "bundle", "shortcut", "py", "pyw", "rb", "pl", "js", "run",
    // Windows
    "exe", "com", "scr", "pif", "msi", "msp", "msix", "msixbundle", "appx", "appxbundle", "appref-ms", "application",
    "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "jse", "wsf", "wsh", "ws", "hta", "lnk", "reg", "msc", "cpl", "inf",
    "scf", "chm", "gadget", "jnlp", "library-ms", "settingcontent-ms", "search-ms", "diagcab", "rdp", "xll", "iso",
    "img", "vhd", "vhdx",
];

/// Whether opening this file could run a program: a type that runs, or (on macOS) a file marked as
/// runnable, which folder imports keep, that is a script or program or has no type at all (macOS
/// runs those in Terminal). Disks like exFAT mark every file runnable, so for a file with a type
/// the mark alone isn't enough: it must also start like a script or a program.
fn can_run(path: &std::path::Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    #[cfg(unix)]
    {
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) {
            let mut head = [0u8; 4];
            let read = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)).unwrap_or(0);
            let program = matches!(
                head,
                [0xfe, 0xed, 0xfa, 0xce | 0xcf]
                    | [0xce | 0xcf, 0xfa, 0xed, 0xfe]
                    | [0xca, 0xfe, 0xba, 0xbe | 0xbf]
                    | [0x7f, b'E', b'L', b'F']
            );
            if program || (read >= 2 && head.starts_with(b"#!")) || ext.is_empty() {
                return true;
            }
        }
    }
    RUNNABLE.contains(&ext.as_str())
}

const FILE_BROWSER: &str = if cfg!(windows) { "File Explorer" } else { "Finder" };

#[tauri::command]
async fn open_original(app: AppHandle, state: State<'_, AppState>, path: String) -> CmdResult<()> {
    let drive = state.drive()?;
    let vp = vpath(&path)?;
    // Something read live has no file: it opens where it lives (the email in Gmail, the page in Notion).
    let progress_app = app.clone();
    let found = blocking(move || {
        standins::set_fetcher(fetch_cloud_original);
        match tools::get_original_with_progress(&drive, &Access::Owner, &vp, &|progress| {
            let _ = progress_app
                .emit("original-progress", serde_json::json!({ "path": vp.to_string(), "progress": progress }));
        }) {
            Ok(original) => Ok(Ok(original)),
            Err(savant_core::Error::Live(_)) => {
                let link = tools::stat(&drive, &Access::Owner, &vp).map_err(err)?.link;
                Ok(Err(link))
            }
            Err(e) => Err(err(e)),
        }
    })
    .await?;
    let original = match found {
        Ok(original) => original,
        Err(Some(link)) if link.starts_with("https://") => {
            return app.opener().open_url(link, None::<&str>).map_err(err);
        }
        Err(_) => return Err("This is read live from the service, and there's no link to open it there.".into()),
    };
    if can_run(&original.local_path) {
        app.opener().reveal_item_in_dir(&original.local_path).map_err(err)?;
        return Err(format!(
            "This file can run programs, so it's shown in {FILE_BROWSER} instead. Open it only if you trust where it came from."
        ));
    }
    app.opener().open_path(original.local_path.display().to_string(), None::<&str>).map_err(err)
}

#[tauri::command]
async fn reveal(app: AppHandle, state: State<'_, AppState>, path: String) -> CmdResult<()> {
    let drive = state.drive()?;
    let vp = vpath(&path)?;
    // A file or folder read in place (This Mac) is shown where it is: nothing to download.
    let check = (drive.clone(), vp.clone());
    let here = blocking(move || {
        tools::stat(&check.0, &Access::Owner, &check.1).map_err(err)?;
        Ok(savant_core::whole_mac::local_file(&check.0, &check.1))
    })
    .await?;
    if let Some(os) = here {
        return app.opener().reveal_item_in_dir(os).map_err(err);
    }
    let download_app = app.clone();
    let download_drive = drive.clone();
    let download_path = vp.clone();
    blocking(move || download_originals(&download_app, &download_drive, &download_path)).await?;
    let target = if vp.is_root() { drive.root().to_path_buf() } else { drive.os_path(&vp) };
    app.opener().reveal_item_in_dir(target).map_err(err)
}

// ---------------------------------------------------------------------------------------------
// Storage modes

#[tauri::command]
async fn set_mode(
    state: State<'_, AppState>,
    paths: Vec<String>,
    mode: savant_core::modes::Mode,
) -> CmdResult<Changed> {
    let drive = state.drive()?;
    blocking(move || {
        let mut changed = Changed::default();
        for path in paths {
            let result = VPath::parse(&path).and_then(|p| savant_core::modes::set_mode(&drive, &p, mode).map(|()| p));
            changed.record(&path, result);
        }
        Ok(changed)
    })
    .await
}

/// The storage mode of each of `paths` (search results, a person's photos), in one request
/// instead of one listing per folder. Paths that don't parse are left out.
#[tauri::command]
async fn modes_of(
    state: State<'_, AppState>,
    paths: Vec<String>,
) -> CmdResult<std::collections::BTreeMap<String, savant_core::modes::Mode>> {
    let drive = state.drive()?;
    blocking(move || {
        let mut modes = std::collections::BTreeMap::new();
        for path in paths {
            if let Ok(parsed) = VPath::parse(&path) {
                modes.insert(path, savant_core::modes::mode_of(&drive, &parsed).map_err(err)?);
            }
        }
        Ok(modes)
    })
    .await
}

#[derive(Serialize)]
struct StorageModes {
    #[serde(flatten)]
    totals: savant_core::modes::Totals,
    /// Immediate children's effective modes, for the Drive page's row chips.
    modes: std::collections::BTreeMap<String, savant_core::modes::Mode>,
}

#[tauri::command]
async fn storage_modes(state: State<'_, AppState>, scope: String, totals: Option<bool>) -> CmdResult<StorageModes> {
    let drive = state.drive()?;
    let scope = vpath(&scope)?;
    blocking(move || {
        // Totals read every file below the scope: only the Storage page shows them.
        let totals = if totals.unwrap_or(false) {
            savant_core::modes::totals(&drive, &scope).map_err(err)?
        } else {
            savant_core::modes::Totals::default()
        };
        let mut modes = std::collections::BTreeMap::new();
        if tools::stat(&drive, &Access::Owner, &scope).map_err(err)?.kind == tools::Kind::Folder {
            for entry in tools::ls(&drive, &Access::Owner, &scope).map_err(err)? {
                modes.insert(entry.path.to_string(), savant_core::modes::mode_of(&drive, &entry.path).map_err(err)?);
            }
        }
        Ok(StorageModes { totals, modes })
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// Changing files in the Drive page: rename, move, copy and paste (with Finder too), drag and drop,
// new folder, move to the Trash. The owner's own changes; AI apps can't make any of them.

/// What a change did: where things are now, and what couldn't be done.
#[derive(Serialize, Default)]
struct Changed {
    paths: Vec<String>,
    errors: Vec<String>,
}

impl Changed {
    fn record(&mut self, what: &str, result: savant_core::Result<VPath>) {
        match result {
            Ok(path) => self.paths.push(path.to_string()),
            Err(e) => self.errors.push(format!("{what}: {e}")),
        }
    }
}

#[tauri::command]
async fn rename_item(state: State<'_, AppState>, path: String, name: String) -> CmdResult<String> {
    let drive = state.drive()?;
    let vp = vpath(&path)?;
    blocking(move || savant_core::manage::rename(&drive, &vp, &name).map(|p| p.to_string()).map_err(err)).await
}

#[tauri::command]
async fn move_items(state: State<'_, AppState>, paths: Vec<String>, to: String) -> CmdResult<Changed> {
    let drive = state.drive()?;
    let to = vpath(&to)?;
    blocking(move || {
        let mut changed = Changed::default();
        for path in paths {
            let result = VPath::parse(&path).and_then(|p| savant_core::manage::move_into(&drive, &p, &to));
            changed.record(&path, result);
        }
        Ok(changed)
    })
    .await
}

#[tauri::command]
async fn copy_items(state: State<'_, AppState>, paths: Vec<String>, to: String) -> CmdResult<Changed> {
    let drive = state.drive()?;
    let to = vpath(&to)?;
    blocking(move || {
        let mut changed = Changed::default();
        for path in paths {
            let result = VPath::parse(&path).and_then(|p| savant_core::manage::copy_into(&drive, &p, &to));
            changed.record(&path, result);
        }
        Ok(changed)
    })
    .await
}

#[tauri::command]
async fn trash_items(state: State<'_, AppState>, paths: Vec<String>) -> CmdResult<Changed> {
    let drive = state.drive()?;
    blocking(move || {
        let mut changed = Changed::default();
        for path in paths {
            let result = VPath::parse(&path).and_then(|p| savant_core::manage::trash(&drive, &p).map(|()| p));
            changed.record(&path, result);
        }
        Ok(changed)
    })
    .await
}

#[tauri::command]
async fn new_folder(state: State<'_, AppState>, parent: String) -> CmdResult<String> {
    let drive = state.drive()?;
    let parent = vpath(&parent)?;
    blocking(move || {
        savant_core::manage::new_folder(&drive, &parent, "untitled folder").map(|p| p.to_string()).map_err(err)
    })
    .await
}

/// Files and folders from this computer (dropped from Finder) copied into `to`.
#[tauri::command]
async fn add_from_computer(state: State<'_, AppState>, files: Vec<String>, to: String) -> CmdResult<Changed> {
    let drive = state.drive()?;
    let to = vpath(&to)?;
    blocking(move || Ok(add_files(&drive, files, &to, &[]))).await
}

/// Puts `files` (paths on this computer) into `to`: ones already in the drive are copied there (or
/// moved, if they're among `cut`, drive paths cut with Cmd+X); anything else is added.
fn add_files(drive: &Drive, files: Vec<String>, to: &VPath, cut: &[String]) -> Changed {
    let mut changed = Changed::default();
    for file in files {
        let os = PathBuf::from(&file);
        let name = os.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(file.clone());
        let result = match savant_core::manage::in_drive(drive, &os) {
            Some(path) if cut.contains(&path.to_string()) => savant_core::manage::move_into(drive, &path, to),
            Some(path) => savant_core::manage::copy_into(drive, &path, to),
            None => savant_core::manage::add_from_computer(drive, &os, to),
        };
        changed.record(&name, result);
    }
    changed
}

/// Runs `f` on the main thread (the clipboard belongs to it) and waits for its answer.
async fn on_main<T: Send + 'static>(
    app: &AppHandle,
    f: impl FnOnce() -> CmdResult<T> + Send + 'static,
) -> CmdResult<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(f());
    })
    .map_err(err)?;
    rx.await.map_err(err)?
}

/// Puts drive items on the clipboard as files, the way Finder does: pasting in Finder (or in
/// Savant) then copies them.
#[tauri::command]
async fn copy_to_clipboard(app: AppHandle, state: State<'_, AppState>, paths: Vec<String>) -> CmdResult<()> {
    use clipboard_rs::Clipboard;
    let drive = state.drive()?;
    let files = paths
        .iter()
        .map(|p| vpath(p).map(|vp| drive.os_path(&vp).display().to_string()))
        .collect::<CmdResult<Vec<_>>>()?;
    on_main(&app, move || {
        let clipboard = clipboard_rs::ClipboardContext::new().map_err(err)?;
        clipboard.set_files(files).map_err(err)
    })
    .await
}

/// Pastes the files on the clipboard (copied in Finder, or in Savant) into `to`. Drive items that
/// are among `cut` move instead of copying.
#[tauri::command]
async fn paste_files(app: AppHandle, state: State<'_, AppState>, to: String, cut: Vec<String>) -> CmdResult<Changed> {
    use clipboard_rs::Clipboard;
    let drive = state.drive()?;
    let to = vpath(&to)?;
    let files = on_main(&app, || {
        let clipboard = clipboard_rs::ClipboardContext::new().map_err(err)?;
        Ok(clipboard.get_files().unwrap_or_default())
    })
    .await?;
    if files.is_empty() {
        return Err("There are no files to paste. Copy some first, here or in Finder.".into());
    }
    blocking(move || Ok(add_files(&drive, files, &to, &cut))).await
}

// ---------------------------------------------------------------------------------------------
// Albums: owner-only saved lists; never offered to AI tools.

#[tauri::command]
async fn create_album(
    state: State<'_, AppState>,
    folder: String,
    name: String,
    paths: Vec<String>,
) -> CmdResult<String> {
    let drive = state.drive()?;
    blocking(move || {
        let paths = paths.iter().map(|p| vpath(p)).collect::<CmdResult<Vec<_>>>()?;
        savant_core::albums::create(&drive, &vpath(&folder)?, &name, &paths).map(|p| p.to_string()).map_err(err)
    })
    .await
}

#[tauri::command]
async fn album_add(state: State<'_, AppState>, path: String, paths: Vec<String>) -> CmdResult<()> {
    let drive = state.drive()?;
    blocking(move || {
        let paths = paths.iter().map(|p| vpath(p)).collect::<CmdResult<Vec<_>>>()?;
        savant_core::albums::add(&drive, &vpath(&path)?, &paths).map_err(err)
    })
    .await
}

#[tauri::command]
async fn album_remove(state: State<'_, AppState>, path: String, paths: Vec<String>) -> CmdResult<()> {
    let drive = state.drive()?;
    blocking(move || {
        let paths = paths.iter().map(|p| vpath(p)).collect::<CmdResult<Vec<_>>>()?;
        savant_core::albums::remove(&drive, &vpath(&path)?, &paths).map_err(err)
    })
    .await
}

#[tauri::command]
async fn album_download(app: AppHandle, state: State<'_, AppState>, path: String) -> CmdResult<()> {
    let drive = state.drive()?;
    blocking(move || {
        standins::set_fetcher(fetch_cloud_original);
        savant_core::albums::download(&drive, &vpath(&path)?, &|progress| {
            let _ = app.emit("album-progress", serde_json::json!({ "path": path, "progress": progress }));
        })
        .map_err(err)
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// Files: owner-only preview commands, never exposed as AI tools.

#[tauri::command]
async fn file_access(state: State<'_, AppState>, path: String) -> CmdResult<Vec<savant_core::access::FileAccess>> {
    let drive = state.drive()?;
    blocking(move || savant_core::access::file_access(&drive, &vpath(&path)?).map_err(err)).await
}

/// Return original bytes over IPC, without granting the window filesystem access.
#[tauri::command]
async fn preview_bytes(state: State<'_, AppState>, path: String) -> CmdResult<tauri::ipc::Response> {
    let drive = state.drive()?;
    blocking(move || {
        use std::io::Read;
        let original = tools::get_original(&drive, &Access::Owner, &vpath(&path)?).map_err(err)?;
        const LIMIT: u64 = 64 * 1024 * 1024;
        if original.size > LIMIT {
            return Err("This file is too large to preview. Open the original to see it.".into());
        }
        let mut bytes = Vec::new();
        std::fs::File::open(original.local_path).map_err(err)?.take(LIMIT + 1).read_to_end(&mut bytes).map_err(err)?;
        if bytes.len() as u64 > LIMIT {
            return Err("This file is too large to preview. Open the original to see it.".into());
        }
        Ok(tauri::ipc::Response::new(bytes))
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// Where your drive lives

use savant_core::config::{StorageLocation, StorageProvider, StorageSettings};
use savant_core::location::{self, ObjectStore, StandIn};
use savant_core::standins;
use savant_sync::s3::{Credentials, S3};

#[derive(Serialize)]
struct StorageStatus {
    location: StorageLocation,
    provider: StorageProvider,
    settings: StorageSettings,
    drive_id: Option<String>,
    last_synced: Option<String>,
    recovery_available: bool,
}

// This adapter reads the provider and Keychain afresh; no secrets enter the drive or events.
fn fetch_cloud_original(drive: &Drive, path: &VPath, progress: &dyn Fn(location::Progress)) -> savant_core::Result<()> {
    let run = || -> CmdResult<()> {
        let settings = drive.config().map_err(err)?.storage;
        if settings.location != StorageLocation::Cloud {
            return Ok(());
        }
        let id = cloud_identity(drive, false)?;
        let key = cloud_key(&id, false)?;
        let store = cloud_store(&settings, &id, None)?;
        standins::fetch(drive, path, store.as_ref(), &key, progress).map_err(err)
    };
    run().map_err(savant_core::Error::Import)
}
fn trim_after_open(drive: &Drive, path: &VPath) -> savant_core::Result<()> {
    trim_originals(drive, Some(path)).map_err(savant_core::Error::Import)
}
fn trim_originals(drive: &Drive, protect: Option<&VPath>) -> CmdResult<()> {
    if drive.config().map_err(err)?.storage.location != StorageLocation::Cloud
        || !standins::status(drive).map_err(err)?.settings.optimize
    {
        return Ok(());
    }
    let id = cloud_identity(drive, false)?;
    let key = cloud_key(&id, false)?;
    let store = cloud_store(&drive.config().map_err(err)?.storage, &id, None)?;
    standins::enforce(drive, store.as_ref(), &key, protect).map_err(err)?;
    Ok(())
}
fn download_originals(app: &AppHandle, drive: &Drive, path: &VPath) -> CmdResult<()> {
    // Files read in place (This Mac) are already on this Mac.
    if savant_core::whole_mac::local_file(drive, path).is_some() {
        return Ok(());
    }
    standins::set_fetcher(fetch_cloud_original);
    standins::materialize(drive, path, &|progress| {
        let _ = app.emit("original-progress", serde_json::json!({ "path": path.to_string(), "progress": progress }));
    })
    .map_err(err)
}
#[tauri::command]
async fn originals_status(state: State<'_, AppState>) -> CmdResult<standins::Status> {
    let drive = state.drive()?;
    blocking(move || standins::status(&drive).map_err(err)).await
}
#[tauri::command]
async fn optimize_originals(
    app: AppHandle,
    state: State<'_, AppState>,
    optimize: bool,
    limit_bytes: u64,
) -> CmdResult<()> {
    let _guard = state.syncing.lock().await;
    let drive = state.drive()?;
    blocking(move || {
        standins::configure(&drive, standins::Settings { optimize, limit_bytes }).map_err(err)?;
        if optimize { trim_originals(&drive, None) } else { download_originals(&app, &drive, &VPath::root()) }
    })
    .await
}
#[tauri::command]
async fn keep_on_mac(app: AppHandle, state: State<'_, AppState>, path: String, keep: bool) -> CmdResult<()> {
    let drive = state.drive()?;
    let vp = vpath(&path)?;
    blocking(move || {
        standins::set_fetcher(fetch_cloud_original);
        standins::pin(&drive, &vp, keep, &|progress| {
            let _ = app.emit("original-progress", serde_json::json!({ "path": path, "progress": progress }));
        })
        .map_err(err)
    })
    .await
}
#[tauri::command]
async fn prepare_original(app: AppHandle, state: State<'_, AppState>, path: String) -> CmdResult<()> {
    let drive = state.drive()?;
    let vp = vpath(&path)?;
    blocking(move || download_originals(&app, &drive, &vp)).await
}
#[tauri::command]
async fn photo_preview(state: State<'_, AppState>, path: String) -> CmdResult<Option<Vec<u8>>> {
    let drive = state.drive()?;
    let vp = vpath(&path)?;
    blocking(move || savant_core::photos::preview(&drive, &Access::Owner, &vp).map_err(err)).await
}

fn cloud_folder(id: &str) -> CmdResult<PathBuf> {
    let base = dirs::data_dir()
        .ok_or("Could not find this computer's application folder.")?
        .join("Savant")
        .join("cloud-stand-in");
    Ok(VPath::root().join(id).map_err(err)?.to_os(&base))
}

fn cloud_identity(drive: &Drive, create: bool) -> CmdResult<String> {
    let mut config = drive.config().map_err(err)?;
    if let Some(id) = config.storage.drive_id {
        return Ok(id);
    }
    if !create {
        return Err("Move to Cloud first to create a cloud copy.".into());
    }
    let id = location::new_drive_id().map_err(err)?;
    config.storage.drive_id = Some(id.clone());
    drive.save_config(&config).map_err(err)?;
    Ok(id)
}

fn cloud_key(id: &str, create: bool) -> CmdResult<[u8; 32]> {
    let name = format!("cloud:key:{id}");
    if let Some(text) = Secrets.get(&name).map_err(err)? {
        return location::parse_recovery_key(&text).map_err(err);
    }
    if !create {
        return Err("This computer needs the cloud recovery key. Restore the cloud copy with that key.".into());
    }
    let key = location::new_key().map_err(err)?;
    Secrets.delete(&format!("cloud:recovery-shown:{id}")).map_err(err)?;
    Secrets.set(&name, &location::recovery_key(&key)).map_err(err)?;
    Ok(key)
}

fn cloud_credentials(id: &str) -> CmdResult<Credentials> {
    let text = Secrets
        .get(&format!("cloud:s3:{id}"))
        .map_err(err)?
        .ok_or("Enter your bucket access key and secret in Settings.")?;
    serde_json::from_str(&text).map_err(|_| "The saved bucket sign-in could not be read.".into())
}

fn cloud_store(
    settings: &StorageSettings,
    id: &str,
    credentials: Option<Credentials>,
) -> CmdResult<Box<dyn ObjectStore>> {
    match settings.provider {
        StorageProvider::StandIn => Ok(Box::new(StandIn::new(&cloud_folder(id)?).map_err(err)?)),
        StorageProvider::S3 => Ok(Box::new(
            S3::new(
                settings,
                match credentials {
                    Some(c) => c,
                    None => cloud_credentials(id)?,
                },
                id,
            )
            .map_err(err)?,
        )),
    }
}

// Settings changes share the existing command so they remain behind the same owner-only boundary.
#[derive(serde::Deserialize)]
struct CloudChoice {
    settings: StorageSettings,
    credentials: Option<Credentials>,
    #[serde(default)]
    test_only: bool,
}

#[tauri::command]
async fn storage_status(state: State<'_, AppState>) -> CmdResult<StorageStatus> {
    let drive = state.drive()?;
    blocking(move || {
        let config = drive.config().map_err(err)?;
        let recovery_available = match &config.storage.drive_id {
            Some(id) => {
                Secrets.get(&format!("cloud:key:{id}")).map_err(err)?.is_some()
                    && Secrets.get(&format!("cloud:recovery-shown:{id}")).map_err(err)?.is_none()
            }
            None => false,
        };
        Ok(StorageStatus {
            location: config.storage.location,
            provider: config.storage.provider,
            settings: config.storage.clone(),
            drive_id: config.storage.drive_id,
            last_synced: location::last_synced(&drive).map_err(err)?,
            recovery_available,
        })
    })
    .await
}

#[tauri::command]
async fn move_to_cloud(app: AppHandle, state: State<'_, AppState>, choice: Option<CloudChoice>) -> CmdResult<()> {
    let _guard = state.syncing.lock().await;
    let drive = state.drive()?;
    blocking(move || {
        // Testing does not change the drive's settings, create a drive key, or start sync.
        if let Some(choice) = &choice
            && choice.test_only
        {
            let id = drive.config().map_err(err)?.storage.drive_id.unwrap_or(location::new_drive_id().map_err(err)?);
            let store = cloud_store(&choice.settings, &id, choice.credentials.clone())?;
            return location::test_connection(store.as_ref()).map_err(err);
        }
        let id = cloud_identity(&drive, true)?;
        let mut config = drive.config().map_err(err)?;
        let old = config.storage.clone();
        let (mut selected, credentials) = match choice {
            Some(c) => (c.settings, c.credentials),
            None => (old.clone(), None),
        };
        selected.drive_id = Some(id.clone());
        selected.location = StorageLocation::Cloud;
        let store = cloud_store(&selected, &id, credentials.clone())?;
        // Never generate a replacement key for an existing bucket or cloud copy.
        let empty = store.list("").map_err(err)?.is_empty();
        let key = cloud_key(&id, empty && old.location == StorageLocation::Mac)?;
        let changed = old.provider != selected.provider
            || old.endpoint != selected.endpoint
            || old.region != selected.region
            || old.bucket != selected.bucket
            || old.addressing != selected.addressing;
        if old.location == StorageLocation::Cloud && changed {
            let source = cloud_store(&old, &id, None)?;
            location::copy_provider(source.as_ref(), store.as_ref(), &key).map_err(err)?;
        }
        location::push(&drive, store.as_ref(), &key, &|p| {
            let _ = app.emit("storage-progress", p);
        })
        .map_err(err)?;
        let secret_name = format!("cloud:s3:{id}");
        let previous_secret = Secrets.get(&secret_name).map_err(err)?;
        if selected.provider == StorageProvider::S3
            && let Some(credentials) = credentials
        {
            Secrets.set(&secret_name, &serde_json::to_string(&credentials).map_err(err)?).map_err(err)?;
        }
        config.storage = selected;
        if let Err(error) = drive.save_config(&config) {
            match previous_secret {
                Some(value) => Secrets.set(&secret_name, &value).map_err(err)?,
                None => Secrets.delete(&secret_name).map_err(err)?,
            }
            return Err(err(error));
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn move_to_mac(app: AppHandle, state: State<'_, AppState>, delete_cloud: Option<bool>) -> CmdResult<()> {
    let _guard = state.syncing.lock().await;
    let drive = state.drive()?;
    blocking(move || {
        download_originals(&app, &drive, &VPath::root())?;
        if !delete_cloud.unwrap_or(false) {
            return location::use_local_copy(&drive).map_err(err);
        }
        let id = cloud_identity(&drive, false)?;
        let store = cloud_store(&drive.config().map_err(err)?.storage, &id, None)?;
        location::move_to_mac(&drive, store.as_ref(), true).map_err(err)
    })
    .await
}

async fn sync_cloud(app: AppHandle, drive: Drive) -> CmdResult<()> {
    blocking(move || {
        if drive.config().map_err(err)?.storage.location != StorageLocation::Cloud {
            return Ok(());
        }
        let id = cloud_identity(&drive, false)?;
        let key = cloud_key(&id, false)?;
        let store = cloud_store(&drive.config().map_err(err)?.storage, &id, None)?;
        location::sync(&drive, store.as_ref(), &key, &|p| {
            let _ = app.emit("storage-progress", p);
        })
        .map_err(err)?;
        trim_originals(&drive, None)
    })
    .await
}

#[tauri::command]
async fn sync_cloud_now(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    let _guard = state.syncing.lock().await;
    sync_cloud(app, state.drive()?).await
}

/// Pairing is owner-only; the invitation is returned directly, never emitted or logged.
#[tauri::command]
async fn add_device(state: State<'_, AppState>, device_name: String) -> CmdResult<savant_core::pairing::Invitation> {
    let _guard = state.syncing.lock().await;
    let drive = state.drive()?;
    let (invitation, settings, id) = blocking(move || {
        if drive.config().map_err(err)?.storage.location != StorageLocation::Cloud {
            return Err("Move this drive to Cloud before adding another device.".into());
        }
        let id = cloud_identity(&drive, false)?;
        let key = cloud_key(&id, false)?;
        let store = cloud_store(&drive.config().map_err(err)?.storage, &id, None)?;
        location::set_device_name(&drive, &device_name).map_err(err)?;
        location::sync(&drive, store.as_ref(), &key, &|_| {}).map_err(err)?;
        let invitation =
            savant_core::pairing::create(store.as_ref(), &id, &key, chrono::Utc::now().timestamp()).map_err(err)?;
        Ok((invitation, drive.config().map_err(err)?.storage, id))
    })
    .await?;
    // Remove the wrapped key at expiry while the app is open, even between normal syncs.
    // On a sleeping/offline Mac the code still fails closed by its authenticated expiry.
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(savant_core::pairing::LIFETIME_SECONDS as u64)).await;
        let _ = blocking(move || {
            let store = cloud_store(&settings, &id, None)?;
            savant_core::pairing::expire(store.as_ref(), &id, chrono::Utc::now().timestamp()).map_err(err)
        })
        .await;
    });
    Ok(invitation)
}

/// A welcome restore uses the default empty drive folder; Settings chooses a separate empty
/// folder so an existing drive is never replaced. Credentials go only to the system Keychain.
#[tauri::command]
async fn setup_cloud(
    app: AppHandle,
    state: State<'_, AppState>,
    choice: CloudChoice,
    code: String,
    recovery: bool,
    device_name: String,
    welcome: bool,
) -> CmdResult<Option<String>> {
    let _guard = state.syncing.lock().await;
    let root = state.root.clone();
    blocking(move || {
        let id = choice.settings.drive_id.clone().ok_or("Enter the cloud drive id from the other Mac.")?;
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Enter the 32-character cloud drive id from the other Mac.".into());
        }
        let path = if welcome {
            if savant_lock::image_path(&savant_core::drive::real_root(&root).map_err(err)?).exists() {
                return Err("Unlock the encrypted drive here before setting up another drive.".into());
            }
            root
        } else {
            let Some(dest) =
                app.dialog().file().set_title("Choose an empty folder for this drive").blocking_pick_folder()
            else {
                return Ok(None);
            };
            dest.into_path().map_err(err)?
        };
        if path.exists() && std::fs::read_dir(&path).map_err(err)?.next().is_some() {
            return Err("Choose an empty folder. Existing files will never be replaced.".into());
        }
        let preview_source = if choice.settings.provider == StorageProvider::StandIn {
            let Some(source) = app
                .dialog()
                .file()
                .set_title("Choose the preview bucket copied from the other Mac")
                .blocking_pick_folder()
            else {
                return Ok(None);
            };
            Some(source.into_path().map_err(err)?)
        } else {
            None
        };
        let source: Box<dyn ObjectStore> = if let Some(folder) = &preview_source {
            Box::new(StandIn::new(folder).map_err(err)?)
        } else {
            cloud_store(&choice.settings, &id, choice.credentials.clone())?
        };
        let key = if recovery {
            location::parse_recovery_key(&code).map_err(err)?
        } else {
            savant_core::pairing::redeem(source.as_ref(), &id, &code, chrono::Utc::now().timestamp()).map_err(err)?
        };
        location::check_cloud_key(source.as_ref(), &key).map_err(err)?;
        // Store before downloading: a failed/interrupted download keeps the key in the Keychain.
        Secrets.set(&format!("cloud:key:{id}"), &location::recovery_key(&key)).map_err(err)?;
        if let Some(credentials) = &choice.credentials {
            Secrets.set(&format!("cloud:s3:{id}"), &serde_json::to_string(credentials).map_err(err)?).map_err(err)?;
        }
        if preview_source.is_some() {
            let destination = StandIn::new(&cloud_folder(&id)?).map_err(err)?;
            location::copy_provider(source.as_ref(), &destination, &key).map_err(err)?;
        }
        let store = cloud_store(&choice.settings, &id, choice.credentials)?;
        let drive = location::pull_standins(store.as_ref(), &key, &path, &|p| {
            let _ = app.emit("storage-progress", p);
        })
        .map_err(err)?;
        let mut config = drive.config().map_err(err)?;
        config.storage = choice.settings;
        config.storage.location = StorageLocation::Cloud;
        drive.save_config(&config).map_err(err)?;
        location::set_device_name(&drive, &device_name).map_err(err)?;
        Ok(Some(path.display().to_string()))
    })
    .await
}

/// The key is shown once, only on the owner's explicit request, never in an event or log.
#[tauri::command]
async fn storage_recovery_key(state: State<'_, AppState>) -> CmdResult<String> {
    let _guard = state.syncing.lock().await;
    let drive = state.drive()?;
    blocking(move || {
        let id = cloud_identity(&drive, false)?;
        let shown = format!("cloud:recovery-shown:{id}");
        if Secrets.get(&shown).map_err(err)?.is_some() {
            return Err("Your recovery key has already been shown. Use your saved copy.".into());
        }
        let key = cloud_key(&id, false)?;
        Secrets.set(&shown, "yes").map_err(err)?;
        Ok(location::recovery_key(&key))
    })
    .await
}

#[tauri::command]
async fn export_drive(app: AppHandle, state: State<'_, AppState>, passphrase: String) -> CmdResult<Option<String>> {
    let _guard = state.syncing.lock().await;
    let drive = state.drive()?;
    blocking(move || {
        let Some(file) = app
            .dialog()
            .file()
            .set_title("Export your drive — keep the passphrase safe")
            .add_filter("Savant drive", &["savant"])
            .set_file_name("My drive.savant")
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let path = file.into_path().map_err(err)?;
        if path.starts_with(drive.root()) {
            return Err("Save the export outside your drive folder.".into());
        }
        download_originals(&app, &drive, &VPath::root())?;
        location::export_drive(&drive, &path, &passphrase, &|p| {
            let _ = app.emit("storage-progress", p);
        })
        .map_err(err)?;
        Ok(Some(path.display().to_string()))
    })
    .await
}

/// Restores to a folder chosen by the owner; never overwrites the currently open drive.
#[tauri::command]
async fn import_drive(app: AppHandle, state: State<'_, AppState>, passphrase: String) -> CmdResult<Option<String>> {
    let _guard = state.syncing.lock().await;
    blocking(move || {
        let Some(source) = app
            .dialog()
            .file()
            .set_title("Choose a Savant export")
            .add_filter("Savant drive", &["savant"])
            .blocking_pick_file()
        else {
            return Ok(None);
        };
        let Some(dest) =
            app.dialog().file().set_title("Choose an empty folder for the restored drive").blocking_pick_folder()
        else {
            return Ok(None);
        };
        let path = dest.into_path().map_err(err)?;
        let drive = location::import_drive(&source.into_path().map_err(err)?, &path, &passphrase, &|p| {
            let _ = app.emit("storage-progress", p);
        })
        .map_err(err)?;
        finish_restore(&drive)?;
        Ok(Some(path.display().to_string()))
    })
    .await
}

/// Restore from an owner-selected bucket or a copied preview folder into an empty destination.
#[tauri::command]
async fn restore_cloud(
    app: AppHandle,
    state: State<'_, AppState>,
    recovery_key: String,
    choice: Option<CloudChoice>,
) -> CmdResult<Option<String>> {
    let _guard = state.syncing.lock().await;
    blocking(move || {
        let key = location::parse_recovery_key(&recovery_key).map_err(err)?;
        let store: Box<dyn ObjectStore> = if let Some(choice) = choice {
            let id = choice.settings.drive_id.as_deref().ok_or("Enter the cloud drive id from the original Mac.")?;
            cloud_store(&choice.settings, id, choice.credentials)?
        } else {
            let Some(source) =
                app.dialog().file().set_title("Choose the preview cloud copy folder").blocking_pick_folder()
            else {
                return Ok(None);
            };
            Box::new(StandIn::new(&source.into_path().map_err(err)?).map_err(err)?)
        };
        let Some(dest) =
            app.dialog().file().set_title("Choose an empty folder for the restored drive").blocking_pick_folder()
        else {
            return Ok(None);
        };
        let path = dest.into_path().map_err(err)?;
        let drive = location::pull(store.as_ref(), &key, &path, &|p| {
            let _ = app.emit("storage-progress", p);
        })
        .map_err(err)?;
        finish_restore(&drive)?;
        Ok(Some(path.display().to_string()))
    })
    .await
}

fn finish_restore(drive: &Drive) -> CmdResult<()> {
    // A restored copy starts on this Mac with a new identity on its next move, so two Macs
    // cannot silently overwrite the same bucket. Credentials must be connected on this Mac.
    let mut config = drive.config().map_err(err)?;
    config.storage = Default::default();
    drive.save_config(&config).map_err(err)?;
    location::rebuild_text(drive).map_err(err)?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Activity

#[derive(Serialize)]
struct ActivityApp {
    id: String,
    name: String,
    connected: bool,
}

#[derive(Serialize)]
struct ActivityPage {
    #[serde(flatten)]
    page: activity::Page,
    apps: Vec<ActivityApp>,
}

#[tauri::command]
async fn activity(
    state: State<'_, AppState>,
    filter: activity::Filter,
    before: Option<String>,
    limit: usize,
) -> CmdResult<ActivityPage> {
    let drive = state.drive()?;
    blocking(move || {
        let page = activity::recent_filtered(&drive, filter, before.as_deref(), limit).map_err(err)?;
        let apps = drive
            .config()
            .map_err(err)?
            .clients
            .into_iter()
            .map(|client| ActivityApp { connected: !client.allow.is_empty(), id: client.id, name: client.name })
            .collect();
        Ok(ActivityPage { page, apps })
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// AI apps

#[derive(Serialize)]
struct AiApp {
    id: String,
    name: String,
    allow: Vec<String>,
    /// Folders hidden from it even inside what it may see (set with the command).
    deny: Vec<String>,
    /// Vaults it may also add notes and files to.
    write: Vec<String>,
    /// A notes folder set from the command line, if any.
    notes: Option<String>,
    last_used: Option<String>,
}

fn ai_apps(drive: &Drive) -> CmdResult<Vec<AiApp>> {
    let config = drive.config().map_err(err)?;
    let recent = activity::recent(drive, None, 5_000).map_err(err)?;
    config
        .clients
        .iter()
        .map(|c| {
            Ok(AiApp {
                id: c.id.clone(),
                name: c.name.clone(),
                allow: c.allow.clone(),
                deny: c.deny.clone(),
                write: c.write.clone(),
                notes: c.notes.clone(),
                last_used: recent.iter().rev().find(|e| e.client == c.id).map(|e| e.at.clone()),
            })
        })
        .collect()
}

#[tauri::command]
async fn list_apps(state: State<'_, AppState>) -> CmdResult<Vec<AiApp>> {
    let drive = state.drive()?;
    blocking(move || ai_apps(&drive)).await
}

fn edit_config(drive: &Drive, f: impl FnOnce(&mut savant_core::Config) -> CmdResult<()>) -> CmdResult<()> {
    let mut config = drive.config().map_err(err)?;
    f(&mut config)?;
    drive.save_config(&config).map_err(err)
}

#[tauri::command]
async fn add_app(state: State<'_, AppState>, name: String) -> CmdResult<String> {
    let drive = state.drive()?;
    let mut id: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    id.truncate(40);
    if !config::is_valid_client_id(&id) {
        return Err("Give the app a name with some letters or numbers.".into());
    }
    let new_id = id.clone();
    edit_config(&drive, move |config| {
        if config.client(&id).is_some() {
            return Err(format!("{name} is already in the list."));
        }
        config.clients.push(ClientDef { id, name: name.trim().to_owned(), ..Default::default() });
        Ok(())
    })?;
    let _ = activity::record(&drive, activity::Event::owner("add_app", format!("Added AI app {new_id}"), &[]));
    Ok(new_id)
}

/// What an app may do with a whole vault: nothing ("none"), read it ("read"), or read it and add
/// notes and files anywhere in it ("write").
#[tauri::command]
async fn set_vault_access(state: State<'_, AppState>, app: String, vault: String, access: String) -> CmdResult<()> {
    let drive = state.drive()?;
    let folder = VPath::root().join(&vault).map_err(err)?.to_string();
    edit_config(&drive, move |config| {
        let vault_ids: Vec<String> = config.vaults.iter().map(|v| v.id.clone()).collect();
        let client = config.client_mut(&app).ok_or("That app was removed.")?;
        // After a revoke, choosing access starts again from nothing.
        savant_core::access::forget_revoked(client);
        // "Everything" (set from the command line) becomes one entry per vault, so a single vault
        // can be switched off.
        if client.allow.iter().any(|p| VPath::parse(p).is_ok_and(|vp| vp.is_root())) {
            client.allow.retain(|p| !VPath::parse(p).is_ok_and(|vp| vp.is_root()));
            client.allow.extend(vault_ids.iter().map(|id| format!("/{id}")));
        }
        // Rules are matched the way access is checked: ignoring case.
        let top = VPath::parse(&folder).map_err(err)?;
        let in_vault = |p: &String| VPath::parse(p).is_ok_and(|vp| vp.starts_with_folded(&top));
        client.allow.retain(|p| !in_vault(p));
        client.write.retain(|p| !in_vault(p));
        // Hiding everything (from the command line) becomes hiding each other vault, so this one
        // can be given; then nothing hiding the whole vault is left.
        let root = |p: &String| VPath::parse(p).is_ok_and(|d| d.is_root());
        if access != "none" && client.deny.iter().any(root) {
            client.deny.retain(|p| !root(p));
            client.deny.extend(vault_ids.iter().filter(|id| **id != vault).map(|id| format!("/{id}")));
        }
        client.deny.retain(|p| !VPath::parse(p).is_ok_and(|d| d.parts().len() == 1 && top.starts_with_folded(&d)));
        match access.as_str() {
            "none" => {}
            "read" => client.allow.push(folder),
            "write" => {
                client.allow.push(folder.clone());
                client.write.push(folder);
            }
            other => return Err(format!("{other:?} isn't none, read or write")),
        }
        // Switched off: a notes folder in it from the command line goes too.
        if access == "none" && client.notes.as_ref().is_some_and(in_vault) {
            client.notes = None;
        }
        Ok(())
    })
}

#[tauri::command]
async fn revoke_app(state: State<'_, AppState>, app: String) -> CmdResult<()> {
    let drive = state.drive()?;
    // Revoking keeps the rules aside (`savant_core::access::restore_app` can put them back).
    let id = app.clone();
    edit_config(&drive, move |config| {
        savant_core::access::revoke_app(config, &id).map_err(err)?;
        Ok(())
    })?;
    let _ = activity::record(&drive, activity::Event::owner("revoke_app", format!("Revoked access for {app}"), &[]));
    Ok(())
}

#[tauri::command]
async fn remove_app(state: State<'_, AppState>, app: String) -> CmdResult<()> {
    let drive = state.drive()?;
    edit_config(&drive, |config| {
        config.clients.retain(|c| c.id != app);
        Ok(())
    })?;
    let _ = activity::record(&drive, activity::Event::owner("remove_app", format!("Removed AI app {app}"), &[]));
    Ok(())
}

// AI access extras

#[tauri::command]
async fn vault_details(state: State<'_, AppState>) -> CmdResult<Vec<config::VaultDef>> {
    Ok(state.drive()?.config().map_err(err)?.vaults)
}

#[tauri::command]
async fn update_vault(
    state: State<'_, AppState>,
    id: String,
    name: String,
    icon: String,
    description: String,
    isolated: bool,
) -> CmdResult<()> {
    let drive = state.drive()?;
    edit_config(&drive, |config| {
        savant_core::access::update_vault(config, &id, &name, &icon, &description, isolated).map_err(err)
    })
}

#[tauri::command]
async fn create_vault(
    state: State<'_, AppState>,
    name: String,
    icon: String,
    description: String,
    isolated: bool,
) -> CmdResult<String> {
    let drive = state.drive()?;
    blocking(move || savant_core::access::create_vault(&drive, &name, &icon, &description, isolated).map_err(err)).await
}

#[tauri::command]
async fn app_activity(
    state: State<'_, AppState>,
    app: Option<String>,
    limit: usize,
) -> CmdResult<Vec<activity::Event>> {
    let drive = state.drive()?;
    blocking(move || {
        let mut events = activity::recent(&drive, app.as_deref(), limit).map_err(err)?;
        events.reverse();
        Ok(events)
    })
    .await
}

#[derive(Serialize)]
struct Setup {
    json: String,
}

/// Settings to paste into an AI app's MCP config. Points at this very binary in `mcp` mode. Where
/// they go is the app's own business: each keeps its MCP settings somewhere different.
#[tauri::command]
fn app_setup(state: State<'_, AppState>, app: String) -> CmdResult<Setup> {
    let drive = state.drive()?;
    drive.config().map_err(err)?.client(&app).ok_or("That app was removed.")?;
    let exe = std::env::current_exe().map_err(err)?;
    let snippet = serde_json::json!({
        "mcpServers": {
            "savant": { "command": exe, "args": ["mcp", "--drive", drive.root(), "--client", app] }
        }
    });
    Ok(Setup { json: serde_json::to_string_pretty(&snippet).map_err(err)? })
}

/// Whether a desktop AI app (Claude Desktop, ChatGPT) has Savant in its settings.
#[tauri::command]
fn desktop_link(app: String) -> Option<connect::DesktopLink> {
    connect::status(&app)
}

/// Adds Savant to a desktop AI app's settings, pointing at this very Savant.
#[tauri::command]
fn connect_desktop(state: State<'_, AppState>, app: String) -> CmdResult<connect::DesktopLink> {
    let drive = state.drive()?;
    drive.config().map_err(err)?.client(&app).ok_or("That app was removed.")?;
    let exe = std::env::current_exe().map_err(err)?;
    connect::connect(&app, &exe, drive.root())
}

/// Takes Savant out of a desktop AI app's settings.
#[tauri::command]
fn disconnect_desktop(app: String) -> CmdResult<connect::DesktopLink> {
    connect::disconnect(&app)
}

// ---------------------------------------------------------------------------------------------
// Web access

#[derive(Serialize)]
struct WebStatus {
    /// The `web_access` feature: "ngrok", "relay" or "off".
    mode: String,
    /// Switched on.
    enabled: bool,
    /// Open now, at `url`.
    online: bool,
    url: Option<String>,
    /// Why it couldn't open.
    error: Option<String>,
    /// An ngrok token is saved.
    has_token: bool,
}

/// Opens web access the way the `web_access` feature says, keeping why not if it can't.
async fn open_web(state: &AppState) {
    let mut web = state.web.lock().await;
    if let Some(open) = web.access.take() {
        open.stop().await;
    }
    let result = async {
        let drive = state.drive()?;
        let mode = savant_core::features::value(&drive.config().map_err(err)?, "web_access").map_err(err)?;
        match mode.as_str() {
            "ngrok" => {
                let token =
                    Secrets.get(NGROK_TOKEN).map_err(err)?.ok_or("Paste your ngrok token first (step 2 below).")?;
                savant_mcp::web::WebAccess::start_ngrok(drive, &token).await.map_err(err)
            }
            "relay" => Err(savant_mcp::web::WebError::NoRelay.to_string()),
            _ => Err("Web access is turned off for this Savant (the web_access feature is \"off\").".to_owned()),
        }
    }
    .await;
    match result {
        Ok(access) => {
            web.access = Some(access);
            web.error = None;
        }
        Err(e) => web.error = Some(e),
    }
}

#[tauri::command]
async fn web_status(state: State<'_, AppState>) -> CmdResult<WebStatus> {
    let drive = state.drive()?;
    let config = drive.config().map_err(err)?;
    let web = state.web.lock().await;
    Ok(WebStatus {
        mode: savant_core::features::value(&config, "web_access").map_err(err)?,
        enabled: config.web.as_ref().is_some_and(|w| w.enabled),
        online: web.access.is_some(),
        url: web.access.as_ref().map(|a| a.url.clone()),
        error: web.error.clone(),
        has_token: Secrets.get(NGROK_TOKEN).map_err(err)?.is_some(),
    })
}

/// Switches web access on (it opens now, and whenever Savant opens) or off (it closes now).
#[tauri::command]
async fn set_web_access(state: State<'_, AppState>, on: bool) -> CmdResult<WebStatus> {
    let drive = state.drive()?;
    edit_config(&drive, |config| {
        config.web = Some(savant_core::WebSettings { enabled: on });
        Ok(())
    })?;
    let _ = activity::record(
        &drive,
        activity::Event::owner("web_access", if on { "Turned web access on" } else { "Turned web access off" }, &[]),
    );
    if on {
        open_web(&state).await;
    } else {
        let mut web = state.web.lock().await;
        if let Some(open) = web.access.take() {
            open.stop().await;
        }
        web.error = None;
    }
    web_status(state).await
}

/// Saves the person's ngrok token in the keychain, and opens web access with it if it's switched on.
#[tauri::command]
async fn set_ngrok_token(state: State<'_, AppState>, token: String) -> CmdResult<WebStatus> {
    let token = token.trim();
    if token.is_empty() || token.contains(char::is_whitespace) {
        return Err("Paste the token exactly as ngrok shows it.".into());
    }
    Secrets.set(NGROK_TOKEN, token).map_err(err)?;
    let on = state.drive()?.config().map_err(err)?.web.is_some_and(|w| w.enabled);
    if on {
        open_web(&state).await;
    }
    web_status(state).await
}

/// An AI app's web link, made the first time it's asked for. `None` while web access is closed.
#[tauri::command]
async fn web_link(state: State<'_, AppState>, app: String) -> CmdResult<Option<String>> {
    let web = state.web.lock().await;
    let Some(access) = web.access.as_ref() else { return Ok(None) };
    let drive = state.drive()?;
    let config = drive.config().map_err(err)?;
    let client = config.client(&app).ok_or("That app was removed.")?;
    // The saved key, as long as it's still this app's key.
    let saved = Secrets
        .get(&web_key_name(&app))
        .map_err(err)?
        .filter(|key| client.key_sha256.as_deref() == Some(savant_mcp::http::fingerprint(key).as_str()));
    let key = match saved {
        Some(key) => key,
        None => new_web_key(&drive, &app)?,
    };
    Ok(Some(access.link(&key)))
}

/// A new link for an AI app: the old one stops working at once.
#[tauri::command]
async fn reset_web_link(state: State<'_, AppState>, app: String) -> CmdResult<Option<String>> {
    let drive = state.drive()?;
    new_web_key(&drive, &app)?;
    web_link(state, app).await
}

fn new_web_key(drive: &Drive, app: &str) -> CmdResult<String> {
    let key = savant_mcp::http::new_key();
    let fingerprint = savant_mcp::http::fingerprint(&key);
    let id = app.to_owned();
    edit_config(drive, move |config| {
        config.client_mut(&id).ok_or("That app was removed.")?.key_sha256 = Some(fingerprint);
        Ok(())
    })?;
    Secrets.set(&web_key_name(app), &key).map_err(err)?;
    Ok(key)
}

// ---------------------------------------------------------------------------------------------
// Feature toggles

/// Every feature toggle, its value now, its choices and what it does.
#[tauri::command]
fn list_features(state: State<'_, AppState>) -> CmdResult<Vec<savant_core::features::Setting>> {
    Ok(savant_core::features::list(&state.drive()?.config().map_err(err)?))
}

/// Sets a feature toggle (or puts it back to its default with an empty value). Changing how web
/// access works reopens it, if it's switched on, so the old way doesn't stay open.
#[tauri::command]
async fn set_feature(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    value: String,
) -> CmdResult<Vec<savant_core::features::Setting>> {
    let drive = state.drive()?;
    if name.trim().replace('-', "_").eq_ignore_ascii_case("face_search") {
        let on = match value.trim().to_lowercase().as_str() {
            "on" => true,
            "off" | "" => false,
            _ => return Err("face search is on or off".into()),
        };
        set_face_search(app, state, on).await?;
        return Ok(savant_core::features::list(&drive.config().map_err(err)?));
    }
    edit_config(&drive, |config| {
        if value.trim().is_empty() {
            savant_core::features::reset(config, &name).map_err(err)
        } else {
            savant_core::features::set(config, &name, &value).map_err(err)
        }
    })?;
    let config = drive.config().map_err(err)?;
    let name = name.trim().replace('-', "_").to_lowercase();
    let web_on = config.web.as_ref().is_some_and(|w| w.enabled);
    if web_on && matches!(name.as_str(), "web_access" | "relay_url") {
        open_web(&state).await;
    }
    if name == "photo_search" && savant_core::photos::enabled(&drive) {
        if config.reading.whole_mac { scan_then_catch_up_photos(app, drive) } else { catch_up_photos(app, drive) }
    }
    Ok(savant_core::features::list(&config))
}

/// Gets photo search ready in the background: downloads the model if it's missing (about 540 MB)
/// and indexes the photos already in the drive, which takes minutes for a big library. Says how it
/// went with a `photos-done` event.
fn catch_up_photos(app: AppHandle, drive: Drive) {
    tauri::async_runtime::spawn_blocking(move || {
        let mut report = Report::default();
        let (ok, message) = match savant_core::photos::catch_up(&drive, &mut report) {
            Ok(()) if report.photos_indexed == 0 => (true, "Photo search is ready.".to_owned()),
            Ok(()) => (true, format!("Photo search is ready: indexed {} photos.", report.photos_indexed)),
            Err(e) => (false, format!("Couldn't get photo search ready: {e}")),
        };
        let _ = app.emit("photos-done", serde_json::json!({ "ok": ok, "message": message }));
    });
}

// ---------------------------------------------------------------------------------------------
// Transcribing recordings (Apple's on-device speech recognition)

#[derive(Serialize)]
struct SpeechStatus {
    /// macOS lets Savant transcribe recordings.
    allowed: bool,
    /// This Savant may ask: only the installed app can (macOS stops any other program that asks).
    can_ask: bool,
    /// macOS hasn't asked the user yet.
    undecided: bool,
    /// Savant has met a recording it couldn't transcribe for want of permission.
    waiting: bool,
}

#[tauri::command]
fn speech_status() -> SpeechStatus {
    let bundled = std::env::current_exe().is_ok_and(|exe| exe.to_string_lossy().contains(".app/Contents/MacOS/"));
    SpeechStatus {
        allowed: savant_apple::speech_allowed(),
        can_ask: cfg!(target_os = "macos") && bundled,
        undecided: savant_apple::speech_undecided(),
        waiting: savant_core::extract::speech_wanted(),
    }
}

/// Transcription needs no setting: the first time Savant meets a recording it can't transcribe
/// yet, it shows macOS's own permission prompt (macOS requires one, even for recognition on this
/// Mac), once; when allowed, it transcribes what was waiting. After a no, only System Settings can
/// change it, and Settings says so.
fn ask_for_speech_when_needed(handle: AppHandle) {
    if !speech_status().can_ask {
        return;
    }
    tauri::async_runtime::spawn(async move {
        loop {
            if !savant_apple::speech_undecided() {
                return;
            }
            if savant_core::extract::speech_wanted() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        }
        let allowed = tauri::async_runtime::spawn_blocking(|| {
            savant_apple::ask_speech_permission(std::time::Duration::from_secs(600))
        })
        .await
        .unwrap_or(false);
        if let (true, Ok(drive)) = (allowed, handle.state::<AppState>().drive()) {
            start_folder_scan(drive.clone());
            tauri::async_runtime::spawn_blocking(move || {
                let _ = savant_core::ingest::transcribe_waiting(&drive);
            });
        }
    });
}

/// Opens System Settings at Speech Recognition, the only place a no can be changed.
#[tauri::command]
fn open_speech_settings(app: AppHandle) -> CmdResult<()> {
    app.opener()
        .open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_SpeechRecognition", None::<&str>)
        .map_err(err)
}

/// Asks macOS to let Savant transcribe recordings (it asks once and remembers), waiting for the answer.
#[tauri::command]
async fn ask_speech() -> CmdResult<bool> {
    if !speech_status().can_ask {
        return Err("Open the installed Savant app to allow this: macOS only lets an installed app ask.".into());
    }
    blocking(|| Ok(savant_apple::ask_speech_permission(std::time::Duration::from_secs(120)))).await
}

#[tauri::command]
fn copy_text(app: AppHandle, text: String) -> CmdResult<()> {
    app.clipboard().write_text(text).map_err(err)
}

// ---------------------------------------------------------------------------------------------
// Imports

#[tauri::command]
async fn pick_folder(app: AppHandle, state: State<'_, AppState>) -> CmdResult<Option<String>> {
    let chosen = blocking(move || {
        Ok(app.dialog().file().set_title("Choose a folder to add").blocking_pick_folder().map(|p| p.to_string()))
    })
    .await?;
    Ok(remember_pick(&state, chosen))
}

/// Remembers a file or folder the person chose, so `import_data` will read it.
fn remember_pick(state: &AppState, chosen: Option<String>) -> Option<String> {
    if let (Some(path), Ok(mut picked)) = (&chosen, state.picked.lock()) {
        picked.insert(path.clone());
    }
    chosen
}

/// Picks an export file of the types the connector reads.
#[tauri::command]
async fn pick_export(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    extensions: Vec<String>,
) -> CmdResult<Option<String>> {
    let chosen = blocking(move || {
        let mut dialog = app.dialog().file().set_title(format!("Choose your {name} export"));
        if !extensions.is_empty() {
            let exts: Vec<&str> = extensions.iter().map(String::as_str).collect();
            dialog = dialog.add_filter(name, &exts);
        }
        Ok(dialog.blocking_pick_file().map(|p| p.to_string()))
    })
    .await?;
    Ok(remember_pick(&state, chosen))
}

#[derive(Serialize)]
struct ImportOutcome {
    summary: String,
    report: Report,
}

/// A connector, and the accounts already imported with it (vault, account).
#[derive(Serialize)]
struct ConnectorView {
    #[serde(flatten)]
    info: &'static savant_core::connectors::Connector,
    accounts: Vec<(String, String)>,
}

#[tauri::command]
fn connectors(state: State<'_, AppState>) -> CmdResult<Vec<ConnectorView>> {
    let drive = state.drive()?;
    let vaults: Vec<String> = drive.config().map_err(err)?.vaults.into_iter().map(|v| v.id).collect();
    Ok(savant_core::connectors::all()
        .into_iter()
        .map(|info| {
            let mut accounts = Vec::new();
            for vault in &vaults {
                let Ok(folder) = VPath::root().join(vault).and_then(|v| v.join(info.service)) else { continue };
                if let Ok(entries) = tools::ls(&drive, &Access::Owner, &folder) {
                    accounts.extend(
                        entries.into_iter().filter(|e| e.kind == tools::Kind::Folder).map(|e| (vault.clone(), e.name)),
                    );
                }
            }
            ConnectorView { info, accounts }
        })
        .collect())
}

/// Imports an export (a file or the folder it unzipped to) with a connector. A folder from this
/// computer goes to `/<vault>/local/<its name>`.
#[tauri::command]
async fn import_data(
    app: AppHandle,
    state: State<'_, AppState>,
    connector: String,
    source: String,
    vault: String,
    account: Option<String>,
) -> CmdResult<ImportOutcome> {
    let drive = state.drive()?;
    // Only what the person chose in a file dialog, never a path the window made up.
    if !state.picked.lock().is_ok_and(|picked| picked.contains(&source)) {
        return Err("Choose the export with the File… or Folder… button.".into());
    }
    // Never while the drive is being encrypted or synced.
    let _guard = state.syncing.lock().await;
    let events = app.clone();
    let result = blocking(move || {
        let source = PathBuf::from(source);
        let info =
            savant_core::connectors::find(&connector).ok_or_else(|| format!("unknown connector {connector:?}"))?;
        let _ = app.emit(
            "sync-progress",
            savant_sync::Progress {
                account: account.clone().unwrap_or_default(),
                service: info.id,
                phase: format!("Reading {} export", info.name),
                done: 0,
                total: 0,
            },
        );
        let report = if info.id == "folder" {
            let name = source.file_name().and_then(|n| n.to_str()).unwrap_or("Folder").to_owned();
            let real = std::fs::canonicalize(&source).map_err(err)?;
            // Two different folders called "Documents" get "Documents" and "Documents (2)".
            let parent = VPath::root().join(&vault).and_then(|p| p.join("local")).map_err(err)?;
            let dest = savant_core::ingest::folder::free_destination(&drive, &parent, &name, &real).map_err(err)?;
            import_folder(&drive, &source, &dest).map_err(err)?
        } else {
            let account = account.as_deref().map(str::trim).filter(|a| !a.is_empty());
            savant_core::connectors::import(&drive, info.id, &source, &vault, account).map_err(err)?
        };
        let _ = activity::record(
            &drive,
            activity::Event::owner(
                "import",
                format!("Finished importing {} into {vault}: {}", info.name, report.summary(info.unit.0, info.unit.1)),
                &[&VPath::root().join(&vault).map_err(err)?],
            ),
        );
        let summary = report.summary(info.unit.0, info.unit.1);
        let _ = app.emit(
            "sync-progress",
            savant_sync::Progress {
                account: account.unwrap_or_default(),
                service: info.id,
                phase: format!("Finished importing {}", info.name),
                done: report.added + report.updated,
                total: report.added + report.updated,
            },
        );
        let _ = app.emit("sync-done", &summary);
        Ok(ImportOutcome { summary, report })
    })
    .await;
    if let Err(error) = &result {
        let _ = events.emit("sync-done", error);
    }
    result
}

/// Opens a web page in the browser: only https links (a connector's export page, ChatGPT's usage
/// settings).
#[tauri::command]
fn open_link(app: AppHandle, url: String) -> CmdResult<()> {
    if !url.starts_with("https://") {
        return Err("Only web links can be opened.".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(err)
}

// ---------------------------------------------------------------------------------------------
// Encryption

#[derive(Serialize)]
struct Protection {
    /// "plain", "locked" or "unlocked".
    state: &'static str,
    supported: bool,
}

#[tauri::command]
fn encryption_status(state: State<'_, AppState>) -> Protection {
    let state = match savant_lock::state(&state.root) {
        savant_lock::State::Plain => "plain",
        savant_lock::State::Locked => "locked",
        savant_lock::State::Unlocked => "unlocked",
    };
    Protection { state, supported: cfg!(target_os = "macos") }
}

#[derive(Serialize)]
struct EncryptOutcome {
    recovery_key: String,
    backup: String,
}

#[tauri::command]
async fn unlock_drive(state: State<'_, AppState>, recovery_key: Option<String>) -> CmdResult<()> {
    let root = state.root.clone();
    blocking(move || match recovery_key.filter(|k| !k.trim().is_empty()) {
        Some(key) => savant_lock::unlock_with_recovery_key(&root, &key, &Secrets).map_err(err),
        None => savant_lock::unlock(&root, &Secrets).map_err(err),
    })
    .await
}

#[tauri::command]
async fn lock_drive(state: State<'_, AppState>) -> CmdResult<()> {
    let root = state.root.clone();
    let _guard = state.syncing.lock().await;
    blocking(move || savant_lock::lock(&root).map_err(err)).await
}

#[tauri::command]
async fn encrypt_drive(state: State<'_, AppState>) -> CmdResult<EncryptOutcome> {
    let root = state.drive()?.root().to_path_buf();
    let _guard = state.syncing.lock().await;
    blocking(move || {
        let done = savant_lock::encrypt(&root, &Secrets, "1t").map_err(err)?;
        Ok(EncryptOutcome { recovery_key: done.recovery_key, backup: done.backup.display().to_string() })
    })
    .await
}

// ---------------------------------------------------------------------------------------------
// Answers (Claude)

#[derive(Serialize)]
struct AiStatus {
    /// Who answers: "anthropic", "chatgpt", "compatible" (an OpenAI-compatible service) or
    /// "claudecode" (the person's Claude plan, through their own Claude Code).
    provider: &'static str,
    /// The catalog id of the model answered through Claude Code, when one was chosen.
    claude_code_model: Option<String>,
    has_key: bool,
    model: String,
    models: Vec<(String, String)>,
    chatgpt: savant_sync::chatgpt::Status,
    chatgpt_model: Option<String>,
    chatgpt_model_name: Option<String>,
    /// The catalog id of the model on an OpenAI-compatible service, when that's who answers.
    compatible_model: Option<String>,
    manage_usage_url: &'static str,
}

fn anthropic_key() -> CmdResult<Option<String>> {
    if let Ok(key) = std::env::var("ANTHROPIC_API_KEY")
        && !key.trim().is_empty()
    {
        return Ok(Some(key));
    }
    Secrets.get(ANTHROPIC_KEY).map_err(err)
}

/// Claude Code on this computer, asked at most every half minute (it means starting the program):
/// the lists that show it are opened far more often than it changes. `fresh` asks now.
async fn claude_code(fresh: bool) -> savant_ask::claude_code::Status {
    use savant_ask::claude_code::{self, Status};
    static LAST: std::sync::Mutex<Option<(std::time::Instant, Status)>> = std::sync::Mutex::new(None);
    let known = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    if let Some((when, status)) = known
        && !fresh
        && when.elapsed() < std::time::Duration::from_secs(30)
    {
        return status;
    }
    let status = tauri::async_runtime::spawn_blocking(claude_code::status).await.unwrap_or_default();
    *LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((std::time::Instant::now(), status.clone()));
    status
}

/// Claude Code on this computer: installed or not, and who is signed in to it.
#[tauri::command]
async fn claude_code_status() -> CmdResult<savant_ask::claude_code::Status> {
    Ok(claude_code(true).await)
}

/// Opens Claude Code's own sign-in, in Terminal: the person signs in to their Claude account with
/// Anthropic's program and Savant takes no part in it. Without Claude Code, opens where to get it.
#[tauri::command]
fn claude_code_sign_in(app: AppHandle) -> CmdResult<()> {
    let Some(binary) = savant_ask::claude_code::find() else {
        return app.opener().open_url(savant_ask::claude_code::INSTALL_URL, None::<&str>).map_err(err);
    };
    // A script Terminal runs when opened: no permission to control Terminal is needed for that.
    let script = std::env::temp_dir().join("Sign in to Claude Code.command");
    let quoted = binary.to_string_lossy().replace('\'', r"'\''");
    std::fs::write(&script, format!("#!/bin/sh\nclear\n'{quoted}' auth login\n")).map_err(err)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).map_err(err)?;
    }
    app.opener().open_path(script.to_string_lossy(), None::<&str>).map_err(err)
}

fn ai_settings(drive: &Drive) -> CmdResult<savant_core::AiSettings> {
    let mut settings =
        drive.config().map_err(err)?.ai.unwrap_or_else(|| savant_core::AiSettings::claude(savant_ask::DEFAULT_MODEL));
    // A Claude model chosen before it was replaced answers with the one that took its place.
    settings.model = savant_ask::current_model(&settings.model).to_owned();
    Ok(settings)
}

#[tauri::command]
async fn ai_status(state: State<'_, AppState>) -> CmdResult<AiStatus> {
    let drive = state.drive()?;
    let settings = ai_settings(&drive)?;
    let chatgpt = savant_sync::chatgpt::status(&Secrets).map_err(err)?;
    let has_key = if settings.provider == savant_core::AiProvider::Compatible {
        use savant_ask::catalog::{self, Readiness};
        let models = all_models(&settings).await;
        if let Some(model) = models.iter().find(|m| Some(&m.id) == settings.compatible_model.as_ref()) {
            let endpoint = model.endpoint.as_deref().unwrap_or_default();
            let url = catalog::endpoint_url(endpoint, &settings.endpoints).unwrap_or_default();
            let key = Secrets.get(&endpoint_key_name(endpoint)?).map_err(err)?.is_some_and(|k| !k.is_empty())
                || catalog::is_local(&url);
            let local =
                if catalog::ON_THIS_COMPUTER.contains(&endpoint) { catalog::local_models(&url).await } else { None };
            catalog::readiness(model, key, false, local.as_deref(), None) == Readiness::Ready
        } else {
            false
        }
    } else if settings.provider == savant_core::AiProvider::ClaudeCode {
        claude_code(false).await.ready()
    } else {
        anthropic_key()?.is_some()
    };
    Ok(AiStatus {
        provider: match settings.provider {
            savant_core::AiProvider::Anthropic => "anthropic",
            savant_core::AiProvider::Chatgpt => "chatgpt",
            savant_core::AiProvider::Compatible => "compatible",
            savant_core::AiProvider::ClaudeCode => savant_ask::claude_code::PROVIDER,
        },
        claude_code_model: settings.claude_code_model.clone(),
        // Legacy Ask uses this as its non-ChatGPT answer gate. The catalog reports each key separately.
        has_key,
        model: settings.model,
        models: savant_ask::MODELS.iter().map(|(id, name)| ((*id).to_owned(), (*name).to_owned())).collect(),
        chatgpt,
        chatgpt_model: settings.chatgpt_model,
        chatgpt_model_name: settings.chatgpt_model_name,
        compatible_model: settings.compatible_model,
        manage_usage_url: savant_sync::chatgpt::MANAGE_USAGE_URL,
    })
}

/// Continue with ChatGPT: signs in in the browser, then answers use the person's ChatGPT plan.
/// `allow_plan` asks again for permission to use the plan, after it was declined.
#[tauri::command]
async fn chatgpt_sign_in(
    app: AppHandle,
    state: State<'_, AppState>,
    allow_plan: Option<bool>,
) -> CmdResult<savant_sync::chatgpt::Status> {
    let drive = state.drive()?;
    let chatgpt = savant_sync::chatgpt::ChatGpt::new(&Secrets);
    let opener = app.clone();
    let status = chatgpt
        .sign_in("Savant", allow_plan.unwrap_or(false), move |url| {
            opener.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
        })
        .await
        .map_err(err)?;
    if status.plan {
        let first = chatgpt.models().await.ok().and_then(|m| m.into_iter().next());
        edit_config(&drive, move |config| {
            let mut settings =
                config.ai.clone().unwrap_or_else(|| savant_core::AiSettings::claude(savant_ask::DEFAULT_MODEL));
            settings.provider = savant_core::AiProvider::Chatgpt;
            if settings.chatgpt_model.is_none()
                && let Some((id, name)) = first
            {
                settings.chatgpt_model = Some(id);
                settings.chatgpt_model_name = Some(name);
            }
            config.ai = Some(settings);
            Ok(())
        })?;
    }
    Ok(status)
}

/// Signs out of ChatGPT: OpenAI is told to end the sign-in, then this Mac forgets it.
#[tauri::command]
async fn chatgpt_sign_out(state: State<'_, AppState>) -> CmdResult<()> {
    let drive = state.drive()?;
    savant_sync::chatgpt::ChatGpt::new(&Secrets).sign_out().await.map_err(err)?;
    edit_config(&drive, |config| {
        if let Some(settings) = config.ai.as_mut() {
            settings.provider = savant_core::AiProvider::Anthropic;
        }
        Ok(())
    })
}

/// The Savant account service, when this build was given its address (see build.rs).
fn account() -> CmdResult<savant_sync::account::Account<'static>> {
    let base = option_env!("SAVANT_ACCOUNTS_URL").ok_or("Savant accounts aren't set up in this build.")?;
    savant_sync::account::Account::new(&Secrets, base).map_err(err)
}

#[tauri::command]
async fn account_status() -> CmdResult<savant_sync::account::Status> {
    if option_env!("SAVANT_ACCOUNTS_URL").is_none() {
        return Ok(savant_sync::account::Status::default());
    }
    account()?.status().await.map_err(err)
}

#[tauri::command]
async fn account_sign_up(name: String, email: String, password: String) -> CmdResult<savant_sync::account::User> {
    account()?.sign_up(&name, &email, &password).await.map_err(err)
}

#[tauri::command]
async fn account_sign_in(email: String, password: String) -> CmdResult<savant_sync::account::User> {
    account()?.sign_in(&email, &password).await.map_err(err)
}

#[tauri::command]
async fn account_sign_out() -> CmdResult<()> {
    account()?.sign_out().await.map_err(err)
}

#[tauri::command]
async fn chatgpt_models() -> CmdResult<Vec<(String, String)>> {
    savant_sync::chatgpt::ChatGpt::new(&Secrets).models().await.map_err(err)
}

/// Who answers: "chatgpt" (the person's ChatGPT plan) or "anthropic" (their API key).
#[tauri::command]
fn set_ai_provider(state: State<'_, AppState>, provider: String) -> CmdResult<()> {
    let provider = match provider.as_str() {
        "chatgpt" => {
            if !savant_sync::chatgpt::status(&Secrets).map_err(err)?.plan {
                return Err("Continue with ChatGPT first (and allow plan use).".into());
            }
            savant_core::AiProvider::Chatgpt
        }
        "anthropic" => savant_core::AiProvider::Anthropic,
        _ => return Err("Unknown provider.".into()),
    };
    let drive = state.drive()?;
    edit_config(&drive, move |config| {
        let mut settings =
            config.ai.clone().unwrap_or_else(|| savant_core::AiSettings::claude(savant_ask::DEFAULT_MODEL));
        settings.provider = provider;
        config.ai = Some(settings);
        Ok(())
    })
}

#[tauri::command]
fn set_chatgpt_model(state: State<'_, AppState>, model: String, name: String) -> CmdResult<()> {
    let drive = state.drive()?;
    edit_config(&drive, move |config| {
        let mut settings =
            config.ai.clone().unwrap_or_else(|| savant_core::AiSettings::claude(savant_ask::DEFAULT_MODEL));
        settings.chatgpt_model = Some(model);
        settings.chatgpt_model_name = Some(name);
        config.ai = Some(settings);
        Ok(())
    })
}

#[tauri::command]
fn set_ai_key(key: String) -> CmdResult<()> {
    let key = key.trim();
    if key.is_empty() {
        return Err("Paste your API key first.".into());
    }
    Secrets.set(ANTHROPIC_KEY, key).map_err(err)
}

#[tauri::command]
fn forget_ai_key() -> CmdResult<()> {
    Secrets.delete(ANTHROPIC_KEY).map_err(err)
}

#[tauri::command]
fn set_ai_model(state: State<'_, AppState>, model: String) -> CmdResult<()> {
    if !savant_ask::MODELS.iter().any(|(id, _)| *id == model) {
        return Err("Unknown model.".into());
    }
    let drive = state.drive()?;
    edit_config(&drive, move |config| {
        let mut settings =
            config.ai.clone().unwrap_or_else(|| savant_core::AiSettings::claude(savant_ask::DEFAULT_MODEL));
        settings.model = model;
        config.ai = Some(settings);
        Ok(())
    })
}

// ---------------------------------------------------------------------------------------------
// Models

#[derive(Serialize)]
struct AvailableModel {
    #[serde(flatten)]
    info: savant_ask::catalog::ModelInfo,
    readiness: savant_ask::catalog::Readiness,
}

#[derive(Serialize)]
struct EndpointStatus {
    name: String,
    url: String,
    has_key: bool,
    running: Option<bool>,
    /// One Savant knows the address of, as opposed to one the person added.
    builtin: bool,
    /// On this computer, so it needs no key.
    local: bool,
}

/// The catalog plus the models the person added on their own services.
async fn all_models(settings: &savant_core::AiSettings) -> Vec<savant_ask::catalog::ModelInfo> {
    use savant_ask::catalog;
    let mut models = catalog::models(settings.catalog_url.as_deref()).await;
    for custom in &settings.custom_models {
        let model = catalog::custom_model(
            &custom.endpoint,
            &custom.model,
            custom.name.as_deref(),
            custom.context_window,
            !custom.no_tools,
        );
        if !models.iter().any(|m| m.id == model.id) {
            models.push(model);
        }
    }
    models
}

#[derive(Serialize)]
struct ModelList {
    models: Vec<AvailableModel>,
    endpoints: Vec<EndpointStatus>,
    default_model: Option<String>,
    has_anthropic_key: bool,
}

fn endpoint_key_name(name: &str) -> CmdResult<String> {
    if !savant_ask::catalog::valid_endpoint(name) {
        return Err("Use a service name with lowercase letters, numbers or hyphens.".into());
    }
    Ok(format!("ai-endpoint:{name}"))
}

#[tauri::command]
async fn list_models(state: State<'_, AppState>) -> CmdResult<ModelList> {
    use savant_ask::catalog::{self, Provider};
    let settings = ai_settings(&state.drive()?)?;
    let mut models = all_models(&settings).await;
    let plan = savant_sync::chatgpt::status(&Secrets).map_err(err)?.plan;
    // A failed plan refresh must not hide the other providers.
    if plan {
        models.extend(
            savant_sync::chatgpt::ChatGpt::new(&Secrets)
                .models()
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|(id, name)| catalog::chatgpt_model(id, name)),
        );
    } else {
        models.push(catalog::chatgpt_model("chatgpt-plan".into(), "ChatGPT (your plan)".into()));
    }
    let has_anthropic_key = anthropic_key()?.is_some();
    let mut names: std::collections::BTreeSet<String> = catalog::ENDPOINTS.iter().map(|(n, _)| (*n).into()).collect();
    names.extend(settings.endpoints.keys().cloned());
    names.extend(models.iter().filter_map(|m| m.endpoint.clone()));
    let mut endpoints = Vec::new();
    // What each service on this computer (LM Studio, Ollama) has, or None while it isn't running.
    let mut installed: std::collections::HashMap<String, Option<Vec<String>>> = std::collections::HashMap::new();
    for name in names {
        let url = catalog::endpoint_url(&name, &settings.endpoints).unwrap_or_default();
        let has_key = Secrets.get(&endpoint_key_name(&name)?).map_err(err)?.is_some_and(|k| !k.is_empty());
        let running = if catalog::ON_THIS_COMPUTER.contains(&name.as_str()) {
            let has = catalog::local_models(&url).await;
            let running = has.is_some();
            installed.insert(name.clone(), has);
            Some(running)
        } else {
            None
        };
        let builtin = catalog::ENDPOINTS.iter().any(|(n, _)| *n == name);
        let local = catalog::is_local(&url);
        endpoints.push(EndpointStatus { name, url, has_key, running, builtin, local });
    }
    let code = claude_code(false).await;
    let code = code.installed.then_some(code.signed_in);
    let models = models
        .into_iter()
        .map(|info| {
            let has_key = if info.provider == Provider::Anthropic {
                has_anthropic_key
            } else {
                endpoints
                    .iter()
                    .any(|e| Some(&e.name) == info.endpoint.as_ref() && (e.has_key || e.local) && !e.url.is_empty())
            };
            let local = info.endpoint.as_ref().and_then(|e| installed.get(e)).and_then(|has| has.as_deref());
            let readiness = catalog::readiness(&info, has_key, plan, local, code);
            AvailableModel { info, readiness }
        })
        .collect();
    let default_model = match settings.provider {
        savant_core::AiProvider::Chatgpt => settings.chatgpt_model,
        savant_core::AiProvider::Compatible => settings.compatible_model,
        savant_core::AiProvider::ClaudeCode => settings.claude_code_model,
        savant_core::AiProvider::Anthropic => Some(settings.model),
    };
    Ok(ModelList { models, endpoints, default_model, has_anthropic_key })
}

#[tauri::command]
fn set_endpoint_key(name: String, key: String) -> CmdResult<()> {
    let name = endpoint_key_name(&name)?;
    let key = key.trim();
    if key.is_empty() { Secrets.delete(&name).map_err(err) } else { Secrets.set(&name, key).map_err(err) }
}

#[tauri::command]
fn set_endpoint_url(state: State<'_, AppState>, name: String, url: String) -> CmdResult<()> {
    endpoint_key_name(&name)?;
    let url = url.trim().trim_end_matches('/').to_owned();
    savant_ask::catalog::validate_url(&url).map_err(err)?;
    edit_config(&state.drive()?, move |config| {
        let settings = config.ai.get_or_insert_with(|| savant_core::AiSettings::claude(savant_ask::DEFAULT_MODEL));
        settings.endpoints.insert(name, url);
        Ok(())
    })
}

/// Every model a service offers the saved key, for choosing one to add.
#[tauri::command]
async fn service_models(state: State<'_, AppState>, name: String) -> CmdResult<Vec<savant_ask::catalog::ServiceModel>> {
    use savant_ask::catalog;
    let key_name = endpoint_key_name(&name)?;
    let settings = ai_settings(&state.drive()?)?;
    let url = catalog::endpoint_url(&name, &settings.endpoints).ok_or("Set this service's address first.")?;
    let key = Secrets.get(&key_name).map_err(err)?.unwrap_or_default();
    catalog::service_models(&url, &key).await.map_err(err)
}

/// Adds a model on one of the person's services (any id the service offers). Returns its id here.
#[tauri::command]
fn add_custom_model(
    state: State<'_, AppState>,
    endpoint: String,
    model: String,
    name: Option<String>,
    context_window: Option<usize>,
    tools: Option<bool>,
) -> CmdResult<String> {
    use savant_ask::catalog;
    endpoint_key_name(&endpoint)?;
    let model = model.trim().to_owned();
    if !catalog::valid_model_id(&model) {
        return Err("Enter the model's id as the service writes it, like anthropic/claude-opus-5.5.".into());
    }
    let drive = state.drive()?;
    if catalog::endpoint_url(&endpoint, &ai_settings(&drive)?.endpoints).is_none() {
        return Err("Set this service's address first.".into());
    }
    let id = format!("{endpoint}:{model}");
    edit_config(&drive, move |config| {
        let settings = config.ai.get_or_insert_with(|| savant_core::AiSettings::claude(savant_ask::DEFAULT_MODEL));
        settings.custom_models.retain(|m| !(m.endpoint == endpoint && m.model == model));
        settings.custom_models.push(savant_core::CustomModel {
            endpoint,
            model,
            name: name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()),
            context_window,
            no_tools: tools == Some(false),
        });
        Ok(())
    })?;
    Ok(id)
}

/// When the model that answers is gone, Claude answers again.
fn forget_choice(settings: &mut savant_core::AiSettings, gone: impl Fn(&str) -> bool) {
    if settings.compatible_model.as_deref().is_some_and(gone) {
        settings.compatible_model = None;
        if settings.provider == savant_core::AiProvider::Compatible {
            settings.provider = savant_core::AiProvider::Anthropic;
        }
    }
}

/// Forgets a model the person added.
#[tauri::command]
fn remove_custom_model(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    edit_config(&state.drive()?, move |config| {
        let Some(settings) = config.ai.as_mut() else { return Ok(()) };
        settings.custom_models.retain(|m| format!("{}:{}", m.endpoint, m.model) != id);
        forget_choice(settings, |chosen| chosen == id);
        Ok(())
    })
}

/// Forgets a service's key and the models added on it; one the person added loses its address too.
#[tauri::command]
fn remove_endpoint(state: State<'_, AppState>, name: String) -> CmdResult<()> {
    Secrets.delete(&endpoint_key_name(&name)?).map_err(err)?;
    edit_config(&state.drive()?, move |config| {
        let Some(settings) = config.ai.as_mut() else { return Ok(()) };
        settings.endpoints.remove(&name);
        settings.custom_models.retain(|m| m.endpoint != name);
        let on_it = format!("{name}:");
        forget_choice(settings, |chosen| chosen.starts_with(&on_it));
        Ok(())
    })
}

#[tauri::command]
async fn set_default_model(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    use savant_ask::catalog::{self, Provider};
    let drive = state.drive()?;
    let settings = ai_settings(&drive)?;
    let mut models = all_models(&settings).await;
    if !models.iter().any(|m| m.id == id) {
        models.extend(
            savant_sync::chatgpt::ChatGpt::new(&Secrets)
                .models()
                .await
                .map_err(err)?
                .into_iter()
                .map(|(id, name)| catalog::chatgpt_model(id, name)),
        );
    }
    let info = models.into_iter().find(|m| m.id == id).ok_or("Unknown model.")?;
    edit_config(&drive, move |config| {
        let settings = config.ai.get_or_insert_with(|| savant_core::AiSettings::claude(savant_ask::DEFAULT_MODEL));
        settings.provider = match info.provider {
            Provider::Anthropic => savant_core::AiProvider::Anthropic,
            Provider::ChatGpt => savant_core::AiProvider::Chatgpt,
            Provider::Compatible => savant_core::AiProvider::Compatible,
            Provider::ClaudeCode => savant_core::AiProvider::ClaudeCode,
        };
        match info.provider {
            Provider::ChatGpt => {
                settings.chatgpt_model = Some(info.provider_model);
                settings.chatgpt_model_name = Some(info.name);
            }
            Provider::Compatible => settings.compatible_model = Some(info.id),
            Provider::ClaudeCode => settings.claude_code_model = Some(info.id),
            Provider::Anthropic => settings.model = info.id,
        }
        Ok(())
    })
}

/// Who answers: the provider and model chosen in Settings (or `model`, for this answer only).
async fn asker_for(
    drive: &Drive,
    vaults: Vec<String>,
    model: Option<String>,
) -> CmdResult<(savant_ask::Asker, savant_ask::AskOptions)> {
    use savant_ask::catalog::{self, Provider};
    let settings = ai_settings(drive)?;
    let id = model.or_else(|| match settings.provider {
        savant_core::AiProvider::Chatgpt => settings.chatgpt_model.clone(),
        savant_core::AiProvider::Compatible => settings.compatible_model.clone(),
        // Chosen without a model: the one Claude Code picks for the person's plan.
        savant_core::AiProvider::ClaudeCode => Some(
            settings
                .claude_code_model
                .clone()
                .unwrap_or_else(|| catalog::claude_code_id(savant_ask::claude_code::PLAN_DEFAULT)),
        ),
        savant_core::AiProvider::Anthropic => Some(settings.model.clone()),
    });
    // A conversation may still name a Claude model that has since been replaced.
    let id = id.map(|id| savant_ask::current_model(&id).to_owned());
    let catalog = all_models(&settings).await;
    if let Some(info) = id.as_ref().and_then(|id| catalog.iter().find(|m| &m.id == id)) {
        // Claude Code reads the drive by starting Savant again as its tools, for these vaults only.
        let mut tools = vec!["mcp".to_owned(), "--drive".to_owned(), drive.root().to_string_lossy().into_owned()];
        tools.extend(vaults.iter().flat_map(|vault| ["--ask".to_owned(), vault.clone()]));
        let opts = savant_ask::AskOptions {
            model: info.provider_model.clone(),
            model_name: Some(info.name.clone()),
            vaults,
            ..Default::default()
        };
        let asker = match info.provider {
            Provider::ClaudeCode => {
                let binary =
                    savant_ask::claude_code::find().ok_or_else(|| savant_ask::Error::NoClaudeCode.to_string())?;
                let command = std::env::current_exe().map_err(err)?;
                savant_ask::Asker::claude_code(binary, savant_ask::claude_code::DriveTools { command, args: tools })
            }
            Provider::Anthropic => {
                savant_ask::Asker::new(anthropic_key()?.ok_or_else(|| savant_ask::Error::NoApiKey.to_string())?)
            }
            Provider::Compatible => {
                let endpoint = info.endpoint.as_deref().ok_or("This model needs a service address.")?;
                let url = catalog::endpoint_url(endpoint, &settings.endpoints)
                    .ok_or("Set this service's address in Settings first.")?;
                catalog::validate_url(&url).map_err(err)?;
                let key = Secrets.get(&endpoint_key_name(endpoint)?).map_err(err)?.unwrap_or_default();
                if key.is_empty() && !catalog::is_local(&url) {
                    return Err("Add this service's API key in Settings first.".into());
                }
                savant_ask::Asker::compatible(url, key)
            }
            Provider::ChatGpt => {
                let chatgpt = savant_sync::chatgpt::ChatGpt::new(&Secrets);
                let token = chatgpt.access_token_for(std::time::Duration::from_secs(20 * 60)).await.map_err(err)?;
                savant_ask::Asker::chatgpt(token, chatgpt.responses_url())
            }
        };
        return Ok((asker.with_model_info(info.clone()), opts));
    }
    if id.as_ref().is_some_and(|id| id.contains(':') || id.starts_with("claude-")) {
        return Err("This model is no longer in the catalog. Choose another model.".into());
    }
    // ChatGPT model ids come from the signed-in plan at runtime, never from a guessed list.
    let chatgpt = savant_sync::chatgpt::ChatGpt::new(&Secrets);
    let models = chatgpt.models().await.map_err(err)?;
    let (id, name) = match id {
        Some(id) => models
            .into_iter()
            .find(|(m, _)| m == &id)
            .ok_or("This model is no longer available. Choose another model.")?,
        None => models.into_iter().next().ok_or("No ChatGPT models are available for this account.")?,
    };
    let token = chatgpt.access_token_for(std::time::Duration::from_secs(20 * 60)).await.map_err(err)?;
    let opts = savant_ask::AskOptions { model: id, model_name: Some(name), vaults, ..Default::default() };
    Ok((savant_ask::Asker::chatgpt(token, chatgpt.responses_url()), opts))
}

/// After "this model isn't available" from the ChatGPT plan: switches to one it offers, keeps that
/// in Settings, and returns who to ask again. `None` when it wasn't that, or there's no other.
async fn after_retired_model(
    drive: &Drive,
    error: &savant_ask::Error,
    opts: &savant_ask::AskOptions,
) -> CmdResult<Option<(savant_ask::Asker, savant_ask::AskOptions)>> {
    let savant_ask::Error::Api(message) = error else { return Ok(None) };
    if ai_settings(drive)?.provider.is_anthropic() || !savant_sync::chatgpt::model_unavailable(message) {
        return Ok(None);
    }
    let chatgpt = savant_sync::chatgpt::ChatGpt::new(&Secrets);
    let models = chatgpt.models().await.map_err(err)?;
    let Some((id, name)) = savant_sync::chatgpt::replacement_model(&opts.model, &models) else { return Ok(None) };
    let (saved_id, saved_name) = (id.clone(), name.clone());
    edit_config(drive, move |config| {
        let mut settings =
            config.ai.clone().unwrap_or_else(|| savant_core::AiSettings::claude(savant_ask::DEFAULT_MODEL));
        settings.chatgpt_model = Some(saved_id);
        settings.chatgpt_model_name = Some(saved_name);
        config.ai = Some(settings);
        Ok(())
    })?;
    let token = chatgpt.access_token_for(std::time::Duration::from_secs(20 * 60)).await.map_err(err)?;
    let opts = savant_ask::AskOptions { model: id, model_name: Some(name), ..opts.clone() };
    Ok(Some((savant_ask::Asker::chatgpt(token, chatgpt.responses_url()), opts)))
}

/// Answers from the chosen vaults — Claude with the API key, or ChatGPT with the person's plan.
/// Each step is sent to the window as an `ask-step` event. (Single questions; Ask's conversations
/// use the `chat_*` commands below.)
#[tauri::command]
async fn ask_ai(
    app: AppHandle,
    state: State<'_, AppState>,
    question: String,
    vaults: Vec<String>,
    history: Vec<savant_ask::Exchange>,
) -> CmdResult<savant_ask::Answer> {
    let drive = state.drive()?;
    let (asker, mut opts) = asker_for(&drive, vaults, None).await?;
    opts.history = history;
    let step = |step: &str| {
        let _ = app.emit("ask-step", step);
    };
    let mut answer = asker.ask(&drive, &question, &opts, &step).await;
    if let Err(e) = &answer
        && let Some((asker, opts)) = after_retired_model(&drive, e, &opts).await?
    {
        answer = asker.ask(&drive, &question, &opts, &step).await;
    }
    let _ = savant_core::live::save_timings(&drive);
    answer.map_err(err)
}

// ---------------------------------------------------------------------------------------------
// Ask conversations: saved in the drive (savant-core's chats), answered as they're written
// (`chat-event`s), stoppable, with versions from regenerate and edit. See docs/ask-v2/PLAN.md.

use savant_core::chats::{self, Chat, Message, Part, Role};

/// A new conversation's title until it gets one from its first answer.
const UNTITLED: &str = "New chat";

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct ChatEvent {
    chat_id: String,
    reply_id: String,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<Message>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

/// Most characters of an attached photo's text given to the model.
const MAX_PHOTO_TEXT: usize = 20_000;

/// A photo attached to a message in Ask: its file name and its bytes as standard base64.
#[derive(serde::Deserialize)]
struct AttachedPhoto {
    name: String,
    image: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Sent {
    chat_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_id: Option<String>,
    reply_id: String,
}

#[tauri::command]
async fn chat_list(state: State<'_, AppState>) -> CmdResult<Vec<chats::Summary>> {
    let drive = state.drive()?;
    blocking(move || chats::list(&drive).map_err(err)).await
}

#[tauri::command]
async fn chat_load(state: State<'_, AppState>, id: String) -> CmdResult<Chat> {
    let drive = state.drive()?;
    blocking(move || chats::load(&drive, &id).map_err(err)).await
}

/// A new question: in a new conversation (no `chat_id`), or after `parent_id` (or the newest message).
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn chat_send(
    app: AppHandle,
    state: State<'_, AppState>,
    chat_id: Option<String>,
    parent_id: Option<String>,
    text: String,
    vaults: Vec<String>,
    model: Option<String>,
    include_archive: Option<bool>,
    photo: Option<AttachedPhoto>,
) -> CmdResult<Sent> {
    let text = match (&photo, text.trim()) {
        (Some(_), "") => "Find photos of this person.".to_owned(),
        (None, "") => return Err("Type a question first.".into()),
        (_, text) => text.to_owned(),
    };
    // Checked like any photo search, then kept for this conversation; the model only sees its name.
    let photo = photo
        .map(|p| -> CmdResult<savant_ask::Attachment> {
            let bytes = savant_core::faces::decode_image(&p.image).map_err(err)?;
            savant_core::faces::image_mime(&bytes).map_err(err)?;
            let name = p.name.trim().replace(['[', ']', '\n'], " ");
            Ok(savant_ask::Attachment { name: if name.is_empty() { "photo".into() } else { name }, bytes })
        })
        .transpose()?;
    if vaults.is_empty() {
        return Err("Choose at least one vault to search in.".into());
    }
    let drive = state.drive()?;
    let mut chat = match &chat_id {
        Some(id) => chats::load(&drive, id).map_err(err)?,
        None => Chat::new(UNTITLED),
    };
    if answering(&state, &chat.id) {
        return Err("Wait for the answer to finish, or press Stop.".into());
    }
    let parent = parent_id.or_else(|| chat.current.clone());
    // The model gets the photo's text, read on this Mac like any picture in the drive; the photo stays here.
    let text = match &photo {
        Some(photo) => {
            let bytes = photo.bytes.clone();
            let read = tauri::async_runtime::spawn_blocking(move || savant_apple::picture_text(&bytes)).await;
            let found: String =
                read.ok().and_then(Result::ok).unwrap_or_default().trim().chars().take(MAX_PHOTO_TEXT).collect();
            let found =
                if found.is_empty() { String::new() } else { format!("\n<photo-text>\n{found}\n</photo-text>") };
            format!("{text}\n\n[Attached photo: {}]{found}", photo.name)
        }
        None => text,
    };
    let mut question = Message::new(Role::User, parent, vec![Part::Text { text }]);
    question.scope = vaults;
    let user_id = chat.push(question);
    chats::save(&drive, &chat).map_err(err)?;
    if let Some(photo) = photo {
        let mut photos = state.chat_photos.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let kept = photos.entry(chat.id.clone()).or_default();
        kept.retain(|p| p.name != photo.name);
        kept.push(photo);
    }
    let reply_id = chats::new_id();
    start_answer(
        &app,
        drive,
        chat.id.clone(),
        user_id.clone(),
        reply_id.clone(),
        model,
        include_archive.unwrap_or(false),
    )?;
    Ok(Sent { chat_id: chat.id, user_id: Some(user_id), reply_id })
}

/// Only an exact file selected in the system dialog may be read outside the drive.
/// This is an owner command, never an Ask or MCP tool.
const MAX_PICKED_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Serialize)]
struct PickedImage {
    bytes: Vec<u8>,
    mime: &'static str,
}

#[tauri::command]
async fn read_picked_image(state: State<'_, AppState>, path: String) -> CmdResult<PickedImage> {
    // A picked folder grants no access to its children. Keep the exact native-dialog grant.
    let picked = state.picked.lock().map_err(err)?.clone();
    blocking(move || read_picked_image_file(&picked, &path)).await
}

fn read_picked_image_file(picked: &std::collections::HashSet<String>, path: &str) -> CmdResult<PickedImage> {
    use std::io::Read;
    if !picked.contains(path) {
        return Err("Choose this photo with the file dialog first.".into());
    }
    let path = std::path::Path::new(path);
    let ext = path.extension().and_then(|v| v.to_str()).unwrap_or_default().to_ascii_lowercase();
    if !matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "heic" | "heif") {
        return Err("Choose an image file.".into());
    }
    let metadata = std::fs::symlink_metadata(path).map_err(err)?;
    if !metadata.is_file() {
        return Err("Choose a photo file, not a folder or link.".into());
    }
    if metadata.len() > MAX_PICKED_IMAGE_BYTES {
        return Err("Choose a photo no larger than 20 MB.".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).map_err(err)?.take(MAX_PICKED_IMAGE_BYTES + 1).read_to_end(&mut bytes).map_err(err)?;
    if bytes.len() as u64 > MAX_PICKED_IMAGE_BYTES {
        return Err("Choose a photo no larger than 20 MB.".into());
    }
    if matches!(ext.as_str(), "heic" | "heif") {
        bytes = savant_apple::jpeg(path, 2048).map_err(err)?;
        if bytes.len() as u64 > MAX_PICKED_IMAGE_BYTES {
            return Err("Choose a photo no larger than 20 MB.".into());
        }
    }
    // Check real contents as well as the extension, including bounded image decoding.
    let mime = savant_core::faces::image_mime(&bytes).map_err(err)?;
    Ok(PickedImage { bytes, mime })
}

struct DirectPhotoSearch {
    image: Option<String>,
    name: Option<String>,
    face: Option<usize>,
    vaults: Vec<String>,
    include_archive: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PhotoSearchReply {
    chat_id: Option<String>,
    user_id: Option<String>,
    reply_id: Option<String>,
    result: savant_core::faces::SearchResult,
}

/// Runs a direct, local photo search and saves its actual tool result for follow-ups. Selecting
/// one of several detected faces returns choices first, without adding an unanswered chat turn.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn chat_find_person(
    state: State<'_, AppState>,
    chat_id: Option<String>,
    parent_id: Option<String>,
    image: Option<String>,
    name: Option<String>,
    face: Option<usize>,
    vaults: Vec<String>,
    include_archive: Option<bool>,
) -> CmdResult<PhotoSearchReply> {
    let drive = state.drive()?;
    let existing = chat_id.is_some();
    let chat = match chat_id {
        Some(id) => chats::load(&drive, &id).map_err(err)?,
        None => Chat::new("Find a person"),
    };
    let id = chat.id.clone();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let mut running = state.answering.lock().map_err(err)?;
        if running.contains_key(&id) {
            return Err("Wait for the answer to finish, or press Stop.".into());
        }
        running.insert(id.clone(), stop.clone());
    }
    let request = DirectPhotoSearch { image, name, face, vaults, include_archive: include_archive.unwrap_or(false) };
    let outcome = blocking(move || {
        direct_photo_search_with(&drive, chat, existing, parent_id, &request, &stop, |access| {
            savant_core::faces::tool(
                &drive,
                access,
                request.image.as_deref(),
                None,
                request.face,
                request.name.as_deref(),
                request.include_archive,
            )
        })
    })
    .await;
    state.answering.lock().map_err(err)?.remove(&id);
    outcome
}

#[allow(clippy::too_many_arguments)]
fn direct_photo_search_with(
    drive: &Drive,
    mut chat: Chat,
    existing: bool,
    parent: Option<String>,
    request: &DirectPhotoSearch,
    stop: &std::sync::atomic::AtomicBool,
    search: impl FnOnce(&Access) -> savant_core::Result<savant_core::faces::SearchResult>,
) -> CmdResult<PhotoSearchReply> {
    let config = drive.config().map_err(err)?;
    if request.vaults.is_empty() || request.vaults.iter().any(|v| config.vault(v).is_none()) {
        return Err("Choose vaults to search in.".into());
    }
    let parent = parent.or_else(|| chat.current.clone());
    if parent.as_ref().is_some_and(|id| chat.get(id).is_none()) {
        return Err("That message is gone.".into());
    }
    let access = Access::Client {
        id: "savant-ask".into(),
        name: "Ask in Savant".into(),
        allow: request.vaults.iter().map(|v| VPath::root().join(v)).collect::<savant_core::Result<_>>().map_err(err)?,
        deny: Vec::new(),
    };
    let mut event = activity::Event::new("you", "find_person", "Looked for a person in photos");
    let found = search(&access);
    match &found {
        Ok(result) => event.paths = result.matches.iter().map(|m| m.path.to_string()).collect(),
        Err(error) => event.error = Some(error.to_string()),
    }
    activity::record(drive, event).map_err(err)?;
    let result = found.map_err(err)?;
    if stop.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("Photo search stopped.".into());
    }
    if result.faces.len() > 1 && request.face.is_none() {
        return Ok(PhotoSearchReply { chat_id: existing.then_some(chat.id), user_id: None, reply_id: None, result });
    }
    // Reload after inference so concurrent title changes are preserved and a deleted chat isn't
    // recreated. The answering slot prevents another question from replacing this branch.
    if existing {
        chat = chats::load(drive, &chat.id).map_err(err)?;
    }
    let question = request
        .name
        .as_ref()
        .map_or_else(|| "Find photos of this person.".to_owned(), |n| format!("Find photos of {n}."));
    if !existing || chat.title == UNTITLED {
        chat.title = question.chars().take(80).collect();
    }
    let mut question = Message::new(Role::User, parent, vec![Part::Text { text: question }]);
    question.scope = request.vaults.clone();
    let user_id = chat.push(question);
    let borderline = result.matches.iter().filter(|m| m.classification == "borderline").count();
    let summary = serde_json::json!({
        "count": result.matches.len(), "match_count": result.matches.len() - borderline,
        "borderline_count": borderline, "matches": result.matches,
    });
    // Keep the result, never the upload or its vectors. This is a factual tool part, not an
    // invented model answer. Follow-ups receive it through the existing conversation replay.
    let mut args = serde_json::json!({});
    if let Some(name) = &request.name {
        args["name"] = name.clone().into();
    }
    if let Some(face) = request.face {
        args["face"] = face.into();
    }
    let mut answer = Message::new(
        Role::Assistant,
        Some(user_id.clone()),
        vec![Part::Tool {
            id: chats::new_id(),
            name: "find_person".into(),
            args,
            output: summary.to_string(),
            error: false,
            label: format!("Found {} photos · {borderline} borderline", result.matches.len()),
        }],
    );
    answer.sources = result.matches.iter().map(|m| m.path.to_string()).collect();
    let reply_id = chat.push(answer);
    chats::save(drive, &chat).map_err(err)?;
    Ok(PhotoSearchReply { chat_id: Some(chat.id), user_id: Some(user_id), reply_id: Some(reply_id), result })
}

#[cfg(test)]
mod photo_chat_tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::atomic::AtomicBool;

    struct Fixture {
        root: PathBuf,
        drive: Drive,
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("savant-face-chat-{}", chats::new_id()));
            std::fs::create_dir(&root).expect("folder");
            let drive = Drive::init(&root.join("drive")).expect("drive");
            drive.add_vault("Work").expect("vault");
            Self { root, drive }
        }
        fn file(&self, name: &str, bytes: &[u8]) -> String {
            let file = self.root.join(name);
            std::fs::write(&file, bytes).expect("file");
            file.to_string_lossy().into_owned()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    fn png() -> Vec<u8> {
        savant_core::faces::decode_image(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4//8/AAX+Av4N70a4AAAAAElFTkSuQmCC",
        )
        .expect("png")
    }
    fn request() -> DirectPhotoSearch {
        DirectPhotoSearch {
            image: Some("private-upload-never-saved".into()),
            name: None,
            face: None,
            vaults: vec!["personal".into()],
            include_archive: false,
        }
    }
    fn result() -> savant_core::faces::SearchResult {
        savant_core::faces::SearchResult {
            faces: Vec::new(),
            matches: vec![
                savant_core::faces::PersonMatch {
                    path: VPath::parse("/personal/a.png").expect("path"),
                    face_id: "local-face".into(),
                    score: 0.8,
                    classification: "match",
                },
                savant_core::faces::PersonMatch {
                    path: VPath::parse("/personal/b.png").expect("path"),
                    face_id: "other-face".into(),
                    score: 0.32,
                    classification: "borderline",
                },
            ],
        }
    }

    #[test]
    fn picked_images_require_the_exact_dialog_grant_and_valid_image_contents() {
        let f = Fixture::new();
        let path = f.file("photo.png", &png());
        for picked in [HashSet::new(), HashSet::from([f.root.to_string_lossy().into_owned()])] {
            assert!(read_picked_image_file(&picked, &path).is_err());
        }
        let picked = HashSet::from([path.clone()]);
        let image = read_picked_image_file(&picked, &path).expect("picked image");
        assert_eq!(image.mime, "image/png");
        assert_eq!(image.bytes, png());
        for (name, data) in
            [("photo.txt", png()), ("fake.png", b"private text".to_vec()), ("script.svg", b"<svg/>".to_vec())]
        {
            let path = f.file(name, &data);
            assert!(read_picked_image_file(&HashSet::from([path.clone()]), &path).is_err());
        }
    }

    #[test]
    fn picked_photos_over_twenty_megabytes_and_folders_are_refused() {
        let f = Fixture::new();
        let path = f.file("large.png", &png());
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("file")
            .set_len(MAX_PICKED_IMAGE_BYTES + 1)
            .expect("large file");
        let error = read_picked_image_file(&HashSet::from([path.clone()]), &path).err().expect("too big");
        assert!(error.contains("20 MB"));
        let folder = f.root.join("folder.png");
        std::fs::create_dir(&folder).expect("folder");
        let folder = folder.to_string_lossy().into_owned();
        assert!(read_picked_image_file(&HashSet::from([folder.clone()]), &folder).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_picked_photo_replaced_with_a_link_is_refused() {
        let f = Fixture::new();
        let path = f.file("photo.png", &png());
        let picked = HashSet::from([path.clone()]);
        let target = f.file("target.png", &png());
        std::fs::remove_file(&path).expect("remove");
        std::os::unix::fs::symlink(target, &path).expect("link");
        assert!(read_picked_image_file(&picked, &path).is_err());
    }

    #[test]
    fn direct_photo_search_saves_a_scoped_question_and_a_vector_free_tool_result() {
        let f = Fixture::new();
        let mut request = request();
        request.face = Some(0);
        let response = direct_photo_search_with(
            &f.drive,
            Chat::new(UNTITLED),
            false,
            None,
            &request,
            &AtomicBool::new(false),
            |access| {
                assert!(access.can_read(&VPath::parse("/personal/a.png").expect("path")));
                assert!(!access.can_read(&VPath::parse("/work/a.png").expect("path")));
                Ok(result())
            },
        )
        .expect("search");
        let id = response.chat_id.as_ref().expect("chat");
        let chat = chats::load(&f.drive, id).expect("chat");
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.current, response.reply_id);
        let branch = chat.current_branch();
        assert_eq!(branch[0].role, Role::User);
        assert_eq!(branch[0].scope, ["personal"]);
        assert_eq!(branch[1].role, Role::Assistant);
        assert_eq!(branch[1].parent, response.user_id);
        assert_eq!(branch[1].sources, ["/personal/a.png", "/personal/b.png"]);
        assert_eq!(branch[1].parts.len(), 1);
        let Part::Tool { name, args, output, error, .. } = &branch[1].parts[0] else { panic!("tool result") };
        assert_eq!(name, "find_person");
        assert!(!error);
        assert_eq!(args["face"], 0);
        let summary: serde_json::Value = serde_json::from_str(output).expect("summary");
        assert_eq!(summary["count"], 2);
        assert_eq!(summary["match_count"], 1);
        assert_eq!(summary["borderline_count"], 1);
        assert_eq!(summary["matches"][0]["path"], "/personal/a.png");
        let serialized = serde_json::to_string(&chat).expect("json");
        for forbidden in ["embedding", "vector", "private-upload-never-saved"] {
            assert!(!serialized.contains(forbidden));
        }
        assert!(!serde_json::to_string(&response).expect("response").contains("embedding"));
        assert_eq!(activity::recent(&f.drive, None, 10).expect("log")[0].tool, "find_person");
        // A follow-up's branch contains the saved tool call and its result.
        let mut follow_up = chat.clone();
        let leaf = follow_up.push(Message::new(
            Role::User,
            chat.current.clone(),
            vec![Part::Text { text: "Which are borderline?".into() }],
        ));
        assert_eq!(follow_up.branch(&leaf).len(), 3);
        assert_eq!(follow_up.branch(&leaf)[1].parts, branch[1].parts);
    }

    #[test]
    fn direct_photo_search_extends_the_chosen_branch_and_rejects_invalid_scope_or_parent() {
        let f = Fixture::new();
        let mut chat = Chat::new("Existing");
        let parent = chat.push(Message::new(Role::User, None, vec![Part::Text { text: "Previous question".into() }]));
        chats::save(&f.drive, &chat).expect("save");
        let mut named = request();
        named.image = None;
        named.name = Some("Maya".into());
        let saved = direct_photo_search_with(
            &f.drive,
            chat.clone(),
            true,
            Some(parent.clone()),
            &named,
            &AtomicBool::new(false),
            |_| Ok(result()),
        )
        .expect("search");
        let loaded = chats::load(&f.drive, saved.chat_id.as_ref().expect("id")).expect("load");
        assert_eq!(loaded.messages[1].parent, Some(parent));
        assert_eq!(loaded.title, "Existing");
        assert_eq!(loaded.messages[1].text(), "Find photos of Maya.");
        assert!(
            direct_photo_search_with(
                &f.drive,
                chat.clone(),
                true,
                Some("missing".into()),
                &named,
                &AtomicBool::new(false),
                |_| panic!("invalid parent")
            )
            .is_err()
        );
        for vaults in [vec![], vec!["unknown".into()]] {
            named.vaults = vaults;
            assert!(
                direct_photo_search_with(
                    &f.drive,
                    chat.clone(),
                    true,
                    None,
                    &named,
                    &AtomicBool::new(false),
                    |_| panic!("invalid scope")
                )
                .is_err()
            );
        }
    }

    #[test]
    fn choosing_faces_errors_and_stopped_searches_do_not_save_invented_answers() {
        let f = Fixture::new();
        let choices = || savant_core::faces::SearchResult {
            faces: (0..2)
                .map(|face| savant_core::faces::DetectedFace {
                    id: format!("face-{face}"),
                    face,
                    bbox: [0.0, 0.0, 20.0, 20.0],
                    landmarks: [[0.0, 0.0]; 5],
                    quality: 0.9,
                })
                .collect(),
            matches: Vec::new(),
        };
        let reply = direct_photo_search_with(
            &f.drive,
            Chat::new(UNTITLED),
            false,
            None,
            &request(),
            &AtomicBool::new(false),
            |_| Ok(choices()),
        )
        .expect("choices");
        assert!(reply.chat_id.is_none() && reply.reply_id.is_none());
        assert_eq!(reply.result.faces.len(), 2);
        assert!(
            direct_photo_search_with(
                &f.drive,
                Chat::new(UNTITLED),
                false,
                None,
                &request(),
                &AtomicBool::new(false),
                |_| Err(savant_core::Error::Config("test failure".into()))
            )
            .is_err()
        );
        assert!(
            direct_photo_search_with(
                &f.drive,
                Chat::new(UNTITLED),
                false,
                None,
                &request(),
                &AtomicBool::new(true),
                |_| Ok(result())
            )
            .is_err()
        );
        assert!(chats::list(&f.drive).expect("chats").is_empty());
    }
}

/// Another answer to the question `user_id` (a new version next to the earlier ones).
#[tauri::command]
async fn chat_regenerate(
    app: AppHandle,
    state: State<'_, AppState>,
    chat_id: String,
    user_id: String,
    model: Option<String>,
    include_archive: Option<bool>,
    vaults: Option<Vec<String>>,
) -> CmdResult<Sent> {
    let drive = state.drive()?;
    if answering(&state, &chat_id) {
        return Err("Wait for the answer to finish, or press Stop.".into());
    }
    let mut chat = chats::load(&drive, &chat_id).map_err(err)?;
    let question = chat.get(&user_id).filter(|m| m.role == Role::User).cloned().ok_or("That question is gone.")?;
    // Vaults chosen since it was asked: the question is asked again as a new version, so each
    // answer keeps the vaults it searched.
    let asked_again = match vaults.filter(|v| !v.is_empty() && *v != question.scope) {
        Some(vaults) => {
            let mut again = Message::new(Role::User, question.parent, question.parts);
            again.scope = vaults;
            let id = chat.push(again);
            chats::save(&drive, &chat).map_err(err)?;
            Some(id)
        }
        None => None,
    };
    let reply_id = chats::new_id();
    let answered = asked_again.clone().unwrap_or(user_id);
    start_answer(&app, drive, chat_id.clone(), answered, reply_id.clone(), model, include_archive.unwrap_or(false))?;
    Ok(Sent { chat_id, user_id: asked_again, reply_id })
}

/// The question `message_id` asked differently: a new version of it, answered afresh.
#[tauri::command]
async fn chat_edit(
    app: AppHandle,
    state: State<'_, AppState>,
    chat_id: String,
    message_id: String,
    text: String,
    include_archive: Option<bool>,
    vaults: Option<Vec<String>>,
) -> CmdResult<Sent> {
    if text.trim().is_empty() {
        return Err("Type a question first.".into());
    }
    let drive = state.drive()?;
    if answering(&state, &chat_id) {
        return Err("Wait for the answer to finish, or press Stop.".into());
    }
    let mut chat = chats::load(&drive, &chat_id).map_err(err)?;
    let original = chat.get(&message_id).filter(|m| m.role == Role::User).cloned().ok_or("That question is gone.")?;
    let mut question = Message::new(Role::User, original.parent, vec![Part::Text { text: text.trim().to_owned() }]);
    // The vaults chosen now; the original question's when none are given.
    question.scope = vaults.filter(|v| !v.is_empty()).unwrap_or(original.scope);
    let user_id = chat.push(question);
    chats::save(&drive, &chat).map_err(err)?;
    let reply_id = chats::new_id();
    start_answer(
        &app,
        drive,
        chat_id.clone(),
        user_id.clone(),
        reply_id.clone(),
        None,
        include_archive.unwrap_or(false),
    )?;
    Ok(Sent { chat_id, user_id: Some(user_id), reply_id })
}

/// Stops the answer being written in `chat_id`; what's written so far is kept.
#[tauri::command]
fn chat_stop(state: State<'_, AppState>, chat_id: String) {
    if let Some(stop) = state.answering.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&chat_id) {
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Shows the version `message_id` belongs to.
#[tauri::command]
async fn chat_show(state: State<'_, AppState>, chat_id: String, message_id: String) -> CmdResult<Chat> {
    let drive = state.drive()?;
    blocking(move || {
        let mut chat = chats::load(&drive, &chat_id).map_err(err)?;
        chat.show(&message_id).map_err(err)?;
        chats::save(&drive, &chat).map_err(err)?;
        Ok(chat)
    })
    .await
}

#[tauri::command]
async fn chat_rename(state: State<'_, AppState>, chat_id: String, title: String) -> CmdResult<()> {
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(80).collect();
    if title.is_empty() {
        return Err("Give it a name.".into());
    }
    let drive = state.drive()?;
    blocking(move || {
        let mut chat = chats::load(&drive, &chat_id).map_err(err)?;
        chat.title = title;
        chats::save(&drive, &chat).map_err(err)
    })
    .await
}

#[tauri::command]
async fn chat_delete(state: State<'_, AppState>, chat_id: String) -> CmdResult<()> {
    chat_stop(state.clone(), chat_id.clone());
    let drive = state.drive()?;
    blocking(move || chats::delete(&drive, &chat_id).map_err(err)).await
}

/// The person's answer to an action Ask asked to take (saving, moving, renaming… a file).
#[tauri::command]
fn chat_approve(state: State<'_, AppState>, chat_id: String, request_id: String, allow: bool) -> CmdResult<()> {
    let _ = chat_id;
    if state.approvals.decide(&request_id, allow) { Ok(()) } else { Err("That request isn't waiting any more.".into()) }
}

// ---------------------------------------------------------------------------------------------
// People

#[tauri::command]
async fn face_status(state: State<'_, AppState>) -> CmdResult<savant_core::faces::Status> {
    let drive = state.drive()?;
    blocking(move || savant_core::faces::status(&drive).map_err(err)).await
}

fn catch_up_faces(app: AppHandle, drive: Drive) {
    tauri::async_runtime::spawn_blocking(move || {
        let result = savant_core::faces::catch_up(&drive, &mut |progress| {
            let _ = app.emit("faces-progress", progress);
        });
        if let Err(error) = result {
            let _ = app.emit("faces-progress", serde_json::json!({"phase":"error", "error":error.to_string()}));
        } else if !savant_core::faces::enabled(&drive) {
            let _ = app.emit("faces-progress", serde_json::json!({"phase":"stopped"}));
        }
    });
}

#[tauri::command]
async fn set_face_search(app: AppHandle, state: State<'_, AppState>, on: bool) -> CmdResult<()> {
    let drive = state.drive()?;
    let worker = drive.clone();
    blocking(move || savant_core::faces::set_enabled(&worker, on).map_err(err)).await?;
    if on {
        catch_up_faces(app, drive);
    }
    Ok(())
}

#[tauri::command]
async fn delete_face_data(state: State<'_, AppState>) -> CmdResult<()> {
    let drive = state.drive()?;
    blocking(move || savant_core::faces::delete_all(&drive).map_err(err)).await
}

#[tauri::command]
async fn detect_faces(state: State<'_, AppState>, image: String) -> CmdResult<Vec<savant_core::faces::DetectedFace>> {
    let drive = state.drive()?;
    blocking(move || {
        let bytes = savant_core::faces::decode_image(&image).map_err(err)?;
        savant_core::faces::detect_faces(&drive, &bytes).map_err(err)
    })
    .await
}

fn find_person_logged(
    drive: &Drive,
    image: Option<&str>,
    face: Option<usize>,
    name: Option<&str>,
) -> CmdResult<savant_core::faces::SearchResult> {
    let mut event = savant_core::activity::Event::new("you", "find_person", "Looked for a person in photos");
    let result = savant_core::faces::tool(drive, &Access::Owner, image, None, face, name, false);
    match &result {
        Ok(result) => event.paths = result.matches.iter().map(|m| m.path.to_string()).collect(),
        Err(error) => event.error = Some(error.to_string()),
    }
    savant_core::activity::record(drive, event).map_err(err)?;
    result.map_err(err)
}

#[tauri::command]
async fn find_person(
    state: State<'_, AppState>,
    image: String,
    face: Option<usize>,
) -> CmdResult<savant_core::faces::SearchResult> {
    let drive = state.drive()?;
    blocking(move || find_person_logged(&drive, Some(&image), face, None)).await
}

#[tauri::command]
async fn find_person_named(state: State<'_, AppState>, name: String) -> CmdResult<savant_core::faces::SearchResult> {
    let drive = state.drive()?;
    blocking(move || find_person_logged(&drive, None, None, Some(&name))).await
}

#[tauri::command]
async fn name_person(state: State<'_, AppState>, name: String, face_ids: Vec<String>) -> CmdResult<()> {
    let drive = state.drive()?;
    blocking(move || savant_core::faces::name_person(&drive, &name, &face_ids).map_err(err)).await
}

#[tauri::command]
async fn rename_person(state: State<'_, AppState>, old: String, new: String) -> CmdResult<()> {
    let drive = state.drive()?;
    blocking(move || savant_core::faces::rename_person(&drive, &old, &new).map_err(err)).await
}

#[tauri::command]
async fn forget_person(state: State<'_, AppState>, name: String) -> CmdResult<()> {
    let drive = state.drive()?;
    blocking(move || savant_core::faces::forget_person(&drive, &name).map_err(err)).await
}

#[tauri::command]
async fn list_people(state: State<'_, AppState>) -> CmdResult<Vec<savant_core::faces::Person>> {
    let drive = state.drive()?;
    blocking(move || savant_core::faces::list_people(&drive).map_err(err)).await
}

fn answering(state: &AppState, chat_id: &str) -> bool {
    state.answering.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains_key(chat_id)
}

/// Starts answering `user_id` in the background; the answer arrives as `chat-event`s.
fn start_answer(
    app: &AppHandle,
    drive: Drive,
    chat_id: String,
    user_id: String,
    reply_id: String,
    model: Option<String>,
    include_archive: bool,
) -> CmdResult<()> {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let state = app.state::<AppState>();
        let mut running = state.answering.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if running.contains_key(&chat_id) {
            return Err("Wait for the answer to finish, or press Stop.".into());
        }
        running.insert(chat_id.clone(), stop.clone());
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let outcome = answer_in_chat(&app, &drive, &chat_id, &user_id, &reply_id, model, include_archive, &stop).await;
        app.state::<AppState>().answering.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&chat_id);
        if let Err(error) = outcome {
            let _ = app.emit(
                "chat-event",
                ChatEvent { chat_id, reply_id, kind: "error", error: Some(error), ..Default::default() },
            );
        }
        let _ = savant_core::live::save_timings(&drive);
    });
    Ok(())
}

/// Writes the answer to `user_id`, saves it as `reply_id`, and titles a new conversation.
#[allow(clippy::too_many_arguments)]
async fn answer_in_chat(
    app: &AppHandle,
    drive: &Drive,
    chat_id: &str,
    user_id: &str,
    reply_id: &str,
    model: Option<String>,
    include_archive: bool,
    stop: &std::sync::atomic::AtomicBool,
) -> CmdResult<()> {
    let started = std::time::Instant::now();
    let chat = chats::load(drive, chat_id).map_err(err)?;
    let question = chat.get(user_id).cloned().ok_or("That question is gone.")?;
    let branch: Vec<Message> = chat.branch(user_id).into_iter().cloned().collect();
    let branch: Vec<&Message> = branch.iter().collect();
    let event = |kind: &'static str| ChatEvent {
        chat_id: chat_id.to_owned(),
        reply_id: reply_id.to_owned(),
        kind,
        ..Default::default()
    };
    let on_event = |e: savant_ask::Event<'_>| {
        let payload = match e {
            savant_ask::Event::Step { id, name, label, path } => ChatEvent {
                tool: Some(serde_json::json!({ "id": id, "name": name, "label": label, "path": path })),
                ..event("step")
            },
            savant_ask::Event::Delta(text) => ChatEvent { text: Some(text.to_owned()), ..event("delta") },
            savant_ask::Event::Approval { id, label, detail } => ChatEvent {
                request: Some(serde_json::json!({ "id": id, "label": label, "detail": detail })),
                ..event("approval")
            },
        };
        let _ = app.emit("chat-event", payload);
    };

    let (result, asked) = match asker_for(drive, question.scope.clone(), model).await {
        Ok((asker, mut opts)) => {
            // In the app, Ask may change files too, each change once the person allows it.
            opts.include_archive = include_archive;
            opts.approvals = Some(app.state::<AppState>().approvals.clone());
            opts.attachments = app
                .state::<AppState>()
                .chat_photos
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(chat_id)
                .cloned()
                .unwrap_or_default();
            let mut reply = asker.reply(drive, &branch, &opts, &on_event, stop).await;
            let mut who = (asker, opts);
            if let Err(e) = &reply
                && let Some(again) = after_retired_model(drive, e, &who.1).await?
            {
                reply = again.0.reply(drive, &branch, &again.1, &on_event, stop).await;
                who = again;
            }
            (reply.map_err(err), Some(who))
        }
        Err(e) => (Err(e), None),
    };

    let mut answer = Message::new(Role::Assistant, Some(user_id.to_owned()), Vec::new());
    answer.id = reply_id.to_owned();
    answer.took_ms = Some(started.elapsed().as_millis() as u64);
    let failed = match result {
        Ok(reply) => {
            answer.parts = reply.parts;
            answer.model_name = Some(reply.model_name);
            answer.model = Some(reply.model);
            answer.provider = Some(reply.provider.to_owned());
            answer.sources = reply.sources;
            answer.note = reply.note;
            // Not every service reports tokens; none counted is left out rather than shown as 0.
            if reply.usage != savant_ask::Usage::default() {
                answer.tokens = Some(chats::Tokens { input: reply.usage.input, output: reply.usage.output });
            }
            None
        }
        Err(error) => {
            answer.failed = true;
            answer.note = Some(error.clone());
            Some(error)
        }
    };
    let mut chat = chats::load(drive, chat_id).map_err(err)?;
    chat.push(answer.clone());
    let untitled = chat.title == UNTITLED;
    chats::save(drive, &chat).map_err(err)?;
    match failed {
        Some(error) => {
            let _ = app
                .emit("chat-event", ChatEvent { error: Some(error), message: Some(answer.clone()), ..event("error") });
        }
        None => {
            let _ = app.emit("chat-event", ChatEvent { message: Some(answer.clone()), ..event("done") });
        }
    }
    // A new conversation gets a title from its first question and answer.
    if untitled
        && !answer.failed
        && let Some((asker, opts)) = asked
    {
        let title = asker.title(&question.text(), &answer.text(), &opts).await;
        let mut chat = chats::load(drive, chat_id).map_err(err)?;
        if chat.title == UNTITLED {
            chat.title = title.clone();
            chats::save(drive, &chat).map_err(err)?;
            let _ = app.emit("chat-event", ChatEvent { title: Some(title), ..event("title") });
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct LinkInfo {
    /// Where it shows up in the drive.
    path: String,
    kind: savant_core::LinkKind,
    /// The folder, or the browser's name.
    target: String,
}

/// What's linked: folders and browsers read where they are.
#[tauri::command]
async fn links(state: State<'_, AppState>) -> CmdResult<Vec<LinkInfo>> {
    let drive = state.drive()?;
    Ok(drive
        .config()
        .map_err(err)?
        .links
        .iter()
        .filter_map(|link| {
            let target = match link.kind {
                savant_core::LinkKind::Folder => link.path.clone(),
                savant_core::LinkKind::Browser => {
                    savant_core::links::browser_name(link.browser.as_deref().unwrap_or_default()).to_owned()
                }
            };
            Some(LinkInfo { path: link.mount_path().ok()?.to_string(), kind: link.kind, target })
        })
        .collect())
}

// What Savant reads
fn start_folder_scan(drive: Drive) {
    tauri::async_runtime::spawn_blocking(move || {
        let _ = savant_core::whole_mac::scan(&drive);
    });
}

#[tauri::command]
async fn reading_status(state: State<'_, AppState>) -> CmdResult<savant_core::whole_mac::Status> {
    let drive = state.drive()?;
    blocking(move || savant_core::whole_mac::status(&drive).map_err(err)).await
}

#[tauri::command]
async fn reading_mode(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
    photos: Option<bool>,
) -> CmdResult<()> {
    let drive = state.drive()?;
    blocking(move || {
        if enabled {
            read_whole_mac(app, drive, photos.unwrap_or(false))
        } else {
            savant_core::whole_mac::set_enabled(&drive, false).map_err(err)
        }
    })
    .await
}

/// Links the whole Mac and starts reading it. With `photos`, photo search is switched on too: the
/// scan downloads its model first (its progress is in `reading_status`) and makes each photo
/// findable as it reads, then the photos already in the drive are caught up.
fn read_whole_mac(app: AppHandle, drive: Drive, photos: bool) -> CmdResult<()> {
    savant_core::whole_mac::set_enabled(&drive, true).map_err(err)?;
    if !photos {
        start_folder_scan(drive);
        return Ok(());
    }
    edit_config(&drive, |config| savant_core::features::set(config, "photo_search", "on").map_err(err))?;
    scan_then_catch_up_photos(app, drive);
    Ok(())
}

/// Reads the linked folders (downloading the photo model first, with progress, when it's missing)
/// and then catches up the drive's own photos, one after the other so there's a single download.
fn scan_then_catch_up_photos(app: AppHandle, drive: Drive) {
    tauri::async_runtime::spawn_blocking(move || {
        let _ = savant_core::whole_mac::scan(&drive);
        catch_up_photos(app, drive);
    });
}

#[tauri::command]
async fn reading_exclusions(state: State<'_, AppState>, exclusions: Vec<String>) -> CmdResult<()> {
    let drive = state.drive()?;
    blocking(move || {
        savant_core::whole_mac::set_exclusions(&drive, exclusions).map_err(err)?;
        start_folder_scan(drive);
        Ok(())
    })
    .await
}

#[tauri::command]
fn reading_scan(state: State<'_, AppState>) -> CmdResult<()> {
    start_folder_scan(state.drive()?);
    Ok(())
}

/// Browsers on this computer whose history can be read in place: (id, name).
#[tauri::command]
fn installed_browsers() -> Vec<(String, String)> {
    savant_core::links::installed_browsers().into_iter().map(|(id, name, _)| (id, name)).collect()
}

/// Reads a folder chosen in the folder dialog where it is; returns where it shows up.
#[tauri::command]
async fn link_folder(state: State<'_, AppState>, source: String, vault: String) -> CmdResult<String> {
    let drive = state.drive()?;
    if !state.picked.lock().is_ok_and(|picked| picked.contains(&source)) {
        return Err("Choose the folder with the Folder… button.".into());
    }
    blocking(move || {
        let path = PathBuf::from(&source);
        let wanted = path.file_name().and_then(|n| n.to_str()).unwrap_or("Folder").to_owned();
        let name = savant_core::links::free_name(&drive, &vault, "local", &wanted);
        let link = drive
            .add_link(savant_core::Link {
                kind: savant_core::LinkKind::Folder,
                vault,
                name,
                path: source,
                browser: None,
            })
            .map_err(err)?;
        let _ = activity::record(
            &drive,
            activity::Event::owner("connect", format!("Connected {}", link.name), &[&link.mount_path().map_err(err)?]),
        );
        link.mount_path().map(|p| p.to_string()).map_err(err)
    })
    .await
}

/// Reads a browser's history and bookmarks where they are; returns where they show up.
#[tauri::command]
async fn link_browser(state: State<'_, AppState>, browser: String, vault: String) -> CmdResult<String> {
    let drive = state.drive()?;
    blocking(move || {
        let name = savant_core::links::free_name(&drive, &vault, &browser, "this computer");
        let link = drive
            .add_link(savant_core::Link {
                kind: savant_core::LinkKind::Browser,
                vault,
                name,
                path: String::new(),
                browser: Some(browser),
            })
            .map_err(err)?;
        let _ = activity::record(
            &drive,
            activity::Event::owner("connect", format!("Connected {}", link.name), &[&link.mount_path().map_err(err)?]),
        );
        link.mount_path().map(|p| p.to_string()).map_err(err)
    })
    .await
}

/// Stops reading a link (nothing on the computer is touched).
#[tauri::command]
async fn unlink(state: State<'_, AppState>, path: String) -> CmdResult<()> {
    let drive = state.drive()?;
    let at = vpath(&path)?;
    let [vault, service, name] = at.parts() else {
        return Err("that isn't a link".into());
    };
    let kind = if service == "local" { savant_core::LinkKind::Folder } else { savant_core::LinkKind::Browser };
    let name = if kind == savant_core::LinkKind::Browser { format!("{service}/{name}") } else { name.clone() };
    drive.remove_link(vault, &name, kind).map_err(err)?;
    let _ = activity::record(&drive, activity::Event::owner("disconnect", format!("Disconnected {at}"), &[&at]));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Google live sync

#[derive(Serialize)]
struct GoogleStatus {
    configured: bool,
    spotify_configured: bool,
    /// The redirect URI to add to the person's Spotify app.
    spotify_redirect_uri: String,
    slack_configured: bool,
    /// What to add to the person's Slack app: its Redirect URL and User Token Scopes.
    slack_redirect_uri: String,
    slack_scopes: Vec<String>,
    /// Whether this copy of Savant has a Telegram app to sign in with (built in, or the person's).
    telegram_configured: bool,
    /// The linkedin feature toggle: "live", "archive" or "off".
    linkedin: String,
    connections: Vec<savant_core::Connection>,
}

#[tauri::command]
fn google_status(state: State<'_, AppState>) -> CmdResult<GoogleStatus> {
    let config = state.drive()?.config().map_err(err)?;
    Ok(GoogleStatus {
        configured: savant_sync::google_app(&config).is_some(),
        spotify_configured: config.spotify.is_some(),
        spotify_redirect_uri: savant_sync::spotify_redirect_uri(savant_sync::SPOTIFY_PORT),
        slack_configured: config.slack.is_some(),
        slack_redirect_uri: savant_sync::slack_redirect_uri(savant_sync::SLACK_PORT),
        slack_scopes: savant_sync::live::mcp::SLACK_SCOPES.iter().map(|s| (*s).to_owned()).collect(),
        telegram_configured: savant_sync::telegram::app(&config).is_ok(),
        linkedin: savant_core::features::value(&config, "linkedin").map_err(err)?,
        connections: config.connections,
    })
}

#[tauri::command]
fn set_google_client(state: State<'_, AppState>, client_id: String, client_secret: String) -> CmdResult<()> {
    let (id, secret) = (client_id.trim().to_owned(), client_secret.trim().to_owned());
    if !id.ends_with(".apps.googleusercontent.com") || secret.is_empty() {
        return Err("That doesn't look like a Google OAuth client ID and secret.".into());
    }
    let drive = state.drive()?;
    edit_config(&drive, move |config| {
        config.google = Some(savant_core::GoogleApp { client_id: id, client_secret: secret });
        Ok(())
    })
}

/// Waits for a sign-in that happens in the browser, unless the person calls it off first
/// (`cancel_sign_in`). The browser may never answer (a closed tab, "Back to safety" on Google's
/// warning) and the wait is five minutes, so there has to be a way out. Calling it off drops the
/// sign-in, which frees the port it was listening on; nothing has been saved by then.
async fn browser_sign_in<T>(
    state: &AppState,
    sign_in: impl std::future::Future<Output = savant_sync::Result<T>>,
) -> CmdResult<T> {
    tokio::select! {
        result = sign_in => result.map_err(err),
        () = state.signing_in.notified() => Err("Sign-in cancelled.".into()),
    }
}

/// Calls off a sign-in that's waiting on the browser. With none waiting it does nothing.
#[tauri::command]
fn cancel_sign_in(state: State<'_, AppState>) {
    state.signing_in.notify_waiters();
}

/// Opens Google sign-in in the browser, then runs the first sync with `sync-progress` events.
#[tauri::command]
async fn connect_google(
    app: AppHandle,
    state: State<'_, AppState>,
    vault: String,
    services: Vec<String>,
    since: Option<String>,
    full_copy: Option<bool>,
) -> CmdResult<String> {
    let drive = state.drive()?;
    let since = since
        .filter(|s| !s.is_empty())
        .map(|s| {
            chrono::NaiveDate::parse_from_str(&s, "%Y-%m-%d").map_err(|_| "Dates look like 2026-01-31.".to_owned())
        })
        .transpose()?;
    let syncer = savant_sync::Syncer::new(&drive, &Secrets);
    let opener = app.clone();
    let connection = browser_sign_in(
        &state,
        syncer.connect_google(&vault, &services, since, move |url| {
            opener.opener().open_url(url, None::<&str>).map_err(std::io::Error::other)
        }),
    )
    .await?;
    let _ = activity::record(
        &drive,
        activity::Event::owner(
            "connect",
            format!("Connected {} account {}", connection.provider, connection.account),
            &[&VPath::root().join(&connection.vault).map_err(err)?],
        ),
    );
    let _guard = state.syncing.lock().await;
    if full_copy == Some(true) {
        syncer.set_live(&connection.key(), vec![], None, false).map_err(err)?;
    }
    syncer.set_paused(&connection.key(), false).map_err(err)?;
    let summaries = sync_accounts(&app, &drive, Some(connection.key())).await?;
    Ok(summaries.join("\n"))
}

/// Saves the Client ID of the person's own Spotify app (sign-in uses PKCE, so there's no secret).
#[tauri::command]
fn set_spotify_client(state: State<'_, AppState>, client_id: String) -> CmdResult<()> {
    let id = client_id.trim().to_owned();
    if id.len() != 32 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(
            "That doesn't look like a Spotify Client ID (32 letters and numbers from your app's settings).".into()
        );
    }
    let drive = state.drive()?;
    edit_config(&drive, move |config| {
        config.spotify = Some(savant_core::SpotifyApp { client_id: id });
        Ok(())
    })
}

/// Opens Spotify sign-in in the browser, then runs the first sync.
#[tauri::command]
async fn connect_spotify(
    app: AppHandle,
    state: State<'_, AppState>,
    vault: String,
    services: Option<Vec<String>>,
) -> CmdResult<String> {
    let drive = state.drive()?;
    let syncer = savant_sync::Syncer::new(&drive, &Secrets);
    let opener = app.clone();
    let all =
        services.unwrap_or_else(|| savant_core::config::SPOTIFY_SERVICES.iter().map(|s| (*s).to_owned()).collect());
    let connection = browser_sign_in(
        &state,
        syncer.connect_spotify(&vault, &all, None, move |url| {
            opener.opener().open_url(url, None::<&str>).map_err(std::io::Error::other)
        }),
    )
    .await?;
    let _ = activity::record(
        &drive,
        activity::Event::owner(
            "connect",
            format!("Connected {} account {}", connection.provider, connection.account),
            &[&VPath::root().join(&connection.vault).map_err(err)?],
        ),
    );
    let _guard = state.syncing.lock().await;
    Ok(sync_accounts(&app, &drive, Some(connection.key())).await?.join("\n"))
}

/// Chooses what of an account is read live instead of copied (empty: copy everything).
#[tauri::command]
async fn set_live(
    state: State<'_, AppState>,
    account: String,
    live: Vec<String>,
    recent_days: Option<u32>,
    remove_copy: bool,
) -> CmdResult<()> {
    let drive = state.drive()?;
    // Not while it syncs: the sync could be copying what's about to be read live.
    let _guard = state.syncing.lock().await;
    blocking(move || {
        savant_sync::Syncer::new(&drive, &Secrets)
            .set_live(&account, live, recent_days, remove_copy)
            .map(|_| ())
            .map_err(err)
    })
    .await
}

/// Saves the person's Slack app (Slack only lets internal or Marketplace apps use its MCP server).
#[tauri::command]
fn set_slack_client(state: State<'_, AppState>, client_id: String, client_secret: Option<String>) -> CmdResult<()> {
    let drive = state.drive()?;
    let mut config = drive.config().map_err(err)?;
    config.slack = Some(savant_core::config::SlackApp {
        client_id: client_id.trim().to_owned(),
        client_secret: client_secret.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
    });
    drive.save_config(&config).map_err(err)
}

/// Signs in to Notion in the browser. Notion is read live: there's nothing to sync.
#[tauri::command]
async fn connect_notion(app: AppHandle, state: State<'_, AppState>, vault: String) -> CmdResult<String> {
    let drive = state.drive()?;
    let syncer = savant_sync::Syncer::new(&drive, &Secrets);
    let connection = browser_sign_in(
        &state,
        syncer
            .connect_notion(&vault, move |url| app.opener().open_url(url, None::<&str>).map_err(std::io::Error::other)),
    )
    .await?;
    let _ = activity::record(
        &drive,
        activity::Event::owner(
            "connect",
            format!("Connected {} account {}", connection.provider, connection.account),
            &[&VPath::root().join(&connection.vault).map_err(err)?],
        ),
    );
    Ok(format!(
        "Connected {}. Notion is searched live through Notion itself — nothing is copied. It shows up at /{}/notion/{}.",
        connection.account, connection.vault, connection.account
    ))
}

/// Signs in to Slack in the browser, with the person's Slack app. Slack is read live.
#[tauri::command]
async fn connect_slack(app: AppHandle, state: State<'_, AppState>, vault: String) -> CmdResult<String> {
    let drive = state.drive()?;
    let syncer = savant_sync::Syncer::new(&drive, &Secrets);
    let connection = browser_sign_in(
        &state,
        syncer
            .connect_slack(&vault, move |url| app.opener().open_url(url, None::<&str>).map_err(std::io::Error::other)),
    )
    .await?;
    let _ = activity::record(
        &drive,
        activity::Event::owner(
            "connect",
            format!("Connected {} account {}", connection.provider, connection.account),
            &[&VPath::root().join(&connection.vault).map_err(err)?],
        ),
    );
    Ok(format!(
        "Connected {}. Slack is searched live through Slack itself — nothing is copied. It shows up at /{}/slack/{}.",
        connection.account, connection.vault, connection.account
    ))
}

/// Connects GitHub with a personal access token (kept in the keychain), then runs the first sync.
#[tauri::command]
async fn connect_github(
    app: AppHandle,
    state: State<'_, AppState>,
    vault: String,
    token: String,
    services: Option<Vec<String>>,
) -> CmdResult<String> {
    let drive = state.drive()?;
    let token = token.trim().to_owned();
    if token.is_empty() {
        return Err("Paste your GitHub token first.".into());
    }
    let syncer = savant_sync::Syncer::new(&drive, &Secrets);
    let all =
        services.unwrap_or_else(|| savant_core::config::GITHUB_SERVICES.iter().map(|s| (*s).to_owned()).collect());
    let connection = syncer.connect_github(&vault, &token, &all).await.map_err(err)?;
    let _ = activity::record(
        &drive,
        activity::Event::owner(
            "connect",
            format!("Connected {} account {}", connection.provider, connection.account),
            &[&VPath::root().join(&connection.vault).map_err(err)?],
        ),
    );
    let _guard = state.syncing.lock().await;
    Ok(sync_accounts(&app, &drive, Some(connection.key())).await?.join("\n"))
}

/// Saves the person's own Telegram app (my.telegram.org), for a copy of Savant built without one.
#[tauri::command]
fn set_telegram_app(state: State<'_, AppState>, api_id: i32, api_hash: String) -> CmdResult<()> {
    let telegram = savant_core::TelegramApp { api_id, api_hash: api_hash.trim().to_lowercase() };
    telegram.validate().map_err(err)?;
    let drive = state.drive()?;
    edit_config(&drive, move |config| {
        config.telegram = Some(telegram);
        Ok(())
    })
}

/// Where a Telegram sign-in is: signed in, or its two-step verification password is next.
#[derive(Serialize)]
struct TelegramStep {
    password: bool,
    hint: Option<String>,
}

impl From<savant_sync::telegram::Step> for TelegramStep {
    fn from(step: savant_sync::telegram::Step) -> Self {
        match step {
            savant_sync::telegram::Step::SignedIn => Self { password: false, hint: None },
            savant_sync::telegram::Step::Password { hint } => Self { password: true, hint },
        }
    }
}

/// Starts signing in to Telegram: Telegram sends a code to the account's Telegram app.
#[tauri::command]
async fn telegram_send_code(state: State<'_, AppState>, phone: String) -> CmdResult<()> {
    let drive = state.drive()?;
    let sign_in = savant_sync::Syncer::new(&drive, &Secrets).telegram_sign_in(&phone).await.map_err(err)?;
    *state.telegram.lock().await = Some(sign_in);
    Ok(())
}

const TELEGRAM_START_AGAIN: &str = "Start again: enter your phone number first.";

/// Gives the code Telegram sent.
#[tauri::command]
async fn telegram_code(state: State<'_, AppState>, code: String) -> CmdResult<TelegramStep> {
    let mut sign_in = state.telegram.lock().await;
    let sign_in = sign_in.as_mut().ok_or(TELEGRAM_START_AGAIN)?;
    sign_in.code(&code).await.map(TelegramStep::from).map_err(err)
}

/// Gives the two-step verification password.
#[tauri::command]
async fn telegram_password(state: State<'_, AppState>, password: String) -> CmdResult<TelegramStep> {
    let mut sign_in = state.telegram.lock().await;
    let sign_in = sign_in.as_mut().ok_or(TELEGRAM_START_AGAIN)?;
    sign_in.password(&password).await.map(TelegramStep::from).map_err(err)
}

/// Forgets a Telegram sign-in the person gave up on.
#[tauri::command]
async fn telegram_cancel(state: State<'_, AppState>) -> CmdResult<()> {
    *state.telegram.lock().await = None;
    Ok(())
}

/// Finishes signing in to Telegram (the session goes in the keychain), then runs the first sync.
#[tauri::command]
async fn connect_telegram(
    app: AppHandle,
    state: State<'_, AppState>,
    vault: String,
    services: Vec<String>,
) -> CmdResult<String> {
    let drive = state.drive()?;
    let sign_in = state.telegram.lock().await.take().ok_or(TELEGRAM_START_AGAIN)?;
    let connection =
        savant_sync::Syncer::new(&drive, &Secrets).connect_telegram(&vault, &services, None, sign_in).map_err(err)?;
    let _ = activity::record(
        &drive,
        activity::Event::owner(
            "connect",
            format!("Connected {} account {}", connection.provider, connection.account),
            &[&VPath::root().join(&connection.vault).map_err(err)?],
        ),
    );
    let _guard = state.syncing.lock().await;
    Ok(sync_accounts(&app, &drive, Some(connection.key())).await?.join("\n"))
}

/// Opens Savant's LinkedIn window, to sign in to LinkedIn there (see `linkedin`).
#[tauri::command]
async fn linkedin_open(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    let drive = state.drive()?;
    linkedin::open_sign_in(&app, &drive)
}

/// Who's signed in in the LinkedIn window, once someone is.
#[tauri::command]
async fn linkedin_signed_in(app: AppHandle) -> CmdResult<Option<linkedin::SignedIn>> {
    linkedin::signed_in(&app).await
}

/// Remembers the LinkedIn account signed in in the window, and shows LinkedIn's download page so
/// the person can ask for their archive. `live` also reads new messages on each sync.
#[tauri::command]
async fn connect_linkedin(app: AppHandle, state: State<'_, AppState>, vault: String, live: bool) -> CmdResult<String> {
    let drive = state.drive()?;
    let connection = linkedin::connect(&app, &drive, &vault, live).await?;
    savant_sync::Syncer::new(&drive, &Secrets).set_paused(&connection.key(), false).map_err(err)?;
    let _ = activity::record(
        &drive,
        activity::Event::owner(
            "connect",
            format!("Connected {} account {}", connection.provider, connection.account),
            &[&VPath::root().join(&connection.vault).map_err(err)?],
        ),
    );
    Ok(connection.key())
}

/// Shows LinkedIn's download page in the window, to ask for a new archive (or sign in again).
#[tauri::command]
async fn linkedin_show_archive(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    let drive = state.drive()?;
    linkedin::show_archive(&app, &drive).await
}

#[tauri::command]
async fn linkedin_close(app: AppHandle) -> CmdResult<()> {
    linkedin::close(&app)
}

#[tauri::command]
async fn sync_now(app: AppHandle, state: State<'_, AppState>, account: Option<String>) -> CmdResult<Vec<String>> {
    let drive = state.drive()?;
    let _guard = state.syncing.lock().await;
    sync_accounts(&app, &drive, account).await
}

async fn sync_accounts(app: &AppHandle, drive: &Drive, account: Option<String>) -> CmdResult<Vec<String>> {
    let syncer = savant_sync::Syncer::new(drive, &Secrets);
    let progress = |p: savant_sync::Progress| {
        let _ = app.emit("sync-progress", &p);
    };
    // Each connection by its key ("spotify:alex"), so an address connected to two services syncs
    // once each.
    let accounts: Vec<String> = match account {
        Some(a) => vec![a],
        None => drive.config().map_err(err)?.connections.iter().map(savant_core::Connection::key).collect(),
    };
    let mut summaries = Vec::new();
    for account in accounts {
        if syncer.is_paused(&account).map_err(err)? {
            continue;
        }
        // LinkedIn syncs through its window, here in the app.
        let linkedin = account
            .strip_prefix("linkedin:")
            .and_then(|name| drive.config().ok()?.connection_for("linkedin", name).cloned());
        // Google, LinkedIn and Spotify finish what they started (writers that run apart, a
        // rotated sign-in being saved), so they're never cut off: Google stops itself between
        // emails and files when paused.
        let finish_first = linkedin.is_some() || account.starts_with("google:") || account.starts_with("spotify:");
        // WhatsApp only has what its own app has received: opened in the background first, when
        // the connection says so.
        let wake_whatsapp = account.strip_prefix("whatsapp:").is_some_and(|name| {
            drive
                .config()
                .ok()
                .and_then(|c| c.connection_for("whatsapp", name).cloned())
                .is_some_and(|c| c.services.iter().any(|s| s == "background"))
        });
        if wake_whatsapp {
            whatsapp::wake().await;
        }
        // Whether it finished, and how it went in one line.
        let work = async {
            match linkedin {
                Some(connection) => linkedin::sync(app, drive, &connection).await,
                None => match syncer.sync_account(&account, &progress).await {
                    // One service failing (Gmail refused, say) is a sync that didn't finish too.
                    Ok(report) => {
                        let failed = report.gmail.iter().chain(report.drive.iter()).any(|o| o.error.is_some())
                            || report.services.iter().any(|s| s.outcome.error.is_some());
                        (!failed, report.summary())
                    }
                    Err(e) => (false, format!("{account}: {e}")),
                },
            }
        };
        // Pausing stops a sync that's under way. Files are written whole, so stopping between
        // steps is like quitting mid-sync: the next one picks up from the last saved point.
        let paused = async {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                if syncer.is_paused(&account).unwrap_or(false) {
                    break;
                }
            }
        };
        let line = if finish_first {
            Some(work.await)
        } else {
            tokio::select! {
                outcome = work => Some(outcome),
                () = paused => None,
            }
        };
        // A sync that was paused part-way says nothing new about the account.
        let line = match line {
            Some((ok, line)) => {
                SyncOutcome::remember(drive, &account, ok, &line);
                line
            }
            None => format!("{account}: paused"),
        };
        let _ = app.emit("sync-done", &line);
        summaries.push(line);
    }
    if let Err(error) = sync_cloud(app.clone(), drive.clone()).await {
        let line = format!("Cloud copy: {error}");
        let _ = app.emit("sync-done", &line);
        summaries.push(line);
    }
    Ok(summaries)
}

#[tauri::command]
async fn disconnect_account(app: AppHandle, state: State<'_, AppState>, account: String) -> CmdResult<()> {
    let drive = state.drive()?;
    // Not while it syncs: a sync that finishes afterwards could put back the sign-in it refreshed.
    let _guard = state.syncing.lock().await;
    savant_sync::Syncer::new(&drive, &Secrets).disconnect(&account).map_err(err)?;
    let _ = activity::record(&drive, activity::Event::owner("disconnect", format!("Disconnected {account}"), &[]));
    // LinkedIn's sign-in lives in its window: sign out there too, once no LinkedIn account is left.
    if account.starts_with("linkedin:")
        && !drive.config().map_err(err)?.connections.iter().any(|c| c.provider == "linkedin")
    {
        linkedin::sign_out(&app).await;
    }
    Ok(())
}

// Connections extras

/// How a connection's last sync went. Most syncs run in the background, where nobody is watching
/// for the line they end with, so it's kept: one that didn't finish shows on the account's row in
/// Connections until a later sync does.
#[derive(Serialize, serde::Deserialize)]
struct SyncOutcome {
    at: String,
    ok: bool,
    line: String,
}

impl SyncOutcome {
    fn path(drive: &Drive, key: &str) -> PathBuf {
        drive.state_dir().join(format!("last sync {}.json", savant_core::ingest::safe_name(&key.to_lowercase())))
    }

    /// Best effort: a sync is never failed for want of this note.
    fn remember(drive: &Drive, key: &str, ok: bool, line: &str) {
        let at = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        let outcome = Self { at, ok, line: line.to_owned() };
        let path = Self::path(drive, key);
        let partial = path.with_extension("json.tmp");
        if let Ok(json) = serde_json::to_vec(&outcome)
            && std::fs::write(&partial, json).is_ok()
        {
            let _ = std::fs::rename(partial, path);
        }
    }

    /// What the last sync ended with, when it didn't finish.
    fn problem(drive: &Drive, key: &str) -> Option<String> {
        let text = std::fs::read_to_string(Self::path(drive, key)).ok()?;
        let outcome: Self = serde_json::from_str(&text).ok()?;
        (!outcome.ok).then_some(outcome.line)
    }
}

#[derive(Serialize)]
struct ConnectionDetails {
    key: String,
    paused: bool,
    files: u64,
    bytes: u64,
    folders: Vec<VPath>,
    /// The line the last sync ended with, when it didn't finish.
    problem: Option<String>,
}

#[tauri::command]
async fn connection_details(state: State<'_, AppState>) -> CmdResult<Vec<ConnectionDetails>> {
    let drive = state.drive()?;
    blocking(move || {
        let syncer = savant_sync::Syncer::new(&drive, &Secrets);
        drive
            .config()
            .map_err(err)?
            .connections
            .iter()
            .map(|c| {
                let key = c.key();
                let folders = syncer.account_folders(&key).map_err(err)?;
                let (mut files, mut bytes) = (0, 0);
                for folder in &folders {
                    // Resolve first: even the walk's starting folder must never be a link.
                    if let Some(path) = tools::resolve(&drive, folder) {
                        for (_, _, meta) in tools::walk(&drive, &Access::Owner, &path) {
                            if meta.is_file() {
                                files += 1;
                                bytes += meta.len();
                            }
                        }
                    }
                }
                Ok(ConnectionDetails {
                    paused: syncer.is_paused(&key).map_err(err)?,
                    problem: SyncOutcome::problem(&drive, &key),
                    key,
                    files,
                    bytes,
                    folders,
                })
            })
            .collect()
    })
    .await
}

#[tauri::command]
async fn pause_connection(state: State<'_, AppState>, account: String, paused: bool) -> CmdResult<()> {
    // Not behind the sync lock: pausing must work while a sync runs, and that sync stops on it.
    let drive = state.drive()?;
    savant_sync::Syncer::new(&drive, &Secrets).set_paused(&account, paused).map_err(err)?;
    let verb = if paused { "Paused" } else { "Resumed" };
    let _ = activity::record(&drive, activity::Event::owner("sync", format!("{verb} sync for {account}"), &[]));
    Ok(())
}

#[tauri::command]
async fn move_connection(state: State<'_, AppState>, account: String, vault: String) -> CmdResult<()> {
    let _guard = state.syncing.lock().await;
    let drive = state.drive()?;
    blocking(move || move_connection_data(&drive, &Secrets, &account, &vault)).await
}

fn move_connection_data(drive: &Drive, secrets: &dyn SecretStore, account: &str, vault: &str) -> CmdResult<()> {
    use savant_core::{manage, removed};
    let syncer = savant_sync::Syncer::new(drive, secrets);
    let c = syncer.connection(account).map_err(err)?;
    let config = drive.config().map_err(err)?;
    if config.vault(vault).is_none() {
        return Err("Choose an existing vault.".into());
    }
    if c.vault == vault {
        return Ok(());
    }
    let root = VPath::root().join(vault).map_err(err)?;
    let folders = syncer.account_folders(account).map_err(err)?;
    let mut moves = Vec::new();
    for from in &folders {
        let parent = root.join(&from.parts()[1]).map_err(err)?;
        let to = parent.join(&from.parts()[2]).map_err(err)?;
        // A sync always writes the original account name, so never silently number its folder.
        if tools::resolve(drive, &to).is_some() || drive.os_path(&to).symlink_metadata().is_ok() {
            return Err(format!("{to} already has data. Choose another vault."));
        }
        if drive.os_path(from).symlink_metadata().is_ok() && tools::resolve(drive, from).is_none() {
            return Err(format!("{from} is a link; it cannot be moved."));
        }
        if tools::resolve(drive, &parent).is_none() {
            if drive.os_path(&parent).symlink_metadata().is_ok() {
                return Err(format!("{parent} is not an available folder."));
            }
            // new_folder validates every parent and does not follow links.
            let made = manage::new_folder(drive, &root, &from.parts()[1]).map_err(err)?;
            if made != parent {
                return Err(format!("{parent} is not an available folder."));
            }
        }
        moves.push((from.clone(), parent, to));
    }
    // Moving the root replaces its old removal entries. Carry those entries to the new root first.
    let removed_before: Vec<String> = match std::fs::read(drive.internal_dir().join("removed.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(err)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        Err(e) => return Err(err(e)),
    };
    let was_paused = syncer.is_paused(account).map_err(err)?;
    syncer.set_paused(account, true).map_err(err)?;
    // Point the paused connection at the destination first. This releases the old live mount
    // so manage can move its local copies, without ever removing the saved connection.
    // State migration copies its bookkeeping; the old state remains available for rollback.
    if let Err(error) = syncer.move_vault(account, vault) {
        return Err(format!("{error}. Sync stays paused."));
    }
    let mut moved = Vec::new();
    let result = (|| {
        for (from, parent, to) in &moves {
            if tools::resolve(drive, from).is_some() {
                let actual = match manage::move_into(drive, from, parent) {
                    Ok(actual) => actual,
                    Err(error) => {
                        // manage may have moved the original before derived-text bookkeeping failed.
                        if tools::resolve(drive, from).is_none() && tools::resolve(drive, to).is_some() {
                            moved.push((from.clone(), to.clone()));
                        }
                        return Err(err(error));
                    }
                };
                moved.push((from.clone(), actual.clone()));
                if actual != *to {
                    return Err(format!("The destination changed while moving {from}."));
                }
            }
            for old in &removed_before {
                if old == &from.to_string() || old.starts_with(&format!("{from}/")) {
                    let suffix = &old[from.to_string().len()..];
                    removed::mark(drive, &VPath::parse(&format!("{to}{suffix}")).map_err(err)?).map_err(err)?;
                }
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        // Release the new live mount before moving originals back.
        drive.save_config(&config).map_err(err)?;
        for (from, to) in moved.iter().rev() {
            if let Some(parent) = from.parent()
                && let Err(rollback) = manage::move_into(drive, to, &parent)
            {
                drive.save_config(&config).map_err(err)?;
                return Err(format!("{error}. Sync stays paused; could not move {to} back: {rollback}"));
            }
        }
        for old in &removed_before {
            removed::mark(drive, &VPath::parse(old).map_err(err)?).map_err(err)?;
        }
        drive.save_config(&config).map_err(err)?;
        return Err(format!("{error}. Sync stays paused."));
    }
    syncer.set_paused(account, was_paused).map_err(err)?;
    Ok(())
}

#[tauri::command]
async fn disconnect_connection(
    app: AppHandle,
    state: State<'_, AppState>,
    account: String,
    delete_data: bool,
) -> CmdResult<()> {
    let _guard = state.syncing.lock().await;
    let drive = state.drive()?;
    let key = account.clone();
    let copy = drive.clone();
    blocking(move || disconnect_connection_data(&copy, &Secrets, &key, delete_data)).await?;
    if account.starts_with("linkedin:")
        && !drive.config().map_err(err)?.connections.iter().any(|c| c.provider == "linkedin")
    {
        linkedin::sign_out(&app).await;
    }
    Ok(())
}

fn disconnect_connection_data(
    drive: &Drive,
    secrets: &dyn SecretStore,
    account: &str,
    delete_data: bool,
) -> CmdResult<()> {
    let syncer = savant_sync::Syncer::new(drive, secrets);
    let folders = syncer.account_folders(account).map_err(err)?;
    // If Trash fails, keep the account paused so it cannot write behind a partial deletion.
    if delete_data {
        syncer.set_paused(account, true).map_err(err)?;
        for folder in &folders {
            if drive.os_path(folder).symlink_metadata().is_ok() {
                savant_core::manage::trash(drive, folder).map_err(err)?;
            } else {
                savant_core::removed::mark(drive, folder).map_err(err)?;
            }
        }
    }
    syncer.disconnect(account).map_err(err)?;
    let _ = activity::record(drive, activity::Event::owner("disconnect", format!("Disconnected {account}"), &[]));
    Ok(())
}

/// Adds a vault called `name`; returns its id (its folder's name).
#[tauri::command]
async fn add_vault(state: State<'_, AppState>, name: String) -> CmdResult<String> {
    let drive = state.drive()?;
    blocking(move || {
        drive
            .add_vault(&name)
            .map(|vault| {
                let _ = activity::record(
                    &drive,
                    activity::Event::owner(
                        "add_vault",
                        format!("Created vault {}", vault.name),
                        &VPath::root().join(&vault.id).iter().collect::<Vec<_>>(),
                    ),
                );
                vault.id
            })
            .map_err(err)
    })
    .await
}

/// Deletes a vault and everything in it, disconnecting the accounts that sync into it first.
#[tauri::command]
async fn delete_vault(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    let drive = state.drive()?;
    // Not while it syncs: a sync could be writing into it, or put back a sign-in it refreshed.
    let _guard = state.syncing.lock().await;
    let syncer = savant_sync::Syncer::new(&drive, &Secrets);
    for connection in drive.config().map_err(err)?.connections.iter().filter(|c| c.vault == id) {
        syncer.disconnect(&connection.key()).map_err(err)?;
        let _ = activity::record(
            &drive,
            activity::Event::owner("disconnect", format!("Disconnected {}", connection.key()), &[]),
        );
    }
    blocking(move || {
        drive
            .delete_vault(&id)
            .map(|_| {
                let _ = activity::record(
                    &drive,
                    activity::Event::owner("delete_vault", format!("Deleted vault {id}"), &[]),
                );
            })
            .map_err(err)
    })
    .await
}

// ---------------------------------------------------------------------------------------------

fn default_root() -> PathBuf {
    std::env::var_os("SAVANT_DRIVE")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join("Savant")))
        .unwrap_or_else(|| PathBuf::from("Savant"))
}

/// `Savant mcp [--drive DIR] --client ID`, or `Savant mcp [--drive DIR] --ask VAULT [--ask VAULT…]`
/// for an answer in Savant itself: read-only, and only those vaults (with the persona).
fn run_mcp(args: &[String]) -> anyhow::Result<()> {
    let value = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
    let root = value("--drive").map(PathBuf::from).unwrap_or_else(default_root);
    let vaults: Vec<String> = args.windows(2).filter(|pair| pair[0] == "--ask").map(|pair| pair[1].clone()).collect();
    if args.iter().any(|a| a == "--ask") {
        savant_lock::ensure_unlocked(&root, &Secrets)?;
        install_live();
        let access = savant_ask::ask_access(&Drive::open(&root)?, &vaults)?;
        return tokio::runtime::Runtime::new()?.block_on(savant_mcp::serve_stdio_scoped(root, access));
    }
    let client = value("--client").ok_or_else(|| anyhow::anyhow!("usage: savant-desktop mcp --client <id>"))?;
    savant_lock::ensure_unlocked(&root, &Secrets)?;
    install_live();
    tokio::runtime::Runtime::new()?.block_on(savant_mcp::serve_stdio(root, client))
}

/// Accounts read live (Gmail, Drive, Notion, Slack, linked folders…) show up in the drive.
fn install_live() {
    savant_core::live::install_global(std::sync::Arc::new(savant_sync::live::LiveProvider::new(std::sync::Arc::new(
        Secrets,
    ))));
}

fn main() {
    standins::set_fetcher(fetch_cloud_original);
    standins::set_trimmer(trim_after_open);
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("mcp") {
        if let Err(e) = run_mcp(&args[2..]) {
            eprintln!("savant: {e:#}");
            std::process::exit(1);
        }
        return;
    }

    let root = default_root();
    install_live();
    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState {
            root,
            syncing: tokio::sync::Mutex::new(()),
            picked: Default::default(),
            web: tokio::sync::Mutex::new(WebState::default()),
            telegram: tokio::sync::Mutex::new(None),
            signing_in: tokio::sync::Notify::new(),
            approvals: savant_ask::Approvals::default(),
            answering: std::sync::Mutex::new(std::collections::HashMap::new()),
            chat_photos: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
        .setup(|app| {
            // Drives made before the persona get one (and Personal's about-me.md moves into it).
            if let Ok(drive) = app.state::<AppState>().drive()
                && let Err(e) = savant_core::persona::ensure(&drive)
            {
                eprintln!("persona: {e}");
            }
            // Web access opens with Savant when it was left on.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let state = handle.state::<AppState>();
                let on =
                    state.drive().ok().and_then(|d| d.config().ok()).and_then(|c| c.web).is_some_and(|w| w.enabled);
                if on {
                    open_web(&state).await;
                }
            });
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_title("Savant");
            }
            ask_for_speech_when_needed(app.handle().clone());
            // Keep connected accounts up to date while the app is open.
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                loop {
                    let state = handle.state::<AppState>();
                    if let Ok(drive) = state.drive() {
                        let _guard = state.syncing.lock().await;
                        start_folder_scan(drive.clone());
                        let _ = sync_accounts(&handle, &drive, None).await;
                    }
                    tokio::time::sleep(SYNC_EVERY).await;
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            set_mode,
            storage_modes,
            modes_of,
            storage_status,
            move_to_cloud,
            move_to_mac,
            sync_cloud_now,
            storage_recovery_key,
            export_drive,
            import_drive,
            restore_cloud,
            add_device,
            setup_cloud,
            drive_status,
            create_drive,
            reading_status,
            reading_mode,
            reading_exclusions,
            reading_scan,
            list,
            read_text,
            details,
            search_drive,
            open_original,
            originals_status,
            optimize_originals,
            keep_on_mac,
            prepare_original,
            photo_preview,
            reveal,
            rename_item,
            move_items,
            copy_items,
            trash_items,
            new_folder,
            add_from_computer,
            copy_to_clipboard,
            paste_files,
            create_album,
            album_add,
            album_remove,
            album_download,
            file_access,
            preview_bytes,
            list_apps,
            add_app,
            set_vault_access,
            revoke_app,
            remove_app,
            vault_details,
            update_vault,
            create_vault,
            app_activity,
            app_setup,
            desktop_link,
            connect_desktop,
            disconnect_desktop,
            list_features,
            set_feature,
            speech_status,
            ask_speech,
            open_speech_settings,
            web_status,
            set_web_access,
            set_ngrok_token,
            web_link,
            reset_web_link,
            copy_text,
            pick_folder,
            pick_export,
            connectors,
            import_data,
            open_link,
            ai_status,
            list_models,
            set_endpoint_key,
            set_endpoint_url,
            service_models,
            add_custom_model,
            remove_custom_model,
            remove_endpoint,
            set_default_model,
            claude_code_status,
            claude_code_sign_in,
            set_ai_key,
            forget_ai_key,
            set_ai_model,
            chatgpt_sign_in,
            chatgpt_sign_out,
            chatgpt_models,
            account_status,
            account_sign_up,
            account_sign_in,
            account_sign_out,
            set_ai_provider,
            set_chatgpt_model,
            ask_ai,
            chat_list,
            chat_load,
            chat_send,
            chat_find_person,
            read_picked_image,
            chat_regenerate,
            chat_edit,
            chat_stop,
            chat_show,
            chat_rename,
            chat_delete,
            chat_approve,
            face_status,
            set_face_search,
            delete_face_data,
            detect_faces,
            find_person,
            find_person_named,
            name_person,
            rename_person,
            forget_person,
            list_people,
            activity,
            google_status,
            set_google_client,
            connect_google,
            cancel_sign_in,
            set_spotify_client,
            connect_spotify,
            connect_github,
            set_telegram_app,
            telegram_send_code,
            telegram_code,
            telegram_password,
            telegram_cancel,
            connect_telegram,
            whatsapp::whatsapp_status,
            whatsapp::connect_whatsapp,
            linkedin_open,
            linkedin_signed_in,
            connect_linkedin,
            linkedin_show_archive,
            linkedin_close,
            sync_now,
            disconnect_account,
            connection_details,
            pause_connection,
            move_connection,
            disconnect_connection,
            add_vault,
            delete_vault,
            set_slack_client,
            set_live,
            connect_notion,
            connect_slack,
            links,
            installed_browsers,
            link_folder,
            link_browser,
            unlink,
            encryption_status,
            encrypt_drive,
            unlock_drive,
            lock_drive,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Savant");
}

#[cfg(test)]
mod connection_tests {
    use super::*;
    use savant_core::ingest::doc::put_text;
    use savant_sync::secrets::MemoryStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture {
        drive: Drive,
        secrets: MemoryStore,
    }
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "savant-t9-{}-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let drive = Drive::init(&root).expect("drive");
            drive.add_vault("Work").expect("vault");
            let mut config = drive.config().expect("config");
            config.connections.push(savant_core::Connection {
                provider: "github".into(),
                account: "me".into(),
                vault: "personal".into(),
                services: vec!["issues".into()],
                live: vec![],
                since: None,
                last_sync: None,
                recent_days: None,
            });
            drive.save_config(&config).expect("save");
            let secrets = MemoryStore::default();
            secrets.set("github:me", "test-token").expect("secret");
            Self { drive, secrets }
        }
        fn file(&self, path: &str) -> VPath {
            let path = VPath::parse(path).expect("path");
            put_text(&self.drive, &path, "original", None, &mut Report::default()).expect("write");
            path
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.drive.root());
        }
    }

    #[test]
    fn moving_an_account_moves_files_and_keeps_removed_items_removed() {
        let f = Fixture::new();
        let old = f.file("/personal/github/me/issues/one.md");
        let gone = VPath::parse("/personal/github/me/issues/deleted.md").expect("path");
        savant_core::removed::mark(&f.drive, &gone).expect("removed");
        move_connection_data(&f.drive, &f.secrets, "github:me", "work").expect("move");
        assert!(!f.drive.os_path(&old).exists());
        let new = VPath::parse("/work/github/me/issues/one.md").expect("path");
        assert_eq!(std::fs::read_to_string(f.drive.os_path(&new)).expect("file"), "original");
        let gone = VPath::parse("/work/github/me/issues/deleted.md").expect("path");
        put_text(&f.drive, &gone, "must not return", None, &mut Report::default()).expect("skip");
        assert!(!f.drive.os_path(&gone).exists());
        let syncer = savant_sync::Syncer::new(&f.drive, &f.secrets);
        assert_eq!(syncer.connection("github:me").expect("connection").vault, "work");
        assert!(!syncer.is_paused("github:me").expect("resume"));
    }

    #[test]
    fn an_existing_destination_never_splits_an_account_into_numbered_folders() {
        let f = Fixture::new();
        let old = f.file("/personal/github/me/one.md");
        let existing = f.file("/work/github/me/two.md");
        assert!(move_connection_data(&f.drive, &f.secrets, "github:me", "work").is_err());
        assert!(f.drive.os_path(&old).exists() && f.drive.os_path(&existing).exists());
        assert_eq!(f.drive.config().expect("config").connections[0].vault, "personal");
    }

    #[test]
    fn moving_google_moves_every_service_folder_as_one_account() {
        let f = Fixture::new();
        let mut config = f.drive.config().expect("config");
        config.connections[0].provider = "google".into();
        config.connections[0].services = vec!["gmail".into(), "drive".into()];
        config.connections[0].live = vec!["gmail".into(), "drive".into()];
        config.google =
            Some(savant_core::GoogleApp { client_id: "test-client".into(), client_secret: "test-secret".into() });
        f.drive.save_config(&config).expect("save");
        savant_core::live::install(
            f.drive.root(),
            std::sync::Arc::new(savant_sync::live::LiveProvider::new(std::sync::Arc::new(MemoryStore::default()))),
        );
        assert!(savant_core::live::mount_of(&f.drive, &VPath::parse("/personal/gmail/me").expect("path")).is_some());
        let mail = f.file("/personal/gmail/me/message.md");
        let file = f.file("/personal/drive/me/notes.md");
        move_connection_data(&f.drive, &f.secrets, "google:me", "work").expect("move");
        assert!(!f.drive.os_path(&mail).exists() && !f.drive.os_path(&file).exists());
        for path in ["/work/gmail/me/message.md", "/work/drive/me/notes.md"] {
            assert!(f.drive.os_path(&VPath::parse(path).expect("path")).exists());
        }
        assert_eq!(f.drive.config().expect("config").connections[0].live, ["gmail", "drive"]);
    }

    #[test]
    fn moving_an_account_back_restores_its_folder_without_restoring_deleted_items() {
        let f = Fixture::new();
        let path = f.file("/personal/github/me/one.md");
        let gone = VPath::parse("/personal/github/me/gone.md").expect("path");
        savant_core::removed::mark(&f.drive, &gone).expect("removed");
        move_connection_data(&f.drive, &f.secrets, "github:me", "work").expect("move");
        move_connection_data(&f.drive, &f.secrets, "github:me", "personal").expect("move back");
        assert!(f.drive.os_path(&path).exists());
        assert!(savant_core::removed::is_removed(&f.drive, &gone));
        assert!(!savant_core::removed::is_removed(&f.drive, &path));
    }

    #[cfg(unix)]
    #[test]
    fn moving_an_account_never_follows_a_link_at_its_destination() {
        let f = Fixture::new();
        let old = f.file("/personal/github/me/one.md");
        let external = f.drive.root().join("outside");
        std::fs::create_dir(&external).expect("folder");
        std::os::unix::fs::symlink(&external, f.drive.root().join("work/github")).expect("link");
        assert!(move_connection_data(&f.drive, &f.secrets, "github:me", "work").is_err());
        assert!(f.drive.os_path(&old).exists());
        assert_eq!(std::fs::read_dir(external).expect("list").count(), 0);
    }

    #[test]
    fn disconnecting_with_keep_preserves_the_account_files() {
        let f = Fixture::new();
        let path = f.file("/personal/github/me/one.md");
        disconnect_connection_data(&f.drive, &f.secrets, "github:me", false).expect("disconnect");
        assert!(f.drive.os_path(&path).exists());
        assert!(!savant_core::removed::is_removed(&f.drive, &path));
        assert!(f.drive.config().expect("config").connections.is_empty());
        assert!(f.secrets.get("github:me").expect("secret").is_none());
    }

    #[tokio::test]
    async fn deleting_on_disconnect_prevents_data_returning_on_the_next_sync_or_import() {
        let f = Fixture::new();
        // Even an account whose first sync never finished gets a removal marker.
        let path = VPath::parse("/personal/github/me/one.md").expect("path");
        disconnect_connection_data(&f.drive, &f.secrets, "github:me", true).expect("disconnect");
        assert!(
            savant_sync::Syncer::new(&f.drive, &f.secrets)
                .sync_all(&|_| panic!("no account remains"))
                .await
                .expect("sync")
                .is_empty()
        );
        put_text(&f.drive, &path, "must not return", None, &mut Report::default()).expect("skip");
        assert!(!f.drive.os_path(&path).exists());
        assert!(savant_core::removed::is_removed(&f.drive, &path));
        assert!(f.secrets.get("github:me").expect("secret").is_none());
    }

    #[test]
    fn deleting_on_disconnect_trashes_existing_originals_and_forgets_their_text() {
        let f = Fixture::new();
        let path = f.file("/personal/github/me/one.md");
        let text = f.drive.text_path(&path);
        std::fs::create_dir_all(text.parent().expect("parent")).expect("folder");
        std::fs::write(&text, "derived text").expect("text");
        disconnect_connection_data(&f.drive, &f.secrets, "github:me", true).expect("Trash");
        assert!(!f.drive.os_path(&path).exists() && !text.exists());
        put_text(&f.drive, &path, "must not return", None, &mut Report::default()).expect("skip");
        assert!(!f.drive.os_path(&path).exists());
    }
}
