/**
 * The vocabulary every Savant mark is drawn with: plain, serializable shapes on a 48×48 grid.
 *
 * Marks are data, not components. `MarkSvg` (React) and `lib/glyphs.ts` (raw SVG strings for canvases
 * and textures) render the very same specs through `mark-render.ts`, so the two can never drift apart.
 *
 * Grid conventions (Material-style keylines on 48): circles ⌀40, squares 36, portrait 32×40,
 * landscape 40×32 — so marks of different silhouettes share one optical size.
 * Angles in helpers are degrees clockwise from 12 o'clock.
 */

/** A hex color, "none", or "grad:<id>" referencing one of the mark's own gradients. */
export type Paint = string;

/**
 * Optical size range, in px of the drawn mark. Shapes with `min` appear only when the mark is drawn
 * at least that large (fine detail); shapes with `max` only below it (bolder small-size versions).
 */
export interface Lod {
  min?: number;
  max?: number;
}

export interface ShapeStyle {
  fill?: Paint;
  stroke?: Paint;
  strokeWidth?: number;
  cap?: "round" | "butt" | "square";
  join?: "round" | "miter" | "bevel";
  opacity?: number;
  fillRule?: "nonzero" | "evenodd";
  /** SVG transform in the 48 grid, e.g. "rotate(60 24 24)". */
  transform?: string;
  lod?: Lod;
}

export type MarkShape =
  | (ShapeStyle & { kind: "path"; d: string })
  | (ShapeStyle & { kind: "circle"; cx: number; cy: number; r: number })
  | (ShapeStyle & { kind: "ellipse"; cx: number; cy: number; rx: number; ry: number })
  | (ShapeStyle & { kind: "rect"; x: number; y: number; width: number; height: number; rx?: number })
  | (ShapeStyle & { kind: "text"; x: number; y: number; text: string; fontSize: number; fontWeight?: number });

export interface GradientStop {
  offset: number;
  color: string;
  opacity?: number;
}

/** Gradients use 48-grid user-space coordinates. */
export type MarkGradient =
  | { id: string; kind: "linear"; x1: number; y1: number; x2: number; y2: number; stops: GradientStop[] }
  | { id: string; kind: "radial"; cx: number; cy: number; r: number; fx?: number; fy?: number; stops: GradientStop[] };

export interface Mark {
  shapes: MarkShape[];
  gradients?: MarkGradient[];
}

/* ---------------------------------------------------------------------------
 * Optical sizes
 * ------------------------------------------------------------------------- */

/** Below this many px a mark switches to its bolder, simpler small-size shapes. */
export const DETAIL_PX = 26;
/** Fine detail, drawn at DETAIL_PX and above. */
export const LARGE: Lod = { min: DETAIL_PX };
/** Simplified, heavier shapes for small sizes. */
export const SMALL: Lod = { max: DETAIL_PX };

/* ---------------------------------------------------------------------------
 * Palettes shared by renderers
 * ------------------------------------------------------------------------- */

/**
 * The AI family, tuned for light surfaces (base = --color-ai #7c3aed, mid = --color-ai-deep #6d28d9).
 * AI models and AI apps are always drawn in it. Every shade reads on white and on the light violet tile;
 * lightness runs pale → light → base → mid → deep.
 */
export const AI = {
  base: "#7c3aed",
  deep: "#5b21b6",
  mid: "#6d28d9",
  light: "#8b5cf6",
  pale: "#a78bfa",
  /** Cut-outs (windows, doors) inside AI marks: the light tile showing through. */
  shade: "#f5f3ff",
} as const;

/** The 1px tile hairline color, rgb(15 23 42) — slate ink. */
export const HAIRLINE = "#0f172a";

/**
 * App-icon tile for data sources: white with a 1px slate hairline (rgb(15 23 42 / 0.08)), so every
 * brand mark sits on the color it was designed for. In React the tile also gets a very soft drop shadow.
 */
export const DATA_TILE = {
  radius: 11,
  fill: "#ffffff",
  edge: HAIRLINE,
  edgeOpacity: 0.08,
} as const;

/** AI tile: very light violet (violet-50) with a soft violet hairline — flat, no shadow. */
export const AI_TILE = {
  radius: 11,
  fill: AI.shade,
  edge: AI.base,
  edgeOpacity: 0.16,
} as const;

/* ---------------------------------------------------------------------------
 * Number + path helpers
 * ------------------------------------------------------------------------- */

/** Compact number for path data: two decimals, no trailing zeros, no "-0". */
export function fmt(v: number): string {
  const r = Math.round(v * 100) / 100;
  return Object.is(r, -0) || r === 0 ? "0" : String(r);
}

export type Point = readonly [number, number];

/** Point on a circle; `deg` is clockwise from 12 o'clock. */
export function polar(cx: number, cy: number, r: number, deg: number): Point {
  const a = (deg * Math.PI) / 180;
  return [cx + r * Math.sin(a), cy - r * Math.cos(a)];
}

/** Circular arc path drawn clockwise from `from`° to `to`°. */
export function arcPath(cx: number, cy: number, r: number, from: number, to: number): string {
  const sweep = (((to - from) % 360) + 360) % 360 || 360;
  const [x1, y1] = polar(cx, cy, r, from);
  const [x2, y2] = polar(cx, cy, r, from + sweep);
  return `M${fmt(x1)} ${fmt(y1)}A${fmt(r)} ${fmt(r)} 0 ${sweep > 180 ? 1 : 0} 1 ${fmt(x2)} ${fmt(y2)}`;
}

/** Straight segment path. */
export function seg(x1: number, y1: number, x2: number, y2: number): string {
  return `M${fmt(x1)} ${fmt(y1)}L${fmt(x2)} ${fmt(y2)}`;
}

/** Open or closed polyline through points. */
export function poly(points: readonly Point[], closed = true): string {
  const d = points.map(([x, y], i) => `${i === 0 ? "M" : "L"}${fmt(x)} ${fmt(y)}`).join("");
  return closed ? `${d}Z` : d;
}

/** Regular polygon vertices; the first vertex sits at `rotation`° (clockwise from 12 o'clock). */
export function regularPolygon(cx: number, cy: number, r: number, sides: number, rotation = 0): Point[] {
  return Array.from({ length: sides }, (_, i) => polar(cx, cy, r, rotation + (360 / sides) * i));
}

/** Closed polygon with every corner rounded by `radius` (tangent arcs, clamped to half of each edge). */
export function roundedPolygon(points: readonly Point[], radius: number): string {
  const n = points.length;
  let d = "";
  for (let i = 0; i < n; i++) {
    const prev = points[(i - 1 + n) % n]!;
    const cur = points[i]!;
    const next = points[(i + 1) % n]!;
    const v1: Point = [prev[0] - cur[0], prev[1] - cur[1]];
    const v2: Point = [next[0] - cur[0], next[1] - cur[1]];
    const l1 = Math.hypot(v1[0], v1[1]);
    const l2 = Math.hypot(v2[0], v2[1]);
    const angle = Math.acos(Math.max(-1, Math.min(1, (v1[0] * v2[0] + v1[1] * v2[1]) / (l1 * l2))));
    // Distance from the corner to the tangent points.
    const t = Math.min(radius / Math.tan(angle / 2), l1 / 2, l2 / 2);
    const r = t * Math.tan(angle / 2);
    const a: Point = [cur[0] + (v1[0] / l1) * t, cur[1] + (v1[1] / l1) * t];
    const b: Point = [cur[0] + (v2[0] / l2) * t, cur[1] + (v2[1] / l2) * t];
    const cross = v1[0] * v2[1] - v1[1] * v2[0];
    d += `${i === 0 ? "M" : "L"}${fmt(a[0])} ${fmt(a[1])}A${fmt(r)} ${fmt(r)} 0 0 ${cross < 0 ? 1 : 0} ${fmt(b[0])} ${fmt(b[1])}`;
  }
  return `${d}Z`;
}

/**
 * Four-point sparkle with concave sides. `pinch` (0–1) pulls the curves toward the center:
 * small values make thin rays, larger values a fuller star.
 */
export function sparklePath(cx: number, cy: number, r: number, pinch = 0.12): string {
  const k = r * pinch;
  const top = `${fmt(cx)} ${fmt(cy - r)}`;
  const right = `${fmt(cx + r)} ${fmt(cy)}`;
  const bottom = `${fmt(cx)} ${fmt(cy + r)}`;
  const left = `${fmt(cx - r)} ${fmt(cy)}`;
  const c = (x: number, y: number) => `${fmt(x)} ${fmt(y)}`;
  return (
    `M${top}` +
    `C${c(cx + k, cy - k)} ${c(cx + k, cy - k)} ${right}` +
    `C${c(cx + k, cy + k)} ${c(cx + k, cy + k)} ${bottom}` +
    `C${c(cx - k, cy + k)} ${c(cx - k, cy + k)} ${left}` +
    `C${c(cx - k, cy - k)} ${c(cx - k, cy - k)} ${top}Z`
  );
}

/** A ∞ loop centered on (cx, cy): half-width `w`, half-height `h`. */
export function infinityPath(cx: number, cy: number, w: number, h: number): string {
  const c = (x: number, y: number) => `${fmt(cx + x)} ${fmt(cy + y)}`;
  const lobe = w / 2;
  return (
    `M${c(0, 0)}` +
    `C${c(-lobe * 0.45, -h)} ${c(-w, -h)} ${c(-w, 0)}` +
    `C${c(-w, h)} ${c(-lobe * 0.45, h)} ${c(0, 0)}` +
    `C${c(lobe * 0.45, -h)} ${c(w, -h)} ${c(w, 0)}` +
    `C${c(w, h)} ${c(lobe * 0.45, h)} ${c(0, 0)}Z`
  );
}

/* ---------------------------------------------------------------------------
 * Shape constructors (keep mark tables readable)
 * ------------------------------------------------------------------------- */

export const path = (d: string, style: ShapeStyle = {}): MarkShape => ({ kind: "path", d, ...style });
export const circle = (cx: number, cy: number, r: number, style: ShapeStyle = {}): MarkShape => ({ kind: "circle", cx, cy, r, ...style });
export const ellipse = (cx: number, cy: number, rx: number, ry: number, style: ShapeStyle = {}): MarkShape => ({
  kind: "ellipse",
  cx,
  cy,
  rx,
  ry,
  ...style,
});
export const rect = (x: number, y: number, width: number, height: number, rx: number, style: ShapeStyle = {}): MarkShape => ({
  kind: "rect",
  x,
  y,
  width,
  height,
  rx,
  ...style,
});

/** Filled shape style. */
export const fill = (color: Paint, extra: ShapeStyle = {}): ShapeStyle => ({ fill: color, ...extra });

/** Round-capped, round-joined stroke with no fill. */
export const line = (color: Paint, width: number, extra: ShapeStyle = {}): ShapeStyle => ({
  fill: "none",
  stroke: color,
  strokeWidth: width,
  cap: "round",
  join: "round",
  ...extra,
});
