# Ask v2, models and portability: plan and checklist

Owner: Claude (product manager, also builds the chat engine). Engineering: Codex, one task at a time in its
own git worktree off the `ask-v2` branch, reviewed and merged by Claude. Checklist is kept current here.

## What we're building

Ask becomes a private, portable ChatGPT: it chats like ChatGPT or Claude (saved conversations, streaming,
follow-ups that build on earlier answers, regenerate, edit, any model), and behind the scenes it works like
Claude Code: tool calls over the user's drive to find things and, with the user's say-so, do things. The
user owns everything: conversations live in their drive, on this Mac or in the cloud, and move with one click.

## Decisions (from the founder, 2026-10-15)

- **The frontend is the desktop app's screens.** The `/preview` prototype and `docs/BRIEF.md` in the site
  repo are the feature spec, not code to port.
- **Conversations are saved in the drive** (`.savant/chats/`), locked with it when it's encrypted.
- **Cloud is an option to create now, integrate later**: "Where your drive lives" offers This Mac or Cloud.
  Cloud goes through a storage-provider interface. For now a stand-in provider behaves like a bucket so moving
  works end to end; AWS (or whatever is cheapest) plugs in later.
- **Models come from a catalog** that will live in a database later; mocked now behind the same interface.
- **Ask can act**, like Claude Code: reading tools run freely; anything that changes files asks first in the
  chat (Approve / Deny). File contents are untrusted, so nothing writes without a person's yes.
- Work happens on branch `ask-v2`; nothing is pushed until the founder says so.

## Checklist

Legend: [ ] to do · [~] in progress · [x] done and verified (check.sh green, reviewed, tried in the app)

### W1 Chat engine (backend), Claude
- [x] Conversation store: tree of messages (versions), saved in the drive — `savant-core/src/chats.rs`
- [x] Replay: an answer's tool calls and results go back to the model on later turns, in each provider's format
- [x] Context budget: about 0.95 of the model's window; old large tool results shortened (head and tail)
      outside the last 3 turns; oldest whole turns dropped
- [x] Streaming: text and tool steps as they happen; Stop keeps the partial answer, marked stopped
- [x] Auto-title after the first answer (short request), with a fallback from the question
- [x] Commands and events per the contract below; old single-question `ask_ai` kept for the CLI (chat_approve stubbed until W4)

### W2 Chat screen, Codex (T2)
- [x] T2 merged (42b6996): Codex built it against the contract; reviewed, 761 tests green
- [x] Sidebar: New chat; chats grouped Today / Yesterday / Previous 7 days / Older; rename; delete; search
- [x] Messages: user bubble (edit and rerun, copy); answer with streaming text, tool activity in one
      collapsible row ("Searched for … · Read …"), sources button, copy, regenerate, ‹1/2› versions
- [x] Composer: Stop while answering; model picker per chat; vault scope
- [x] Full Markdown: headings, tables, numbered lists, links, code blocks with copy
- [x] Approval cards for actions (W4)

### W3 Models: catalog and any model, Codex (T3)
- [x] T3 merged: Codex built it; merged with W4 (compatible provider routes actions through approval), app status reports the compatible model; 778 tests green
- [x] Catalog interface with mock data: premium (Claude, GPT, Gemini) and open (Qwen, Llama, Mistral)
- [x] Providers: Anthropic key, ChatGPT plan, and any OpenAI-compatible service (Ollama on this Mac,
      OpenRouter, Groq, Gemini's compatible endpoint) with a base URL and key
- [x] Settings to add providers; picker shows what's ready and what needs a key
- [x] Switching model mid-chat works (history is stored provider-neutral)

### W4 Actions with approval, Claude
- [x] Tools that change things: save a file or note, new folder, rename, move, copy, move to Trash
      (through `manage.rs` / `notes.rs`); each pauses for Approve / Deny in the chat
- [x] AGENTS.md rule updated: Ask may change files only after the person approves each change

### W5 Where your drive lives, and moving it, Codex (T1)
- [x] T1 merged (563f887): Codex built it; reviewed, 753 tests green, two tidy fixes
- [x] Storage-provider interface; This Mac (default) and Cloud (stand-in provider now)
- [x] One-click move between them, with progress, verification, and the old copy kept until it's confirmed
- [x] Export the whole drive (chats and settings included, never secrets) to one file; import it on another Mac
- [x] Settings card "Where your drive lives", plain words
- [x] Separate keys for naming and encryption, chunked encryption, any S3-compatible provider (T11); choosing a provider stays open

### W6 Matching the spec (/preview and BRIEF), Codex (T4+)
From the inventory of the prototype against the app (2026-10-15). In priority order:
- [x] T4 Storage modes (merged; Ask's actions respect Excluded; 792 tests green): Active / Archive / Excluded per file and per service (Archive is searched only
      when asked; Excluded is never read by any AI, Ask included); Storage page "How it's kept"; per-service
      menu (Archive old mail, Exclude from AI, Make active, Download a copy, Delete data… listing what goes:
      original, text, indexes) with Undo
- [x] T5 Activity page (merged): one log of AI apps' requests and your own actions, by day, filter All / AI apps /
      You, Revoke from a row
- [x] T6 AI access (merged): "can see N · N hidden", "What would Claude see?" test drive, notes/files switch in the
      app (CLI only today), Restore after Revoke, per-tool switches
- [x] T7 Ask extras (merged; follow-ups: photo thumbnails on the original card, service names during live searches, hints for archived content): original-file card (open, show in Finder), "N results are in Work: search it too",
      archive switch in "Search in", Try again, progress line naming the places searched, fuller "How it found this"
- [x] T8 Files (merged; CSP allows blob: for previews only): previews for PDF pages, sheets, slides, code, calendar; "Who can see this"; "Ask about this
      file"; Move… folder dialog; mode chips on rows
- [x] T9 Connect (merged): one wizard (service → account → data → vault → connecting → done with counts); account
      menu (Move to vault, Pause / Resume sync, Delete its data); Disconnect with "keep" or "delete" data
- [x] T10 Vaults (merged with T6): create dialog with icon, description and "Keep separate"

### W8 Cloud & People Search
Storage, the Ask model and any server are pluggable; "This Mac only" stays the default and works fully.
- [x] T11 M1: S3 provider (any S3-compatible bucket, bring your own), content-addressed encrypted objects (merged; follow-up: verify uploads by checksum, not by downloading them)
- [x] T12 M2: previews; stand-ins with originals evicted after upload; fetch on open; Keep offline (merged; includes savant mcp/serve fetching and safe copy/move/re-import)
- [x] T13 M3: face indexing (YuNet + SFace on the device) behind consent; Delete all face data (merged with the review fixes)
  - [x] Review items confirmed (PreferCPU, idle unload, hooks, no vectors out, off deletes; CLI path fixed by PM). Review must confirm: ort sessions use
    `AutoDevicePolicy::PreferCPU` via savant-embed's `session`; face models released after idle like
    photos.rs; `faces::moved` / `faces::forget` called from manage.rs; no face vectors ever leave through MCP or
    find_person (paths and scores only); turning face search off deletes the face index (said plainly in the
    UI); `cargo build --release -p savant-cli` still links with thin LTO
- [x] T14 M4: photo attachments in Ask; `find_person` for Ask and MCP; confirm borderline matches (merged; searches saved in the chat)
- [x] T15 M5: albums as saved lists, Download originals, naming people (merged; Save to my drive wired)
- [x] T16 M6: new device by pairing code (PM change: QR is for the phone app later) or recovery key; two-device sync (merged)
- [x] Founder answers: 1 album, 2 search from a photo, 6 no restrictions (opt-in + delete kept); 3, 4, 5, 7 open with the code agnostic

### W9 What Savant reads (founder request, Oct 16)
- [x] T17 (merged; 942 tests green) Choice at the start: a separate Savant folder, or my whole Mac (folders and browsers read in
      place, nothing copied; default exclusions; background index; "This Mac" vault private to AI apps until allowed)
- [x] T18 Follow-ups (merged): verify uploads by checksum; name services while Ask searches live; hint at archived matches

### W10 Memory quality (BEAM benchmark, founder request, Oct 16)
- [x] T19 (merged; 961 tests green) `recall`: ranked, dated passages (BM25, own words x2, 250-token windows, 8K budget,
      scan at query time, no index) in the CLI, MCP, HTTP and Ask. BEAM-100K, provisional judge (codex, gpt-5.6-luna):
      Ask with grep 61.7% → Ask with recall 68.4%; recall + the leaderboard's hinted prompt 87.7% (Smart Jelly 87.6%,
      past.dev 91.8%). Evidence found on the 500K dev split: grep 13% → recall 63%.
- [x] T20 (merged; 971 tests green) recall returns neighbouring messages and ranks better; tuned on BEAM-500K and
      LoCoMo 1–5 with a no-model retrieval lab. End to end: LoCoMo 67.4 → 75.8, LongMemEval-S 83.9 → 84.7,
      BEAM-100K hinted 89.1 → 88.1 (noise). All runs in bench/RESULTS.md
- [x] T21 (merged; 972 tests green) recall in two passes with a bounded heap: 224 MB → 33 MB on a 146 MB drive, same results
- [ ] Next: answer rules in Ask (latest value wins, both sides of a contradiction and ask which is right, abstain on thin
      evidence); fewer rounds once recall answers; rank assistant messages for "what did you recommend"; official score
      with an OpenRouter key

### W7 Quality, Claude
- [ ] Every Codex change reviewed, `scripts/check.sh` green, merged into `ask-v2`
- [ ] Signed test build after each step; manual QA script below run on it

## Chat contract (W1 backend ↔ W2 screen)

Tauri commands (arguments camelCase in TypeScript):

| Command | Arguments | Returns |
|---|---|---|
| `chat_list` | — | `ChatSummary[]` newest first |
| `chat_load` | `id` | `Chat` |
| `chat_send` | `chatId?`, `parentId?`, `text`, `vaults: string[]`, `model?` | `{ chatId, userId, replyId }` (answer streams as events) |
| `chat_regenerate` | `chatId`, `userId`, `model?` | `{ chatId, replyId }` |
| `chat_edit` | `chatId`, `messageId`, `text` | `{ chatId, userId, replyId }` (a new version of that question) |
| `chat_stop` | `chatId` | — |
| `chat_show` | `chatId`, `messageId` | `Chat` (shows the version that message belongs to) |
| `chat_rename` | `chatId`, `title` | — |
| `chat_delete` | `chatId` | — |
| `chat_approve` | `chatId`, `requestId`, `allow` | — (W4) |

Event `chat-event`, payload `{ chatId, replyId, kind, ... }`:

| kind | extra fields | meaning |
|---|---|---|
| `step` | `tool: { id, name, label }` | a tool started ("Searched for “invoice”") |
| `delta` | `text` | more answer text |
| `approval` | `request: { id, label, detail }` | an action waits for Approve / Deny (W4) |
| `done` | `message: Message` | the answer is saved; reload the chat |
| `error` | `error` | no answer (the message is saved with `failed: true`) |
| `title` | `title` | the chat got its title |

Types (mirroring `savant-core/src/chats.rs`):

```ts
type Role = "user" | "assistant";
type Part =
  | { type: "text"; text: string }
  | { type: "tool"; id: string; name: string; args: unknown; output: string; error?: boolean; label: string };
interface Message {
  id: string; parent: string | null; role: Role; parts: Part[]; at: string;
  scope?: string[];                                   // a question: vaults it may read
  model?: string; model_name?: string; provider?: string; // an answer: who wrote it
  sources?: string[]; note?: string; failed?: boolean;
}
interface Chat { id: string; title: string; created: string; updated: string; current: string | null; messages: Message[] }
interface ChatSummary { id: string; title: string; updated: string }
```

The screen shows `Chat.current`'s branch (walk `parent` from it). Versions of a message are the messages
with the same `parent`; `chat_show` switches between them.

## Rules for every task

- Stay inside the files the task owns; anything else, ask in the task's report.
- `scripts/check.sh` must pass (fmt, clippy, tests, TypeScript). Add tests for new behaviour.
- No new dependencies without asking. Builds use `CARGO_INCREMENTAL=0`; mind disk space.
- AGENTS.md rules hold: secrets only in the keychain, no shell processes in the app, AI apps add and never
  change, imports respect what the owner removed.
- Plain words in the UI, the app's existing components and tokens.
- Codex's sandbox can't write git's index or open local ports: tasks leave changes uncommitted and list
  any test that needs ports, Apple Vision or disk images; the PM runs the full check outside it and commits.

## Manual QA script (run on the signed test build)

1. New chat → ask about something in the drive → answer streams, sources button lists files.
2. Follow up "turn that into an email" → no new search, email drafted from the answer.
3. Regenerate → ‹1/2› appears; switch back and forth. Edit the first question → a new version.
4. Stop mid-answer → partial answer kept, marked stopped.
5. Quit and reopen → the chat is in the sidebar with a title; rename and delete work.
6. Switch model mid-chat (Claude ↔ ChatGPT ↔ an OpenAI-compatible model) → the next answer still knows the chat.
7. Ask it to save a summary as a file → Approve card → file appears in the drive; Deny → nothing written.
8. Move the drive to Cloud and back → chats and files intact, app keeps working; export → import elsewhere.
