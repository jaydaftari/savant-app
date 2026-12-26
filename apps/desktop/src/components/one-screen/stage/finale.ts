/**
 * The finale's timeline ("Start"), apart from the scene so its invariants can be tested: the colors gather
 * from the rings into the ball, then everything flattens into a drawing of the logo (director.tsx).
 */
import { Vector3, type Object3D } from "three";
import { BALL_VIEW, type BallSticker3D } from "@/components/brand/logo-ball";
import { smoothstep, easeInOutCubic } from "./kit";

/** Seconds into "Start": the scene flattens into flat color over this window. */
export const FLATTEN = [0.9, 1.4] as const;
/**
 * The colors gather from 0.1 s and are all in the ball by 0.85 s, before the flatten. Each part of the move
 * is a window of that progress, so leaving the step plays it all back quickly in reverse.
 */
export const GATHER = [0.1, 0.85] as const;
/** The rings drain to plain slate, bottom one first (top → bottom here): the colors rise toward the ball. */
const DRAIN = [
  [0.3, 0.8],
  [0.15, 0.65],
  [0, 0.5],
] as const;
/** The core grows to the logo's ball and lets its blue go as the first stickers fade in over it. */
const GROW = [0, 0.55] as const;
const UNBLUE = [0, 0.45] as const;
/** The stickers fill in over this window, each one over FILL_RAMP of it (fillOrder says when). */
const FILL = [0.25, 1] as const;
export const FILL_RAMP = 0.25;
/** The top layer's quarter turn into place, once the stickers facing you have filled in. */
const TURN = [0.55, 0.95] as const;

export interface GatherPose {
  /** Per ring, top → bottom: how far its stickers have drained to the body's slate. */
  drain: [number, number, number];
  /** How far the core has grown from its story size to the logo's ball. */
  grow: number;
  /** How far its blue has gone. */
  unblue: number;
  /** Progress through the fill window; each sticker's own fill is stickerFill(fillAt, filled). */
  filled: number;
  /** How far the top layer still has to turn (radians, it turns back by this much). */
  quarter: number;
}

/** The gather at progress `g` (0…1), written into `out` (the stage allocates nothing per frame). */
export function gatherPose(g: number, out: GatherPose): GatherPose {
  for (let i = 0; i < 3; i++) out.drain[i] = smoothstep(DRAIN[i]![0], DRAIN[i]![1], g);
  out.grow = smoothstep(GROW[0], GROW[1], g);
  out.unblue = smoothstep(UNBLUE[0], UNBLUE[1], g);
  out.filled = (g - FILL[0]) / (FILL[1] - FILL[0]);
  out.quarter = (1 - easeInOutCubic(smoothstep(TURN[0], TURN[1], g))) * (Math.PI / 2);
  return out;
}

export const stickerFill = (fillAt: number, filled: number) => smoothstep(fillAt, fillAt + FILL_RAMP, filled);

/** Whether a ball sticker is in the top layer, the one that turns. */
export const inTopLayer = (sticker: BallSticker3D) => sticker.centre[1] > 0.25;

/**
 * Where in the fill each sticker starts to color in: the corner facing you first, then outward round to the
 * back of the ball. The top layer is counted where it waits while it fills, a quarter turn back, so the sweep
 * starts from what you actually see; the turn then brings the mist corner round into place.
 */
export function fillOrder(stickers: readonly BallSticker3D[]): number[] {
  const corner = new Vector3(-1, 1, 1).normalize();
  const up = new Vector3(0, 1, 0);
  const away = stickers.map((s) => {
    const at = new Vector3(...s.centre);
    if (inTopLayer(s)) at.applyAxisAngle(up, -Math.PI / 2);
    return Math.acos(Math.min(1, corner.dot(at)));
  });
  const [near, far] = [Math.min(...away), Math.max(...away)];
  return away.map((a) => ((1 - FILL_RAMP) * (a - near)) / (far - near));
}

const RAD = Math.PI / 180;

/**
 * Turns the ball so one cube corner faces the camera from the 2D mark's own angle: `aim` turns to the
 * camera's azimuth; `turn` (its child) tilts by what the camera's elevation lacks of the mark's, then takes
 * the mark's yaw — so camera × ball is exactly the mark's view (logo-ball.ts toView). `eye` is the camera
 * from the ball's centre, in `aim`'s parent's space.
 */
export function aimBall(aim: Object3D, turn: Object3D, eye: Vector3) {
  aim.rotation.y = Math.atan2(eye.x, eye.z);
  turn.rotation.set(BALL_VIEW.elevation * RAD - Math.asin(eye.y / eye.length()), BALL_VIEW.yaw * RAD, 0);
}
