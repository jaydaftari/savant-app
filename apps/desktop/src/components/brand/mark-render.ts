/**
 * Renders mark specs into a tiny SVG node tree. Both outputs come from this one tree:
 *  - React (`MarkSvg`) turns nodes into elements,
 *  - `toSvgString` turns them into standalone markup for canvases and textures (lib/glyphs.ts).
 * Attribute names are React-style (camelCase); the string serializer maps them back to SVG names.
 */
import { AI_TILE, DATA_TILE, fmt, type Mark, type MarkGradient, type MarkShape, type Paint } from "./mark-kit";

export type IconVariant = "tile" | "glyph";
/** data: white app tile (sources) · ai-square: light violet app tile (AI apps) · ai-round: light violet disc (models). */
export type TileKind = "data" | "ai-square" | "ai-round";

export type SvgTag = "g" | "defs" | "path" | "circle" | "ellipse" | "rect" | "text" | "linearGradient" | "radialGradient" | "stop";

export interface SvgNode {
  tag: SvgTag;
  attrs: Record<string, string | number>;
  children?: SvgNode[];
  text?: string;
}

export interface IconRenderOptions {
  /** Rendered size in px — drives optical detail and the 1px tile hairline. */
  size: number;
  variant: IconVariant;
  tile?: TileKind;
  /** Prefix that makes gradient ids unique within a document. */
  idPrefix: string;
  /** Font for text shapes (monograms). */
  fontFamily?: string;
}

/** How much of a tile the mark occupies: a little more at small sizes so marks stay legible. */
export function tileScale(size: number): number {
  if (size <= 20) return 0.74;
  if (size <= 36) return 0.68;
  return 0.64;
}

/** The px size the mark itself is drawn at (used for optical detail). */
export function markPx(size: number, variant: IconVariant): number {
  return variant === "tile" ? size * tileScale(size) : size;
}

function visible(shape: MarkShape, px: number): boolean {
  const lod = shape.lod;
  if (!lod) return true;
  if (lod.min !== undefined && px < lod.min) return false;
  if (lod.max !== undefined && px >= lod.max) return false;
  return true;
}

function paint(value: Paint | undefined, prefix: string): string | undefined {
  if (value === undefined) return undefined;
  return value.startsWith("grad:") ? `url(#${prefix}-${value.slice(5)})` : value;
}

function shapeNode(shape: MarkShape, prefix: string, fontFamily: string): SvgNode {
  const attrs: Record<string, string | number> = {};
  switch (shape.kind) {
    case "path":
      attrs.d = shape.d;
      break;
    case "circle":
      Object.assign(attrs, { cx: fmt(shape.cx), cy: fmt(shape.cy), r: fmt(shape.r) });
      break;
    case "ellipse":
      Object.assign(attrs, { cx: fmt(shape.cx), cy: fmt(shape.cy), rx: fmt(shape.rx), ry: fmt(shape.ry) });
      break;
    case "rect":
      Object.assign(attrs, { x: fmt(shape.x), y: fmt(shape.y), width: fmt(shape.width), height: fmt(shape.height) });
      if (shape.rx) attrs.rx = fmt(shape.rx);
      break;
    case "text":
      Object.assign(attrs, {
        x: fmt(shape.x),
        y: fmt(shape.y),
        fontSize: fmt(shape.fontSize),
        fontWeight: shape.fontWeight ?? 600,
        fontFamily,
        textAnchor: "middle",
        dominantBaseline: "central",
      });
      break;
  }
  const fill = paint(shape.fill, prefix) ?? (shape.stroke ? "none" : "#000000");
  attrs.fill = fill;
  const stroke = paint(shape.stroke, prefix);
  if (stroke) {
    attrs.stroke = stroke;
    attrs.strokeWidth = fmt(shape.strokeWidth ?? 1);
    if (shape.cap) attrs.strokeLinecap = shape.cap;
    if (shape.join) attrs.strokeLinejoin = shape.join;
  }
  if (shape.fillRule) attrs.fillRule = shape.fillRule;
  if (shape.opacity !== undefined) attrs.opacity = fmt(shape.opacity);
  if (shape.transform) attrs.transform = shape.transform;
  return shape.kind === "text" ? { tag: "text", attrs, text: shape.text } : { tag: shape.kind, attrs };
}

function gradientNode(g: MarkGradient, prefix: string): SvgNode {
  const stops: SvgNode[] = g.stops.map((s) => ({
    tag: "stop",
    attrs: { offset: fmt(s.offset), stopColor: s.color, ...(s.opacity !== undefined ? { stopOpacity: fmt(s.opacity) } : {}) },
  }));
  if (g.kind === "linear") {
    return {
      tag: "linearGradient",
      attrs: { id: `${prefix}-${g.id}`, gradientUnits: "userSpaceOnUse", x1: fmt(g.x1), y1: fmt(g.y1), x2: fmt(g.x2), y2: fmt(g.y2) },
      children: stops,
    };
  }
  return {
    tag: "radialGradient",
    attrs: {
      id: `${prefix}-${g.id}`,
      gradientUnits: "userSpaceOnUse",
      cx: fmt(g.cx),
      cy: fmt(g.cy),
      r: fmt(g.r),
      ...(g.fx !== undefined ? { fx: fmt(g.fx) } : {}),
      ...(g.fy !== undefined ? { fy: fmt(g.fy) } : {}),
    },
    children: stops,
  };
}

/**
 * Tile background + an exact 1px inner hairline at the rendered size. Tiles are opaque (white for data
 * sources, light violet for AI), so React icons and raw strings painted onto canvases look the same.
 */
function tileNodes(kind: TileKind, size: number): SvgNode[] {
  const hair = 48 / Math.max(size, 1);
  const inset = hair / 2;
  const tile = kind === "data" ? DATA_TILE : AI_TILE;
  const edge = { fill: "none", stroke: tile.edge, strokeOpacity: fmt(tile.edgeOpacity), strokeWidth: fmt(hair) };
  if (kind === "ai-round") {
    return [
      { tag: "circle", attrs: { cx: 24, cy: 24, r: 24, fill: tile.fill } },
      { tag: "circle", attrs: { cx: 24, cy: 24, r: fmt(24 - inset), ...edge } },
    ];
  }
  return [
    { tag: "rect", attrs: { width: 48, height: 48, rx: tile.radius, fill: tile.fill } },
    { tag: "rect", attrs: { x: fmt(inset), y: fmt(inset), width: fmt(48 - hair), height: fmt(48 - hair), rx: fmt(tile.radius - inset), ...edge } },
  ];
}

/** The children of a `<svg viewBox="0 0 48 48">` for a mark at a size and variant. */
export function iconNodes(mark: Mark, opts: IconRenderOptions): SvgNode[] {
  const { size, variant, idPrefix, fontFamily = "inherit" } = opts;
  const px = markPx(size, variant);
  const drawn = mark.shapes.filter((s) => visible(s, px));
  // Only define gradients that a drawn shape actually paints with.
  const used = new Set(drawn.flatMap((s) => [s.fill, s.stroke]).filter((p) => p?.startsWith("grad:")).map((p) => p!.slice(5)));
  const shapes = drawn.map((s) => shapeNode(s, idPrefix, fontFamily));
  const gradients = (mark.gradients ?? []).filter((g) => used.has(g.id)).map((g) => gradientNode(g, idPrefix));

  if (variant === "glyph") {
    return gradients.length ? [{ tag: "defs", attrs: {}, children: gradients }, ...shapes] : shapes;
  }

  const s = tileScale(size);
  const t = fmt(24 * (1 - s));
  return [
    ...(gradients.length ? [{ tag: "defs", attrs: {}, children: gradients } satisfies SvgNode] : []),
    ...tileNodes(opts.tile ?? "data", size),
    { tag: "g", attrs: { transform: `translate(${t} ${t}) scale(${fmt(s)})` }, children: shapes },
  ];
}

/* ---------------------------------------------------------------------------
 * String serializer
 * ------------------------------------------------------------------------- */

const SVG_ATTR: Record<string, string> = {
  strokeWidth: "stroke-width",
  strokeLinecap: "stroke-linecap",
  strokeLinejoin: "stroke-linejoin",
  strokeOpacity: "stroke-opacity",
  fillOpacity: "fill-opacity",
  fillRule: "fill-rule",
  stopColor: "stop-color",
  stopOpacity: "stop-opacity",
  fontFamily: "font-family",
  fontSize: "font-size",
  fontWeight: "font-weight",
  textAnchor: "text-anchor",
  dominantBaseline: "dominant-baseline",
};

function escapeXml(value: string): string {
  return value.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

function nodeToString(node: SvgNode): string {
  const attrs = Object.entries(node.attrs)
    .map(([k, v]) => ` ${SVG_ATTR[k] ?? k}="${escapeXml(String(v))}"`)
    .join("");
  if (node.text !== undefined) return `<${node.tag}${attrs}>${escapeXml(node.text)}</${node.tag}>`;
  if (!node.children?.length) return `<${node.tag}${attrs}/>`;
  return `<${node.tag}${attrs}>${node.children.map(nodeToString).join("")}</${node.tag}>`;
}

/** A standalone `<svg>` document (viewBox 0 0 48 48) — safe for data URLs, canvases and textures. */
export function toSvgString(nodes: SvgNode[], opts: { size: number; title?: string }): string {
  const label = opts.title ? ` role="img" aria-label="${escapeXml(opts.title)}"` : "";
  const title = opts.title ? `<title>${escapeXml(opts.title)}</title>` : "";
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${fmt(opts.size)}" height="${fmt(opts.size)}" viewBox="0 0 48 48" fill="none"${label}>${title}${nodes
    .map(nodeToString)
    .join("")}</svg>`;
}
