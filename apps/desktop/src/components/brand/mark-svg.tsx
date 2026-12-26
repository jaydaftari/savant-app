/**
 * Renders a mark spec as an inline <svg>. Works in Server and Client Components (only useId/useMemo).
 * Gradient ids are unique per instance so icons inside hidden subtrees never break each other.
 * White data tiles get a very soft drop shadow (CSS, so it can fall outside the 48 grid); AI tiles stay flat.
 */
import { createElement, useId, useMemo, type ReactNode } from "react";
import { cn } from "@/lib/cn";
import type { Mark } from "./mark-kit";
import { iconNodes, type IconVariant, type SvgNode, type TileKind } from "./mark-render";

export interface MarkSvgProps {
  mark: Mark;
  /** Rendered size in px; also selects the optical detail level. */
  size: number;
  variant?: IconVariant;
  tile?: TileKind;
  /** Accessible label; when omitted the icon is decorative (aria-hidden). */
  title?: string;
  className?: string;
  /** Extra SVG drawn on top in the 48×48 grid (e.g. the logo's breathing ball). */
  children?: ReactNode;
}

/** Smallest size we render at; anything smaller is unreadable. */
const MIN_SIZE = 8;

/**
 * Lifts a white tile off white panels: a crisp contact shadow, plus a soft spread at larger sizes.
 * Classes (not inline styles) so a consumer's ring-* composes with it and shadow-* overrides it.
 */
function tileShadow(px: number): string {
  if (px < 24) return "shadow-[0_1px_1.5px_rgb(15_23_42/0.07)]";
  if (px < 40) return "shadow-[0_1px_2px_rgb(15_23_42/0.06),0_2px_6px_-2px_rgb(15_23_42/0.08)]";
  return "shadow-[0_1px_2px_rgb(15_23_42/0.05),0_6px_14px_-6px_rgb(15_23_42/0.12)]";
}

export function MarkSvg({ mark, size, variant = "glyph", tile = "data", title, className, children }: MarkSvgProps) {
  const reactId = useId();
  const idPrefix = `ghai${reactId.replace(/[^a-zA-Z0-9_-]/g, "")}`;
  const px = Math.max(MIN_SIZE, size);
  const nodes = useMemo(() => iconNodes(mark, { size: px, variant, tile, idPrefix }), [mark, px, variant, tile, idPrefix]);

  return (
    <svg
      width={px}
      height={px}
      viewBox="0 0 48 48"
      fill="none"
      focusable="false"
      role={title ? "img" : undefined}
      aria-label={title || undefined}
      aria-hidden={title ? undefined : true}
      className={cn(
        "inline-block shrink-0 align-middle select-none",
        // The tile's corner radius (11 of 48), so the shadow follows the rounded square.
        variant === "tile" && tile === "data" && ["rounded-[22.92%]", tileShadow(px)],
        className,
      )}
    >
      {nodes.map(renderNode)}
      {children}
    </svg>
  );
}

/** A rendered SvgNode as a React element (also used for marks drawn inside an animated group). */
export function renderNode(node: SvgNode, key: number): ReactNode {
  const content = node.text !== undefined ? node.text : node.children?.map(renderNode);
  return createElement(node.tag, { key, ...node.attrs }, content);
}
