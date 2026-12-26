/**
 * The stage's shared, per-frame state: one plain object per scene, written and read only inside useFrame
 * (never during render). Frame order is fixed by useFrame priority, so every reader sees this frame's
 * values:
 *   -10 director   — the step timeline, dips, idle motion, fog, and whether to keep rendering
 *    -9 camera rig — framing and camera pose
 *    -5 actors     — vault, account tiles, model tiles
 *    -1 annotations — threads, and the DOM chips pinned to the scene
 */
import { Vector3 } from "three";
import { DATA_SERVICES, LOGO, MODELS } from "./poses";

export interface SceneLive {
  /* Timeline (director) */
  step: number;
  prev: number;
  /** Clock time of the last step change (−∞ before the first). */
  changedAt: number;
  /**
   * Seconds since the last step change, in animation time: it advances by `dt` each frame (not the wall
   * clock), so a long pause — a hidden tab, a slow frame — never skips the scene past its own motion.
   */
  since: number;
  /** This frame's time step (s), clamped; the first frame after a pause counts as one ordinary frame. */
  dt: number;
  /** The canvas's opacity this frame (dips, the finale's cross-fade): the DOM chips follow it. */
  canvasOpacity: number;
  /** No step change yet: the page just loaded. */
  first: boolean;
  reduced: boolean;
  /** True for exactly one frame: jump straight to the step's pose (after a dip, or on the first frame). */
  snap: boolean;
  /** A dip is fading out: hold every actor still until the snap. */
  hold: boolean;
  /** 0…1 envelope for idle motion: in after a step settles, out again so all motion ends within 5 s. */
  ambient: number;
  /** "Start": 0 = the 3D vault · 1 = flattened into a flat drawing of the logo. */
  flatten: number;
  /** 0…1: the finale's SVG mark cross-fading in over the canvas. */
  logo: number;
  /** A dip (fade out, snap, fade in) is under way. */
  dipping: boolean;

  /* Stage (director) */
  width: number;
  height: number;
  /** Clock time the stage last changed size: keep rendering briefly so chips re-measure and the camera re-frames. */
  resizedAt: number;
  /** Narrow stage: fewer accounts in "Intro", no date captions. */
  narrow: boolean;
  /**
   * Short stage (a phone with its toolbars showing, a phone on its side): each step is framed on its own,
   * chips shrink further, and "Ask"/"Any AI" show only the question or who answered.
   */
  compact: boolean;
  /** DOM chips shrink a little on short stages — never below 90 %, so their text stays readable. */
  chipScale: number;

  /* Camera (rig) */
  azimuth: number;
  distance: number;

  /* Vault */
  spacing: number;
  /** 0…1 share of the accounts that have landed in the vault. */
  arrived: number;

  /* Actors */
  tiles: Vector3[];
  tileScale: number[];
  models: Vector3[];
  modelScale: number[];
  /** Index (into MODELS) of the model in the dock. */
  docked: number;

  /** Measured DOM chip sizes (px, before chipScale), for the camera fit. */
  chips: Record<string, { w: number; h: number }>;
}

export function createLive(): SceneLive {
  return {
    step: 0,
    prev: 0,
    changedAt: -Infinity,
    since: 1e6,
    dt: 1 / 60,
    canvasOpacity: 1,
    first: true,
    reduced: false,
    snap: true,
    hold: false,
    ambient: 0,
    flatten: 0,
    logo: 0,
    dipping: false,
    width: 1,
    height: 1,
    resizedAt: 0,
    narrow: false,
    compact: false,
    chipScale: 1,
    azimuth: 0,
    distance: 10,
    spacing: LOGO.spacing,
    arrived: 0,
    tiles: DATA_SERVICES.map(() => new Vector3()),
    tileScale: DATA_SERVICES.map(() => 0),
    models: MODELS.map(() => new Vector3()),
    modelScale: MODELS.map(() => 0),
    docked: 0,
    chips: {},
  };
}

/** DOM the scene drives: the canvas wrapper (dips, the finale's cross-fade) and the overlay's chips. */
export interface DomRegistry {
  canvas: HTMLElement | null;
  chips: Record<string, HTMLElement | null>;
  /** The model names inside "Answered by …" (the answer card's header, and the compact pill). */
  modelNames: Record<string, HTMLElement | null>;
}

export const createDomRegistry = (): DomRegistry => ({ canvas: null, chips: {}, modelNames: {} });
