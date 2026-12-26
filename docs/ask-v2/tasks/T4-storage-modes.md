# T4: Storage modes: Active, Archive, Excluded

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W6 and the rules), the prototype for wording and layout
(read only): `savant/src/components/app/shared/storage-modes.tsx`, `storage-by-service.tsx`,
`manage-storage-dialogs.tsx`, `file-actions.tsx` and `src/lib/catalog.ts` (`STORAGE_MODES`). In this repo:
`crates/savant-core/src/removed.rs` and `manage.rs` (the owner's changes and how they're remembered),
`crates/savant-core/src/access.rs` and `tools.rs` (how AI apps and Ask see the drive), and the app's
`views/storage.tsx`, `views/drive.tsx`, `components/file-actions.tsx`.

## Why

People decide how each thing is kept, the way they manage cloud storage: **Active** is searched every day;
**Archive** is kept but searched only when asked; **Excluded** is kept, but no AI may read it, not AI apps
over MCP and not Ask. This is a privacy control, so it must be enforced where the drive is read, not just
shown.

## What to build

1. **Modes in the core** (new `crates/savant-core/src/modes.rs`, `pub mod modes;` in `lib.rs`): a file
   or folder can be set to Archive or Excluded (Active is the default and isn't stored). Keep them like
   `removed.rs` does: a small JSON list in `.savant/modes.json`, a folder covering what's inside, cached by
   modification time, a path's mode = the nearest setting above it. `set_mode(drive, path, mode)` for the
   owner (Active clears it), `mode_of(drive, path)`, and totals in bytes per mode (for a vault, a service
   folder, or the whole drive). Renames and moves through `manage.rs` carry the mode along (add that in
   `manage.rs`: when an item moves, its mode entries move with it; when it's trashed, they go).
2. **Enforcement** in `tools.rs` / `access.rs`, for every non-owner reader (AI apps over MCP, the HTTP API,
   Ask): Excluded items don't exist for them (ls, find, grep, cat, stat, tally, get_original all behave as if
   absent, the same way a folder outside their permissions does); Archive items are left out of grep, find
   and tally unless the caller asks to include them (add `include_archive: bool` to the options those take;
   default false). The owner (`Access::Owner`, the Drive page) still sees everything. Photo search
   (`photos.rs` `find_like`) follows the same rules.
3. **Storage page** (`views/storage.tsx`): under the totals, "How it's kept": a bar split Active, Archive,
   Excluded with sizes, and one plain line each (use the prototype's words: "Searched every day. Available
   instantly." / "Stored cheaply. Searched only when you ask." / "Stored, but no AI is allowed to read it.").
   Each service row gets a ⋯ menu: Archive mail older than 2 years (for mail services: sets Archive on the
   year folders older than two years), Exclude from AI, Make active, Delete data… (a dialog listing what goes:
   the originals, their searchable text, photo search entries; it moves the service's account folders to
   the Trash through `manage::trash`; the connection itself stays and won't bring them back, thanks to
   `removed.rs`).
4. **Drive page**: in the right-click menu (`views/drive.tsx`, `menuFor`): "Archive" / "Exclude from AI" /
   "Make active" for the selection, and a small chip on rows that are Archive or Excluded. Desktop commands
   in `main.rs` (a new `// Storage modes` section): `set_mode(paths, mode)`, `storage_modes(scope)` totals.
5. **Docs**: README (one row or short section) and an AGENTS.md rule: "Excluded is enforced in tools.rs for
   every non-owner reader".

## Files you own

New: `crates/savant-core/src/modes.rs`, `crates/savant-core/tests/modes.rs`. Edit: `crates/savant-core/src/lib.rs`
(one line), `manage.rs` (carry modes on move/rename/trash), `tools.rs`, `access.rs`, `photos.rs` (the filters
only), `crates/savant-mcp/src/lib.rs` (pass `include_archive` through as a tool argument on grep/find/tally,
default false), `apps/desktop/src-tauri/src/main.rs` (your section + handler names),
`apps/desktop/src/lib/api.ts` (new wrappers only), `views/storage.tsx`, `views/drive.tsx` (menu items and row
chips only), `README.md`, `AGENTS.md` (one rule). Not yours: `crates/savant-ask` (another task is editing it;
Ask gets the archive switch later), `views/ask.tsx`, `components/chat-*`, `components/model-picker.tsx`.

## Done means

- Tests: an Excluded file is invisible to an AI app for every tool (ls, find, grep, cat, stat, tally,
  get_original) and to the HTTP API, but visible to the owner; an Archive file is left out of grep/find/tally
  unless `include_archive`; a folder's mode covers its files; moving or renaming keeps the mode; totals add up.
- Lint and type checks pass; the tests you add pass.
- **Don't commit** (the sandbox can't write git's index): leave the changes in the worktree; the PM commits.
- Tests that need local network ports, Apple Vision or disk images can fail inside your sandbox: list
  them in your report instead of trying to fix them.
- Final report: what you built, files changed, test counts, anything left out, questions.

## Build notes

`CARGO_INCREMENTAL=0`, the shared `CARGO_TARGET_DIR`, `--offline` if the network is blocked, no new
dependencies, `apps/desktop/node_modules` is a link (don't run npm install).
