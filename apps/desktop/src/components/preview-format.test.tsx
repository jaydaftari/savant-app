import { strict as assert } from "node:assert";
import { test } from "node:test";
import { calendarEvents, delimitedRows, fileQuestionFromRoute, fileQuestionRoute, extractedSections, previewKind, validDestination } from "./preview-format";

test("CSV keeps quoted commas, quotes, embedded newlines and empty cells", () => {
  assert.deepEqual(delimitedRows('\uFEFFname,note,empty\r\n"Doe, Jane","First\n""second""",\r\n', ","), [
    ["name", "note", "empty"], ["Doe, Jane", 'First\n"second"', ""],
  ]);
  assert.equal(delimitedRows(Array.from({ length: 250 }, (_, i) => `${i},value`).join("\n"), ",").length, 200);
});
test("extracted sheets and slides preserve names, empty cells and speaker notes", () => {
  assert.deepEqual(extractedSections("[Sheet: Budget]\n\t120\n\n[Sheet: People]\nJane\tDoe\n", "sheet").map((s) => [s.name, s.text.trimEnd()]), [["Budget", "\t120"], ["People", "Jane\tDoe"]]);
  assert.deepEqual(extractedSections("[Slide 1]\nPlan\n[Notes]\nExplain it\n\n[Slide 2]\nNext", "slides").map((s) => [s.name, s.text.trim()]), [["Slide 1", "Plan\n[Notes]\nExplain it"], ["Slide 2", "Next"]]);
  assert.equal(extractedSections("[Slide]\nOne\n[Slide]\nTwo", "slides").length, 2);
});
test("calendar cards unfold text, retain time zones and skip alarm descriptions", () => {
  const events = calendarEvents("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:Planning\r\n meeting\r\nDTSTART;TZID=America/New_York:20261015T100000\r\nATTENDEE:mailto:a@example.com\r\nATTENDEE:mailto:b@example.com\r\nDESCRIPTION:Line one\\nLine two\\, yes\r\nBEGIN:VALARM\r\nDESCRIPTION:Alarm\r\nEND:VALARM\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261016\r\nEND:VEVENT\r\nEND:VCALENDAR");
  assert.equal(events.length, 2);
  assert.deepEqual(events[0].SUMMARY, ["Planningmeeting"]);
  assert.deepEqual(events[0].DESCRIPTION, ["Line one\nLine two, yes"]);
  assert.deepEqual(events[0].DTSTART, ["2026-10-15 10:00 (America/New_York)"]);
  assert.equal(events[0].ATTENDEE.length, 2);
  assert.deepEqual(events[1].DTSTART, ["2026-10-16 (all day)"]);
});
test("preview dispatch recognizes kinds regardless of filename case", () => {
  for (const [file, kind] of [["a.PDF", "pdf"], ["a.CSV", "sheet"], ["a.XLSX", "sheet"], ["a.pptx", "slides"], ["a.rs", "code"], ["a.ics", "calendar"], ["a.jpg", "image"], ["a.mp4", "video"], ["README", "text"]]) assert.equal(previewKind(file), kind);
});
test("destinations reject a selection and its descendants and same-folder moves", () => {
  const sources = ["/personal/folder", "/personal/file.txt"];
  assert.equal(validDestination("/personal/folder/child", sources, false), false);
  assert.equal(validDestination("/personal/folder", sources, true), false);
  assert.equal(validDestination("/personal", sources, false), false);
  assert.equal(validDestination("/personal", sources, true), true);
  assert.equal(validDestination("/work", sources, false), true);
  assert.equal(validDestination("/personal/folder-other", sources, false), true);
});

test("asking about a file carries an editable prefix and its exact path without sending", () => {
  const path = '/work/drive/a "quote".pdf';
  const route = fileQuestionRoute(path);
  const draft = fileQuestionFromRoute(route);
  assert.equal(route.name, "ask");
  assert.equal(route.initialQuestion, 'About a "quote".pdf: ');
  assert.equal(draft?.path, path);
  assert.equal(draft?.question.slice(0, draft.cursor), route.initialQuestion);
  assert.ok(draft?.question.includes(JSON.stringify(path)));
  assert.equal(fileQuestionFromRoute({ name: "ask" }), null);
});
