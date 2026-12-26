import { strict as assert } from "node:assert";
import { test } from "node:test";
import { mockIPC, clearMocks } from "@tauri-apps/api/mocks";
import { acceptedMatches, faceChoice, faceProgressText, parsePersonResult, peopleApi, photoFromBytes, referenceFaces, scopedMatches, type Face, type PersonMatch } from "./people-api";

const faces: Face[] = [
  { id: "photo:0", face: 0, bbox: [0, 0, 100, 100] },
  { id: "photo:1", face: 1, bbox: [100, 0, 100, 100] },
];
const matches: PersonMatch[] = [
  { path: "/personal/photos/a.jpg", face_id: "a:0", score: 0.7, classification: "match" },
  { path: "/personal/photos/b.jpg", face_id: "b:0", score: 0.33, classification: "borderline" },
  { path: "/personal/photos/c.jpg", face_id: "c:0", score: 0.31, classification: "borderline" },
];

test("several faces wait for a choice and a single face is chosen automatically", () => {
  assert.equal(faceChoice([]), undefined);
  assert.equal(faceChoice(faces.slice(0, 1)), 0);
  assert.equal(faceChoice(faces), undefined);
  assert.equal(faceChoice(faces, 1), 1);
});
test("a stale or invalid face choice never selects a different person", () => {
  for (const choice of [-1, 2, 0.5, NaN]) assert.equal(faceChoice(faces, choice), undefined);
  assert.equal(faceChoice(faces.slice(0, 1), 1), undefined);
});
test("borderline photos are excluded until confirmed and rejection reverses confirmation", () => {
  assert.deepEqual(acceptedMatches(matches, {}), [matches[0]]);
  const yes = { [matches[1].path]: true };
  assert.deepEqual(acceptedMatches(matches, yes), matches.slice(0, 2));
  assert.deepEqual(acceptedMatches(matches, { ...yes, [matches[1].path]: false }), [matches[0]]);
});
test("names use the chosen indexed face and confirmed references without duplicates", () => {
  assert.deepEqual(referenceFaces("a:0", matches, { [matches[0].path]: true, [matches[1].path]: true, [matches[2].path]: false }), ["a:0", "b:0"]);
  assert.deepEqual(referenceFaces("external:0", matches, {}), []);
  assert.deepEqual(referenceFaces(undefined, matches, { [matches[1].path]: true }), ["b:0"]);
});
test("saved tool results preserve match classes and deduplicate photos", () => {
  assert.deepEqual(parsePersonResult(JSON.stringify({ faces: [], matches: [...matches, matches[0]] })), { matches });
  assert.deepEqual(parsePersonResult('{"matches":[]}'), { matches: [] });
  assert.equal(parsePersonResult("Found photos of Maya"), null);
});
test("malformed tool output cannot turn hidden paths or remote addresses into previews", () => {
  for (const path of ["https://example.com/photo.jpg", "/personal/../secret.jpg", "/personal/.savant/photo.jpg", "//photo.jpg", "/personal/a\\b.jpg"]) {
    assert.equal(parsePersonResult(JSON.stringify({ matches: [{ ...matches[0], path }] })), null);
  }
  assert.equal(parsePersonResult(JSON.stringify({ matches: [{ ...matches[0], classification: "maybe" }] })), null);
});
test("only raster photos can become attachment previews", () => {
  const photo = photoFromBytes("a.jpg", new Uint8Array([0xff, 0xd8, 0xff]));
  assert.equal(photo.url, `data:image/jpeg;base64,${photo.image}`);
  assert.throws(() => photoFromBytes("unsafe.svg", new TextEncoder().encode("<svg></svg>")), /JPEG, PNG or WebP/);
  assert.throws(() => photoFromBytes("empty.jpg", new Uint8Array()), /20 MB/);
});
test("owner search results are narrowed to chosen vaults and modes before previewing", async () => {
  Object.defineProperty(globalThis, "window", { configurable: true, value: { crypto: globalThis.crypto } });
  const calls: unknown[] = [];
  mockIPC((command, args) => {
    assert.equal(command, "modes_of"); calls.push(args);
    return { [matches[0].path]: "active", [matches[1].path]: "archive", [matches[2].path]: "excluded" };
  });
  try {
    const all = [...matches, { ...matches[0], path: "/work/photos/d.jpg" }];
    assert.deepEqual(await scopedMatches(all, ["personal"], false), [matches[0]]);
    assert.deepEqual(await scopedMatches(all, ["personal"], true), matches.slice(0, 2));
    const paths = { paths: matches.map((match) => match.path) };
    assert.deepEqual(calls, [paths, paths]);
  } finally { clearMocks(); }
});
test("face commands pass image choices and reference ids using camelCase arguments", async () => {
  Object.defineProperty(globalThis, "window", { configurable: true, value: { crypto: globalThis.crypto } });
  const calls: unknown[] = [];
  mockIPC((command, args) => { calls.push([command, args]); });
  try {
    await peopleApi.detect("photo-bytes"); await peopleApi.find("photo-bytes", 1);
    await peopleApi.name("Maya", ["a:0", "b:0"]); await peopleApi.rename("Maya", "May");
    await peopleApi.forget("May"); await peopleApi.setOn(false);
    assert.deepEqual(calls, [
      ["detect_faces", { image: "photo-bytes" }], ["find_person", { image: "photo-bytes", face: 1 }],
      ["name_person", { name: "Maya", faceIds: ["a:0", "b:0"] }], ["rename_person", { old: "Maya", new: "May" }],
      ["forget_person", { name: "May" }], ["set_face_search", { on: false }],
    ]);
  } finally { clearMocks(); }
});

test("terminal progress events do not require counts", () => {
  assert.equal(faceProgressText({ phase: "stopped" }), "Face indexing stopped.");
  assert.equal(faceProgressText({ phase: "error", error: "Could not download" }), "Could not download");
  assert.equal(faceProgressText({ phase: "done", completed: 0, total: 0 }), "Face indexing finished.");
  assert.equal(faceProgressText({ phase: "index", completed: 2, total: 10 }), "Indexing photos · 2 of 10");
});
