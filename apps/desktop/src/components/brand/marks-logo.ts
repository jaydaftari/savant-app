/**
 * The Savant mark: a circle (the vault) holding three stacked platters (drive platters — the three
 * vaults), crowned by a ball: a Rubik's cube rounded into a sphere, one corner toward the viewer
 * (logo-ball.ts). The platters are ink (#0f1729) so the mark reads on white at any size, fading with depth.
 * The ring and the ball's body are a soft cool grey, the color of a shadow on the page, so the circle holds
 * the mark lightly and the pastel stickers sit in it instead of in a heavy black outline.
 *
 * Four optical sizes: display (≥ 56 px) thins the strokes so the mark stays refined; large (≥ 26 px) and
 * small step them up; tiny (< 22 px, favicon scale) flattens the three platters so they stay distinct
 * lines and read as a stack, never as a face. The ball has its own steps (BALL_TIERS): the full 3×3 from
 * 96 px, a 2×2 from 56, and below that one sticker per face.
 */
import { BALL_TIERS, ballStickers } from "./logo-ball";
import { DETAIL_PX, circle, fill, fmt, line, path, type Lod, type Mark } from "./mark-kit";

export const LOGO_INK = "#0f1729";
/**
 * The ball's body — its rim and the grooves between stickers — and the outer ring: ink at about a third over
 * the page, cooled a little, so they read as shadow rather than outline. The 3D vault's finale lands on it.
 */
export const LOGO_BALL_BODY = "#a9b1be";
/** Below 56 px a deeper tone of the same shadow keeps the ring, the ball's edge and its seams legible. */
export const LOGO_BALL_BODY_SMALL = "#929bab";

/** Below this the mark is drawn at favicon scale. */
const TINY_PX = 22;
/** From this size up the strokes thin out (display sizes: hero lockups, end cards). */
const DISPLAY_PX = 56;
// The ball steps at 22 / 56 / 96 px (BALL_TIERS): the first two are these, only 96 (the full 3×3) is its own.
const DISPLAY: Lod = { min: DISPLAY_PX };
const LARGE: Lod = { min: DETAIL_PX, max: DISPLAY_PX };
const SMALL: Lod = { min: TINY_PX, max: DETAIL_PX };
const TINY: Lod = { max: TINY_PX };

/** Front edge (lower half) of a platter seen slightly from above. */
function platter(cy: number, rx: number, ry: number): string {
  return `M${fmt(24 - rx)} ${fmt(cy)}A${fmt(rx)} ${fmt(ry)} 0 0 0 ${fmt(24 + rx)} ${fmt(cy)}`;
}

/**
 * The ball's six tones — a Rubik's cube's colors, softened just enough to stay calm while holding their own
 * on the page's shadow grey (cream, butter, coral, sage, mist, lilac).
 * Through the home page's story the 3D vault's platter rims are rings of cubies wearing them too; in the
 * finale those colors gather into the ball and the rims settle into the logo's plain ink arcs.
 */
export const LOGO_STICKER_COLORS = ["#f3ece0", "#f2c25a", "#ee8a70", "#74bb8e", "#6ea2e3", "#9d88e6"] as const;

/** The same number of each color round a ring, shuffled so no two neighbours match — seeded, so always the same. */
function scramble(count: number, seed: number): number[] {
  let s = seed;
  const rand = () => {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    return s / 2 ** 32;
  };
  for (;;) {
    const left: number[] = LOGO_STICKER_COLORS.map((_, c) => Math.floor(count / 6) + (c < count % 6 ? 1 : 0));
    const out: number[] = [];
    while (out.length < count) {
      const last = out.length === count - 1;
      const weights = left.map((n, c) => (c === out[out.length - 1] || (last && c === out[0]) ? 0 : n));
      const total = weights.reduce((a, b) => a + b, 0);
      if (!total) break;
      let pick = rand() * total;
      const c = weights.findIndex((w) => (pick -= w) < 0);
      left[c]!--;
      out.push(c);
    }
    if (out.length === count) return out;
  }
}

/**
 * The 3D vault's sticker rings: 36 cubies 10° apart round each platter, the first facing the viewer.
 * Sizes are in platter radii: each sticker's front face is a rounded square on the platter's own circle.
 */
export const LOGO_RING = { count: 36, edge: 0.132, corner: 0.028 } as const;
/** Sticker colors (indices into LOGO_STICKER_COLORS) round each platter, top → bottom, clockwise from above. */
export const LOGO_RING_STICKERS: readonly (readonly number[])[] = [11, 23, 37].map((seed) => scramble(LOGO_RING.count, seed));

const PLATTERS = [19.5, 26, 32.5].map((cy) => platter(cy, 12, 3.8));
const TINY_PLATTERS = [20.5, 27, 33.5].map((cy) => platter(cy, 12, 2.6));

/** Ring and platters, without the ball. */
export const LOGO_BODY: Mark = {
  shapes: [
    circle(24, 24, 21, line(LOGO_BALL_BODY, 1.9, { lod: DISPLAY })),
    circle(24, 24, 20.8, line(LOGO_BALL_BODY_SMALL, 2.4, { lod: LARGE })),
    circle(24, 24, 20.6, line(LOGO_BALL_BODY_SMALL, 3, { lod: SMALL })),
    circle(24, 24, 20.3, line(LOGO_BALL_BODY_SMALL, 3.6, { lod: TINY })),
    ...PLATTERS.map((d, i) => path(d, line(LOGO_INK, 2.2, { opacity: [1, 0.66, 0.4][i], lod: DISPLAY }))),
    ...PLATTERS.map((d, i) => path(d, line(LOGO_INK, 2.7, { opacity: [1, 0.68, 0.42][i], lod: LARGE }))),
    ...PLATTERS.map((d, i) => path(d, line(LOGO_INK, 3.2, { opacity: [1, 0.82, 0.62][i], lod: SMALL }))),
    ...TINY_PLATTERS.map((d, i) => path(d, line(LOGO_INK, 3.2, { opacity: [1, 0.75, 0.5][i], lod: TINY }))),
  ],
};

/**
 * The ball, per optical size: a disc in the body's shadow tone (its rim shows round the stickers) and one
 * path per sticker. The ≥ 96 px ball is the one the 3D vault flattens into.
 */
export const LOGO_BALL: Mark = {
  shapes: BALL_TIERS.flatMap((t) => {
    const lod: Lod = { min: t.min || undefined, max: Number.isFinite(t.max) ? t.max : undefined };
    return [
      circle(t.cx, t.cy, t.R, fill(t.N === 1 ? LOGO_BALL_BODY_SMALL : LOGO_BALL_BODY, { lod })),
      ...ballStickers(t).map((s) => path(s.d, fill(LOGO_STICKER_COLORS[s.color]!, { lod, ...(s.opacity < 1 ? { opacity: s.opacity } : {}) }))),
    ];
  }),
};

/** The complete static mark. */
export const LOGO_MARK: Mark = {
  shapes: [...LOGO_BODY.shapes, ...LOGO_BALL.shapes],
};
