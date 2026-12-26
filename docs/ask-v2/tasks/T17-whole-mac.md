# T17: Choose at the start: a separate Savant folder, or your whole Mac

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (rules), `crates/savant-core/src/links.rs` and `config.rs`
(`Link`, `LinkKind`: folders and browsers read where they are, nothing copied), `live.rs` (how linked folders
are searched today), `ingest/mod.rs` (`index_text`, photo and face indexing), `photos.rs`, `faces.rs`,
`modes.rs`, `access.rs`, the welcome / create-drive flow in the app (from `App.tsx`) and its commands in
`main.rs`, `views/settings.tsx`.

## Why

Today Savant only knows what's brought into its own folder. Many people want it to know their whole laptop.
The founder wants the choice at the very beginning: **a separate Savant folder** (today's way) or **my
whole Mac** (Savant reads the laptop's folders where they are, without copying them).

## What to build

1. **The choice on the welcome screen** (first run), two cards:
   - *A Savant folder*: "Only what you bring in: accounts you connect, exports you import, files you add."
   - *My whole Mac*: "Savant reads your folders where they are. Nothing is copied or moved." Lists what's
     included (Desktop, Documents, Downloads, Pictures, Movies, Music, any other folder you choose, and the
     history of the browsers installed: Chrome, Safari, Brave, Arc, Edge, through the existing browser links)
     and what's always left out (below). Says macOS will ask permission for some folders, and that nothing
     leaves this Mac unless the person turns on Cloud.
   Both create the drive as today (it still holds imports, chats, notes). *My whole Mac* also creates a vault
   "This Mac" (id `mac`) holding the linked folders and browsers.
2. **Settings → What Savant reads** (new card): which mode, the folders read (add, remove, with sizes and
   last scan), the exclusions (editable), and a switch to change mode at any time. Turning *My whole Mac* off
   unlinks; nothing on the Mac is touched.
3. **Always left out** (defaults, editable, stored in the config): `~/Library` (and `Photos Library.photoslibrary`
   with a note that Apple Photos needs an export for now), hidden files and folders (`.ssh`, `.gnupg`, `.aws`,
   `.config`, …), the Trash, `node_modules`, `target`, `.git`, build and cache folders, virtual-machine and disk
   images, keychain and password-manager files (`*.keychain-db`, `*.kdbx`, `*.1pux`), and the Savant drive
   itself. These are never read, indexed, shown or sent to any AI.
4. **Fast search over a whole Mac** (new `crates/savant-core/src/whole_mac.rs`): a background index for the
   linked folders: extracted text (PDF, Office, iWork… and on a Mac text in images) kept in the drive's text
   cache, photo-search and face entries (when those features are on), built newest first and resumable, then
   kept fresh by an incremental scan (size and modified time) in the existing 15-minute loop and on "Scan
   now"; no new dependencies (no file-system watcher). `grep`, `find`, `tally`, photo search and find-person
   use it for linked folders, so searching the whole Mac stays fast. Progress shown in Settings.
5. **Privacy defaults**: AI apps (MCP, the web) can't see "This Mac" until the person allows it per app, the
   same as any vault; Ask searches it when it's ticked in "Search in" (ticked by default for the owner). Storage
   modes apply (Exclude from AI on a folder). Linked folders are not uploaded to Cloud (only the drive is);
   say so in the card.
6. **Windows**: the same with the Windows home folders (Desktop, Documents, Downloads, Pictures, Videos, Music);
   reading text in images stays Mac-only.

## Files you own

New: `crates/savant-core/src/whole_mac.rs`, `crates/savant-core/tests/whole_mac.rs`, `components/what-savant-reads.tsx`.
Edit: `crates/savant-core/src/lib.rs` (module line), `config.rs` (mode and exclusions), `links.rs` (linking
the defaults, exclusions), `live.rs` and `tools.rs` (using the index for linked folders only),
`ingest/mod.rs` (indexing a linked path), `apps/desktop/src-tauri/src/main.rs` (a `// What Savant reads`
section and the welcome commands), the welcome screen component, `views/settings.tsx` (one line),
`apps/desktop/src/lib/api.ts` (new wrappers only). Not yours: storage location code, faces internals.

## Done means

Tests: *My whole Mac* links the default folders and installed browsers into a "This Mac" vault; excluded paths
are never listed, indexed or searchable (`.ssh`, `Library`, `node_modules`, a `.kdbx` file, the drive itself);
the index finds text in a PDF inside a linked folder; a changed file is re-indexed by the next scan and a
deleted one drops out; AI apps see nothing in "This Mac" until allowed; turning the mode off unlinks without
touching files. Lint and type checks pass. **Don't commit.** Final report as usual.
