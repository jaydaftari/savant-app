"use client";

/**
 * The logo's ball, gently breathing: it swells a touch and settles while the mark is on screen. It holds
 * still when the person prefers reduced motion, and pauses whenever the logo scrolls out of view. The
 * shapes are the static mark's own (LOGO_BALL at this size), so the animated logo never differs from it.
 */
import { useMemo, useRef } from "react";
import { motion, useInView } from "motion/react";
import { usePrefersReducedMotion } from "@/lib/motion";
import { iconNodes } from "./mark-render";
import { renderNode } from "./mark-svg";
import { LOGO_BALL } from "./marks-logo";

// Every loop starts and ends at the resting state, so starting or stopping the breath never jumps.
const BREATHE = { duration: 3.2, ease: "easeInOut", repeat: Infinity } as const;
const STILL = { duration: 0 } as const;
const REST = { scale: 1 } as const;
const BREATH = { scale: [1, 1.04, 1] };
/** Scale around the ball's own center: the group's fill box is its body disc. */
const CENTERED = { transformBox: "fill-box", transformOrigin: "center" } as const;

export function LogoBallBreath({ size }: { size: number }) {
  const ref = useRef<SVGGElement>(null);
  const inView = useInView(ref, { margin: "48px" });
  const reduced = usePrefersReducedMotion();
  const breathing = inView && !reduced;
  // No gradients in the ball, so the id prefix is never written out.
  const nodes = useMemo(() => iconNodes(LOGO_BALL, { size, variant: "glyph", idPrefix: "ghai-ball" }), [size]);

  return (
    <motion.g ref={ref} style={CENTERED} initial={false} animate={breathing ? BREATH : REST} transition={breathing ? BREATHE : STILL}>
      {nodes.map(renderNode)}
    </motion.g>
  );
}
