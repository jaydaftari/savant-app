# T18: three follow-ups

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (rules).

1. **Verify uploads by checksum, not by downloading them** (`crates/savant-core/src/location.rs`,
   `crates/savant-sync/src/s3.rs`): after a put, verify with what the provider returns (S3's ETag for
   single-part uploads, `x-amz-checksum-sha256` when supported, the stand-in's own hash) instead of a GET;
   multipart uploads verify per part. Keep a full-read check only for "Verify cloud copy" on demand. Tests with
   the fake S3 server that no GET happens during a normal push, and that a wrong checksum fails the move.
2. **Name the places searched while Ask works** (`views/ask.tsx`, `components/chat-message.tsx`): the
   progress line maps tool steps' paths to services for live searches too ("Searching Gmail, Notion and
   Slack…"), using the existing service names in `lib/display.ts`.
3. **Hint at archived matches** (`views/ask.tsx`, the quick search): when "Also search archive" is off and the
   quick search finds matches in archived items, show "N more matches in Archive: search there too" (the same
   pattern as the other-vault hint). Add `include_archive` to the quick search command if needed (in `main.rs`,
   the search command only).

Files: only those named above. Lint and type checks pass; tests for 1 and 3. **Don't commit.** Final report as usual.
