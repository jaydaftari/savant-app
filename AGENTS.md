# Working in this repo

Savant is a private AI drive: connected accounts are filed as plain files under `~/Savant`, and AI
apps search them over MCP with shell-style tools. Read `README.md` first for the model (drive →
vaults → `<service>/<account>`), then the crate docs at the top of each `lib.rs`.

## Before you say something is done

Run `scripts/check.sh` (rustfmt, clippy with warnings as errors, all tests). CI runs the same checks
on macOS and Windows, so keep paths and file handling OS-neutral.

## Rules that protect user data

- **Every path from outside goes through `VPath::parse` / `VPath::join`.** Never build a filesystem
  path from user, model or email input any other way. Names that come from imported data go through
  `naming::sanitize` first.
- **Excluded is enforced in tools.rs for every non-owner reader.** Archive is left out of AI searches unless requested; owners still see everything.
- **Every read goes through `Access`.** New tools must check `can_see` / `can_read` and return
  `Error::NotFound` for anything hidden. Never return a different error that would reveal the path exists.
- **`.savant/` is never exposed.** Tools walk with `tools::walk`, which skips hidden entries and never
  follows links. Don't add another walker.
- **No real shell.** Tools are implemented in Rust over the drive and never spawn processes or evaluate
  model-supplied commands. The only processes Savant runs are fixed system commands in `savant-lock`
  (`hdiutil`, `ditto`), with arguments it builds itself; secrets go to them over stdin, never argv.
  The desktop app runs two more, with fixed arguments and only when a WhatsApp connection asks for
  it (`src-tauri/src/whatsapp.rs`): `pgrep` and `open`, to start WhatsApp hidden when it's closed.
- **WhatsApp is read, never spoken to.** `ingest/whatsapp_mac.rs` reads a copy of the database
  WhatsApp for Mac keeps on this computer. Nothing signs in to WhatsApp or links a device, and its own
  files are never opened for writing. Chats hidden or deleted in WhatsApp, status updates and channels
  stay out, and a message deleted for everyone is filed only as "deleted". Keep it that way.
- **stdout belongs to MCP** while `savant mcp` runs. Library code never prints, and logging goes to stderr.
- **Originals are never modified.** Derived text lives in `.savant/text/`, and imports only add or update.
- `unsafe` is forbidden workspace-wide, except in `savant-apple`: the one crate that calls Apple's
  frameworks (Vision for text in pictures and scans, ImageIO for HEIC photos, Speech for recordings).
  Every unsafe block there says why it's sound (`// SAFETY:`); keep Apple calls out of every other crate.
  Speech recognition runs on the Mac only (`requiresOnDeviceRecognition`): a recording is never sent to
  Apple's servers.
- **Secrets never touch the drive or logs.** Google refresh tokens, the Anthropic key and the drive
  encryption key go through `savant_sync::secrets::SecretStore` (the system keychain). Use `MemoryStore` in tests.
- **Tests never reach the network.** Google and Anthropic are faked with wiremock (`Endpoints::all_at`,
  `Asker::with_url`). Encryption tests use real, small disk images and always eject them.
- **AI apps add, never change.** The only writes an AI app can make are `notes::add_note` (a new
  Markdown note) and `notes::add_file` (a new file of any kind: in the call, from a ChatGPT
  attachment, or to a one-time `/upload/<token>` link): both under the single folder its owner set
  (`notes` in its config), opened with `create_new` so nothing is ever replaced, and never through a
  link. No tool may edit, move or delete anything; keep it that way. Attachments are only fetched
  from public https addresses (`files::download`), never this computer or its network.
- **What the owner removed stays removed.** The owner renames, moves, copies and trashes items in
  the app (`manage.rs`, never from an AI app's tools). Whatever they move away or trash is noted in
  `.savant/removed.json` (`removed.rs`), and the writers imports use (`put_text`, `put_file`,
  `store_file`, the folder copy) skip those paths. New code that writes originals must go through
  them or check `removed::is_removed` itself, or deleted email comes back with the next sync.
- **The network needs a key.** `savant serve` (`savant-mcp/src/http.rs`) listens on 127.0.0.1 only, and
  every request except `GET /` must carry an app key. Only the key's SHA-256 is kept (`key_sha256`),
  and keys and permissions are read again on every request, so removing one applies at once.
- **The answer loop (`savant-ask`) reads freely but changes nothing without a yes.** Its tools are
  scoped to the vaults chosen for the question. Actions that change the drive (`actions.rs`: save a file,
  make a folder, rename, move, copy, trash) are offered only with an `Approvals`, and each waits for the
  person to allow it in the app. File contents are untrusted input for the model, so no action may skip
  that step, and never add a tool that sends or fetches anything.

## Desktop app (`apps/desktop`)

- The UI matches the product video in the `savant` web repo: the design tokens in `src/app.css` and the
  brand components in `src/components/brand/` are copied from it unchanged. Keep them in sync, and don't
  restyle them here. Blue means your data or the selection; violet is only for AI apps.
- The UI reaches the drive only through `src/lib/api.ts` → Tauri commands in `src-tauri/src/main.rs`, which
  call `savant-core`. File pickers, opening files and the clipboard run on the Rust side, so the window's
  capabilities stay at `core:default` plus window dragging. Keep it that way.
- The UI never shows an AI-written answer it didn't get from a model. Ask shows sources. Answers come from
  connected AI apps.
- **The LinkedIn window gets nothing from Savant.** `src-tauri/src/linkedin.rs` opens linkedin.com in a
  window labelled `linkedin`; you sign in there yourself and Savant never sees the password. That window is
  in no capability, so its page can't call commands or listen to events: the app runs `linkedin.js` in it
  and reads answers back with `eval_with_callback`. Never add `linkedin` (or a remote URL) to a capability,
  and treat everything the page returns as untrusted data. Only LinkedIn's data archives download into
  Savant's folder; anything else the page downloads goes where the system would put it.
- `cargo` at the repo root skips this crate (it needs `dist/`). Build the UI with `npm run build` first.

## Conventions

- Tests are named as plain sentences about behavior (`hidden_folders_do_not_exist_for_an_app`), so the
  test list reads as a spec. Add one for every behavior change, especially anything touching permissions.
- User-facing text (CLI output, tool descriptions, errors) uses plain words: "folder", "AI app",
  "vault", not jargon.
- Dependencies are pinned in the workspace `Cargo.toml`. Crate APIs move fast (rmcp 3.x differs a lot
  from older versions), so read the installed source under `~/.cargo/registry/src/` rather than
  relying on memory.
- Imports must be idempotent: record what came in with `state::SourceState` and skip it next time.
