# T8: Files: richer previews, who can see this, ask about a file, Move…

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W6 and the rules), the app's `components/preview.tsx`
(the right-hand preview), `views/drive.tsx` and `components/file-actions.tsx` (menus, drag, modes),
`crates/savant-core/src/access.rs` (`app_summary`, `test_drive`), `tools.rs` (`cat`, `stat`,
`get_original`) and the extract module (what text each format yields). The prototype for wording and layout
(read only): `savant/src/components/app/shared/file-body.tsx`, `files-body-*.tsx`,
`files-access.tsx`, `files-folder-tree.tsx`, `file-actions.tsx`.

## What to build

1. **Previews by kind** in `preview.tsx` (new body components as needed): PDFs shown as pages with the
   WebView's own PDF viewer (load the original through Tauri's asset protocol or a command returning bytes;
   no new packages); spreadsheets and CSV as a table (first 200 rows) from the extracted text; slides as one
   card per slide; code with line numbers and light highlighting (no package: a few regexes per language is
   fine); calendar files as an event card; images and video as today. Unknown kinds keep the plain text view.
2. **Who can see this**: a section in the preview listing each AI app with ✓ or ✕ and the reason
   ("Outside its permissions", "Excluded from AI", "Archived: only when asked"), using the owner-only helpers
   in `access.rs` (add a per-path helper there if needed; never expose this to AI apps).
3. **Ask about this file**: a button that opens Ask with a new chat whose first question is pre-filled
   "About <file>: " and the file's path in context (the chat screen accepts an initial question and a path
   through the route; add a `chat_send` argument only if needed, in the "Ask conversations" section).
4. **Move…**: a dialog with a folder tree (vaults → folders, lazy-loaded) to move or copy the selection,
   using the existing `move_items` / `copy_items` commands; also in the right-click menu.

## Files you own

Edit: `components/preview.tsx`, new `components/preview-*.tsx`, `views/drive.tsx` (menu entries and the
dialog only), `components/file-actions.tsx` (menu entries only), `crates/savant-core/src/access.rs` (one
owner-only helper), `apps/desktop/src-tauri/src/main.rs` (a `// Files` section; handler names right after
`            paste_files,`), `apps/desktop/src/lib/api.ts` (new wrappers only), `views/ask.tsx` (reading an
initial question and path from the route only). Not yours: `connections.tsx` (another task), storage code.

## Done means

Lint and type checks pass; tests for the access helper. **Don't commit**; list tests needing local ports,
Vision or disk images. Final report as usual. Build notes as in the other tasks.
