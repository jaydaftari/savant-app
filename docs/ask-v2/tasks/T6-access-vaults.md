# T6: AI access upgrades, and the vault dialog

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W6 and the rules), `apps/desktop/src/views/access.tsx`,
`components/vault-dialogs.tsx`, `crates/savant-core/src/access.rs`, `config.rs` (`ClientDef`, `VaultDef`),
`tools.rs` (`usage`), and in `main.rs` the AI apps and vault commands. The prototype for wording (read only):
`savant/src/components/app/shared/client-permissions.tsx`, `client-test-drive.tsx`,
`permission-matrix.tsx`, `vault-dialog.tsx`.

## Why

People should see and control exactly what each AI app gets, test it before trusting it, and undo a revoke.
Today: one switch per vault, revoke wipes the rules for good, notes and files are switched on only from the
command line, and there's no way to preview what an app would see.

## What to build

1. **"Can see N files · N hidden"** in each app's header (hidden = in the drive but outside its permissions
   or excluded from AI).
2. **"What would it see?" test drive**: type a question (or pick a preset like "fundraising", "bank
   statement", "contract"), and Savant runs the same search the app would get (`tools::grep` / `find` with
   that app's `Access`) and shows what it would be given and what's withheld and why (outside its
   permissions, excluded from AI, archived). Nothing is sent to any AI. Log it as your own activity.
3. **Notes and files switch** in the app: "Can save notes and files to <folder>" with a folder choice,
   the same as `savant client notes` (config `ClientDef.notes`).
4. **Restore after Revoke**: revoking keeps the previous rules in the config (e.g. `revoked_allow`), and the
   app shows "Restore access" to put them back.
5. **Vault dialog**: creating a vault asks for name, an icon (8 to choose from, as in the prototype), a
   one-line description and "Keep separate from everyday searches" (`isolated`); add `icon` and
   `description` to `VaultDef` without breaking existing configs; show icon and description where vaults
   appear (sidebar, Drive home), and allow editing them.
6. **Commands** in `main.rs` (a `// AI access extras` section; add the handler names right after the line
   `            remove_app,`): app summary with counts, `test_drive(app, query)`, `set_app_notes(app, folder?)`,
   `restore_app`, `update_vault(id, name, icon, description, isolated)`.

## Files you own

Edit: `views/access.tsx`, `components/vault-dialogs.tsx`, `components/shell.tsx` (vault icons only),
`views/drive.tsx` (Drive home vault cards only), `crates/savant-core/src/config.rs` (`ClientDef`,
`VaultDef` fields), `access.rs` (helpers only, no rule changes), `apps/desktop/src-tauri/src/main.rs` (your
section + handler names), `apps/desktop/src/lib/api.ts` (new wrappers only). New: tests in
`crates/savant-core/tests/`. Not yours: `activity.rs`, `views/activity.tsx`, `App.tsx` (another task),
`views/ask.tsx`, `components/chat-*`, `crates/savant-ask`.

## Done means

Tests: the test drive shows exactly what the app's `Access` allows and nothing excluded; revoke then restore
gives the same rules; old configs without the new fields load; notes switch sets `ClientDef.notes`. Lint and
type checks pass. **Don't commit**; list any test that needs local ports, Vision or disk images. Final
report as usual. Build notes as in the other tasks.
