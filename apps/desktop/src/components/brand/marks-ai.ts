/**
 * Marks for AI models and AI apps. Always drawn in the violet AI family so AI is visually distinct
 * from the person's data — even ChatGPT, Claude and Gemini, whose *exported conversations* use the
 * brand-colored ServiceIcon instead. Premium models reuse their service geometry, recolored.
 * Tuned for light surfaces: the main shape is the AI violet; lighter shades are accents only.
 */
import type { ClientId, ModelId } from "@/lib/types";
import {
  AI,
  LARGE,
  SMALL,
  fill,
  line,
  path,
  poly,
  rect,
  regularPolygon,
  roundedPolygon,
  sparklePath,
  type Mark,
} from "./mark-kit";
import { INFINITY_D, SPARKLE_D, knotShapes, starburstShapes } from "./marks-services";

/* ---------------------------------------------------------------------------
 * Models
 * ------------------------------------------------------------------------- */

/** A hexagonal "Q": the tail starts inside the ring, so it reads as a letter, not a magnifier. */
const qwen: Mark = {
  shapes: [path(roundedPolygon(regularPolygon(24, 23, 15, 6), 2.4), line(AI.base, 4.6)), path("M26.5 26.5 36.4 36.4", line(AI.deep, 4.6))],
};

const llama: Mark = {
  gradients: [
    {
      id: "loop",
      kind: "linear",
      x1: 5,
      y1: 0,
      x2: 43,
      y2: 0,
      stops: [
        { offset: 0, color: AI.pale },
        { offset: 1, color: AI.mid },
      ],
    },
  ],
  shapes: [path(INFINITY_D, line("grad:loop", 5))],
};

/** A pixel "M", one shade per row; small sizes close the gaps and use the strong shades so it stays an M. */
const MISTRAL_ROWS = ["X...X", "XX.XX", "X.X.X", "X...X", "X...X"];
const MISTRAL_SHADES = [AI.pale, AI.light, AI.base, AI.mid, AI.deep];
const MISTRAL_SMALL_SHADES = [AI.light, AI.base, AI.base, AI.mid, AI.deep];
const mistral: Mark = {
  shapes: MISTRAL_ROWS.flatMap((row, y) =>
    [...row].flatMap((cell, x) =>
      cell === "X"
        ? [
            rect(10.3 + x * 5.6, 10.3 + y * 5.6, 5.0, 5.0, 0.9, fill(MISTRAL_SHADES[y]!, { lod: LARGE })),
            rect(10 + x * 5.6, 10 + y * 5.6, 5.6, 5.6, 0.4, fill(MISTRAL_SMALL_SHADES[y]!, { lod: SMALL })),
          ]
        : [],
    ),
  ),
};

const gemma: Mark = {
  shapes: [
    path(poly([[16, 10.5], [32, 10.5], [40, 19], [24, 37.5], [8, 19]]), fill(AI.base, { stroke: AI.base, strokeWidth: 1.6, join: "round" })),
    path(poly([[16, 10.5], [32, 10.5], [40, 19], [8, 19]]), fill(AI.pale, { stroke: AI.pale, strokeWidth: 1.6, join: "round" })),
    path("M8 19H40M16 10.5 20 19 24 10.5 28 19 32 10.5M20 19 24 37.5 28 19", line(AI.deep, 1.5, { lod: LARGE })),
    path("M8.5 19H39.5", line(AI.deep, 2, { lod: SMALL })),
  ],
};

const claudeModel: Mark = { shapes: starburstShapes(AI.base) };

const gpt: Mark = { shapes: knotShapes(AI.base) };

const geminiModel: Mark = {
  gradients: [
    {
      id: "spark",
      kind: "linear",
      x1: 10,
      y1: 10,
      x2: 38,
      y2: 38,
      stops: [
        { offset: 0, color: AI.pale },
        { offset: 1, color: AI.mid },
      ],
    },
  ],
  shapes: [path(SPARKLE_D, fill("grad:spark"))],
};

export const MODEL_MARKS: Record<ModelId, Mark> = {
  qwen,
  llama,
  mistral,
  gemma,
  claude: claudeModel,
  gpt,
  gemini: geminiModel,
};

/* ---------------------------------------------------------------------------
 * AI apps (clients)
 * ------------------------------------------------------------------------- */

const cursor: Mark = {
  shapes: [path("M13.6 8V36.6L20.6 30.2 25.4 40.6 30.2 38.4 25.6 28.2H34.8Z", fill(AI.base, { stroke: AI.base, strokeWidth: 2.2, join: "round" }))],
};

/** A quill: a broad vane with its shaft and nib. */
const muse: Mark = {
  shapes: [
    path("M14.2 34.6C13.4 22.4 21.6 11.2 39 7.8 37 22.8 28.4 32.4 14.2 34.6Z", fill(AI.base)),
    path("M9.6 40.6 31.6 16.4", line(AI.deep, 2.4, { lod: LARGE })),
    path("M9.6 40.6 13.6 36.2", line(AI.light, 3)),
  ],
};

const travel: Mark = {
  shapes: [
    path(poly([[6.5, 22.8], [41, 8.8], [22.2, 28.6]]), fill(AI.light, { stroke: AI.light, strokeWidth: 1.4, join: "round" })),
    path(poly([[22.2, 28.6], [41, 8.8], [30, 38.8]]), fill(AI.base, { stroke: AI.base, strokeWidth: 1.4, join: "round" })),
    path(poly([[22.2, 28.6], [23, 37.4], [27.2, 33.2]]), fill(AI.deep, { stroke: AI.deep, strokeWidth: 1.4, join: "round" })),
  ],
};

const WINDOW = AI.shade;
const internal: Mark = {
  shapes: [
    rect(7.5, 14.5, 18.5, 26.5, 2.2, fill(AI.base)),
    rect(27.5, 24.5, 10, 16.5, 2, fill(AI.mid)),
    ...[19, 25, 31].flatMap((y) => [rect(11.2, y, 4.2, 3.4, 0.8, fill(WINDOW, { lod: LARGE })), rect(18.1, y, 4.2, 3.4, 0.8, fill(WINDOW, { lod: LARGE }))]),
    rect(14.6, 35.4, 4.4, 5.6, 0.8, fill(WINDOW, { lod: LARGE })),
    path(sparklePath(35, 12.5, 8, 0.2), fill(AI.light)),
  ],
};

export const CLIENT_MARKS: Record<string, Mark> = {
  chatgpt: gpt,
  claude: claudeModel,
  gemini: geminiModel,
  cursor,
  muse,
  travel,
  internal,
};

const monograms = new Map<string, Mark>();

/** Monogram for AI apps without a dedicated mark (memoized, so renders stay referentially stable). */
export function monogramMark(label: string): Mark {
  const letter = [...label.trim()].find((ch) => /\p{L}|\p{N}/u.test(ch))?.toUpperCase() ?? "?";
  let mark = monograms.get(letter);
  if (!mark) {
    mark = {
      shapes: [
        { kind: "text", x: 24, y: 25, text: letter, fontSize: 27, fontWeight: 600, fill: AI.base, lod: LARGE },
        { kind: "text", x: 24, y: 25, text: letter, fontSize: 34, fontWeight: 700, fill: AI.base, lod: SMALL },
      ],
    };
    monograms.set(letter, mark);
  }
  return mark;
}

/** The mark for an AI app id; unknown ids get a monogram of `name` (or the id). */
export function clientMark(client: ClientId, name?: string): Mark {
  return Object.hasOwn(CLIENT_MARKS, client) ? CLIENT_MARKS[client]! : monogramMark(name ?? client);
}
