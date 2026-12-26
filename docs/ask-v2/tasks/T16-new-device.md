# T16 (PRD M6): a new Mac in minutes: pairing words or recovery key, then two-device sync

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W8, rules), the PRD (R10 and R2), `crates/savant-core/src/location.rs`
(push, pull, manifest, content ids, keys), `standins.rs` (stand-ins), `crates/savant-sync/src/s3.rs`, the "Where
your drive lives" commands in `main.rs`, `components/drive-location.tsx`, and the app's welcome / create-drive flow.

PM change from the PRD: Mac-to-Mac uses **pairing words** instead of a QR code (a laptop can't easily scan a
screen; QR comes with the phone app later).

## What to build

1. **Add another device** (on a Mac whose drive is in the cloud): shows a one-time pairing code of 8 short
   words or 32 grouped hex characters (at least 100 bits), valid for 15 minutes. The drive key is wrapped with
   a key derived from the code (PBKDF2-HMAC-SHA256, 600k rounds, random salt; AES-256-GCM) and put in the bucket
   at a fixed, drive-specific name; it's deleted when used or expired. The key never leaves in readable form and
   no Savant server is involved.
2. **Set up this Mac from the cloud** (welcome screen and Settings): choose the storage (Savant Cloud preview /
   your own bucket with the same fields as T11), then type the pairing code or the recovery key. Savant
   restores the key to the keychain and pulls **stand-ins only** (folders, all text, photo and face entries,
   previews, chats, settings), not originals, so a 500 GB drive is usable after a few GB. Progress shown.
3. **Two devices, one drive**: each Mac pushes its changes (as today) and pulls the other's (new: compare the
   remote manifest with the last one seen; apply adds, changes, moves, deletes; new originals arrive as
   stand-ins). If both changed the same file since the last sync, the later change wins and the other is kept
   as "<name> (conflict from <device>)". Pull runs in the existing 15-minute loop and on "Sync now". The device
   name shows in Activity.

## Files you own

Edit: `crates/savant-core/src/location.rs`, new `crates/savant-core/src/pairing.rs` (+ module line), tests in
`crates/savant-core/tests/`, `apps/desktop/src-tauri/src/main.rs` (the "Where your drive lives" section and the
welcome/create-drive commands only), `components/drive-location.tsx`, the welcome screen component (find it from
`App.tsx`), `apps/desktop/src/lib/api.ts` (new wrappers only). Not yours: albums (T15), faces (T13), `tools.rs`.

## Done means

Tests: pairing code round trip (wrong code fails, expired code fails, used code is gone); a new drive pulled from
the bucket has every folder, text and preview but no originals, and opens an original on demand; two drives
editing different files converge; editing the same file on both keeps a conflict copy; deletes and moves
propagate. Lint and type checks pass. **Don't commit**; list tests needing local ports. Final report as usual.
