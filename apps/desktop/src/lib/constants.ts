import type { DemoUser } from "./types";

/**
 * The demo's fixed "now". Every relative time ("2 days ago", "last year", "six months ago")
 * is computed from this so the demo is deterministic and server/client renders match.
 * 9:41 — the time on every Apple product shot.
 */
export const DEMO_NOW = "2026-10-01T09:41:00-07:00";
export const DEMO_NOW_MS = Date.parse(DEMO_NOW);

export const DEMO_USER: DemoUser = {
  name: "Alex Morgan",
  email: "alex.morgan@gmail.com",
  initials: "AM",
};

export const PRODUCT_NAME = "Savant";

/** localStorage key for the persisted demo state. Bump the suffix when the seed shape changes. */
export const STORE_KEY = "savant-demo-v1";

/** Plan capacity for the storage meter (illustrative). */
export const PLAN_BYTES = 100 * 1024 ** 3;
