# T9: Connect: one wizard, account menus, disconnect with a choice

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W6 and the rules), `apps/desktop/src/views/connections.tsx`
(today: a dialog per provider, OAuth, export imports, live vs full copy), `connect-telegram.tsx`,
`connect-linkedin.tsx`, the connection and sync commands in `main.rs`, `crates/savant-core/src/connectors.rs`.
The prototype for wording and layout (read only): `savant/src/components/app/shared/connect-flow.tsx`,
`manage-connect-*.tsx`, `connectors-grid.tsx`, `service-accounts.tsx`.

## What to build

1. **One wizard** for connecting anything, with a progress bar: Service → (Account, for sign-in services) →
   What comes in (the data choices each connector already supports) → Which vault (with "New vault…", using
   the vault dialog) → Connecting (live progress from the existing sync and import events) → Done ("21,040
   emails · 2.8 GB → Personal", Open in Drive, Connect another). Each provider's existing steps (OAuth, export
   file, Telegram code, LinkedIn) become wizard steps; keep every behaviour that works today.
2. **Account rows**: each connected account shows its vault, size, items, last sync and status, with a menu:
   Sync now, Pause sync / Resume, Move to vault… (moves its folder with `manage::move_into` and updates the
   connection's vault), Reconnect, Disconnect….
3. **Disconnect with a choice**: "Keep its data" (today's behaviour) or "Delete its data too" (moves the
   account's folder to the Trash through `manage::trash`, so syncs never bring it back), listing what goes.

## Files you own

Edit: `views/connections.tsx`, new `components/connect-*.tsx`, `connect-telegram.tsx`, `connect-linkedin.tsx`
(to fit the wizard), `apps/desktop/src-tauri/src/main.rs` (a `// Connections extras` section for pause,
resume, move-to-vault and delete-on-disconnect; handler names right after `            disconnect_account,`),
`crates/savant-sync/src/lib.rs` (pause/resume flags and moving a connection's vault only),
`apps/desktop/src/lib/api.ts` (new wrappers only). Not yours: `preview.tsx`, `drive.tsx`, storage, Ask.

## Done means

Tests for pause/resume, moving a connection's vault and delete-on-disconnect (nothing comes back on the
next sync). Lint and type checks pass. **Don't commit**; list tests needing local ports. Final report as
usual. Build notes as in the other tasks.
