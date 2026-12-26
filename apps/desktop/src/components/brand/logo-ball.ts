/**
 * The ball at the heart of the Savant mark: a Rubik's cube rounded into a sphere (an equal-angle
 * cube-sphere), turned so one cube corner faces the viewer and drawn as its exact orthographic
 * projection. Every sticker edge is a circle on the sphere, so every outline is an SVG elliptical arc —
 * no sampling, no clip paths, no gradients.
 *
 * Stickers are the cube-sphere cells inset by a groove (each side becomes a small circle n·p = sin δ),
 * their corners rounded by small-circle fillets tangent to both sides, and cut to the front cap
 * (view z ≥ h) so a ring of the body's shadow tone rims the ball. The 3D vault builds the very same stickers from
 * displayStickers3D(), so the story's finale lands exactly on the 2D mark.
 *
 * Colors are indices into LOGO_STICKER_COLORS (marks-logo.ts), which builds the mark from this file.
 * Pure math and frozen data: everything here runs once at module load.
 */
import { fmt } from "./mark-kit";

/** A point or direction in ball-local space (three.js axes: x right, y up, z toward the front). */
export type Vec3 = readonly [number, number, number];

const dot = (a: Vec3, b: Vec3) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const cross = (a: Vec3, b: Vec3): Vec3 => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
const add = (a: Vec3, b: Vec3, k = 1): Vec3 => [a[0] + k * b[0], a[1] + k * b[1], a[2] + k * b[2]];
const scale = (a: Vec3, k: number): Vec3 => [a[0] * k, a[1] * k, a[2] * k];
const norm = (a: Vec3): Vec3 => scale(a, 1 / Math.hypot(a[0], a[1], a[2]));
const RAD = Math.PI / 180;

/* ---------------------------------------------------------------------------
 * Colors and view
 * ------------------------------------------------------------------------- */

/** Sticker tones, as indices into LOGO_STICKER_COLORS. */
export const STICKER = { cream: 0, butter: 1, coral: 2, sage: 3, mist: 4, lilac: 5 } as const;

/**
 * How the ball is seen at every size: a yaw of 45° about its own +y (three.js Ry), then looked down on
 * from 24° above its equator — one cube corner straight at the viewer, its top face a narrow cap.
 */
export const BALL_VIEW = Object.freeze({ yaw: 45, elevation: 24 } as const);

/** Ball-local → view space (x right, y up, z toward the viewer). */
export function toView(p: Vec3, view = BALL_VIEW): Vec3 {
  const y = view.yaw * RAD;
  const e = view.elevation * RAD;
  const x1 = p[0] * Math.cos(y) + p[2] * Math.sin(y);
  const z1 = -p[0] * Math.sin(y) + p[2] * Math.cos(y);
  return [x1, p[1] * Math.cos(e) - z1 * Math.sin(e), p[1] * Math.sin(e) + z1 * Math.cos(e)];
}

/* ---------------------------------------------------------------------------
 * Cube-sphere cells
 * ------------------------------------------------------------------------- */

export interface BallFace {
  /** Axis of the face normal (0 x, 1 y, 2 z) and its sign. */
  k: number;
  s: number;
  n: Vec3;
  /** The cell grid runs i along u (the next axis) and j along v (the one after). */
  u: Vec3;
  v: Vec3;
}

const AXES: readonly Vec3[] = [
  [1, 0, 0],
  [0, 1, 0],
  [0, 0, 1],
];

/** Faces in order +X, −X, +Y, −Y, +Z, −Z. */
export const BALL_FACES: readonly BallFace[] = Object.freeze(
  [0, 1, 2].flatMap((k) => [1, -1].map((s) => ({ k, s, n: scale(AXES[k]!, s), u: AXES[(k + 1) % 3]!, v: AXES[(k + 2) % 3]! }))),
);

/** The three faces toward the viewer (indices into BALL_FACES): −X front-left, +Z front-right, +Y on top. */
export const FRONT_FACES = Object.freeze({ top: 2, left: 1, right: 4 } as const);

/** The cube corner facing the viewer, ball-local. */
const CORNER = norm([-1, 1, 1]);

export interface BallCell {
  /** Cell index face·N² + i·N + j. */
  cell: number;
  face: number;
  i: number;
  j: number;
  /**
   * The four sides in order round the cell (u ≥ u0, v ≥ v0, u ≤ u1, v ≤ v1) as normals of great circles
   * n·p = 0, pointing into the cell.
   */
  sides: readonly Vec3[];
  centre: Vec3;
}

/** Equal-angle cuts of an N×N face: the tangents of −45° … 45°. */
const cuts = (N: number) => Array.from({ length: N + 1 }, (_, i) => Math.tan((-45 + (90 * i) / N) * RAD));

/** Every cell of an N×N ball, in index order. */
export function ballCells(N: number): BallCell[] {
  const c = cuts(N);
  return BALL_FACES.flatMap((F, face) =>
    Array.from({ length: N * N }, (_, ij) => {
      const i = Math.floor(ij / N);
      const j = ij % N;
      const [u0, u1, v0, v1] = [c[i]!, c[i + 1]!, c[j]!, c[j + 1]!];
      const sides = [norm(add(F.u, F.n, -u0)), norm(add(F.v, F.n, -v0)), norm(scale(add(F.u, F.n, -u1), -1)), norm(scale(add(F.v, F.n, -v1), -1))];
      const uc = Math.tan((Math.atan(u0) + Math.atan(u1)) / 2);
      const vc = Math.tan((Math.atan(v0) + Math.atan(v1)) / 2);
      return { cell: face * N * N + ij, face, i, j, sides, centre: norm(add(add(F.n, F.u, uc), F.v, vc)) };
    }),
  );
}

/** The cell (index face·N² + i·N + j) a direction falls in. */
export function cellOf(p: Vec3, N: number): number {
  const a = p.map(Math.abs);
  const k = a.indexOf(Math.max(...a));
  const face = BALL_FACES.findIndex((F) => F.k === k && F.s === (p[k]! > 0 ? 1 : -1));
  const F = BALL_FACES[face]!;
  const w = dot(p, F.n);
  const idx = (t: number) => Math.min(N - 1, Math.max(0, Math.floor((t / RAD + 45) / (90 / N))));
  return face * N * N + idx(Math.atan(dot(p, F.u) / w)) * N + idx(Math.atan(dot(p, F.v) / w));
}

/** The corner cubie's three stickers at an N grid — always mist on top, butter left, coral right. */
export function cornerCells(N: number): { top: number; left: number; right: number } {
  return {
    top: cellOf(norm([CORNER[0], CORNER[1] + 0.05, CORNER[2]]), N),
    left: cellOf(norm([CORNER[0] - 0.05, CORNER[1], CORNER[2]]), N),
    right: cellOf(norm([CORNER[0], CORNER[1], CORNER[2] + 0.05]), N),
  };
}

/**
 * Which cells touch, found by probing round every point of each cell's boundary: `touching` by an edge
 * or a corner (across faces too), `edge` by a shared edge only. The rules the scrambles were searched under.
 */
export function neighbours(N: number): { touching: Set<number>[]; edge: Set<number>[] } {
  const cs = ballCells(N);
  const c = cuts(N);
  const touching = cs.map(() => new Set<number>());
  const hits = cs.map(() => new Map<number, number>());
  for (const { cell: a, face, i, j } of cs) {
    const F = BALL_FACES[face]!;
    const [u0, u1, v0, v1] = [c[i]!, c[i + 1]!, c[j]!, c[j + 1]!];
    for (let q = 0; q <= 30; q++) {
      const t = q / 30;
      const u = u0 + (u1 - u0) * t;
      const v = v0 + (v1 - v0) * t;
      for (const [pu, pv] of [
        [u, v0],
        [u, v1],
        [u0, v],
        [u1, v],
      ] as const) {
        const p = norm(add(add(F.n, F.u, pu), F.v, pv));
        const t1 = norm(cross(p, F.u));
        const t2 = norm(cross(p, t1));
        for (let k = 0; k < 16; k++) {
          const b = cellOf(norm(add(p, add(scale(t1, Math.cos((k * Math.PI) / 8)), t2, Math.sin((k * Math.PI) / 8)), 0.003)), N);
          if (b === a) continue;
          touching[a]!.add(b);
          touching[b]!.add(a);
          hits[a]!.set(b, (hits[a]!.get(b) ?? 0) + 1);
        }
      }
    }
  }
  // A shared edge is hit all along it; a shared corner only near one point.
  const edge = cs.map(() => new Set<number>());
  hits.forEach((m, a) => m.forEach((n, b) => n > 12 && (edge[a]!.add(b), edge[b]!.add(a))));
  return { touching, edge };
}

/** One sticker per face (the 1×1 tiers), +X −X +Y −Y +Z −Z: mist on top, butter left, coral right. */
export const FACE_COLORS: readonly number[] = Object.freeze([0, 1, 4, 3, 2, 5]);

/*
 * The calm scrambles, cell = face·N² + i·N + j. Searched offline, then frozen: each tone N² times (as on a
 * real cube); the corner cubie is mist / butter / coral like the 1×1 tiers; no two touching stickers alike
 * (edge or corner, across faces too); coral never shares an edge with sage; light tones toward the top.
 */
// prettier-ignore
export const SCRAMBLE_2: readonly number[] = Object.freeze([
  5, 0, 1, 2, // +X
  5, 4, 3, 1, // −X
  5, 3, 4, 0, // +Y
  0, 3, 2, 4, // −Y
  5, 2, 3, 1, // +Z
  2, 1, 4, 0, // −Z
]);
// prettier-ignore
export const SCRAMBLE_3: readonly number[] = Object.freeze([
  0, 1, 0, 5, 4, 3, 2, 0, 1, // +X
  4, 2, 0, 3, 5, 3, 4, 0, 1, // −X
  1, 3, 5, 5, 0, 4, 4, 3, 5, // +Y
  5, 3, 4, 1, 0, 2, 5, 3, 4, // −Y
  2, 5, 2, 1, 3, 1, 2, 4, 2, // +Z
  2, 1, 5, 0, 3, 0, 2, 1, 4, // −Z
]);

/* ---------------------------------------------------------------------------
 * Circles and arcs on the unit sphere
 * ------------------------------------------------------------------------- */

/** The circle {p : n·p = s}; the region it bounds is n·p ≥ s. */
interface Circ {
  n: Vec3;
  s: number;
}

/** An arc of a circle: start angle and signed sweep in the circle's own basis. */
interface Arc {
  c: Circ;
  t0: number;
  d: number;
}

function basis(n: Vec3): [Vec3, Vec3] {
  const e1 = norm(cross(n, Math.abs(n[2]) < 0.9 ? [0, 0, 1] : [1, 0, 0]));
  return [e1, cross(n, e1)];
}

/** Radius of the circle within its own plane. */
const rho = (c: Circ) => Math.sqrt(Math.max(0, 1 - c.s * c.s));

function at(c: Circ, t: number): Vec3 {
  const [e1, e2] = basis(c.n);
  const r = rho(c);
  return add(scale(c.n, c.s), add(scale(e1, r * Math.cos(t)), e2, r * Math.sin(t)));
}

function angleOn(c: Circ, p: Vec3): number {
  const [e1, e2] = basis(c.n);
  const q = add(p, c.n, -c.s);
  return Math.atan2(dot(q, e2), dot(q, e1));
}

function wrapPi(a: number): number {
  while (a > Math.PI) a -= 2 * Math.PI;
  while (a <= -Math.PI) a += 2 * Math.PI;
  return a;
}

/** The shorter arc of `c` from p to q. */
function shortArc(c: Circ, p: Vec3, q: Vec3): Arc {
  const t0 = angleOn(c, p);
  return { c, t0, d: wrapPi(angleOn(c, q) - t0) };
}

/** Where circles A and B cross (none, or two points). */
function meet(A: Circ, B: Circ): Vec3[] {
  const c = dot(A.n, B.n);
  const det = 1 - c * c;
  if (det < 1e-12) return [];
  const base = add(scale(A.n, (A.s - c * B.s) / det), B.n, (B.s - c * A.s) / det);
  const w = cross(A.n, B.n);
  const rem = 1 - dot(base, base);
  if (rem < 0) return [];
  const t = Math.sqrt(rem / dot(w, w));
  return [add(base, w, t), add(base, w, -t)];
}

const nearest = (ps: Vec3[], to: Vec3) => ps.reduce((b, p) => (dot(p, to) > dot(b, to) ? p : b));

/**
 * The region {p : n_k·p ≥ s_k for all k} (convex, within one hemisphere) as a closed loop of arcs, each
 * corner rounded by a fillet: a small circle of angular radius radius(a, b) tangent to both sides (0 =
 * sharp). Where an edge is too short to hold a fillet (limb slivers) it shrinks until it fits.
 */
function roundedRegion(circles: Circ[], radius: (a: number, b: number) => number): Arc[] | null {
  const inside = (p: Vec3, skip: number[]) => circles.every((C, k) => skip.includes(k) || dot(C.n, p) >= C.s - 1e-9);
  const verts: { p: Vec3; a: number; b: number }[] = [];
  for (let a = 0; a < circles.length; a++)
    for (let b = a + 1; b < circles.length; b++) for (const p of meet(circles[a]!, circles[b]!)) if (inside(p, [a, b])) verts.push({ p, a, b });
  if (verts.length < 2) return null;
  const [t1, t2] = basis(norm(verts.reduce<Vec3>((acc, v) => add(acc, v.p), [0, 0, 0])));
  verts.sort((P, Q) => Math.atan2(dot(P.p, t2), dot(P.p, t1)) - Math.atan2(dot(Q.p, t2), dot(Q.p, t1)));
  // Each edge of the loop runs along the circle a vertex shares with the next one.
  const n = verts.length;
  const edges = verts.map((v, i) => {
    const w = verts[(i + 1) % n]!;
    return [v.a, v.b].find((k) => k === w.a || k === w.b);
  });
  if (edges.some((e) => e === undefined)) return null;
  const alpha = (k: number) => Math.asin(Math.max(-1, Math.min(1, circles[k]!.s)));
  const tangent = (c: Vec3, k: number) => {
    const N = circles[k]!.n;
    return add(scale(norm(add(c, N, -dot(N, c))), Math.cos(alpha(k))), N, Math.sin(alpha(k)));
  };
  const arcLen = (k: number, p: Vec3, q: Vec3) => Math.abs(shortArc(circles[k]!, p, q).d) * rho(circles[k]!);
  const corners = verts.map((v, i) => {
    const kin = edges[(i + n - 1) % n]!;
    const kout = edges[i]!;
    const lin = arcLen(kin, verts[(i + n - 1) % n]!.p, v.p);
    const lout = arcLen(kout, v.p, verts[(i + 1) % n]!.p);
    // The fillet's centre sits r inside both sides; shrink it until its tangent points fit the edges.
    for (let r = radius(kin, kout), it = 0; it < 40 && r > 1e-6; it++, r *= 0.8) {
      const c = nearest(meet({ n: circles[kin]!.n, s: Math.sin(alpha(kin) + r) }, { n: circles[kout]!.n, s: Math.sin(alpha(kout) + r) }), v.p);
      const ta = tangent(c, kin);
      const tb = tangent(c, kout);
      if (arcLen(kin, ta, v.p) <= 0.48 * lin && arcLen(kout, v.p, tb) <= 0.48 * lout) return { c: { n: c, s: Math.cos(r) }, ta, tb, kout };
    }
    return { c: null, ta: v.p, tb: v.p, kout };
  });
  return corners.flatMap((C, i) => [
    ...(C.c ? [shortArc(C.c, C.ta, C.tb)] : []),
    shortArc(circles[C.kout]!, C.tb, corners[(i + 1) % n]!.ta),
  ]);
}

/**
 * SVG path data for a loop of view-space arcs on a ball of radius R at (cx, cy) — each arc an exact
 * elliptical arc — and its mean width (2·area / perimeter, grid units) for the sliver fade.
 */
function svgPath(loop: Arc[], R: number, cx: number, cy: number): { d: string; width: number } {
  const scr = (p: Vec3) => [cx + R * p[0], cy - R * p[1]] as const;
  let d = "";
  const outline: (readonly [number, number])[] = [];
  for (const arc of loop) {
    const p0 = scr(at(arc.c, arc.t0));
    const pm = scr(at(arc.c, arc.t0 + arc.d / 2));
    const p1 = scr(at(arc.c, arc.t0 + arc.d));
    for (let q = 0; q < 16; q++) outline.push(scr(at(arc.c, arc.t0 + (arc.d * q) / 16)));
    if (!d) d = `M${fmt(p0[0])} ${fmt(p0[1])}`;
    // A circle on the sphere projects to an ellipse: its plane's normal sets the tilt and the squash.
    const [nx, ny, nz] = arc.c.n;
    const rx = rho(arc.c) * R;
    const ry = rx * Math.abs(nz);
    if (ry < 0.005 || Math.abs(arc.d) < 1e-6) {
      d += `L${fmt(p1[0])} ${fmt(p1[1])}`;
      continue;
    }
    const rot = Math.hypot(nx, ny) < 1e-9 ? 0 : Math.atan2(-nx, -ny) / RAD;
    const turn = (pm[0] - p0[0]) * (p1[1] - pm[1]) - (pm[1] - p0[1]) * (p1[0] - pm[0]);
    d += `A${fmt(rx)} ${fmt(ry)} ${fmt(rot)} ${Math.abs(arc.d) > Math.PI ? 1 : 0} ${turn > 0 ? 1 : 0} ${fmt(p1[0])} ${fmt(p1[1])}`;
  }
  let area = 0;
  let perimeter = 0;
  outline.forEach((a, i) => {
    const b = outline[(i + 1) % outline.length]!;
    area += a[0] * b[1] - b[0] * a[1];
    perimeter += Math.hypot(b[0] - a[0], b[1] - a[1]);
  });
  return { d: `${d}Z`, width: perimeter ? Math.abs(area) / perimeter : 0 };
}

/* ---------------------------------------------------------------------------
 * Optical sizes
 * ------------------------------------------------------------------------- */

export interface BallTier {
  /** Drawn from `min` px (inclusive) up to `max` px (exclusive), like a Lod. */
  min: number;
  max: number;
  /** Centre and radius of the body's disc (the ball's silhouette), 48 grid. */
  cx: number;
  cy: number;
  R: number;
  /** Stickers along each face edge. */
  N: 1 | 2 | 3;
  /** Groove between stickers (the body showing through), grid units at the ball's front. */
  groove: number;
  /** 1×1 only: the seam between the two front faces (the Y's vertical leg), a touch heavier than its arms. */
  leg?: number;
  /** The body's rim outside the stickers, grid units. */
  rim: number;
  /** Sticker corner rounding, degrees on the sphere. */
  corner: number;
  /** Rounding where a sticker meets the rim (0 at display: the 3D rim is a sharp silhouette cut). */
  rimCorner: number;
  /** Limb slivers fade in by mean width (grid units): gone at fade[0], solid at fade[1]. */
  fade: readonly [number, number];
}

/**
 * Display (≥ 96 px: posters, end cards, the 3D finale) is the full 3×3 cube; 56–96 a 2×2; below 56 one
 * sticker per face — the cube's corner as three rounded tiles — and at favicon scale a smaller ball that
 * clears the heavier ring and band. 22 and 56 are the mark's own tiny and display breakpoints.
 */
export const BALL_TIERS: readonly BallTier[] = Object.freeze([
  { min: 96, max: Infinity, cx: 24, cy: 13, R: 6.8, N: 3, groove: 0.5, rim: 0.55, corner: 4, rimCorner: 0, fade: [0.22, 0.3] },
  { min: 56, max: 96, cx: 24, cy: 13, R: 6.8, N: 2, groove: 0.75, rim: 0.7, corner: 6, rimCorner: 6, fade: [0.35, 0.5] },
  { min: 22, max: 56, cx: 24, cy: 13, R: 6, N: 1, groove: 1, leg: 1.2, rim: 1, corner: 10, rimCorner: 10, fade: [0.4, 0.9] },
  { min: 0, max: 22, cx: 24, cy: 13.4, R: 5.3, N: 1, groove: 0.75, leg: 0.85, rim: 0.8, corner: 6, rimCorner: 4, fade: [0.4, 0.9] },
] satisfies BallTier[]);

/** The display tier: the ball the 3D vault builds. */
export const BALL_DISPLAY = BALL_TIERS[0]!;

/** The tier drawn at a size in px. */
export function ballTier(px: number): BallTier {
  return BALL_TIERS.find((t) => px >= t.min && px < t.max)!;
}

/** Height of the front cap the stickers are cut to (view z, unit ball): outside it, the body's rim. */
export function ballRimH(t: BallTier): number {
  const inner = (t.R - t.rim) / t.R;
  return Math.sqrt(1 - inner * inner);
}

/** Index of the front-cap circle after a cell's four sides. */
const CAP = 4;

export interface BallSticker {
  cell: number;
  /** Path data in the 48 grid. */
  d: string;
  /** Index into LOGO_STICKER_COLORS. */
  color: number;
  /** 1, except for a limb sliver part-way through its fade (none at the shipped tiers). */
  opacity: number;
}

/** Every visible sticker of a tier, front cap cut, slivers too thin to read dropped. */
export function ballStickers(t: BallTier): BallSticker[] {
  const colors = t.N === 1 ? FACE_COLORS : t.N === 2 ? SCRAMBLE_2 : SCRAMBLE_3;
  const half = (w: number) => Math.asin(Math.min(0.5, w / 2 / t.R));
  const h = ballRimH(t);
  const radius = (a: number, b: number) => (a === CAP || b === CAP ? t.rimCorner : t.corner) * RAD;
  return ballCells(t.N).flatMap((c) => {
    const deltas = c.sides.map((n) => {
      if (t.N !== 1 || t.leg === undefined) return half(t.groove);
      // The 1×1's leg: the side of a front face that leans away from the other front face.
      const other = c.face === FRONT_FACES.left ? FRONT_FACES.right : c.face === FRONT_FACES.right ? FRONT_FACES.left : -1;
      return half(other >= 0 && dot(n, BALL_FACES[other]!.n) < -0.5 ? t.leg : t.groove);
    });
    const circles: Circ[] = [...c.sides.map((n, k) => ({ n: toView(n), s: Math.sin(deltas[k]!) })), { n: [0, 0, 1], s: h }];
    const loop = roundedRegion(circles, radius);
    if (!loop) return [];
    const { d, width } = svgPath(loop, t.R, t.cx, t.cy);
    // A part-opacity pastel over the body turns muddy, so the ramps sit where no sticker lands mid-way.
    const a = Math.min(1, Math.max(0, (width - t.fade[0]) / (t.fade[1] - t.fade[0])));
    const opacity = a * a * (3 - 2 * a);
    if (opacity <= 0.02) return [];
    return [{ cell: c.cell, d, color: colors[c.cell]!, opacity: opacity > 0.98 ? 1 : Math.round(opacity * 100) / 100 }];
  });
}

export interface BallSticker3D {
  cell: number;
  face: number;
  i: number;
  j: number;
  /** Index into LOGO_STICKER_COLORS (SCRAMBLE_3). */
  color: number;
  centre: Vec3;
  /** The inset, rounded boundary as a closed polyline on the unit sphere (≈1° steps), ball-local. */
  outline: Vec3[];
  /** A limb sliver the 2D mark drops at BALL_VIEW: fade it into the body as the vault flattens. */
  hidden: boolean;
}

/**
 * Every sticker of the display ball for the 3D vault, ball-local and uncut (the 3D rim is a shader
 * discard), so that seen along BALL_VIEW it is exactly the ≥ 96 px mark.
 */
export function displayStickers3D(): BallSticker3D[] {
  const t = BALL_DISPLAY;
  const delta = Math.asin(t.groove / 2 / t.R);
  const shown = new Set(ballStickers(t).map((s) => s.cell));
  const onFront = new Set(ballStickers({ ...t, fade: [-1, -0.5] }).map((s) => s.cell));
  return ballCells(t.N).map((c) => {
    const loop = roundedRegion(
      c.sides.map((n) => ({ n, s: Math.sin(delta) })),
      () => t.corner * RAD,
    )!;
    const outline = loop.flatMap((arc) => {
      const steps = Math.max(2, Math.ceil(Math.abs(arc.d) / RAD));
      return Array.from({ length: steps }, (_, q) => at(arc.c, arc.t0 + (arc.d * q) / steps));
    });
    return { cell: c.cell, face: c.face, i: c.i, j: c.j, color: SCRAMBLE_3[c.cell]!, centre: c.centre, outline, hidden: onFront.has(c.cell) && !shown.has(c.cell) };
  });
}
