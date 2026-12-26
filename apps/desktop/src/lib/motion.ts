"use client";

import { useEffect, useState, useSyncExternalStore } from "react";
import { useReducedMotion, type Transition } from "motion/react";

/**
 * Motion vocabulary. Motion explains the product: data moving into the vault, a few pieces
 * leaving it for a model, a panel opening because you asked. It is never decoration.
 */

/** Snappy UI response — toggles, menus, selection. */
export const springSnappy: Transition = { type: "spring", stiffness: 520, damping: 38, mass: 0.9 };
/** Panels, sheets, page pushes. */
export const springSoft: Transition = { type: "spring", stiffness: 260, damping: 32, mass: 1 };
/** Large spatial moves — vault expansion, files flying between folders. */
export const springGentle: Transition = { type: "spring", stiffness: 140, damping: 22, mass: 1 };

export const easeOutExpo = [0.16, 1, 0.3, 1] as const;
export const easeOutQuart = [0.25, 1, 0.5, 1] as const;

export const duration = {
  micro: 0.16,
  ui: 0.28,
  panel: 0.42,
  scene: 0.8,
} as const;

/** Fade + small rise for content swapped in response to an action (not for scroll-in reveals). */
export const swapIn = {
  initial: { opacity: 0, y: 6 },
  animate: { opacity: 1, y: 0 },
  exit: { opacity: 0, y: -4 },
  transition: { duration: duration.ui, ease: easeOutExpo },
} as const;

/** True when the person prefers reduced motion. Safe during SSR (returns false until mounted). */
export function usePrefersReducedMotion(): boolean {
  const reduced = useReducedMotion();
  return Boolean(reduced);
}

/** Matches a media query on the client. Returns `fallback` during SSR and the first render. */
export function useMediaQuery(query: string, fallback = false): boolean {
  const [matches, setMatches] = useState(fallback);
  useEffect(() => {
    const mql = window.matchMedia(query);
    const update = () => setMatches(mql.matches);
    update();
    mql.addEventListener("change", update);
    return () => mql.removeEventListener("change", update);
  }, [query]);
  return matches;
}

const noopSubscribe = () => () => {};

/**
 * False on the server and while hydrating, true on the client after that — use to gate client-only UI
 * and avoid hydration mismatch.
 */
export function useMounted(): boolean {
  return useSyncExternalStore(
    noopSubscribe,
    () => true,
    () => false,
  );
}
