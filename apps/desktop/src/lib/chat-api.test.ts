import { strict as assert } from "node:assert";
import { afterEach, beforeEach, test } from "node:test";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { api, type SearchResult } from "./api";
import { applyChatEvent, emptyReply, quickMatches, quickSearch, searchWithModes } from "./chat-api";

const active = "/personal/gmail/account/current.txt";
const archive = "/personal/gmail/account/old.txt";
const excluded = "/personal/gmail/account/secret.txt";
const unknown = "/personal/gmail/account/unknown.txt";
const result = (paths: string[]): SearchResult => ({ terms: ["invoice"], stems: ["invoice"], files_searched: 100,
  hits: paths.map((path) => ({ path, terms_found: ["invoice"], lines: [{ path, line: 1, text: path === archive ? "archived invoice" : "invoice" }] })) });
const modes = { [active]: "active", [archive]: "archive", [excluded]: "excluded" } as const;

beforeEach(() => Object.defineProperty(globalThis, "window", { value: {}, configurable: true }));
afterEach(() => { clearMocks(); Reflect.deleteProperty(globalThis, "window"); });

test("the search wrapper sends the archive choice and vault scope to Rust", async () => {
  const calls: unknown[] = [];
  mockIPC((command, args) => { assert.equal(command, "search_drive"); calls.push(args); return result([]); });
  await api.search("invoice", ["personal"]);
  await api.search("invoice", ["work"], true);
  assert.deepEqual(calls, [
    { query: "invoice", vaults: ["personal"], includeArchive: false },
    { query: "invoice", vaults: ["work"], includeArchive: true },
  ]);
});

test("archive snippets stay out of ordinary results", () => {
  const found = result([active, archive, archive, excluded, unknown]);
  const off = quickMatches(found, modes, false);
  assert.deepEqual(off.hits.map((hit) => hit.path), [active]);
  assert(!JSON.stringify(off).includes("archived invoice"));
  const on = quickMatches(found, modes, true);
  assert.deepEqual(on.hits.map((hit) => hit.path), [active, archive]);
  assert.equal(found.hits.length, 5, "the original search result is not changed");
});

test("a quick search runs once, in the chosen vaults only", async () => {
  const calls: unknown[] = [];
  mockIPC((command, args) => {
    if (command === "search_drive") {
      calls.push(args);
      return result([active, archive]);
    }
    assert.equal(command, "modes_of");
    return modes;
  });
  const found = await quickSearch("invoice", ["personal"], false);
  assert.deepEqual(found.result.hits.map((hit) => hit.path), [active]);
  assert.deepEqual(calls, [{ query: "invoice", vaults: ["personal"], includeArchive: false }]);
});

test("an empty vault selection never becomes an unrestricted search", async () => {
  mockIPC(() => assert.fail("must not invoke Rust"));
  await assert.rejects(searchWithModes("invoice", [], true), /Choose at least one vault/);
});

test("streamed steps retain their path as the reply is updated", () => {
  const reply = emptyReply({ chatId: "chat", replyId: "reply" });
  const tool = { id: "tool", name: "grep", label: "Searched for “invoice”", path: "/work/notion/account" };
  const updated = applyChatEvent(reply, { chatId: "chat", replyId: "reply", kind: "step", tool });
  assert.deepEqual(updated.steps, [tool]);
});
