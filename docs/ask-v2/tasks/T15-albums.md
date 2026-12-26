# T15 (PRD M5): albums as saved lists, Save to my drive, Download originals

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W8, rules), the PRD
("Save to my drive" makes an album that lists photos, no copies,
instant, no storage; "Download originals" in cloud mode), `crates/savant-core/src/tools.rs` (`ls`, `stat`,
`find`, the walk), `standins.rs` (fetching originals, pins), `manage.rs`, `crates/savant-mcp/src/lib.rs`, the
people screens (`components/people-results.tsx`, where "Save to my drive" is disabled waiting for this).

## What to build

1. **Album files** (new `crates/savant-core/src/albums.rs`): an album is a small file `<name>.album` (JSON:
   title, created, items as drive paths plus content ids so moves can be followed) inside any folder, e.g.
   `/personal/people/Maya.album`. Create, add, remove, rename; when a listed file moves or is renamed
   (manage.rs), the album follows it (by content id); trashed items drop out.
2. **Shown as folders**: `ls` of an album lists its items (the real files' names, sizes, dates; each entry's
   path is the real file's path); `stat` describes the album; `find` and `grep` don't double-count album
   items. Over MCP an album looks like a folder of the photos. Access and storage modes apply to each item.
3. **Save to my drive** from the people results (T14's button) and from any selection in Drive ("Add to
   album…"): asks for a name (default the person's name), creates `/personal/people/<name>.album` (or the
   chosen folder), and opens it.
4. **Download originals** on an album in cloud mode: fetch and pin every item (standins `pin`) with progress.
5. Desktop commands in a `// Albums` section of `main.rs` (handler names right after `            paste_files,`):
   `create_album(folder, name, paths)`, `album_add`, `album_remove`, `album_download`.

## Files you own

New: `crates/savant-core/src/albums.rs`, its tests. Edit: `crates/savant-core/src/lib.rs` (module line),
`tools.rs` (album listing only), `manage.rs` (following moves and trash only), `crates/savant-mcp/src/lib.rs`
(nothing beyond what tools.rs gives, unless a description needs a line), `apps/desktop/src-tauri/src/main.rs`
(your section), `apps/desktop/src/lib/api.ts` (new wrappers only), `components/people-results.tsx` (enable the
button), `views/drive.tsx` (Add to album… and an album icon only). Not yours: faces code (T13).

## Done means

Tests: an album of 640 items saves instantly and adds no file copies; ls of an album lists the real files;
moving a listed photo keeps the album right; an AI app sees only album items it may read; Excluded items never
show. Lint and type checks pass. **Don't commit.** Final report as usual.
