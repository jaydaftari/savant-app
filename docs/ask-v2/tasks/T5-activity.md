# T5: Activity page: one log of what AI apps and you did

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W6 and the rules), `crates/savant-core/src/activity.rs`
(today it logs AI apps' and Ask's tool calls), `crates/savant-core/src/manage.rs` and `modes.rs` (your
own changes), the app's `App.tsx` (routes), `components/shell.tsx` (sidebar), `views/access.tsx` (the
per-app "Recent requests" list). The prototype for wording and layout (read only):
`savant/src/components/app/shared/activity-feed.tsx`.

## Why

Trust: people see everything that touched their drive, by whom, in one place, and can cut an app off from
there. Today only AI apps' requests are logged, and only shown per app.

## What to build

1. **Log your own actions too** (`activity.rs`): an `Event` can be from "you" (the owner) as well as an AI
   app: renames, moves, copies, trash, new folders and files, storage-mode changes, imports finished,
   accounts connected or disconnected, vault created or deleted, web access on or off, an AI app added,
   revoked or removed. Record them where they happen (in `manage.rs`, `modes.rs`, and the desktop
   commands for connections, vaults, apps, web access): one line each, plain words. Keep the file format
   backward compatible (old lines still read). Add a filter to `recent` (all / AI apps / you) and paging
   (before a timestamp).
2. **Activity page** (new `apps/desktop/src/views/activity.tsx`, a route `activity` in `App.tsx`, a
   sidebar item "Activity" in `components/shell.tsx` between AI access and Settings): grouped by day (Today,
   Yesterday, dates), filter All / AI apps / You, each row with who (app icon or "You"), what in plain
   words, when, and the files touched (opening one shows it in Drive); errors and refusals marked
   ("Withheld: outside its permissions", "Not allowed by you"); AI app rows have "Revoke access" (asks
   first); "Show more" pages back. The last-7-days summary per app (requests, files shared) at the top.
3. **Commands** in `main.rs` (a `// Activity` section; add the handler names right after the line
   `            chat_approve,`): `activity(filter, before, limit)`; reuse `revoke_app`.

## Files you own

Edit: `crates/savant-core/src/activity.rs`, the record calls in `manage.rs`, `modes.rs` and in
`apps/desktop/src-tauri/src/main.rs` (only `activity::record` lines inside existing commands, plus your
section and handler names), `App.tsx` (route), `components/shell.tsx` (one nav item),
`apps/desktop/src/lib/api.ts` (new wrappers only). New: `views/activity.tsx`, `crates/savant-core/tests/activity.rs`.
Not yours: `views/access.tsx`, `views/ask.tsx`, `components/chat-*`, `crates/savant-ask`, `crates/savant-mcp`.

## Done means

Tests for owner events, the filters and paging, and old log lines still reading. Lint and type checks pass.
**Don't commit**; list any test that needs local ports, Vision or disk images. Final report as usual.

Build notes as in the other tasks (`CARGO_INCREMENTAL=0`, shared `CARGO_TARGET_DIR`, `--offline`, no new
dependencies, `node_modules` is a link).
