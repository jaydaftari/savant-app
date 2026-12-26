# T13 (PRD M3 + M4 engine): face indexing, find_person, naming

Read first: `AGENTS.md`, `docs/ask-v2/PLAN.md` (W8, rules), the PRD,
`crates/savant-embed/src/lib.rs` (how EmbeddingGemma is
downloaded, verified and run with `ort`), `crates/savant-core/src/photos.rs` (photo index, `catch_up`,
`find_like`), `features.rs`, `modes.rs` and `access.rs` (`can_search_in`), `crates/savant-mcp/src/lib.rs`,
`crates/savant-ask/src/lib.rs` (tools).

Founder decisions: v1 finds people from an uploaded photo and lets the person name them (automatic
grouping later); any face in the person's own drive may be searched (no extra restriction), on the device,
logged in Activity; face features stay **opt-in** with one-click delete; results save as albums (T15).

## What to build

1. **Models** (new `crates/savant-embed/src/faces.rs`): YuNet (detect, MIT) and SFace (match, Apache-2.0)
   from OpenCV's Hugging Face mirrors, downloaded on first use into the same models folder, verified by
   SHA-256, run with `ort`:
   - `https://huggingface.co/opencv/face_detection_yunet/resolve/main/face_detection_yunet_2023mar.onnx`
     SHA-256 `8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4` (~233 KB)
   - `https://huggingface.co/opencv/face_recognition_sface/resolve/main/face_recognition_sface_2021dec.onnx`
     SHA-256 `0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79` (~38.7 MB)
   Detect faces with 5 landmarks, align each to SFace's 112×112 template (similarity transform), embed to
   128 floats, L2-normalise. Same person when cosine ≥ 0.363 (OpenCV's FaceRecognizerSF threshold);
   borderline 0.30–0.363. Behind a `FaceModel` trait so the model can be swapped and tests can use a fake.
2. **Face index** (new `crates/savant-core/src/faces.rs`): `faces.sqlite` beside `photos.sqlite`: per face
   the photo path and content id, box, landmarks, quality, embedding. Indexed when photos are indexed (one
   call next to the photo-search indexing in `ingest::index_text`) and by a `catch_up` like photos', newest
   first, resumable; only when the `face_search` feature is on (new entry in `features.rs`, default "off",
   with a plain about line). `delete_all` removes every face entry and the people list; turning the
   feature off stops indexing (entries kept until deleted). Moves/renames/trash keep it right (reuse the
   photos hooks pattern).
3. **find_person** (core): input image bytes → faces found (boxes, ids for choosing); with a chosen face (or
   the only one) → matching photos ranked by similarity, one entry per photo (best face), each marked
   `match` or `borderline`, respecting the caller's `Access` and storage modes (Excluded never matches).
   ≤ 1 s for 125k photos (brute-force dot products over a contiguous f32 array is fine; keep it in memory once
   loaded).
4. **People** (core): name a face or a set of confirmed faces ("Maya"); `people.json` maps names to reference
   face ids; `find_person_named(name)` searches with all references; rename, forget. "me" is just a name.
5. **Tools**: MCP tool `find_person` (args: `image` as base64 or a drive `path`, optional `face` index,
   optional `name` instead of an image; returns the faces when there are several, else matches with scores and
   borderline marks) and the same tool in Ask (read-only, no approval needed); both log to Activity. Short,
   plain tool descriptions.
6. **Desktop commands** (a `// People` section in `main.rs`; handler names right after `            chat_approve,`):
   `face_status` (on/off, indexed count, model ready), `set_face_search(on)` (turning on downloads models,
   then catch-up in the background with a `faces-progress` event), `delete_face_data`, `detect_faces(image
   base64)` → faces with boxes, `find_person(image base64, face?)` / `find_person_named(name)` → matches,
   `name_person(name, face_ids)`, `rename_person`, `forget_person`, `list_people`.

## Files you own

New: `crates/savant-embed/src/faces.rs`, `crates/savant-core/src/faces.rs`, tests in both crates. Edit:
`crates/savant-embed/src/lib.rs` and `crates/savant-core/src/lib.rs` (module lines), `features.rs` (one entry),
`ingest/mod.rs` (one call), `crates/savant-mcp/src/lib.rs` and `http.rs` (the tool), `crates/savant-ask/src/lib.rs`
(the tool definition and dispatch), `apps/desktop/src-tauri/src/main.rs` (your section), `apps/desktop/src/lib/api.ts`
(new wrappers only). Not yours: any screen (T14 builds them against the commands above), `photos.rs` and
`tools.rs` beyond reading (T12 is editing them).

## Done means

Tests with a fake `FaceModel`: index, find (match/borderline/no match), several faces → choose, Excluded never
matches, AI apps only see what they may read, naming, delete_all leaves nothing, feature off means no
indexing. One test with the real models that's skipped when they aren't downloaded. Lint and type checks pass.
**Don't commit**; list tests needing local ports or network. Final report as usual.
