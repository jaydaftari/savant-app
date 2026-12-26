# T12 (PRD M2): previews, stand-ins, originals fetched when opened

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W8, rules), the PRD
("devices search, storage stores"; each device keeps folders,
all text, photo and face entries and previews; originals live in the bucket and come down when opened;
"This Mac only" is unchanged), `crates/savant-core/src/location.rs` (push, manifest, content ids),
`tools.rs` (`ls`, `stat`, `cat`, `get_original`, the walk), `ingest/mod.rs` (`index_text`), `photos.rs`,
`crates/savant-mcp/src/picture.rs` (how pictures are resized today with the `image` crate), and the
desktop's `open_original`, preview and Drive commands.

## What to build

1. **Previews**: a ~30 KB JPEG (longest side ~512 px) for every photo when it's indexed, kept in
   `.savant/previews/<content id>.jpg`, uploaded encrypted with the rest in cloud mode. On a Mac, PDFs and
   videos may get one too if it's cheap (optional). Search results, albums and the Drive grid use previews.
2. **Stand-ins**: in cloud mode with "Optimize Mac storage" on, an original that is safely in the bucket
   (verified) and is a photo, video, PDF or office document may be evicted locally. It stays visible
   everywhere: keep a zero-byte placeholder at its path and record its real size, dates and content id in an
   index (`.savant/evicted.json` or a small SQLite table). `ls`, `stat`, `find` and tally report the real size
   and dates; `grep` and `cat` keep working from the extracted text; photo search uses its entries. Text files
   (emails, chats, notes, extracted text) are never evicted.
3. **Fetched when opened**: `get_original` (MCP and HTTP), the app's Open, preview and "Show in Finder" bring
   the original back from the bucket (decrypt, verify, write in place, drop from the index) before using it;
   show progress for big files. A local cache limit ("Keep up to N GB of originals on this Mac", default 10
   GB) evicts the least recently opened first.
4. **Keep offline**: a folder or file can be pinned ("Keep on this Mac"): downloads now, never evicted. In
   the Drive menu and as a chip.
5. **This Mac only**: nothing is ever evicted; no network.
6. Settings: in the "Where your drive lives" card under Cloud, "Optimize Mac storage" and the cache limit,
   with the space it would free.

## Files you own

Edit: `crates/savant-core/src/location.rs`, new `crates/savant-core/src/standins.rs` (+ `pub mod` line),
`tools.rs` (only reading sizes and dates from the index and fetching in `get_original`), `photos.rs` and
`ingest/mod.rs` (only making previews), `crates/savant-mcp/src/lib.rs` and `http.rs` (only `get_original`
fetching), `apps/desktop/src-tauri/src/main.rs` ("Where your drive lives" section and the open/preview
commands only), `components/drive-location.tsx`, `views/drive.tsx` (Keep on this Mac menu item and chip only),
`components/preview.tsx` (showing download progress only), `apps/desktop/src/lib/api.ts` (new wrappers only),
tests in `crates/savant-core/tests/`. Not yours: connections (T9), file previews by kind (T8, which edits
`preview.tsx` broadly: keep your change there minimal).

## Done means

Tests: an evicted photo still lists with its real size and is found by grep (via its text) and photo search;
`get_original` brings it back byte-for-byte and verifies it; pinned files are never evicted; the cache limit
evicts least recently opened first; "This Mac only" never evicts; previews are made at indexing and are ≤ 40 KB.
Lint and type checks pass. **Don't commit**; list tests needing local ports. Final report as usual.
