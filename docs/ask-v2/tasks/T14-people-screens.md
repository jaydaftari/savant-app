# T14 (PRD M4 + M5 screens): attach a photo, pick the face, confirm matches, name people

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W8, rules), the PRD
(the find-person flow), `docs/ask-v2/tasks/T13-faces-engine.md`
(the commands you build against: `face_status`, `set_face_search`, `delete_face_data`, `detect_faces`,
`find_person`, `find_person_named`, `name_person`, `rename_person`, `forget_person`, `list_people`, event
`faces-progress`), and the chat screen (`views/ask.tsx`, `components/chat-*.tsx`, `lib/chat-api.ts`),
`views/settings.tsx`.

## What to build

1. **Settings → People** (new `components/people-card.tsx`, one line in `settings.tsx`): an opt-in switch
   with a plain explanation (what's stored, that it stays on this Mac or encrypted in your storage, that you
   can delete it), indexing progress, "Delete all face data" (asks first), and the list of named people
   (rename, forget).
2. **Attach a photo in Ask**: a paperclip and paste/drop in the composer for one image. When the question is
   about a person in it ("find every photo of her"), the screen calls `detect_faces`; with several faces it
   shows them and the person taps one; then `find_person`. If face search is off, offer to turn it on.
3. **Results**: a grid of previews (use the preview thumbnails when available, else the image) with the
   count; borderline matches in their own row "Is this her?" with ✓ / ✕ per photo; "Name this person…"
   (`name_person` with the chosen face and confirmed matches); "Save to my drive" (album, T15; until then,
   disable with a hint) and "Download originals" in cloud mode.
4. **By name**: in the chat, "photos of Maya" works through the chat engine already (the tool exists in
   Ask); make the results render as the same grid when an answer's tool step was `find_person`.

## Files you own

New: `components/people-card.tsx`, `components/chat-attach.tsx`, `components/people-results.tsx`,
`lib/people-api.ts` (typed wrappers for T13's commands, kept in sync with their names). Edit: `views/ask.tsx`,
`components/chat-composer.tsx`, `components/chat-message.tsx` (render results), `views/settings.tsx` (one line).
Not yours: Rust code (T13), storage screens.

## Done means

Type checks and the UI build pass; small tests for the face-choice and confirmation state. Commands are called
exactly by T13's names and arguments (camelCase in TypeScript). **Don't commit.** Final report as usual.
