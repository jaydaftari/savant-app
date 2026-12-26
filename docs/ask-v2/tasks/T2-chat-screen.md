# T2: The Ask chat screen, like ChatGPT

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (the "Chat contract" and W2), the current
`apps/desktop/src/views/ask.tsx` (what Ask does today: vault scope, model picker, AI setup states, file
preview on the right, quick keyword matches, sources button), `apps/desktop/src/components/page.tsx`,
`components/ui/kit.tsx`, `components/model-picker.tsx`, `components/preview.tsx`, and `src/app.css` for the
design tokens.

## Why

Ask should feel like ChatGPT or Claude: conversations you come back to, answers that stream, follow-ups, and
regenerate or edit, all private on the person's Mac. The chat engine (Rust) is being built in parallel to the
contract in PLAN.md; build the screen against that contract exactly.

## What to build

1. **API wrappers** in a new file `apps/desktop/src/lib/chat-api.ts` (not `api.ts`, which another task is
   editing): typed `invoke` wrappers for every command in the contract, the types (`Chat`, `Message`,
   `Part`, `ChatSummary`), and `onChatEvent(handler)` listening to `chat-event`.
2. **Layout** (`views/ask.tsx`, rewritten): a chats column on the left inside the Ask page (about 260 px,
   collapsible), the conversation in the middle (max ~760 px), the file preview on the right as today.
   Keep today's states: no AI set up yet (show setup, as now), the empty start with suggestions, vault scope
   ("Search in"), the model picker in the header.
3. **Chats column** (`components/chat-sidebar.tsx`): "New chat" button (and ⌘N); chats grouped Today,
   Yesterday, Previous 7 days, Older (by `updated`); the open one highlighted; hover shows rename (inline)
   and delete (confirm in a small dialog); a search box filtering titles. Reloads on `title` and `done`
   events.
4. **Conversation** (`components/chat-message.tsx`): show the branch ending at `chat.current` (walk
   `parent`).
   - Question: right-aligned bubble; on hover Copy and Edit. Edit turns it into a text box with
     "Send" / "Cancel"; Send calls `chat_edit`.
   - Answer: the text as Markdown; above it, the tools the AI used as one quiet row ("Searched for “invoice”
     · Read 2 files ›") that expands to the list of steps; below it, the sources button (reuse
     `SourcesButton` from today's ask.tsx: move it into its own component file), then a small bar: Copy,
     Regenerate, the model name, and "stopped" or "failed" when the message says so.
   - Versions: where a message has siblings (same `parent`), show "‹ 2/3 ›"; clicking calls `chat_show`
     with the sibling's id and re-renders from the returned chat.
   - While answering: a pending answer keyed by `replyId` fills from `chat-event`s: `step` adds a tool row
     line, `delta` appends text (render as it streams), `done` swaps in the saved message (reload with
     `chat_load`), `error` shows the error with "Try again" (regenerate).
5. **Composer** (`components/chat-composer.tsx`): a growing text area (Enter sends, Shift+Enter new line);
   while an answer streams the send button becomes Stop (`chat_stop`); disabled with a hint when no vault is
   chosen. The first message of a new chat calls `chat_send` without `chatId`, then the screen switches to
   the returned chat.
6. **Markdown** (`components/chat-markdown.tsx`): a small renderer with no new packages and no raw HTML:
   headings, paragraphs, bold, italic, inline code, links (open in the browser via `api.openLink`), drive
   paths in backticks that open the file on the right (as today), bullet and numbered lists (one level of
   nesting), block quotes, tables, horizontal rules, fenced code blocks with a language label and a Copy
   button. It must cope with half-finished Markdown while streaming.
7. **Approval cards** (for W4, can be built now): when a `chat-event` of kind `approval` arrives, show a
   card in the pending answer with the label and detail and "Allow" / "Don't allow", calling `chat_approve`.
8. **Quick matches**: keep today's behaviour for the first message of a new chat only. Run `api.search`
   alongside, show matches while the answer is working, and fold them into the sources button when it's
   done.

Remember the open chat id in `localStorage` (wrapped in try/catch) so reopening Ask lands on it. Keyboard:
⌘N new chat, Esc stops editing, ⌘⇧C copies the last answer.

## Files you own

Rewrite: `apps/desktop/src/views/ask.tsx`. New: `apps/desktop/src/lib/chat-api.ts`,
`apps/desktop/src/components/chat-sidebar.tsx`, `chat-message.tsx`, `chat-composer.tsx`,
`chat-markdown.tsx`, `sources-button.tsx`. Don't edit anything else (Rust, `api.ts`, `settings.tsx` are
other tasks'). If you need a backend change, describe it in your final message.

## Done means

- `npm run build` in `apps/desktop` passes (TypeScript strict, Vite build), and `scripts/check.sh` passes.
- Every contract command and event is used as specified; no Rust changes.
- One commit on your branch, message starting "T2:", ending with `Co-Authored-By: Codex <noreply@openai.com>`.
- Final message: what you built, files changed, anything you couldn't do without the backend, and questions.

## Build notes

`apps/desktop/node_modules` is a link to the main checkout's packages; don't run npm install and don't add
packages. Use `CARGO_INCREMENTAL=0`; `CARGO_TARGET_DIR` is set to a shared folder; don't delete it. If the
network is blocked, build Rust with `--offline`.
