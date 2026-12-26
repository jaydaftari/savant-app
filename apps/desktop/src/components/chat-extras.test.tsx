import { strict as assert } from "node:assert";
import { test } from "node:test";
import { originalSources, progressLine, savedSteps, stepDetail } from "./chat-extras";
import type { Message, ToolStep } from "@/lib/chat-api";

const step = (path?: string): ToolStep => ({ id: "1", name: "grep", label: "Searched for “invoice”", path });
test("progress names only the places in tool steps and switches when text starts", () => {
  assert.equal(progressLine([], false), "Thinking…");
  assert.equal(progressLine([step("/personal")], false), "Searching your drive…");
  assert.equal(progressLine([step("/personal/gmail/account"), step("/work/gmail/account")], false), "Searching Gmail…");
  assert.equal(progressLine([step("/personal/gmail/account"), step("/personal/drive/account"), step("/work/slack/account"), step("/work/github/account")], false), "Searching Gmail, Google Drive and 2 more…");
  assert.equal(progressLine([{ ...step(), name: "ls", label: "Opened /personal/gmail" }], false), "Searching Gmail…");
  assert.equal(progressLine([step()], true), "Writing the answer…");
});
test("search details use real counts and preserve partial search warnings", () => {
  assert.equal(stepDetail({ ...step(), output: "\n12 matches in 4 files (searched 20)." }), "Searched for “invoice”: 12 matches in 4 files");
  assert.match(stepDetail({ ...step(), output: "\n12 matches in 4 files (searched 20). Stopped early; there may be more" }), /at least 12 matches in 4 files.*stopped early/);
  assert.match(stepDetail({ ...step(), output: "4 files match (12 lines; searched 20)." }), /12 matches in 4 files/);
  assert.match(stepDetail({ ...step(), output: "No matches (searched 2 files)." }), /no matches/);
  assert.match(stepDetail({ ...step(), error: true, output: "12 matches in 4 files (searched 20)." }), /could not complete/);
});
test("find and tally details report what the tool returned", () => {
  assert.equal(stepDetail({ ...step(), name: "find", label: "Looked for invoices", output: "/personal/drive/a.pdf  (42 B)\n… more results not shown" }), "Looked for invoices: at least 1 item (more not shown)");
  assert.equal(stepDetail({ ...step(), name: "find", output: "Nothing found." }), "Searched for “invoice”: 0 items");
  assert.equal(stepDetail({ ...step(), name: "tally", label: "Counted", output: "12 files counted in /personal (20 files looked at)\nrest" }), "Counted: 12 files counted in /personal (20 files looked at)");
});
test("original cards use cited documents for file requests only", () => {
  const sources = ["/personal/drive/contract.pdf", "/personal/photos/cat.jpg", "/personal/gmail/a/message.md", "/personal/drive/contract.pdf"];
  assert.deepEqual(originalSources("Show me the contract", sources), sources.slice(0, 2));
  assert.deepEqual(originalSources("Summarize what we agreed", sources), []);
  assert.deepEqual(originalSources("Find the contract", []), []);
});
test("saved tool steps recover paths and counts after reopening a conversation", () => {
  const message: Message = { id: "a", parent: "q", role: "assistant", at: "", parts: [{ type: "tool", ...step(), args: { path: "/work/drive" }, output: "No matches (searched 1 file)." }] };
  assert.equal(savedSteps(message)[0].path, "/work/drive");
  assert.match(stepDetail(savedSteps(message)[0]), /no matches/);
});
