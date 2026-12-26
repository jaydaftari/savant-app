# T11 (PRD M1): any S3-compatible bucket, and each file stored once

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W8 and the rules), the PRD
(summary: storage is pluggable, "This Mac only" is the
default and must keep working with no network at all, the person holds the key), and the code T1 built:
`crates/savant-core/src/location.rs` (`ObjectStore`, `StandIn`, `push`, `pull`, manifest, encryption),
`crates/savant-core/tests/location.rs`, the "Where your drive lives" commands in
`apps/desktop/src-tauri/src/main.rs` and `apps/desktop/src/components/drive-location.tsx`.

## What to build

1. **S3 provider** (new `crates/savant-sync/src/s3.rs`, `pub mod s3;` in its `lib.rs`): implements
   `savant_core::location::ObjectStore` against any S3-compatible service (IDrive e2, Backblaze B2, Cloudflare
   R2, Wasabi, AWS S3, MinIO): endpoint URL, region, bucket, path-style or virtual-host addressing, access key
   and secret. AWS Signature Version 4 signing written with `ring` (HMAC-SHA256) — no new dependencies; use
   `reqwest` blocking (already enabled in the workspace through savant-embed; add the feature to savant-sync if
   needed without new crates). PUT, GET, ListObjectsV2 (with continuation), DELETE; retries on 5xx and
   throttling; errors in plain words ("the bucket said the key is wrong"). Big objects: multipart upload above
   64 MB.
2. **Each file stored once** (in `location.rs`): object names become a keyed hash of the file's *contents*
   (HMAC with a key derived from the drive key, so the provider can't tell two users hold the same file), and
   the encrypted manifest maps paths to content ids. Copies and renames upload nothing new; deleting the last
   path that uses an object removes the object. Derive separate keys for naming and for encryption from the
   drive key (HKDF from `ring`), as the T1 review asked. Keep pulling a drive pushed in T1's format working (or
   migrate it on the next push).
3. **Settings** (`drive-location.tsx` and the storage commands in `main.rs`): under Cloud, a choice of "Savant
   Cloud (preview)" (the stand-in) or "Your own bucket" with fields (service preset list: IDrive e2, Backblaze
   B2, Cloudflare R2, Wasabi, AWS S3, Other; endpoint, region, bucket, access key, secret) and "Test
   connection" (writes, reads and deletes one small encrypted object). Secrets go to the keychain
   (`cloud:s3:<drive id>`), never the config file. Switching providers moves objects with a verified copy.
4. Config: `[storage] provider = "stand-in" | "s3"` plus endpoint, region, bucket, addressing (no secrets).

## Files you own

New: `crates/savant-sync/src/s3.rs`, `crates/savant-sync/tests/s3.rs`. Edit: `crates/savant-sync/src/lib.rs`
(module line), `crates/savant-sync/Cargo.toml` (features only), `crates/savant-core/src/location.rs`,
`crates/savant-core/tests/location.rs`, `crates/savant-core/src/config.rs` (storage settings),
`apps/desktop/src-tauri/src/main.rs` (the "Where your drive lives" section only),
`apps/desktop/src/components/drive-location.tsx`, `apps/desktop/src/lib/api.ts` (new wrappers only).

## Done means

Tests: SigV4 against AWS's published example request and signature; the S3 provider against a fake server
(wiremock) for put/get/list with continuation/delete, multipart, retry, and a wrong-key error; content
addressing (a copy adds no object; deleting the last path removes it; names reveal nothing); T1-format drives
still pull; "This Mac only" makes no network call. Lint and type checks pass. **Don't commit**; list tests
that need local ports. Final report as usual. Build notes as in the other tasks.
