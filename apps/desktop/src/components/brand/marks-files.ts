/**
 * File-type marks, drawn for light surfaces. Documents share one page silhouette (folded corner) and
 * differ by color and glyph; email, threads, chats and events get their own silhouettes so lists scan
 * at a glance. Imported AI chats are the person's data, so the chat bubble is data blue — never AI violet.
 */
import type { FileType } from "@/lib/types";
import { LARGE, SMALL, circle, fill, line, path, rect, type Lod, type Mark, type MarkShape } from "./mark-kit";

const WHITE = "#ffffff";

/** The main color of each file type — the single source for the marks below and for badges/accents. Every tone reads on white. */
export const FILE_TONE: Record<FileType, string> = {
  pdf: "#ef6352",
  doc: "#4a88f2",
  sheet: "#23a565",
  slides: "#f0ad32",
  email: "#8391a7",
  thread: "#64748b",
  chat: "#2563eb",
  note: "#64748b",
  event: "#ea5a4e",
  code: "#5d6c8c",
  image: "#16a08b",
  video: "#e5487b",
  audio: "#ec7a2a",
  archive: "#a3805a",
  text: "#8b95a7",
};

/** Edges for the light silhouettes (notes, events) so they hold their shape on white; heavier when small. */
const EDGE = "#b9c3d1";
const EDGE_SMALL = "#94a3b8";

/** Text-like glyph detail (letters) needs more room than other fine detail. */
const LETTERS: Lod = { min: 34 };
const NO_LETTERS: Lod = { max: 34 };

const PAGE_D = "M13 4.5H29.5L38.5 13.5V40A3.5 3.5 0 0 1 35 43.5H13A3.5 3.5 0 0 1 9.5 40V8A3.5 3.5 0 0 1 13 4.5Z";
const FOLD_D = "M29.5 4.5V11A2.5 2.5 0 0 0 32 13.5H38.5Z";

/** A colored page with a lighter folded corner, plus its glyph. */
function page(color: string, glyph: MarkShape[], foldOpacity = 0.42): Mark {
  return { shapes: [path(PAGE_D, fill(color)), path(FOLD_D, fill(WHITE, { opacity: foldOpacity })), ...glyph] };
}

/** Horizontal text lines from x=15; `ends` are the right ends per line. */
function lines(color: string, ys: number[], ends: number[], width: number, lod?: Lod): MarkShape[] {
  return ys.map((y, i) => path(`M15 ${y}H${ends[i] ?? 33}`, line(color, width, lod ? { lod } : {})));
}

const pdf = page(FILE_TONE.pdf, [
  path("M13.6 33.5V25.5H16.2A2 2 0 0 1 16.2 29.5H13.6", line(WHITE, 2.2, { lod: LETTERS })),
  path("M21.6 25.5V33.5H22.6A4 4 0 0 0 22.6 25.5Z", line(WHITE, 2.2, { lod: LETTERS })),
  path("M30 33.5V25.5H34.4M30 29.3H33.4", line(WHITE, 2.2, { lod: LETTERS })),
  path("M15 19.5H26", line(WHITE, 2.2, { lod: LETTERS, opacity: 0.7 })),
  ...lines(WHITE, [23, 29.5], [33, 28], 3.2, NO_LETTERS),
]);

const doc = page(FILE_TONE.doc, [...lines(WHITE, [21, 25.5, 30, 34.5], [33, 33, 33, 27], 2.3, LARGE), ...lines(WHITE, [22.5, 28.5, 34.5], [33, 33, 27], 3, SMALL)]);

const sheet = page(FILE_TONE.sheet, [
  rect(14.5, 20.5, 19, 15, 1.6, fill(WHITE)),
  path("M21.3 20.5V35.5M14.5 25.5H33.5M14.5 30.5H33.5", line(FILE_TONE.sheet, 1.8, { cap: "butt", lod: LARGE })),
  path("M21.6 20.5V35.5M14.5 28H33.5", line(FILE_TONE.sheet, 2.4, { cap: "butt", lod: SMALL })),
]);

const slides = page(FILE_TONE.slides, [rect(14.6, 21, 18.8, 12.4, 1.6, line(WHITE, 2.8)), path("M19.5 37.4H28.5", line(WHITE, 2.4, { lod: LARGE }))]);

const note: Mark = {
  shapes: [
    path(PAGE_D, { fill: "#f8fafc", stroke: EDGE, strokeWidth: 2, join: "round", lod: LARGE }),
    path(FOLD_D, { fill: "#e2e8f0", stroke: EDGE, strokeWidth: 2, join: "round", lod: LARGE }),
    path(PAGE_D, { fill: "#f1f5f9", stroke: EDGE_SMALL, strokeWidth: 3.2, join: "round", lod: SMALL }),
    path(FOLD_D, { fill: "#cbd5e1", stroke: EDGE_SMALL, strokeWidth: 3.2, join: "round", lod: SMALL }),
    path("M15 20H27", line("#1e293b", 3, { lod: LARGE })),
    ...lines(FILE_TONE.note, [25.5, 30, 34.5], [33, 33, 29], 2, LARGE),
    path("M15.5 21.5H27", line("#1e293b", 3.6, { lod: SMALL })),
    ...lines(FILE_TONE.note, [28, 34.5], [32.5, 28.5], 3.2, SMALL),
  ],
};

const text = page(FILE_TONE.text, [...lines(WHITE, [21, 25.5, 30, 34.5], [33, 30.5, 33, 26], 2.3, LARGE), ...lines(WHITE, [22.5, 28.5, 34.5], [33, 30, 26], 3, SMALL)]);

const code = page(FILE_TONE.code, [
  path("M20.2 23.4 15.6 28.5 20.2 33.6M27.8 23.4 32.4 28.5 27.8 33.6", line(WHITE, 2.7)),
  path("M25.3 22.2 22.7 34.8", line(WHITE, 2.2, { lod: LARGE })),
]);

const image = page(FILE_TONE.image, [
  circle(29.4, 21.4, 2.8, fill(WHITE)),
  path("M13.8 36.8 20.6 27.2 25 32.4 28.4 28.6 34.2 36.8Z", fill(WHITE, { stroke: WHITE, strokeWidth: 1.4, join: "round" })),
]);

const video = page(FILE_TONE.video, [path("M20.6 21.8V35.2L31.8 28.5Z", fill(WHITE, { stroke: WHITE, strokeWidth: 2, join: "round" }))]);

const AUDIO_BARS: [number, number][] = [
  [15.4, 3],
  [19.8, 6.6],
  [24.2, 9.2],
  [28.6, 5.2],
  [33, 7.4],
];
const audio = page(FILE_TONE.audio, [path(AUDIO_BARS.map(([x, h]) => `M${x} ${28.5 - h}V${28.5 + h}`).join(""), line(WHITE, 2.6))]);

const ZIP = "#fdf3e1";
const archive = page(FILE_TONE.archive, [
  ...[5.6, 8.4, 11.2, 14, 16.8, 19.6, 22.4].map((y, i) => rect(i % 2 ? 24 : 21.4, y, 2.6, 2.2, 0.5, fill(ZIP))),
  rect(20.4, 25, 7.2, 10.6, 2.2, fill(ZIP)),
  rect(22.6, 29.6, 2.8, 3.6, 0.9, fill(FILE_TONE.archive)),
]);

const email: Mark = {
  shapes: [
    rect(5, 10.5, 38, 27, 4, fill(FILE_TONE.email)),
    path("M7 13.6 24 26.4 41 13.6", line(WHITE, 2.6, { lod: LARGE })),
    path("M7.4 14 24 26.4 40.6 14", line(WHITE, 3.4, { lod: SMALL })),
  ],
};

const THREAD_BACK = "#cbd5e1";
const thread: Mark = {
  shapes: [
    rect(4.5, 7, 27, 20, 6.5, fill(THREAD_BACK)),
    path("M9.5 25 8.6 32.4 16.4 26.4Z", fill(THREAD_BACK, { stroke: THREAD_BACK, strokeWidth: 1.2, join: "round" })),
    rect(16.5, 19, 27, 20, 6.5, fill(FILE_TONE.thread)),
    path("M38.5 37 39.4 44.4 31.6 38.4Z", fill(FILE_TONE.thread, { stroke: FILE_TONE.thread, strokeWidth: 1.2, join: "round" })),
    circle(24.2, 29, 1.8, fill(WHITE, { lod: LARGE })),
    circle(30, 29, 1.8, fill(WHITE, { lod: LARGE })),
    circle(35.8, 29, 1.8, fill(WHITE, { lod: LARGE })),
  ],
};

const CHAT = FILE_TONE.chat;
const chat: Mark = {
  shapes: [
    rect(6, 8, 36, 27, 10, fill(CHAT)),
    path("M13.4 32.6 11.4 41.6 21.4 34.2Z", fill(CHAT, { stroke: CHAT, strokeWidth: 1.4, join: "round" })),
    circle(17, 21.5, 2.4, fill(WHITE)),
    circle(24, 21.5, 2.4, fill(WHITE)),
    circle(31, 21.5, 2.4, fill(WHITE)),
  ],
};

const EVENT = FILE_TONE.event;
const EVENT_DOT = "#94a3b8";
const event: Mark = {
  shapes: [
    rect(7, 9, 34, 33, 4.5, { fill: WHITE, stroke: EDGE, strokeWidth: 2, lod: LARGE }),
    rect(7, 9, 34, 33, 4.5, { fill: WHITE, stroke: EDGE_SMALL, strokeWidth: 3.2, lod: SMALL }),
    path("M7 13.5A4.5 4.5 0 0 1 11.5 9H36.5A4.5 4.5 0 0 1 41 13.5V17.5H7Z", fill(EVENT)),
    rect(15.2, 6, 3.4, 7, 1.7, fill("#64748b", { lod: LARGE })),
    rect(29.4, 6, 3.4, 7, 1.7, fill("#64748b", { lod: LARGE })),
    ...[15.5, 24, 32.5].flatMap((x) => [
      circle(x, 25.2, 2.3, fill(EVENT_DOT, { lod: LARGE })),
      circle(x, 33.4, 2.3, fill(x === 32.5 ? EVENT : EVENT_DOT, { lod: LARGE })),
    ]),
    // Small: one row of days, the event day in red.
    circle(17.5, 29.5, 3.6, fill("#64748b", { lod: SMALL })),
    circle(30.5, 29.5, 3.6, fill(EVENT, { lod: SMALL })),
  ],
};

export const FILE_MARKS: Record<FileType, Mark> = {
  pdf,
  doc,
  sheet,
  slides,
  email,
  thread,
  chat,
  note,
  event,
  code,
  image,
  video,
  audio,
  archive,
  text,
};
