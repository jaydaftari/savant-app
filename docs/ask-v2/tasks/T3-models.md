# T3: Models: a catalog (database later, mocked now) and any model

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W3, the chat contract, the rules), `crates/savant-ask/src/lib.rs`,
`crates/savant-ask/src/conversation.rs` and `chatgpt.rs` (how a conversation is sent, streamed, stopped and
how tools run), `apps/desktop/src/components/model-picker.tsx`, and in `apps/desktop/src-tauri/src/main.rs`
the functions `asker_for`, `ai_status` and the settings commands. The prototype's model picker for wording
and grouping: `savant/src/components/app/shared/model-selector.tsx` and `src/lib/catalog.ts`
(read only).

## Why

People pick which AI answers, from a list that will live in a database the founder deploys later. Today
Ask can use Claude (Anthropic key) or the person's ChatGPT plan. Add a catalog behind an interface (mocked
now) and a third kind of provider, any OpenAI-compatible service, so open models (Qwen, Llama, Mistral,
Gemma) and Gemini work too, locally through Ollama or through services like OpenRouter or Groq.

## What to build

1. **Catalog** (new `crates/savant-ask/src/catalog.rs`, `pub mod catalog;` in `lib.rs`):
   - `ModelInfo { id, name, maker, family: Open | Premium, tier: Included | LowCost | Premium, provider:
     Anthropic | ChatGpt | Compatible, provider_model (the id the API takes), endpoint (for Compatible: a
     named endpoint such as "openrouter", "ollama", "groq", "gemini"), context_window, strengths (one line),
     tools: bool }`, serializable.
   - A `Catalog` trait (`models()`), and `MockCatalog` with a built-in list: Claude Opus 5.5, Sonnet 5.5,
     Haiku 4.5 (Anthropic); "ChatGPT (your plan)" models come from the plan at runtime (keep that); Gemini
     through Google's OpenAI-compatible endpoint; Qwen, Llama, Mistral, Gemma through OpenRouter, with Ollama
     names for local use. Use model ids that exist on those services today; mark anything unsure in your
     report.
   - `RemoteCatalog` stub: the same JSON shape fetched from a URL (setting `catalog_url`, off by default),
     falling back to the mock. This is where the founder's database plugs in.
2. **OpenAI-compatible provider** (new `crates/savant-ask/src/compatible.rs`): Chat Completions with
   `tools` (function calling) and `stream: true`, read chunk by chunk (text deltas to `Event::Delta`,
   `tool_calls` deltas assembled), honouring the Stop flag, running tools through the same `run_step`, and
   returning a `Reply` like the other two. Add `Asker::compatible(base_url, api_key)` and the provider
   variant, and the conversion of `conversation::Turn`s to Chat Completions messages (system, user,
   assistant with `tool_calls`, `tool` results) in `conversation.rs`. Models without tool support answer
   without the drive and say so in the reply's note.
3. **Keys and endpoints**: an endpoint's API key lives in the keychain (`ai-endpoint:<name>`, through the
   app's `Secrets`); base URLs have defaults per named endpoint and can be changed (Ollama's default is
   `http://127.0.0.1:11434/v1`, no key needed). Settings stored in the drive's config under `[ai]` without
   breaking existing configs.
4. **Desktop**:
   - Commands (in `main.rs`, a new `// Models` section next to the AI settings commands): `list_models`
     (catalog plus whether each is ready: "ready", "needs key", "needs sign-in", "not running" for Ollama),
     `set_endpoint_key(name, key)`, `set_endpoint_url(name, url)`, `set_default_model(id)`.
   - Update `asker_for` (only that function) so a catalog model id picks the provider and model: Anthropic
     key, ChatGPT plan, or a compatible endpoint. `chat_send`/`chat_regenerate` already pass a `model`.
   - `components/model-picker.tsx`: grouped "Premium models" and "Open models", each row with name, a
     one-line strength, tier, and a "needs key" or "set up" link to Settings when not ready; the current
     model marked; keyboard friendly. Keep it working where it's used today (Ask header).
   - Settings (`views/settings.tsx`, the AI/answers area): a small "Other AI services" card to paste keys
     for OpenRouter, Groq and Gemini, and the Ollama address, each with a status.
   - TypeScript wrappers in a new `apps/desktop/src/lib/models-api.ts`.

## Files you own

New: `crates/savant-ask/src/catalog.rs`, `compatible.rs`, `crates/savant-ask/tests/compatible.rs`,
`apps/desktop/src/lib/models-api.ts`. Edit: `crates/savant-ask/src/lib.rs` (module lines, the provider
enum, `Asker::compatible`, `reply` dispatch), `conversation.rs` (add the Chat Completions conversion and
its test), `crates/savant-core/src/config.rs` (AI settings), `apps/desktop/src-tauri/src/main.rs` (the new
section, `asker_for`, handler names), `components/model-picker.tsx`, `views/settings.tsx` (one card).
Not yours: `views/ask.tsx` and `components/chat-*.tsx` (T2), the drive-location code (T1).

## Done means

- Tests: the compatible provider against a fake server (wiremock): a streamed tool call, its result sent
  back, a streamed answer; Stop part-way; a model without tools; the catalog lists the mock models and
  marks readiness correctly; the Chat Completions conversion of a conversation with tools.
- `scripts/check.sh` passes.
- One commit, message starting "T3:", ending with `Co-Authored-By: Codex <noreply@openai.com>`.
- Final report: what you built, files changed, test counts, model ids you weren't sure about, questions.

## Build notes

As in the other tasks: `CARGO_INCREMENTAL=0`, the shared `CARGO_TARGET_DIR`, `--offline` if the network is
blocked, no new dependencies, `apps/desktop/node_modules` is a link (don't run npm install).
