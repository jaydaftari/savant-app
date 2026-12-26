/**
 * Raw SVG markup for Savant marks — for places React can't render into (canvas textures,
 * sprites, data URLs). Built from the same specs and renderer as the React icons
 * (components/brand/marks.ts + mark-render.ts), so a texture always matches its ServiceIcon / ModelIcon.
 *
 * Light theme: data sources sit on a white tile with a 1px slate hairline, AI models and AI apps on a
 * light violet tile; the logo is ink with plain platters and a pastel Rubik's-cube ball. The React tiles
 * add a soft CSS drop shadow that a standalone string can't carry, so draw your own shadow under a string
 * if the surface needs one.
 *
 * Strings are standalone documents: xmlns, explicit width/height (needed to draw an SVG image onto a
 * canvas), viewBox "0 0 48 48", unique gradient ids, no CSS variables, no external fonts for marks.
 */
import { iconNodes, toSvgString, type IconVariant, type TileKind } from "@/components/brand/mark-render";
import {
  FILE_MARKS,
  LOGO_MARK,
  MODEL_MARKS,
  PROVIDER_MARKS,
  SERVICE_MARKS,
  SERVICE_TONE,
  UNKNOWN_SOURCE_MARK,
  clientMark,
  monogramMark,
  type Mark,
} from "@/components/brand/marks";
import type { ClientId, FileType, ModelId, ProviderId, ServiceId } from "./types";

export interface GlyphSvgOptions {
  /** tile (default): the opaque app-icon tile · glyph: the bare mark on a transparent background. */
  variant?: IconVariant;
  /** Pixel size written to width/height (default 96). Also picks the optical detail level. */
  size?: number;
  /** Accessible name, embedded as <title>. */
  title?: string;
}

const DEFAULT_SIZE = 96;
const MONOGRAM_FONT = "Archivo, ui-sans-serif, system-ui, -apple-system, sans-serif";
/** Strings are pure functions of their inputs; cache them, within a bound. */
const cache = new Map<string, string>();
const CACHE_LIMIT = 512;

function render(key: string, mark: Mark, tile: TileKind, opts: GlyphSvgOptions, forceVariant?: IconVariant): string {
  const size = opts.size ?? DEFAULT_SIZE;
  const variant = forceVariant ?? opts.variant ?? "tile";
  const cacheKey = `${key}|${variant}|${size}|${opts.title ?? ""}`;
  const hit = cache.get(cacheKey);
  if (hit) return hit;
  // Unique per mark, variant and size, so strings inlined side by side never share a gradient id.
  const idPrefix = `ghai-${key.replace(/[^a-zA-Z0-9_-]/g, "-")}-${variant}-${size}`;
  const svg = toSvgString(iconNodes(mark, { size, variant, tile, idPrefix, fontFamily: MONOGRAM_FONT }), { size, title: opts.title });
  if (cache.size >= CACHE_LIMIT) cache.clear();
  cache.set(cacheKey, svg);
  return svg;
}

/** A complete <svg> string (viewBox 0 0 48 48) of the service's white tile — or the bare mark with `variant: "glyph"`. */
export function serviceGlyphSvg(service: ServiceId, opts: GlyphSvgOptions = {}): string {
  const mark = Object.hasOwn(SERVICE_MARKS, service) ? SERVICE_MARKS[service] : UNKNOWN_SOURCE_MARK;
  return render(`service-${service}`, mark, "data", opts);
}

/** A complete <svg> string of a provider's mark (Google, Microsoft, Meta… or its single service). */
export function providerGlyphSvg(provider: ProviderId, opts: GlyphSvgOptions = {}): string {
  const mark = Object.hasOwn(PROVIDER_MARKS, provider) ? PROVIDER_MARKS[provider] : UNKNOWN_SOURCE_MARK;
  return render(`provider-${provider}`, mark, "data", opts);
}

/** A complete <svg> string (viewBox 0 0 48 48) of the model mark on its light violet disc — always in the AI family. */
export function modelGlyphSvg(model: ModelId, opts: GlyphSvgOptions = {}): string {
  const mark = Object.hasOwn(MODEL_MARKS, model) ? MODEL_MARKS[model] : monogramMark(model);
  return render(`model-${model}`, mark, "ai-round", opts);
}

/** A complete <svg> string of an AI app's mark on its light violet tile (unknown apps get a monogram). */
export function clientGlyphSvg(client: ClientId, opts: GlyphSvgOptions & { name?: string } = {}): string {
  return render(`client-${client}-${opts.name ?? ""}`, clientMark(client, opts.name), "ai-square", opts);
}

/** A complete <svg> string of a file-type icon (always the bare glyph) — for the data objects that flow into the vault. */
export function fileTypeGlyphSvg(type: FileType, opts: Omit<GlyphSvgOptions, "variant"> = {}): string {
  const mark = Object.hasOwn(FILE_MARKS, type) ? FILE_MARKS[type] : FILE_MARKS.text;
  return render(`file-${type}`, mark, "data", opts, "glyph");
}

/** A complete <svg> string of the Savant mark: shadow-grey ring, ink platters, the Rubik's-cube ball, transparent background. */
export function logoMarkSvg(opts: Omit<GlyphSvgOptions, "variant"> = {}): string {
  return render("logo", LOGO_MARK, "data", opts, "glyph");
}

/** `data:` URL for an SVG string — e.g. `new Image().src = svgDataUrl(serviceGlyphSvg("gmail"))`. */
export function svgDataUrl(svg: string): string {
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

/** Brand-adjacent accent color per service, readable on white (for streams, particles and dots). */
export const SERVICE_COLOR: Record<ServiceId, string> = SERVICE_TONE;
