/**
 * Marks for data sources — services and providers. Original, simplified evocations built from plain
 * geometry in brand-adjacent colors (never official logo paths). They sit on the white data tile or
 * bare on the light UI, so marks that are white in their brand (GitHub, ChatGPT, Notion) are drawn
 * dark-on-white here.
 */
import type { ProviderId, ServiceId } from "@/lib/types";
import {
  LARGE,
  SMALL,
  arcPath,
  circle,
  ellipse,
  fill,
  infinityPath,
  line,
  path,
  polar,
  poly,
  rect,
  regularPolygon,
  roundedPolygon,
  seg,
  sparklePath,
  type Mark,
  type MarkShape,
} from "./mark-kit";

/* ---------------------------------------------------------------------------
 * Colors (brand-adjacent, tuned for white tiles and light surfaces)
 * ------------------------------------------------------------------------- */

const G = { blue: "#4285f4", red: "#ea4335", yellow: "#fbbc04", green: "#34a853" } as const;
const WHITE = "#ffffff";
/** Near-black for marks that are black-on-white in their own brand. */
const INK = "#1f2328";

/** Dominant brand-adjacent color per service — the source for the marks below, and for streams and particles. */
export const SERVICE_TONE: Record<ServiceId, string> = {
  gmail: G.red,
  gdrive: G.yellow,
  gcal: "#3f80ef",
  youtube: "#ff3b30",
  gemini: "#6d84f6",
  outlook: "#1170cf",
  onedrive: "#2a8ee8",
  teams: "#4a5bd4",
  slack: "#36c0ee",
  notion: "#37352f",
  github: INK,
  chatgpt: "#0d0d0d",
  claude: "#d97757",
  spotify: "#1fcf62",
  reddit: "#ff5417",
  dropbox: "#2f7bf6",
  facebook: "#1d74ea",
  instagram: "#ee2f6c",
  browser: "#4a80ef",
  uploads: "#64748b",
  salesforce: "#1ba0e1",
};

const T = SERVICE_TONE;

/* ---------------------------------------------------------------------------
 * Shared geometry — reused by the AI marks (recolored violet) in marks-ai.ts
 * ------------------------------------------------------------------------- */

/** Six tilted loops interlaced around a hexagonal opening (ChatGPT / GPT). */
export function knotShapes(color: string): MarkShape[] {
  return [0, 60, 120, 180, 240, 300].map((deg) =>
    ellipse(24, 14.5, 5.6, 10, { ...line(color, 3.2), transform: `rotate(${deg} 24 24) rotate(28 24 14.5)` }),
  );
}

/** Rays radiating from a solid core (Claude). Fewer, heavier rays at small sizes. */
export function starburstShapes(color: string): MarkShape[] {
  const ray = (deg: number, outer: number) => seg(24, 24, ...polar(24, 24, outer, deg));
  const large = [19.5, 15.5, 18, 16, 19.5, 15, 18.5, 16, 19, 15.5, 18, 16.5].map((r, i) => path(ray(i * 30 + 4, r), line(color, 3.5, { lod: LARGE })));
  const small = [19, 16.5, 19, 16.5, 19, 16.5, 19, 16.5].map((r, i) => path(ray(i * 45 + 8, r), line(color, 4.8, { lod: SMALL })));
  return [...large, ...small, circle(24, 24, 5.2, fill(color))];
}

/** The four-point sparkle (Gemini). */
export const SPARKLE_D = sparklePath(24, 24, 20, 0.22);

/** The ∞ loop (Meta / Llama). */
export const INFINITY_D = infinityPath(24, 24, 18.5, 10.5);

/* ---------------------------------------------------------------------------
 * Services
 * ------------------------------------------------------------------------- */

const gmail: Mark = {
  shapes: [
    // Envelope sides…
    path("M5 15.5V34a3 3 0 0 0 3 3h5V15.5Z", fill(G.blue)),
    path("M35 15.5V37h5a3 3 0 0 0 3-3V15.5Z", fill(G.green)),
    // …and the folded "M" across the top.
    path("M9 15.5 24 27 39 15.5", line(G.red, 8)),
    path("M35.98 18.31 39 15.5", line(G.yellow, 8)),
  ],
};

const DRIVE_T: [number, number] = [24, 10.2];
const DRIVE_L: [number, number] = [8, 37.9];
const DRIVE_R: [number, number] = [40, 37.9];
const gdrive: Mark = {
  shapes: [
    path(seg(...DRIVE_L, ...DRIVE_R), line(G.blue, 8)),
    path(seg(...DRIVE_T, ...DRIVE_L), line(G.green, 8)),
    path(seg(...DRIVE_T, ...DRIVE_R), line(G.yellow, 8)),
    // The blue band owns the bottom-right corner, completing the rotation.
    path(seg(DRIVE_R[0] - 2, DRIVE_R[1], ...DRIVE_R), line(G.blue, 8)),
  ],
};

const gcal: Mark = {
  shapes: [
    rect(7, 9, 34, 33, 5, { fill: WHITE, stroke: "#c3ccd9", strokeWidth: 2 }),
    path("M7 14a5 5 0 0 1 5-5h24a5 5 0 0 1 5 5v4.5H7Z", fill(T.gcal)),
    rect(15.2, 6, 3.4, 7, 1.7, fill("#8e9bb0", { lod: LARGE })),
    rect(29.4, 6, 3.4, 7, 1.7, fill("#8e9bb0", { lod: LARGE })),
    // "31"
    path(`M16.6 23H24.2L20.4 28.4${arcAround(20.4, 32.6, 4.2, 0, 235)}`, line("#2a6ad8", 3.3, { lod: LARGE })),
    path("M28.6 25.6 32 23v14", line("#2a6ad8", 3.3, { lod: LARGE })),
    path(`M16.4 23H24.4L20.4 28.2${arcAround(20.4, 32.6, 4.4, 0, 235)}`, line("#2a6ad8", 4.2, { lod: SMALL })),
    path("M28.4 25.8 32 23v14", line("#2a6ad8", 4.2, { lod: SMALL })),
  ],
};

/** Continues a path with a clockwise arc from `from`° to `to`° (the bowl of the "3"). */
function arcAround(cx: number, cy: number, r: number, from: number, to: number): string {
  const d = arcPath(cx, cy, r, from, to);
  return d.slice(d.indexOf("A"));
}

const youtube: Mark = {
  shapes: [rect(4, 10.5, 40, 27, 8.5, fill(T.youtube)), path("M20.6 17.8v12.4L31.4 24Z", fill(WHITE, { stroke: WHITE, strokeWidth: 1.6, join: "round" }))],
};

const gemini: Mark = {
  gradients: [
    {
      id: "gem",
      kind: "linear",
      x1: 10,
      y1: 12,
      x2: 38,
      y2: 38,
      stops: [
        { offset: 0, color: "#4b90ff" },
        { offset: 0.55, color: T.gemini },
        { offset: 1, color: "#a07ef3" },
      ],
    },
  ],
  shapes: [path(SPARKLE_D, fill("grad:gem"))],
};

const outlook: Mark = {
  shapes: [
    rect(17, 12.5, 27, 23, 3.5, fill("#3fa2f2")),
    path("M18 14.5 30.5 24.2 43 14.5", line("#1667c4", 2, { lod: LARGE })),
    rect(4, 9.5, 27, 29, 5, fill(T.outlook)),
    ellipse(17.5, 24, 6, 7.3, line(WHITE, 3.7)),
  ],
};

const onedrive: Mark = {
  gradients: [
    {
      id: "od",
      kind: "linear",
      x1: 0,
      y1: 11,
      x2: 0,
      y2: 37,
      stops: [
        { offset: 0, color: "#3aa7f5" },
        { offset: 1, color: "#0f5fd2" },
      ],
    },
  ],
  shapes: [
    circle(12.6, 29.4, 7.4, fill("grad:od")),
    circle(23.6, 21.6, 11.2, fill("grad:od")),
    circle(35, 28.6, 8.2, fill("grad:od")),
    rect(12.6, 25, 22.4, 11.8, 0, fill("grad:od")),
  ],
};

const teams: Mark = {
  shapes: [
    circle(36.4, 14.6, 4.6, fill("#8796f2")),
    rect(27.6, 21, 16.4, 15, 5.5, fill("#8796f2")),
    rect(4, 10, 28, 28, 5, fill(T.teams)),
    rect(10.4, 15.6, 15.2, 4.4, 0.8, fill(WHITE)),
    rect(15.8, 15.6, 4.4, 16.6, 0.8, fill(WHITE)),
  ],
};

/** Four bars in a pinwheel: each runs in from the edge and stops short of the next one. */
const slack: Mark = {
  shapes: [
    path("M7 18.5H20", line(T.slack, 8)),
    path("M29.5 7V20", line("#2eb67d", 8)),
    path("M41 29.5H28", line("#ecb22e", 8)),
    path("M18.5 41V28", line("#e3245f", 8)),
  ],
};

const notion: Mark = {
  shapes: [
    rect(8, 8, 32, 32, 7, { fill: WHITE, stroke: "#191919", strokeWidth: 3.2, lod: LARGE }),
    rect(8, 8, 32, 32, 7, { fill: WHITE, stroke: "#191919", strokeWidth: 4.2, lod: SMALL }),
    path("M16 33V15H21L27.5 25.64V15H32V33H27L20.5 22.36V33Z", fill("#191919")),
  ],
};

const OCTAGON = roundedPolygon(regularPolygon(24, 24, 20.2, 8, 22.5), 3.4);
const github: Mark = {
  shapes: [
    path(OCTAGON, fill(T.github)),
    path("M19.5 15.5V32.5", line(WHITE, 3)),
    path("M29 18V21.4Q29 27.2 23.4 27.8L19.5 28.6", line(WHITE, 3)),
    // Commits: rings when there is room, solid dots when small.
    circle(19.5, 14.6, 3.1, { fill: T.github, stroke: WHITE, strokeWidth: 2.7, lod: LARGE }),
    circle(19.5, 33.4, 3.1, { fill: T.github, stroke: WHITE, strokeWidth: 2.7, lod: LARGE }),
    circle(29, 17.2, 3.1, { fill: T.github, stroke: WHITE, strokeWidth: 2.7, lod: LARGE }),
    circle(19.5, 14.6, 3.6, fill(WHITE, { lod: SMALL })),
    circle(19.5, 33.4, 3.6, fill(WHITE, { lod: SMALL })),
    circle(29, 17.2, 3.6, fill(WHITE, { lod: SMALL })),
  ],
};

const chatgpt: Mark = { shapes: knotShapes(T.chatgpt) };

const claude: Mark = { shapes: starburstShapes(T.claude) };

const spotify: Mark = {
  shapes: [
    circle(24, 24, 20, fill(T.spotify)),
    path("M12.6 18.8Q24 14.4 35.6 20.4", line("#0c1f12", 3.8, { lod: LARGE })),
    path("M14 25.2Q24 21.8 33.6 26.6", line("#0c1f12", 3.2, { lod: LARGE })),
    path("M15.6 31.4Q24 28.6 31.6 32.6", line("#0c1f12", 2.6, { lod: LARGE })),
    path("M12.4 18.6Q24 14 35.8 20.2", line("#0c1f12", 4.6, { lod: SMALL })),
    path("M14 25.6Q24 22 33.8 27", line("#0c1f12", 4, { lod: SMALL })),
    path("M15.8 32.4Q24 29.4 31.8 33.4", line("#0c1f12", 3.4, { lod: SMALL })),
  ],
};

const REDDIT = T.reddit;
const reddit: Mark = {
  shapes: [
    circle(24, 24, 20, fill(REDDIT)),
    path("M24 20.6 26.1 12.9 31 14", line(WHITE, 1.9, { lod: LARGE })),
    path("M24 20.6 26.1 12.9 31 14", line(WHITE, 2.6, { lod: SMALL })),
    circle(32.6, 13.9, 2.7, fill(WHITE)),
    circle(13.5, 22.6, 3.1, fill(WHITE)),
    circle(34.5, 22.6, 3.1, fill(WHITE)),
    ellipse(24, 27.8, 11.2, 7.6, fill(WHITE)),
    circle(19.7, 26.8, 2.1, fill(REDDIT)),
    circle(28.3, 26.8, 2.1, fill(REDDIT)),
    path("M19.8 31.2Q24 33.8 28.2 31.2", line(REDDIT, 1.5, { lod: LARGE })),
  ],
};

const dropbox: Mark = {
  shapes: [
    // Open flaps behind the rim, the dark inside, then the two front faces.
    path(poly([[9, 22.5], [24, 15], [19, 7.5], [4, 15]]), fill("#79acff")),
    path(poly([[24, 15], [39, 22.5], [44, 15], [29, 7.5]]), fill("#5d97ff")),
    path(poly([[9, 22.5], [24, 15], [39, 22.5], [24, 30]]), fill("#0a3d9c")),
    path(poly([[9, 22.5], [24, 30], [24, 41], [9, 33.5]]), fill(T.dropbox)),
    path(poly([[24, 30], [39, 22.5], [39, 33.5], [24, 41]]), fill("#145fe0")),
  ],
};

const facebook: Mark = {
  shapes: [
    circle(24, 24, 20, fill(T.facebook)),
    path(`M22 43.9V20.6A7 7 0 0 1 29 13.6H32.6V18.6H30A3 3 0 0 0 27 21.6V43.77A20 20 0 0 1 22 43.9Z`, fill(WHITE)),
    rect(18, 24, 13.6, 4.6, 0, fill(WHITE)),
  ],
};

const instagram: Mark = {
  gradients: [
    {
      id: "ig",
      kind: "radial",
      cx: 12,
      cy: 44,
      r: 48,
      stops: [
        { offset: 0, color: "#ffd66b" },
        { offset: 0.24, color: "#fd8a33" },
        { offset: 0.5, color: T.instagram },
        { offset: 0.78, color: "#b2309f" },
        { offset: 1, color: "#6a46d1" },
      ],
    },
  ],
  shapes: [
    rect(6, 6, 36, 36, 10.5, fill("grad:ig")),
    rect(13.4, 13.4, 21.2, 21.2, 6.4, line(WHITE, 3.1)),
    circle(24, 24, 5.1, line(WHITE, 3.1)),
    circle(29.9, 18.1, 1.75, fill(WHITE)),
  ],
};

const browser: Mark = {
  gradients: [
    {
      id: "globe",
      kind: "linear",
      x1: 0,
      y1: 5,
      x2: 0,
      y2: 43,
      stops: [
        { offset: 0, color: "#5b93f8" },
        { offset: 1, color: "#2c5fd6" },
      ],
    },
  ],
  shapes: [
    circle(24, 24, 19.5, fill("grad:globe")),
    ellipse(24, 24, 8.2, 18.4, line("#e9f1ff", 2.4)),
    path("M5.8 24H42.2", line("#e9f1ff", 2.4)),
    path("M8.6 15.4H39.4", line("#e9f1ff", 2, { lod: LARGE })),
    path("M8.6 32.6H39.4", line("#e9f1ff", 2, { lod: LARGE })),
  ],
};

const uploads: Mark = {
  shapes: [
    path("M5 14a3.5 3.5 0 0 1 3.5-3.5h9.2a3 3 0 0 1 2.3 1.1l2.6 3.1h16.9a3.5 3.5 0 0 1 3.5 3.5V21H5Z", fill("#94a3b8")),
    rect(5, 17.5, 38, 21.5, 3.5, fill(T.uploads)),
    path("M24 34.5V24.6", line(WHITE, 3.3)),
    path("M19.4 28.6 24 24 28.6 28.6", line(WHITE, 3.3)),
  ],
};

const salesforce: Mark = {
  shapes: [
    circle(12.6, 26.2, 6.9, fill(T.salesforce)),
    circle(20.8, 19, 8.4, fill(T.salesforce)),
    circle(30.4, 18.2, 7.6, fill(T.salesforce)),
    circle(36.6, 26.2, 7, fill(T.salesforce)),
    circle(28.4, 30.8, 6.6, fill(T.salesforce)),
    circle(18.6, 31, 6.4, fill(T.salesforce)),
  ],
};

export const SERVICE_MARKS: Record<ServiceId, Mark> = {
  gmail,
  gdrive,
  gcal,
  youtube,
  gemini,
  outlook,
  onedrive,
  teams,
  slack,
  notion,
  github,
  chatgpt,
  claude,
  spotify,
  reddit,
  dropbox,
  facebook,
  instagram,
  browser,
  uploads,
  salesforce,
};

/* ---------------------------------------------------------------------------
 * Providers — company marks where the provider spans several services
 * ------------------------------------------------------------------------- */

const GOOGLE_R = 14.2;
const google: Mark = {
  shapes: [
    path(arcPath(24, 24, GOOGLE_R, 121, 236), line(G.green, 7.4, { cap: "butt" })),
    path(arcPath(24, 24, GOOGLE_R, 234, 302), line(G.yellow, 7.4, { cap: "butt" })),
    path(arcPath(24, 24, GOOGLE_R, 300, 404), line(G.red, 7.4, { cap: "butt" })),
    path(arcPath(24, 24, GOOGLE_R, 88, 123), line(G.blue, 7.4, { cap: "butt" })),
    rect(24, 20.3, GOOGLE_R + 3.7, 7.4, 0, fill(G.blue)),
  ],
};

const microsoft: Mark = {
  shapes: [
    rect(6.5, 6.5, 16.6, 16.6, 1.6, fill("#f25c2a")),
    rect(24.9, 6.5, 16.6, 16.6, 1.6, fill("#7fbb1c")),
    rect(6.5, 24.9, 16.6, 16.6, 1.6, fill("#1fa4ec")),
    rect(24.9, 24.9, 16.6, 16.6, 1.6, fill("#fbb817")),
  ],
};

const meta: Mark = {
  gradients: [
    {
      id: "meta",
      kind: "linear",
      x1: 5,
      y1: 0,
      x2: 43,
      y2: 0,
      stops: [
        { offset: 0, color: "#2d8cff" },
        { offset: 1, color: "#0a5ee3" },
      ],
    },
  ],
  shapes: [path(INFINITY_D, line("grad:meta", 5))],
};

export const PROVIDER_MARKS: Record<ProviderId, Mark> = {
  google,
  microsoft,
  slack,
  notion,
  github,
  openai: chatgpt,
  anthropic: claude,
  spotify,
  reddit,
  dropbox,
  meta,
  browser,
  device: uploads,
  salesforce,
};

/** Neutral stand-in if an unknown id ever reaches a renderer (e.g. stale persisted state). */
export const UNKNOWN_SOURCE_MARK: Mark = {
  shapes: [rect(8, 8, 32, 32, 8, fill("#e2e8f0")), circle(24, 24, 7, line("#64748b", 3)), path("M24 13V16M24 32V35M13 24H16M32 24H35", line("#64748b", 3))],
};
