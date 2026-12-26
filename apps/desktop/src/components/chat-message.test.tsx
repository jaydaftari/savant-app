import { strict as assert } from "node:assert";
import { test } from "node:test";
import { searchProgressLine } from "./chat-message";
import { serviceNameForPath } from "@/lib/display";
import type { ToolStep } from "@/lib/chat-api";

const step = (path?: string | null): ToolStep => ({ id: path ?? "step", name: "grep", label: "Searched for “invoice”", path });

test("live progress names Gmail and connected services from step paths", () => {
  assert.equal(searchProgressLine([step("/personal/gmail/account")], false), "Searching Gmail…");
  assert.equal(searchProgressLine([step("/personal/gmail/account"), step("/work/notion/account"), step("/work/slack/team"), step("/work/gmail/account")], false), "Searching Gmail, Notion and Slack…");
  assert.equal(searchProgressLine([step("/personal/drive/account"), step("/work/gdrive/account")], false), "Searching Google Drive…");
});

test("progress falls back for older steps and switches to writing when text arrives", () => {
  assert.equal(searchProgressLine([], false), "Thinking…");
  assert.equal(searchProgressLine([step(null), step("/personal"), step("/")], false), "Searching your drive…");
  assert.equal(searchProgressLine([{ ...step(), name: "ls", label: "Opened /work/slack/team" }], false), "Searching Slack…");
  assert.equal(searchProgressLine([step("/work/notion")], true), "Writing the answer…");
});

test("service names do not infer services from vaults or invalid paths", () => {
  for (const path of [undefined, null, "", "/", "/personal", "/.savant/chats", "/personal/../slack", "/personal/slack\\secret"]) {
    assert.equal(serviceNameForPath(path), null);
  }
  assert.equal(serviceNameForPath("/personal/local/Documents"), "On this Mac");
});
