# T7: Ask extras: original files, other vaults, archive, try again, how it found this

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W6 and the rules), the chat screen (`views/ask.tsx`,
`components/chat-message.tsx`, `chat-sidebar.tsx`, `sources-button.tsx`, `lib/chat-api.ts`), the engine
(`crates/savant-ask/src/lib.rs`, `conversation.rs`, `actions.rs`) and the chat commands in `main.rs`
(section "Ask conversations"). Storage modes (`crates/savant-core/src/modes.rs`) and Access
(`can_search_in`). The prototype for wording and layout (read only):
`savant/src/components/app/shared/ask-blocks.tsx`, `original-card.tsx`, `ask-progress.tsx`,
`ask-details.tsx`, `scope-picker.tsx`.

## Why

Make Ask's answers as useful and honest as the prototype's: show the actual file when that's what was
asked for, say when matches exist where it didn't look, and explain how it found things.

## What to build

1. **Original-file card**: when an answer's sources include a document, photo or PDF the person asked for
   ("show me the contract"), show it as a card under the answer: name, type and size, "Open", "Show in
   Finder", and a small picture for photos (use the existing preview and `open_original` / `reveal`).
2. **Search in**: the vault picker becomes a popover like the prototype's (checkboxes with sizes, separate
   vaults marked, at least one always on) plus an "Also search archive" switch. Pass `includeArchive` with
   `chat_send` / `chat_regenerate` (add the argument; default false) down to the tools through
   `AskOptions` (`include_archive`, set on grep, find and tally for Ask).
3. **"N more matches in Work: search there too"**: after an answer, if the quick search finds matches in
   vaults that weren't searched (or in archive when it was off), show one line with a button that asks again
   with that vault (or archive) included.
4. **Try again** on a failed answer (regenerate), and a clear note for "Stopped" and "cut short".
5. **Progress line** while working: "Searching Gmail, Drive and 2 more…" from the tool steps (map paths to
   service names), then "Writing the answer…" when text starts.
6. **How it found this**: the tool row expands into the steps with what each found (counts: "Searched for
   'invoice': 12 matches in 4 files"); a line "Sent only what it read to <model>, not your whole drive".

## Files you own

Edit: `views/ask.tsx`, `components/chat-message.tsx`, `components/sources-button.tsx`, `lib/chat-api.ts`, new
`components/chat-*.tsx` as needed, `crates/savant-ask/src/lib.rs` (`AskOptions.include_archive` and passing it to
the tools only), `apps/desktop/src-tauri/src/main.rs` (only the chat commands' new argument). Not yours:
`activity.rs`, `views/activity.tsx`, `views/access.tsx`, `vault-dialogs.tsx`, `App.tsx`, `shell.tsx`.

## Done means

Tests for `include_archive` reaching the tools (archived file found only when on). Lint and type checks pass.
**Don't commit**; list any test that needs local ports, Vision or disk images. Final report as usual.
Build notes as in the other tasks.
