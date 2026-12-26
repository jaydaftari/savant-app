# T1: Where your drive lives (This Mac or Cloud), and moving it

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (section W5 and "Rules for every task"), `README.md`.

## Why

Savant's promise is privacy and portability: the person owns their drive and can keep it on this Mac or in
the cloud, and move it with one click. The founder will pick a real storage service later (AWS or whatever
is cheapest). Build the option now, through an interface, with a stand-in provider that behaves like a
bucket, so the whole flow works end to end today.

## What to build

1. **Storage-provider interface** (new `crates/savant-core/src/location.rs`, plus `pub mod location;` in
   `crates/savant-core/src/lib.rs`):
   - A trait for an object store: put an object (bytes, or a reader for big files), get it, list keys under a
     prefix with size and a content hash, delete. Errors in plain words.
   - `StandIn`: a provider that keeps objects in a folder it's given (the app passes
     `~/Library/Application Support/Savant/cloud-stand-in/<drive id>/`). It should behave like a remote bucket
     (no rename tricks, objects written whole), so swapping in S3 later changes nothing else.
2. **Keeping the drive in the cloud** (same module):
   - The drive always keeps its working copy on this Mac (search needs local files). "Cloud" means it is also
     kept, encrypted, in the provider, and kept up to date.
   - `push`: upload what's new or changed since last time (manifest of path, size, mtime, hash in
     `.savant/cloud.json`), delete what's gone. Skip regenerable caches (`.savant/text`, photo index, models);
     include originals, `.savant/chats/`, `.savant/config.toml`, `.savant/removed.json`, notes.
   - `pull`: restore a drive from the provider into an empty folder (another Mac), then the app re-extracts
     text as usual.
   - **Client-side encryption, always**: every object is encrypted before it leaves the Mac with a 256-bit
     key (AEAD from the `ring` crate, already in the lock file; add it as a dependency of savant-core only).
     The key is passed in by the caller; the module never stores it. Object names don't reveal file names
     (hash them; keep the real paths inside the encrypted manifest).
   - Progress reported through a callback (files and bytes done of total) so the app can show a bar.
3. **Moving and choosing**:
   - Config: `[storage]` with `location = "mac" | "cloud"` and `provider = "stand-in"`. Add it to
     `crates/savant-core/src/config.rs` (the `Config` struct and its header comment) without breaking
     existing configs.
   - Move to Cloud: push everything, verify (list and compare hashes), then set `location = "cloud"`. If
     anything fails, the drive stays on This Mac and nothing is half-switched.
   - Move to This Mac: set `location = "mac"`; ask whether to delete the cloud copy (default keep).
   - While on Cloud, push again after changes: hook into the desktop app's existing 15-minute sync loop, plus
     a "Sync now" button.
4. **Export and import** (portability without any cloud): export the whole drive (same inclusion rules as
   `push`, chats and settings included, never secrets) to one `.savant` file (zip, `zip` crate already used);
   import it into an empty drive folder. Encrypt the export with a passphrase the person types (same AEAD,
   key from the passphrase with PBKDF2 from `ring`), and say clearly that without the passphrase it can't be
   opened.
5. **Desktop app**:
   - Commands in `apps/desktop/src-tauri/src/main.rs`, in a new section `// Where your drive lives` placed
     just before the `// AI apps` section, registered in the `invoke_handler` list: `storage_status`,
     `move_to_cloud`, `move_to_mac`, `sync_cloud_now`, `export_drive`, `import_drive`. Long work runs off the
     UI thread and reports progress with a `storage-progress` event. The encryption key lives in the
     keychain under `cloud:key:<drive id>` (use the app's `Secrets` store, see `src-tauri/src/secrets.rs`);
     create it on first move. Add a "recovery key" command that shows the key as words or grouped hex once,
     so the person can save it (without it, a cloud copy can't be restored on another Mac).
   - UI: a new card component `apps/desktop/src/components/drive-location.tsx`, shown at the top of
     Settings (`views/settings.tsx`: add the import and one line rendering it). Two big choices, "This Mac"
     and "Cloud", the current one marked; "Cloud" explains in one sentence that the drive is copied there
     encrypted with a key only you have, and that a copy stays on this Mac for fast search. Then "Move to
     cloud" with a progress bar, then "Kept in the cloud · last synced 3 min ago · Sync now". Below:
     "Move to another Mac: Export… / Import…" and "Save your recovery key". Say plainly that Cloud is a
     stand-in until a storage service is connected ("Savant Cloud (preview)").
   - API wrappers in `apps/desktop/src/lib/api.ts` (add, don't change existing ones).

## Files you own

New: `crates/savant-core/src/location.rs`, `crates/savant-core/tests/location.rs`,
`apps/desktop/src/components/drive-location.tsx`.
Small additions only: `crates/savant-core/src/lib.rs` (one line), `crates/savant-core/src/config.rs`
(storage settings), `crates/savant-core/Cargo.toml` (ring), `apps/desktop/src-tauri/src/main.rs` (your new
section + handler names), `apps/desktop/src/lib/api.ts` (new wrappers), `apps/desktop/src/views/settings.tsx`
(render the card), `README.md` (a short "Where your drive lives" section).
Don't touch anything else: other sessions are editing Ask (`savant-ask`, `views/ask.tsx`, `chats.rs`).

## Done means

- Tests: push then pull reproduces the drive byte for byte (originals, chats, config); a changed file is
  uploaded again and a deleted one removed; objects in the stand-in folder are encrypted (no plaintext file
  names or contents); a wrong key fails clearly; a failed move leaves `location = "mac"`; export → import
  round trip with the right passphrase, and a wrong passphrase fails clearly.
- `scripts/check.sh` passes in your worktree.
- One commit on your branch, message starting "T1:", ending with
  `Co-Authored-By: Codex <noreply@openai.com>`.
- Final message: what you built, files changed, test results (counts), anything you left out or are unsure
  about, and any question for the PM.

## Build notes

Use `CARGO_INCREMENTAL=0`. The shared build folder is in `CARGO_TARGET_DIR` (already set); don't delete it.
No new dependencies other than `ring` for savant-core. If the network is blocked, build with `--offline`.
`apps/desktop/node_modules` is a link to the main checkout's packages; don't run npm install.
