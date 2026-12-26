/**
 * Where everything sits in each step. World units: a platter's radius is 1 (the logo's rx 12); the vault
 * is centered on its middle platter at the origin; +y is up and the camera looks from +z.
 *
 * The vault is built in logo units (components/brand/marks-logo.ts). Each platter ellipse is rx 12 / ry 3.8,
 * so the mark is seen from asin(3.8 / 12) ≈ 18.46° above; platters sit 6.5 apart on screen, the core one
 * gap above the top platter, and the ring (r 21, stroke 1.9) is centered 2 above the middle platter. In the
 * finale the core becomes the logo's ball (components/brand/logo-ball.ts): one source for its size, rim and
 * view in 2D and 3D.
 * The finale frames that view with a long lens so the 3D stack lines up with the 2D mark.
 */
import { Vector3 } from "three";
import { BALL_DISPLAY, BALL_VIEW, ballRimH } from "@/components/brand/logo-ball";
import type { ModelId, ServiceId } from "@/lib/types";
import { STEPS, type StepId } from "../steps";
import { COLOR } from "./kit";

export const STEP = Object.fromEntries(STEPS.map((s, i) => [s.id, i])) as Record<StepId, number>;
export const stepId = (index: number): StepId => STEPS[index]?.id ?? "intro";

const LOGO_ELEVATION = Math.asin(3.8 / 12);
const onScreen = (logoUnits: number) => logoUnits / 12 / Math.cos(LOGO_ELEVATION);

export const LOGO = {
  /** Platter spacing that reads like the logo from the finale's camera. */
  spacing: onScreen(6.5),
  /** The story's core, a plain sphere; for the finale it grows into the logo's display ball. */
  coreRadius: 3 / 12,
  /** The ≥ 96 px mark's ball (r 6.8), the size the finale lands on. */
  ballRadius: BALL_DISPLAY.R / 12,
  /** Its stickers stop at this height of the front cap (unit ball): outside it, the body's rim. */
  ballRimH: ballRimH(BALL_DISPLAY),
  /** One cube corner toward the viewer: 45° about its own up, seen from 24° above its equator. */
  ballView: BALL_VIEW,
  ringY: onScreen(2),
  ringRadius: 21 / 12,
  ringStroke: 1.9 / 12,
  /** Half the logo's 2.2 platter stroke: the rim tube, so its front half draws the logo's arc. */
  rimTube: 2.2 / 12 / 2,
};

/** The rim's outer radius — the platter's silhouette. */
export const RIM_OUTER = 1 + LOGO.rimTube;
/** White discs cap each rim, a hair above it, hiding the back of the rim as the logo does. */
export const DISC = { radius: 1.02, lift: LOGO.rimTube + 0.006 };

/* ---------------------------------------------------------------------------
 * Camera
 * ------------------------------------------------------------------------- */

export interface CameraPose {
  target: [number, number, number];
  /** Degrees; moves one way through steps 1–5 so Next always reads as forward. */
  azimuth: number;
  elevation: number;
  fov: number;
  /**
   * own: fitted to this step alone · shared: steps 2–5 share one distance (the largest fit among them), so the
   * vault stays one size and those steps only pan and tilt · logo: framed so the ring is a set size on screen.
   */
  frame: "own" | "shared" | "logo";
}

export const CAMERA: Record<StepId, CameraPose> = {
  intro: { target: [0, 0.25, 0], azimuth: -10, elevation: 14, fov: 27, frame: "own" },
  connect: { target: [0, 0.35, 0], azimuth: -4, elevation: 17, fov: 27, frame: "shared" },
  ask: { target: [0, 1.05, 0], azimuth: 0, elevation: 12, fov: 27, frame: "shared" },
  "any-ai": { target: [0.5, 1.05, 0], azimuth: 4, elevation: 13, fov: 27, frame: "shared" },
  control: { target: [0.3, 0.1, 0], azimuth: 12, elevation: 20, fov: 27, frame: "shared" },
  // A touch under 18.46° offsets what perspective remains at 13°.
  start: { target: [0, LOGO.ringY, 0], azimuth: 0, elevation: 18.1, fov: 13, frame: "logo" },
};

/** The finale's ring diameter on screen (px), from the stage's shorter side. */
export const logoRingPx = (width: number, height: number) => Math.min(300, Math.max(170, 0.44 * Math.min(width, height)));

/* ---------------------------------------------------------------------------
 * Vault
 * ------------------------------------------------------------------------- */

export interface VaultPose {
  spacing: number;
  /**
   * Per platter, top → bottom: null keeps its ring of cube stickers scrambled; a color solves the ring
   * into that one color.
   */
  solved: readonly [string | null, string | null, string | null];
  /** Quarter turns the platters have made by this step, like a cube's layers (the middle one turns back). */
  twist: number;
}

const SCRAMBLED = [null, null, null] as const;

export const VAULT: Record<StepId, VaultPose> = {
  intro: { spacing: 0.78, solved: SCRAMBLED, twist: 0 },
  connect: { spacing: LOGO.spacing, solved: SCRAMBLED, twist: 1 },
  ask: { spacing: LOGO.spacing, solved: SCRAMBLED, twist: 2 },
  "any-ai": { spacing: LOGO.spacing, solved: SCRAMBLED, twist: 3 },
  // Work and Startup solve into their vault colors; Personal, hidden from the AI, into the empty grey.
  control: { spacing: 1, solved: [COLOR.work, COLOR.startup, COLOR.ghostRim], twist: 3 },
  start: { spacing: LOGO.spacing, solved: SCRAMBLED, twist: 3 },
};

export const VAULT_NAMES = ["Work", "Startup", "Personal"] as const;
export const VAULT_DOTS = [COLOR.work, COLOR.startup, COLOR.personal] as const;

/* ---------------------------------------------------------------------------
 * The person's accounts
 * ------------------------------------------------------------------------- */

export const DATA_SERVICES: readonly ServiceId[] = [
  "gmail",
  "gdrive",
  "gcal",
  "youtube",
  "outlook",
  "teams",
  "slack",
  "notion",
  "github",
  "spotify",
  "dropbox",
  "chatgpt",
];

/**
 * "Intro": loose around the empty vault in three depth layers (neighbours alternate), so they read as
 * scattered rather than a ring of badges. Checked against the vault and each other at five stage sizes.
 */
export const SCATTER: Record<string, readonly [number, number, number]> = {
  slack: [2.23, 1.03, 1.45],
  notion: [2.11, 1.42, -1.29],
  outlook: [0.75, 2.21, -0.47],
  gcal: [-0.69, 2.31, 0.51],
  gmail: [-1.64, 1.62, -0.84],
  github: [-2.65, 0.51, -2.0],
  chatgpt: [-2.49, 0.05, 0.87],
  spotify: [-1.94, -1.27, -0.06],
  youtube: [-0.54, -2.04, -0.77],
  dropbox: [0.35, -1.35, 1.51],
  gdrive: [1.89, -1.32, 0.52],
  teams: [2.8, -0.63, -0.64],
};

/** On narrow stages four accounts sit this step out, so the rest stay big enough to recognise. */
export const NARROW_STAGE_PX = 520;
/** Below this stage height the scene goes compact (live.ts). */
export const COMPACT_STAGE_PX = 340;
export const NARROW_DROP: readonly ServiceId[] = ["notion", "github", "youtube", "teams"];
export const SCATTER_EDGE = { wide: 0.46, narrow: 0.575 };

/**
 * "Connect": accounts are filed in by sign-in — the Google ones together, then Microsoft, then the rest —
 * and the ChatGPT history last, after a beat, because it arrives as an import rather than a sign-in.
 * Seconds after the step starts.
 */
export const FILING_DELAY: Record<string, number> = Object.fromEntries(
  [
    { at: 0, group: ["gmail", "gdrive", "gcal", "youtube"] },
    { at: 0.28, group: ["outlook", "teams"] },
    { at: 0.5, group: ["slack", "notion", "github", "spotify", "dropbox"] },
    { at: 0.85, group: ["chatgpt"] },
  ].flatMap(({ at, group }) => group.map((service, k) => [service, at + k * 0.04])),
);

/** Deterministic jitter in [-1, 1], so each tile's tumble is the same on every visit. */
export function jitter(i: number, salt: number): number {
  const x = Math.sin(i * 12.9898 + salt * 78.233) * 43758.5453;
  return (x - Math.floor(x)) * 2 - 1;
}

/**
 * The example from the live landing page (components/landing/flow-how-art.tsx): the three sources rise
 * out of the core in "Ask" and stay put through "Any AI" — the same memory, whichever model answers.
 */
export const SOURCES: readonly { service: ServiceId; date: string; position: Vector3 }[] = [
  { service: "gmail", date: "May 12", position: new Vector3(-1.2, 2.05, 0.3) },
  { service: "gcal", date: "May 14", position: new Vector3(0, 2.25, 0.3) },
  { service: "chatgpt", date: "May 16", position: new Vector3(1.2, 2.05, 0.3) },
];
export const SOURCE_EDGE = 0.5;

export const QUESTION = "What did Sarah tell me about fundraising?";
export const ANSWER = "Raise once the prototype works, about $2.5M for 18–24 months of runway.";
/** The question and answer stack up from just above the middle source. */
export const ASK_ANCHOR = new Vector3(0, 2.25 + SOURCE_EDGE / 2 + 0.02, 0.3);

/* ---------------------------------------------------------------------------
 * AI models: a wheel on the right of the vault (AI lives on the right, your data in the middle)
 * ------------------------------------------------------------------------- */

export const MODELS: readonly { id: ModelId; name: string }[] = [
  { id: "claude", name: "Claude" },
  { id: "gpt", name: "GPT" },
  { id: "gemini", name: "Gemini" },
  { id: "llama", name: "Llama" },
  { id: "qwen", name: "Qwen" },
];

/** The docked (answering) model's chip diameter; waiting ones shrink with their distance from the dock. */
export const MODEL_SIZE = 0.5;
export const DOCK = new Vector3(2.1, 1.2, 0.3);

/**
 * Seconds into "Any AI" at which the wheel turns: Claude answers, then GPT, then it rests — one turn, so each
 * stays long enough to read in a five-second step. With reduced motion Claude simply stays docked.
 */
export const MODEL_TURNS_AT = [2.4] as const;
/** Seconds into "Any AI" by which the first model (Claude) has docked. */
export const FIRST_DOCK_AT = 0.95;

/**
 * A point on the model wheel. u = 0 is the dock; u = 1 is the next model waiting below, u = -1 the one that
 * just answered, above. The wheel curves back into the scene away from the dock.
 */
export function wheelPoint(u: number, out = new Vector3()): Vector3 {
  const a = u * 0.58;
  return out.set(DOCK.x + 0.18 * u * u, DOCK.y - Math.sin(a) * 1.25, DOCK.z - 1.25 + Math.cos(a) * 1.25);
}

/** Size on the wheel: full at the dock, smaller further round, gone past two slots. */
export function wheelScale(u: number): number {
  const d = Math.abs(u);
  if (d >= 2.6) return 0;
  if (d <= 1) return 1 - 0.32 * d;
  if (d <= 2) return 0.68 - 0.23 * (d - 1);
  return 0.45 * (1 - (d - 2) / 0.6);
}

/** Claude in "Control": to the right of the vault, between Work and Startup. */
export const CONTROL_AI = new Vector3(2.25, 0.55, 0.4);

/** Where things wait out of sight: pushed back into the fog. */
export const FOG_DEPTH = 3.5;
