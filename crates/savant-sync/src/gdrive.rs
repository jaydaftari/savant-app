//! Google Drive sync. The first run copies My Drive (folders kept as folders; Google Docs, Sheets
//! and Slides saved as Word, Excel and PowerPoint files so their text is searchable); later runs ask
//! Drive what changed since. Files deleted in Google Drive are kept in Savant — your copy is yours.

use std::collections::BTreeMap;

use futures::StreamExt;
use savant_core::ingest::{self, Report};
use savant_core::{Drive, VPath};
use serde::{Deserialize, Serialize};

use crate::google::Google;
use crate::{Error, Progress, Result, SyncOptions, load_state, save_state};

pub(crate) const FOLDER: &str = "application/vnd.google-apps.folder";
const FILE_FIELDS: &str = "id,name,mimeType,parents,modifiedTime,size,trashed";

#[derive(Default, Serialize, Deserialize)]
struct DriveState {
    /// Where to ask Drive's change list from next time.
    page_token: Option<String>,
    root_id: Option<String>,
    #[serde(default)]
    folders: BTreeMap<String, FolderInfo>,
    #[serde(default)]
    files: BTreeMap<String, FileInfo>,
    /// Files whose download failed: retried on every run until they arrive.
    #[serde(default)]
    failed: BTreeMap<String, DriveFile>,
    /// Whether a full listing has told us every file's folder (older versions didn't keep it).
    #[serde(default)]
    folders_learned: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct FolderInfo {
    pub(crate) name: String,
    pub(crate) parent: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct FileInfo {
    /// Where it was saved in the drive.
    path: String,
    modified: String,
    /// Its folder in Google Drive and its name there (with ".docx" etc. for Google Docs), so renames
    /// and moves — of the file or any folder above it — are followed by folder id, not by name.
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    name: String,
    /// The folder names and file name it was last placed under.
    #[serde(default)]
    place: Vec<String>,
    /// Its size when saved, to recognise it later.
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DriveFile {
    id: String,
    name: String,
    mime_type: String,
    #[serde(default)]
    parents: Vec<String>,
    #[serde(default)]
    modified_time: String,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    trashed: bool,
}

/// How a file is fetched.
#[derive(Clone)]
pub(crate) enum Fetch {
    Download,
    Export { mime: &'static str, ext: &'static str },
}

struct Planned {
    file: DriveFile,
    file_name: String,
    /// Folder names from My Drive, then the file name.
    place: Vec<String>,
    fetch: Fetch,
}

pub async fn sync_drive(
    google: &Google,
    drive: &Drive,
    vault: &str,
    account: &str,
    opts: &SyncOptions,
    progress: &(dyn Fn(Progress) + Send + Sync),
) -> Result<Report> {
    let api = format!("{}/drive/v3", google.endpoints.drive);
    let base = ingest::source_folder(drive, vault, "drive", account)?;
    let key = format!("sync drive {vault} {account}");
    let mut state: DriveState = load_state(drive, &key)?;
    let report_progress = |phase: &str, done: usize, total: usize| {
        progress(Progress { account: account.to_owned(), service: "drive", phase: phase.to_owned(), done, total })
    };
    report_progress("Checking Google Drive", 0, 0);

    let mut report = Report::default();
    // The change cursor only moves forward once everything listed is saved, so an interrupted
    // sync simply asks for the same changes again next time (already-saved files are skipped).
    let next_token;
    // Files saved by an older Savant don't know their Google folder yet: list everything once to learn it.
    let learn_folders = !state.folders_learned && state.files.values().any(|f| f.parent.is_none());
    let mut changed: Vec<DriveFile> = match state.page_token.clone().filter(|_| !learn_folders) {
        Some(token) => {
            let (files, fresh) = changes(google, &api, &token).await?;
            next_token = fresh;
            files
        }
        None => {
            let root: serde_json::Value =
                google.get_json(&format!("{api}/files/root"), &[("fields", "id".into())]).await?;
            state.root_id = root.get("id").and_then(|v| v.as_str()).map(str::to_owned);
            let start: serde_json::Value = google.get_json(&format!("{api}/changes/startPageToken"), &[]).await?;
            next_token = start.get("startPageToken").and_then(|v| v.as_str()).map(str::to_owned);
            list_all(google, &api, &report_progress).await?
        }
    };
    // Whatever failed last time is tried again (unless a newer version just arrived). Each stays on
    // the list until it's settled, so a sync that stops part-way never forgets one.
    for (id, file) in state.failed.clone() {
        if !changed.iter().any(|c| c.id == id) {
            changed.push(file);
        }
    }

    // Folders first, so file paths can be worked out. A renamed or moved folder takes its files along.
    let old_folders = state.folders.clone();
    for f in changed.iter().filter(|f| f.mime_type == FOLDER) {
        state.folders.insert(f.id.clone(), FolderInfo { name: f.name.clone(), parent: f.parents.first().cloned() });
    }
    // Every time, not only when folders change, so a move that couldn't happen is tried again.
    let moved = follow_folders(drive, &base, &mut state, &mut report);
    if moved || state.folders != old_folders {
        // Moved on disk: remember it now, before anything else can stop the sync.
        save_state(drive, &key, &state)?;
    }
    let mut plan = Vec::new();
    let mut moved_now = false;
    for file in changed.into_iter().filter(|f| f.mime_type != FOLDER) {
        if file.trashed {
            continue; // kept locally; nothing to fetch
        }
        let Some(fetch) = fetch_kind(&file.mime_type) else {
            continue; // forms, maps, shortcuts…: nothing to save
        };
        if let Some(limit) = opts.max_file_bytes
            && file.size.as_deref().and_then(|s| s.parse::<u64>().ok()).is_some_and(|s| s > limit)
        {
            report.warnings.push(format!("{}: larger than {}, skipped", file.name, savant_core::format::bytes(limit)));
            continue;
        }
        let file_name = saved_name(&file.name, &fetch);
        let parent = file.parents.first().cloned();
        let place_now = file_place(&state, parent.clone(), &file_name);
        if let Some(known) = state.files.get(&file.id).cloned()
            && known.modified == file.modified_time
        {
            if known.place != place_now {
                // Only renamed or moved: move the saved copy, no need to download it again.
                let old = VPath::parse(&known.path).ok();
                let moved = folder_of(&base, &place_now)
                    .and_then(|to| place(drive, &state, Some(&known), None, &to, &file_name));
                match moved {
                    Ok(path) => {
                        tidy(drive, &base, old, &path);
                        let info =
                            FileInfo { path: path.to_string(), parent, name: file_name, place: place_now, ..known };
                        state.files.insert(file.id.clone(), info);
                        report.updated += 1;
                        moved_now = true;
                    }
                    Err(e) => report.warnings.push(format!("{}: {e}", file.name)),
                }
            } else {
                report.unchanged += 1;
            }
            continue;
        }
        plan.push(Planned { file, file_name, place: place_now, fetch });
    }

    if moved_now {
        save_state(drive, &key, &state)?;
    }
    // Failures that were settled without a download (trashed, unchanged, too large…) are done.
    state.failed.retain(|id, _| plan.iter().any(|p| p.file.id == *id));
    let total = plan.len();
    // Planned but not saved yet: kept for next time if sign-in expires part-way.
    let mut pending: BTreeMap<String, DriveFile> = plan.iter().map(|p| (p.file.id.clone(), p.file.clone())).collect();
    let mut downloads = futures::stream::iter(plan.into_iter().map(|p| {
        let api = api.clone();
        async move {
            let bytes = match &p.fetch {
                Fetch::Download => {
                    google.get_bytes(&format!("{api}/files/{}", p.file.id), &[("alt", "media".into())]).await
                }
                Fetch::Export { mime, .. } => {
                    google
                        .get_bytes(&format!("{api}/files/{}/export", p.file.id), &[("mimeType", (*mime).into())])
                        .await
                }
            };
            (p, bytes)
        }
    }))
    // Files are held in memory while saved, so only a few at a time.
    .buffer_unordered(opts.concurrency.clamp(1, 4));

    let mut done = 0;
    while let Some((planned, bytes)) = downloads.next().await {
        // Paused: stop between files. This one and the rest are tried again next time, and the
        // changes cursor stays where it was so nothing is skipped.
        if done % 25 == 0 && done > 0 && crate::paused(drive, "google", account) {
            state.failed.extend(pending);
            state.failed.insert(planned.file.id.clone(), planned.file.clone());
            save_state(drive, &key, &state)?;
            return Ok(report);
        }
        done += 1;
        pending.remove(&planned.file.id);
        match bytes {
            Ok(bytes) => match save_file(drive, &base, &planned, &bytes, &mut state, &mut report) {
                Ok(()) => {
                    state.failed.remove(&planned.file.id);
                }
                Err(e) => {
                    report.warnings.push(format!("{}: {e}", planned.file.name));
                    state.failed.insert(planned.file.id.clone(), planned.file.clone());
                }
            },
            Err(Error::SignInExpired) => {
                state.failed.extend(pending);
                state.failed.insert(planned.file.id.clone(), planned.file.clone());
                save_state(drive, &key, &state)?;
                return Err(Error::SignInExpired);
            }
            // Deleted since it was listed: nothing to save.
            Err(Error::NotFound(_)) => {
                state.failed.remove(&planned.file.id);
            }
            Err(e) => {
                report.warnings.push(format!("{}: {e} (will try again next time)", planned.file.name));
                state.failed.insert(planned.file.id.clone(), planned.file.clone());
            }
        }
        if done % 10 == 0 || done == total {
            report_progress("Downloading files", done, total);
        }
        if done % 200 == 0 {
            save_state(drive, &key, &state)?;
        }
    }
    drop(downloads);
    if next_token.is_some() {
        if state.page_token.is_none() || learn_folders {
            state.folders_learned = true;
        }
        state.page_token = next_token;
    }
    save_state(drive, &key, &state)?;
    // What's copied is shown from disk: what was kept in memory of the drive is out of date.
    if report.added + report.updated > 0 {
        savant_core::live::clear_cache();
    }
    report_progress("Up to date", total, total);
    Ok(report)
}

/// Every file and folder in My Drive (and shared with you), not in the trash.
async fn list_all(
    google: &Google,
    api: &str,
    report_progress: &(dyn Fn(&str, usize, usize) + Send + Sync),
) -> Result<Vec<DriveFile>> {
    let mut all = Vec::new();
    let mut page: Option<String> = None;
    loop {
        let mut params = vec![
            ("q", "trashed = false".to_owned()),
            ("fields", format!("nextPageToken,files({FILE_FIELDS})")),
            ("pageSize", "1000".to_owned()),
            ("spaces", "drive".to_owned()),
        ];
        if let Some(token) = &page {
            params.push(("pageToken", token.clone()));
        }
        let list: serde_json::Value = google.get_json(&format!("{api}/files"), &params).await?;
        if let Some(files) = list.get("files") {
            all.extend(serde_json::from_value::<Vec<DriveFile>>(files.clone()).unwrap_or_default());
        }
        report_progress("Listing Google Drive", all.len(), 0);
        match list.get("nextPageToken").and_then(|t| t.as_str()) {
            Some(token) => page = Some(token.to_owned()),
            None => break,
        }
    }
    Ok(all)
}

/// Files and folders changed since `token`, and the token to ask from next time.
async fn changes(google: &Google, api: &str, token: &str) -> Result<(Vec<DriveFile>, Option<String>)> {
    let mut changed = Vec::new();
    let mut page = token.to_owned();
    loop {
        let params = vec![
            ("pageToken", page.clone()),
            ("fields", format!("nextPageToken,newStartPageToken,changes(fileId,removed,file({FILE_FIELDS}))")),
            ("pageSize", "1000".to_owned()),
            ("spaces", "drive".to_owned()),
        ];
        let response: serde_json::Value = google.get_json(&format!("{api}/changes"), &params).await?;
        for change in response.get("changes").and_then(|c| c.as_array()).into_iter().flatten() {
            if change.get("removed").and_then(|r| r.as_bool()) == Some(true) {
                continue;
            }
            if let Some(file) = change.get("file").and_then(|f| serde_json::from_value::<DriveFile>(f.clone()).ok()) {
                changed.push(file);
            }
        }
        if let Some(next) = response.get("nextPageToken").and_then(|t| t.as_str()) {
            page = next.to_owned();
            continue;
        }
        let fresh = response.get("newStartPageToken").and_then(|t| t.as_str()).map(str::to_owned);
        return Ok((changed, fresh));
    }
}

/// The name a file is saved under: Google Docs get the extension of what they're saved as.
pub(crate) fn saved_name(name: &str, fetch: &Fetch) -> String {
    match fetch {
        Fetch::Export { ext, .. } if !name.to_lowercase().ends_with(ext) => format!("{name}{ext}"),
        _ => name.to_owned(),
    }
}

/// Removes the copy of an account's Google Drive (when Drive starts being read live): each copied
/// file Drive still has (outside the trash) goes, with its text. Files deleted in Drive since they
/// were copied stay, and so does what Savant knows of them; the copy's own files (not from Drive)
/// are never touched. Nothing is removed when Drive can't be asked. Returns how many files went.
///
/// What's removed is forgotten first, and the next copy of Drive lists all of it again, so a
/// removal that stops part-way never leaves a file Savant thinks it still has.
pub(crate) async fn remove_copy(google: &Google, drive: &Drive, vault: &str, account: &str) -> Result<usize> {
    let api = format!("{}/drive/v3", google.endpoints.drive);
    let base = ingest::source_folder(drive, vault, "drive", account)?;
    let key = format!("sync drive {vault} {account}");
    let mut state: DriveState = load_state(drive, &key)?;
    let ids: Vec<String> = state.files.keys().cloned().collect();
    let mut checks = futures::stream::iter(ids.into_iter().map(|id| {
        let url = format!("{api}/files/{id}");
        async move { (id, google.get_json::<serde_json::Value>(&url, &[("fields", "id,trashed".into())]).await) }
    }))
    .buffer_unordered(10);
    let mut still = Vec::new();
    while let Some((id, found)) = checks.next().await {
        match found {
            Ok(file) if file.get("trashed").and_then(serde_json::Value::as_bool) != Some(true) => still.push(id),
            Ok(_) | Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    drop(checks);
    if still.is_empty() {
        return Ok(0);
    }
    let removing: Vec<(String, FileInfo)> =
        still.into_iter().filter_map(|id| state.files.remove(&id).map(|info| (id, info))).collect();
    state.page_token = None;
    save_state(drive, &key, &state)?;
    drive.ensure_open()?;
    let mut removed = 0;
    let mut failed = None;
    for (id, info) in removing {
        let Some(path) = VPath::parse(&info.path).ok().filter(|p| p.starts_with(&base) && *p != base) else { continue };
        match std::fs::remove_file(drive.os_path(&path)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                // Still there: still known.
                state.files.insert(id, info);
                failed.get_or_insert(e);
                continue;
            }
            _ => {}
        }
        let _ = std::fs::remove_file(drive.text_path(&path));
        tidy(drive, &base, Some(path), &base);
        removed += 1;
    }
    if let Some(e) = failed {
        save_state(drive, &key, &state)?;
        return Err(e.into());
    }
    Ok(removed)
}

pub(crate) fn fetch_kind(mime: &str) -> Option<Fetch> {
    Some(match mime {
        "application/vnd.google-apps.document" => Fetch::Export {
            mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ext: ".docx",
        },
        "application/vnd.google-apps.spreadsheet" => {
            Fetch::Export { mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", ext: ".xlsx" }
        }
        "application/vnd.google-apps.presentation" => Fetch::Export {
            mime: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            ext: ".pptx",
        },
        "application/vnd.google-apps.drawing" => Fetch::Export { mime: "application/pdf", ext: ".pdf" },
        m if m.starts_with("application/vnd.google-apps.") => return None,
        _ => Fetch::Download,
    })
}

/// Folder names from My Drive down to the file's folder, then its name.
fn file_place(state: &DriveState, parent: Option<String>, name: &str) -> Vec<String> {
    let mut place = folder_names(state.root_id.as_deref(), &state.folders, parent);
    place.push(name.to_owned());
    place
}

/// The folder in the drive for a place (folder names, then file name). Each Google name is one
/// folder, whatever characters it has ("Q3/Q4" doesn't become two folders).
fn folder_of(base: &VPath, place: &[String]) -> Result<VPath> {
    let mut folder = base.clone();
    for name in &place[..place.len().saturating_sub(1)] {
        folder = folder.join(&ingest::safe_name(name))?;
    }
    Ok(folder)
}

/// Folder names from My Drive down to (and including) `start`. Items whose folders we can't see
/// (shared with you) go under "Shared with me".
pub(crate) fn folder_names(
    root: Option<&str>,
    folders: &BTreeMap<String, FolderInfo>,
    start: Option<String>,
) -> Vec<String> {
    let mut names = Vec::new();
    let mut current = start;
    let mut reached_root = false;
    while let Some(id) = current {
        if root == Some(id.as_str()) {
            reached_root = true;
            break;
        }
        let Some(folder) = folders.get(&id) else { break };
        names.push(folder.name.clone());
        if names.len() > 64 {
            break; // a cycle in malformed data
        }
        current = folder.parent.clone();
    }
    names.reverse();
    if !reached_root {
        names.insert(0, "Shared with me".to_owned());
    }
    names
}

/// Moves saved files whose folders were renamed or moved in Google Drive. Places are worked out from
/// folder ids, so folders with the same name, and several folders changing at once, all end up right.
fn follow_folders(drive: &Drive, base: &VPath, state: &mut DriveState, report: &mut Report) -> bool {
    let mut moved = false;
    let ids: Vec<String> = state.files.keys().cloned().collect();
    for id in ids {
        let Some(info) = state.files.get(&id).cloned() else { continue };
        if info.parent.is_none() {
            continue; // saved before folders were tracked by id: it moves when it next changes
        }
        let place_now = file_place(state, info.parent.clone(), &info.name);
        if place_now == info.place {
            continue;
        }
        let old = VPath::parse(&info.path).ok();
        match folder_of(base, &place_now).and_then(|to| place(drive, state, Some(&info), None, &to, &info.name)) {
            Ok(path) => {
                tidy(drive, base, old, &path);
                state.files.insert(id, FileInfo { path: path.to_string(), place: place_now, ..info });
                moved = true;
            }
            Err(e) => report.warnings.push(format!("{}: {e}", info.name)),
        }
    }
    moved
}

/// Removes the folders a move left empty, up to the account folder.
fn tidy(drive: &Drive, base: &VPath, old: Option<VPath>, new: &VPath) {
    let mut empty = old.filter(|o| o != new).and_then(|o| o.parent());
    while let Some(dir) = empty.filter(|d| d.starts_with(base) && d != base) {
        if std::fs::remove_dir(drive.os_path(&dir)).is_err() {
            break;
        }
        empty = dir.parent();
    }
}

/// Where a file called `name` goes in `folder`, moving it there from `old` if it was elsewhere.
/// A rename that only changes letter case stays one file (no " (2)" on case-insensitive disks).
/// `known` is what was saved for it before, if anything; `incoming` the version being saved now.
fn place(
    drive: &Drive,
    state: &DriveState,
    known: Option<&FileInfo>,
    incoming: Option<&DriveFile>,
    folder: &VPath,
    name: &str,
) -> Result<VPath> {
    let name = ingest::safe_name(name);
    let exact = folder.join(&name)?;
    let old = known.and_then(|k| VPath::parse(&k.path).ok());
    let Some(old) = old.as_ref().filter(|o| drive.os_path(o).exists()) else {
        // Already moved there by a sync that stopped before remembering it: that copy is this file.
        let saved = known.map(|k| (k.modified.as_str(), k.size));
        let new = incoming.map(|f| (f.modified_time.as_str(), f.size.as_deref().and_then(|s| s.parse().ok())));
        if known.is_some() && moved_copy(drive, state, &exact, saved.into_iter().chain(new)) {
            return Ok(exact);
        }
        return Ok(ingest::unique_child(drive, folder, &name)?);
    };
    if *old == exact {
        return Ok(exact);
    }
    // Only letter case differs ("Legal" → "legal", of the file or a folder above it): on disks that
    // ignore case that's already the same file, so rename the parts in place instead of adding " (2)".
    if same_file(&drive.os_path(old), &drive.os_path(&exact)) {
        match_case(drive, old, &exact)?;
        return Ok(exact);
    }
    let new = ingest::unique_child(drive, folder, &name)?;
    ingest::move_file(drive, old, &new)?;
    Ok(new)
}

/// Whether the file at `exact` is `known`'s saved copy, moved there by a sync that stopped before
/// remembering it: no other synced file is there, and it still has the time (and size) it was saved
/// with — so a file of your own that happens to have the name is never taken for it.
/// (Either the version saved before, or the one being saved now if it got as far as writing it.)
fn moved_copy<'a>(
    drive: &Drive,
    state: &DriveState,
    exact: &VPath,
    versions: impl IntoIterator<Item = (&'a str, Option<u64>)>,
) -> bool {
    let Ok(meta) = std::fs::metadata(drive.os_path(exact)) else { return false };
    let target = savant_core::vpath::fold(&exact.to_string());
    if !meta.is_file() || state.files.values().any(|f| savant_core::vpath::fold(&f.path) == target) {
        return false;
    }
    let on_disk = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    versions.into_iter().any(|(modified, size)| {
        let saved_at = chrono::DateTime::parse_from_rfc3339(modified).ok().map(|t| t.timestamp());
        let same_time = matches!((saved_at, on_disk), (Some(a), Some(b)) if i64::try_from(b.as_secs()) == Ok(a));
        same_time && size.is_none_or(|size| size == meta.len())
    })
}

/// Renames each part of `old` whose letter case differs from `new`, top-down, through a temporary
/// name (a rename that only changes case isn't always applied directly).
fn match_case(drive: &Drive, old: &VPath, new: &VPath) -> Result<()> {
    let mut at = VPath::root();
    for (was, wanted) in old.parts().iter().zip(new.parts()) {
        if was != wanted {
            let step = at.join(&format!("{wanted}.savant-rename"))?;
            ingest::move_file(drive, &at.join(was)?, &step)?;
            ingest::move_file(drive, &step, &at.join(wanted)?)?;
        }
        at = at.join(wanted)?;
    }
    Ok(())
}

/// Whether two paths are the same file on disk (e.g. spelled in different case on macOS or Windows).
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        matches!((std::fs::metadata(a), std::fs::metadata(b)), (Ok(x), Ok(y)) if x.dev() == y.dev() && x.ino() == y.ino())
    }
    #[cfg(not(unix))]
    {
        // Windows disks ignore letter case.
        b.exists() && savant_core::vpath::fold(&a.to_string_lossy()) == savant_core::vpath::fold(&b.to_string_lossy())
    }
}

fn save_file(
    drive: &Drive,
    base: &VPath,
    planned: &Planned,
    bytes: &[u8],
    state: &mut DriveState,
    report: &mut Report,
) -> Result<()> {
    let folder = folder_of(base, &planned.place)?;
    // Keep a file at the path it was saved under, unless it was renamed or moved upstream.
    let known = state.files.get(&planned.file.id);
    let old = known.and_then(|k| VPath::parse(&k.path).ok());
    let path = match (&old, known.is_some_and(|k| k.place == planned.place)) {
        (Some(old), true) => old.clone(),
        _ => {
            let path = place(drive, state, known, Some(&planned.file), &folder, &planned.file_name)?;
            tidy(drive, base, old.clone(), &path);
            path
        }
    };
    let modified = chrono::DateTime::parse_from_rfc3339(&planned.file.modified_time).ok().map(|t| t.timestamp());
    ingest::store_file(drive, &path, bytes, modified, report)?;
    state.files.insert(
        planned.file.id.clone(),
        FileInfo {
            path: path.to_string(),
            modified: planned.file.modified_time.clone(),
            parent: planned.file.parents.first().cloned(),
            name: planned.file_name.clone(),
            place: planned.place.clone(),
            size: Some(bytes.len() as u64),
        },
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: &str, parent: &str) -> DriveFile {
        DriveFile {
            id: id.into(),
            name: "x".into(),
            mime_type: "text/plain".into(),
            parents: vec![parent.into()],
            modified_time: String::new(),
            size: None,
            trashed: false,
        }
    }

    #[test]
    fn paths_follow_folders_up_to_my_drive() {
        let mut state = DriveState { root_id: Some("root".into()), ..Default::default() };
        state.folders.insert("legal".into(), FolderInfo { name: "Legal".into(), parent: Some("startup".into()) });
        state.folders.insert("startup".into(), FolderInfo { name: "Startup".into(), parent: Some("root".into()) });
        let place = |f: DriveFile| file_place(&state, f.parents.first().cloned(), &f.name);
        assert_eq!(place(file("f", "legal")), ["Startup", "Legal", "x"]);
        assert_eq!(place(file("f", "root")), ["x"]);
        assert_eq!(place(file("f", "someone-elses")), ["Shared with me", "x"]);
    }

    #[test]
    fn google_docs_are_saved_as_office_files() {
        assert!(matches!(fetch_kind("application/vnd.google-apps.document"), Some(Fetch::Export { ext: ".docx", .. })));
        assert!(fetch_kind("application/vnd.google-apps.form").is_none());
        assert!(matches!(fetch_kind("application/pdf"), Some(Fetch::Download)));
    }

    #[test]
    fn names_that_disks_reject_are_cleaned() {
        assert_eq!(ingest::safe_name("Q3: plan/draft?"), "Q3 plan draft");
        assert_eq!(ingest::safe_name("..."), "untitled");
        assert_eq!(ingest::safe_name("aux"), "aux_");
        assert!(ingest::safe_name(&"x".repeat(300)).len() <= 150);
    }
}
