# Savant

Your private AI drive. Every account you connect becomes one folder tree on your own computer,
searchable by you and by the AI apps you choose. Each app sees only the folders you allow.

```
~/Savant/
  personal/  gmail/alex.morgan@gmail.com/2026/05/12 Re Seed timing – Sarah Chen/message.md
             chatgpt/alex.morgan@gmail.com/2026/05/16 Startup notes.md
  work/      …
  startup/   drive/alex@savant.ai/Legal/Investor_Agreement.pdf
```

AI apps such as Claude Desktop and Cursor connect over [MCP](https://modelcontextprotocol.io). They
search the drive with shell-style tools (`ls`, `find`, `cat`, `grep`), the same way coding agents
search a codebase. There is no index to build: search runs on ripgrep's engine over plain files.

## What works today

| | |
|---|---|
| **Drive** | A plain folder (`~/Savant`) that starts with a Personal vault; add others (Work, Startup…) with `savant vault add` or the + in the app. Originals are kept as they arrived. |
| **Imports** | Local folders and 45 exports, including Gmail and Google Takeout (with Drive, Google Pay and Google Health), ChatGPT and Claude, WhatsApp and Telegram, payments (PayPal, Venmo, Cash App, Wise, Splitwise), health (Apple Health, Fitbit, Samsung Health, Strava), DoorDash and Pinterest. `savant connectors` lists them all with how to get each export. Re-running an import adds only what's new. On a Mac, `savant connect whatsapp` also brings in the chats WhatsApp for Mac has on this computer and keeps them up to date, in the same folders as exported chats. |
| **Search** | `grep` (ripgrep engine, smart case, regex), `find` by name and date, `cat`, `stat` with email and chat headers. Text inside PDF, Word, PowerPoint and Excel (new and 97–2003), Pages, Numbers, Keynote, OpenDocument, RTF, EPUB, Outlook `.msg`, `.eml`, HTML, web archives and the files in zips is searchable, as is text in UTF-16 or Latin-1. On a Mac, text in photos and scanned PDFs is read too (Vision), and recordings are transcribed on-device once Speech Recognition is allowed. With the `photo_search` feature on, `find` also finds photos by what's in them (`like: "a dog on a beach"`), using EmbeddingGemma 2 on this computer (a 542 MB model, downloaded once when the feature is turned on in the app, or at the next import from the command line). `grep` and `find` also filter by headers (`--where from=sarah`) and dates, put the newest first, and `grep` can require more words in the same file, show lines around a match, or give exact totals. |
| **Counting** | `tally`, the drive's `sort \| uniq -c`: emails by sender or recipient, chat messages by who sent them, anything by year, month, weekday or hour, plays by artist, and amounts added up from receipts, with exact totals over every file kept in the drive. |
| **AI apps** | MCP server over stdio with 7 read-only tools. Folders an app isn't allowed to see don't exist for it, and revoking access takes effect on its next request. |
| **Storage modes** | Active is searched every day. Archive is kept and included in AI search only when requested. Excluded is kept for you and hidden from every AI reader, including Ask and MCP. Change modes from Storage or a file’s right-click menu. Clearing a mode returns an item to its parent’s setting. |
| **Activity** | Every request an app makes, and which files it was shown, goes to `.savant/activity.jsonl`. |
| **Notes and files from AI apps** | An app you allow can add notes ("remember this") and files (a PDF it made, a file you attached) into one folder you choose. It can never change or delete anything, and the folder says which app added what. Any app you allow can find them later; a saved PDF or Word file is searchable at once. |
| **Your files, like Finder** | In the app: right-click, rename, copy/cut/paste (to and from Finder), drag onto folders (Option copies), drop files in from Finder, new folder, move to the Trash. What you delete or move away isn't brought back by the next sync. AI apps can't do any of this. |
| **Over the network** | `savant serve` offers the same tools over HTTP (MCP at `/mcp`, plain JSON at `/api`) for assistants on a server and ChatGPT or Claude connectors. Only apps with a key get in, each seeing only what it's allowed. |
| **Live sync** | Sign in to Google once (read-only). Gmail and Google Drive then keep arriving: Gmail through its history, Drive through its change list. Google Docs, Sheets and Slides are saved as Word, Excel and PowerPoint files. Calendar (a history per calendar, by month), Contacts (a document per person) and YouTube (likes, playlists, subscriptions) come from the same sign-in. Spotify (plays, library, playlists, top lists), GitHub (repos, stars, your issues and pull requests, gists) and Telegram (chats and groups; channels when asked) sync too, into the same files their exports use. Tokens and sessions live in the system keychain. |
| **Answers** | Ask in plain words. Claude (Opus 5.5 by default) reads only the vaults you choose, with the same tools, and answers with the files it used. Only what it reads is sent to Anthropic. |
| **Encryption** | macOS: move the drive into an AES-256 encrypted disk image with a key you hold (in the keychain, plus a one-time recovery key). Everything keeps working while it's unlocked. |

## Quick start

You need [Rust](https://rustup.rs). The toolchain version is pinned in `rust-toolchain.toml` and installs automatically.

```sh
cargo install --path crates/savant-cli      # installs the `savant` command

savant init                                 # creates ~/Savant
savant import folder ~/Documents --to /personal/local/Documents
savant import gmail ~/Downloads/Takeout/Mail/All\ mail.mbox --vault personal --account alex@gmail.com
savant import chatgpt ~/Downloads/chatgpt-export.zip --vault personal --account alex@gmail.com

savant status                               # what's in each vault
savant grep "seed investors"                # search everything, like ripgrep
savant search "What did Sarah say about fundraising?"   # plain-language search, best matches first
savant find /personal/gmail --name message.md --after 2026-05-01
savant grep hiring --where from=sarah --sort newest      # what Sarah said about hiring, latest first
savant tally /personal/gmail --by from --pattern hiring  # who emails you most about hiring
savant tally /personal/whatsapp --by sender             # who you message with most
savant tally /personal/gmail --where from=uber --sum 'Total:? \$([0-9.,]+)' --by month   # Uber, per month
savant cat "/personal/gmail/alex@gmail.com/2026/05/12 Re Seed timing – Sarah Chen/message.md"
```

### Connect Claude Desktop

```sh
savant client add claude-desktop --name "Claude Desktop" --allow /startup --allow /work/slack
savant grep fundraising --as claude-desktop     # preview exactly what it will see
savant mcp-config --client claude-desktop       # prints the JSON to paste
```

Paste the printed `savant` entry under `mcpServers` in
`~/Library/Application Support/Claude/claude_desktop_config.json` (Windows:
`%APPDATA%\Claude\claude_desktop_config.json`), then restart Claude. Ask *"What did Sarah say
about fundraising?"* and Claude greps your drive, reads the email and cites its path.

### Live Google: Gmail, Drive, Calendar, Contacts, YouTube

Google sign-in needs your own Google Cloud OAuth client. It's free and takes about five minutes:

1. In [console.cloud.google.com](https://console.cloud.google.com), create a project and enable the APIs you want: **Gmail API**, **Google Drive API**, **Google Calendar API**, **People API** (contacts), **YouTube Data API v3**.
2. Under Google Auth Platform → Audience, choose **External** and add your Google addresses as test users.
3. Under Clients, create a client of type **Desktop app**.

```sh
savant google setup --client-id 1234-abc.apps.googleusercontent.com --client-secret GOCSPX-…
savant connect google --vault personal --since 2025-01-01   # Gmail + Drive: opens Google sign-in, then syncs
savant connect google --vault personal --services gmail,drive,calendar,contacts,youtube
savant sync                                                 # later: only what's new
savant connections
```

Only what you allow on Google's consent page syncs. YouTube's API has no watch or search history;
import a Takeout for those. Until Google verifies the app, at most 100 test users can sign in, and
each must sign in again every 7 days.

### Live Spotify and GitHub

Spotify: create an app at [developer.spotify.com/dashboard](https://developer.spotify.com/dashboard)
(Web API), add the Redirect URI `http://127.0.0.1:43821/callback`, and copy its Client ID. There's no
secret (sign-in uses PKCE). In development mode the app owner needs Spotify Premium, and up to five
Spotify accounts added under User Management can sign in.

GitHub: create a [personal access token](https://github.com/settings/personal-access-tokens), either
fine-grained (all repositories, read-only: Contents, Issues, Pull requests and Metadata; account:
Starring and Gists) or classic (`repo`, `read:user`, `gist`). Secret gists may need the classic one.

```sh
savant spotify setup --client-id 0123456789abcdef0123456789abcdef
savant connect spotify                      # plays join an imported Spotify export's history
savant connect github                       # paste the token; it goes to the keychain (Work vault)
savant sync github:octocat                  # provider:account when one name has several
savant disconnect spotify:alex@gmail.com
```

### Live Telegram

Savant signs in to Telegram as you, like Telegram Desktop: your phone number, the code Telegram sends
to your Telegram app, and your two-step verification password if you have one. It needs a Telegram
app's api_id and api_hash: built in when Savant is built with `SAVANT_TELEGRAM_API_ID` and
`SAVANT_TELEGRAM_API_HASH` set, otherwise your own from [my.telegram.org/apps](https://my.telegram.org/apps).
Chats and groups come in by default (what Telegram's export ticks); channels and public groups only
with `--services chats,groups,channels`. They land in the same documents a Telegram Desktop export
makes, so an export of the same account fills in the photos and files live sync leaves as `[photo]`.
Each run asks only for what's new; a first sync that stops carries on next time. The session shows up
as "Savant" under Settings → Devices in Telegram, and `savant disconnect` ends it there too.

```sh
savant telegram setup --api-id 1234567 --api-hash 0123456789abcdef0123456789abcdef
savant connect telegram --no-sync           # phone number, code, password if you have one
savant sync telegram:alexm --max-messages 100   # try it: the newest 100 of each chat
savant sync telegram:alexm                  # then the rest of the history
```

### Live LinkedIn (in the app)

LinkedIn has no API for your own messages, so the app reads LinkedIn's own site in a window of its own:
Connections → Connect LinkedIn opens linkedin.com, you sign in there (Savant never sees the password),
and ask LinkedIn for your data archive on its download page. Each sync looks for the archive until it's
ready, then downloads and imports it like an archive imported by hand. With "new messages" ticked, each
sync also reads the conversations that changed since the last one, a second between requests, and
files them into the same conversation documents: exports and live messages merge without duplicates.
LinkedIn's terms don't allow automated access, so live messages are opt-in. Disconnecting signs out of
LinkedIn in that window. `savant sync` skips LinkedIn: it needs the app's window. The `linkedin`
feature toggle limits it: `live` (the default), `archive` (no live messages for anyone) or `off`
(`savant features set linkedin archive`, or Settings in the app).

### Answers with Claude

```sh
savant ai key                     # paste an Anthropic API key; it's stored in the keychain
savant ask "What did Sarah say about fundraising?" --vault startup
```

### Encryption (macOS)

```sh
savant encrypt     # shows a recovery key once; the old plain copy is kept until you delete it
savant lock        # nothing is readable until you unlock
savant unlock      # with the keychain key (automatic on use), or --recovery-key …
```

### ChatGPT desktop (and Codex)

```sh
savant client add chatgpt --name ChatGPT --allow /personal
savant mcp-config --client chatgpt --format toml   # paste into ~/.codex/config.toml, restart ChatGPT
```

### Notes from AI apps

```sh
savant client notes chatgpt                     # it may add notes in /personal/notes/chatgpt
savant client notes claude-desktop /work/notes  # or a folder you choose
savant client notes chatgpt --off
```

Ask ChatGPT or Claude to "remember" something and it's saved as a new file, e.g.
`/personal/notes/chatgpt/2026/10/14 Trip ideas.md`, with which app wrote it. Ask it to save a file
("save that PDF to Savant") and `add_file` keeps it there too: a text file or a small file comes in
the call; a file attached in ChatGPT is downloaded from ChatGPT; a file Claude made in its code
sandbox is uploaded with `curl` to a one-time link (`/upload/…`, 15 minutes, once). That needs web
access on (Claude Desktop gets the link too, through the app's web address) and that address in
Claude's Settings → Capabilities → Code execution → additional allowed domains. Apps can't change or delete anything.

### Over the network

For an assistant running on a server, or ChatGPT and Claude on the web:

```sh
savant client add instinct --name Instinct --allow /startup/notes
savant client key instinct        # shown once; share it only through a secure channel
savant serve                      # http://127.0.0.1:43822, this computer only
ngrok http 43822                  # in another terminal: a public https address for it
```

Calls carry the key as `Authorization: Bearer svk_…`. MCP clients use `https://…/mcp`; anything that
just makes HTTP requests can `GET /api` for the tools and `POST /api/grep` (or any tool) with its
arguments as JSON. Your computer must be awake and `savant serve` running. Remove a key any time
with `savant client key instinct --remove`.

### Changing what an app can see

Change what an app can see at any time. Changes apply to its next request, with no restart:

```sh
savant client allow claude-desktop /personal/chatgpt
savant client deny claude-desktop /work/slack/hr
savant client revoke claude-desktop          # sees nothing, stays listed
savant activity --client claude-desktop      # what it asked for and what it was shown
```

## Desktop app

`apps/desktop` is the Savant window from the product video: Ask, Drive, your vaults with live
sizes, Connections, Storage, AI access and Settings, on top of `savant-core` (Tauri 2 + React).

- **Drive:** browse like Finder. Emails show as emails, and selecting one previews it with its attachments.
- **Ask:** type a question and see where the answer is ("Found in 3 places"), with the matching lines and the original.
- **Connections:** add a folder, a Gmail Takeout export, or ChatGPT and Claude history.
- **AI access:** switch vaults on or off per AI app, see what it asked for, copy the settings for Claude Desktop, revoke.

```sh
cd apps/desktop
npm install
npm run tauri dev        # run it
npm run tauri build      # Savant.app / .dmg (macOS), installer (Windows)
```

The app binary is also the MCP server (`Savant mcp --client <id>`). The settings it copies for
Claude Desktop point at the installed app, so you don't need the separate `savant` command.

## How it works

```
Imports (folder · Gmail mbox · ChatGPT · Claude)
        │  originals + extracted text + headers
        ▼
Drive on disk (~/Savant)            .savant/  settings · extracted text · sync state · activity log
        │
Access (per app: allow / deny folders, deny wins)
        │
Tools: ls · find · cat · grep · stat · get_original · get_permissions
        ├── `savant` command (you, or `--as <app>`)
        └── MCP server → Claude Desktop, Cursor, …
```

- **Paths are the security boundary.** Every path goes through `VPath::parse`, which rejects `..`,
  hidden names (so `.savant` is unreachable), backslashes and colons. Links are never followed.
- **Hidden means missing.** For an app, a folder it may not see returns "not found", exactly like
  a folder that doesn't exist, so it can't probe what you have.
- **Emails** become a folder each: `message.md` (headers such as `from:` and `date:`, then the body)
  plus the attachments. A plain `grep "^from: .*Sarah"` finds a sender. Files carry the date the
  email was sent, so `find --after` works.
- **No automatic summaries or embeddings.** The original is the source of truth. Meaning-based
  search can be added later, alongside grep rather than replacing it.

## Repository

```
crates/savant-core   drive, paths, permissions, imports, text extraction, tools, search, output formatting
crates/savant-mcp    MCP server (rmcp) exposing the tools to AI apps
crates/savant-sync   live Google sync: sign-in (PKCE + loopback), Gmail and Drive, keychain secrets
crates/savant-ask    answers: the Claude tool loop over the drive's tools, scoped to chosen vaults
crates/savant-lock   drive encryption (macOS encrypted sparse bundle, key in the keychain)
crates/savant-cli    the `savant` command
apps/desktop         the desktop app: React UI (src/) + Tauri shell (src-tauri/)
```

```sh
scripts/check.sh     # fmt + clippy (warnings are errors) + all tests (+ desktop app): run before every commit
```

CI runs the same checks on macOS and Windows. Tests never call Google or Anthropic; they run against
local fakes (wiremock).

**Releases:** the Release workflow (run it from the Actions tab, or push a `v*` tag) builds a
universal macOS `.dmg`, a Windows installer and the `savant` command for both. It signs and notarizes
automatically once these repository secrets are added:
- **macOS:** `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`
- **Windows:** `WINDOWS_CERTIFICATE`, `WINDOWS_CERTIFICATE_PASSWORD`

## Next

1. **Google verification (CASA)**, so more than 100 people can connect Gmail.
2. **Signing and auto-update:** Apple Developer and Windows certificates, plus the Tauri updater.
3. **Encryption on Windows:** today, BitLocker.
4. **More live connectors:** Microsoft 365, Slack, Notion, Dropbox.

### Where your drive lives

Settings → **Where your drive lives** offers **This Mac** (the default) or **Savant Cloud (preview)**.
Cloud keeps an AES-256-GCM encrypted copy with opaque object names, verifies each upload, and syncs
again every 15 minutes or with **Sync now**. Search still uses the local working copy. Today the provider
is a stand-in folder under the system application-data folder (`~/Library/Application Support/Savant/cloud-stand-in`
on macOS), not an online service or protection against losing this computer. Moving back keeps that copy
unless you choose to delete it. Save the recovery key when offered: it is shown once, kept in the system
keychain, and required to restore a cloud copy on another Mac. For the preview, copy the bucket folder
there yourself and choose **Restore cloud copy…**.

**Export…** saves files, chats, settings and import history to one encrypted `.savant` file. Choose a
passphrase and keep it safe: without it the export cannot be opened. **Import…** restores into an empty
folder, never over existing files, and rebuilds searchable text. Account sign-ins and encryption keys
are not exported; reconnect accounts on the new Mac. The restored copy starts on This Mac. To make it
your default drive, quit Savant and place the restored folder at `~/Savant` before reopening (keep your
previous drive separately). Linked folders and accounts read live remain references; their remote
contents are not included in the copy.
