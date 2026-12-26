"use client";

/**
 * The camera (priority −9). It eases the step's target, angles, lens and framing — never the distance
 * itself — through two dampers in series (an S-curve that starts and stops gently), then works the distance
 * out every frame from framing and lens. So the finale's lens change is a dolly zoom: the long lens flattens
 * the stack into the flat logo while the ring keeps its size on screen.
 *
 * Framing is "visible half-height at the target". Steps 2–5 share one (the largest fit among them), so the
 * vault stays the same size while the camera pans and tilts between them; "Intro" is fitted to its scatter;
 * the finale is set by the ring's size on screen.
 */
import { useFrame } from "@react-three/fiber";
import { useRef, type RefObject } from "react";
import { MathUtils, PerspectiveCamera, Vector3 } from "three";
import { STEPS } from "../steps";
import { aim, fitDistance } from "./fit";
import { Smooth2 } from "./kit";
import type { SceneLive } from "./live";
import { CAMERA, LOGO, STEP, logoRingPx, stepId } from "./poses";

const SMOOTH_TIME = 0.28;
/** Seconds the Intro → Connect zoom waits for the accounts to start filing in. */
const FILING_ZOOM_WAIT = 0.7;
/** Portrait stages: a step may frame closer than the shared distance, down to this fraction of it. */
const SHARED_FLOOR = 0.72;
const SHARED = STEPS.filter((s) => CAMERA[s.id].frame === "shared").map((s) => s.id);

interface Rig {
  /** The stage's size and mode: a change re-frames at once. */
  stageKey: string;
  /** Measured chip sizes: a change re-frames smoothly (the camera is usually moving then anyway). */
  chipKey: string;
  /** Visible half-height at the target, per step. */
  framing: number[];
  tx: Smooth2;
  ty: Smooth2;
  tz: Smooth2;
  azimuth: Smooth2;
  elevation: Smooth2;
  fov: Smooth2;
  half: Smooth2;
}

const target = new Vector3();

/** Recomputes the per-step framing when the stage or any chip changes size. */
function framings(live: SceneLive): number[] {
  const tanHalf = (fov: number) => Math.tan(MathUtils.degToRad(fov / 2));
  // Steps 2–5 share the largest fit, so the vault keeps one size while the camera pans between them. On short
  // stages they differ too much for that: each is framed on its own. On portrait stages each gets its own
  // fit too, but never closer than SHARED_FLOOR of the shared one, so the vault grows where there is room
  // (Connect) without jumping in size from step to step.
  const own = (id: (typeof SHARED)[number]) => fitDistance(id, live) * tanHalf(CAMERA[id].fov);
  const shared = Math.max(...SHARED.map(own));
  const portrait = live.width < live.height;
  return STEPS.map((s) => {
    const pose = CAMERA[s.id];
    if (pose.frame === "shared") {
      if (live.compact) return own(s.id);
      return portrait ? Math.max(own(s.id), SHARED_FLOOR * shared) : shared;
    }
    if (pose.frame === "own") return fitDistance(s.id, live) * tanHalf(pose.fov);
    return (LOGO.ringRadius * live.height) / logoRingPx(live.width, live.height);
  });
}

const stageKeyOf = (live: SceneLive) => `${live.width}x${live.height}|${live.narrow}|${live.compact}|${live.chipScale.toFixed(2)}`;

const chipKeyOf = (live: SceneLive) =>
  Object.entries(live.chips)
    .map(([k, { w, h }]) => `${k}:${Math.round(w / 4)}x${Math.round(h / 4)}`)
    .sort()
    .join(",");

export function CameraRig({ liveRef }: { liveRef: RefObject<SceneLive> }) {
  const rig = useRef<Rig | null>(null);

  useFrame((state) => {
    const live = liveRef.current;
    const camera = state.camera;
    if (!(camera instanceof PerspectiveCamera)) return;
    const dt = liveRef.current.dt;
    const pose = CAMERA[stepId(live.step)];

    const stageKey = stageKeyOf(live);
    const chipKey = chipKeyOf(live);
    if (!rig.current) {
      camera.layers.enable(1);
      const half = framings(live);
      rig.current = {
        stageKey,
        chipKey,
        framing: half,
        tx: new Smooth2(pose.target[0]),
        ty: new Smooth2(pose.target[1]),
        tz: new Smooth2(pose.target[2]),
        azimuth: new Smooth2(pose.azimuth),
        elevation: new Smooth2(pose.elevation),
        fov: new Smooth2(pose.fov),
        half: new Smooth2(half[live.step]!),
      };
    } else if (rig.current.stageKey !== stageKey) {
      // A resize re-frames at once: the canvas only draws a few more frames after one.
      rig.current.stageKey = stageKey;
      rig.current.chipKey = chipKey;
      rig.current.framing = framings(live);
      rig.current.half.snap(rig.current.framing[live.step]!);
    } else if (rig.current.chipKey !== chipKey) {
      rig.current.chipKey = chipKey;
      rig.current.framing = framings(live);
    }
    const r = rig.current;
    const half = r.framing[live.step]!;

    if (live.snap) {
      r.tx.snap(pose.target[0]);
      r.ty.snap(pose.target[1]);
      r.tz.snap(pose.target[2]);
      r.azimuth.snap(pose.azimuth);
      r.elevation.snap(pose.elevation);
      r.fov.snap(pose.fov);
      r.half.snap(half);
    } else if (!live.hold && !(live.prev === STEP.start && live.since < 0.3)) {
      r.tx.to(pose.target[0], SMOOTH_TIME, dt);
      r.ty.to(pose.target[1], SMOOTH_TIME, dt);
      r.tz.to(pose.target[2], SMOOTH_TIME, dt);
      r.azimuth.to(pose.azimuth, SMOOTH_TIME, dt);
      r.elevation.to(pose.elevation, SMOOTH_TIME, dt);
      r.fov.to(pose.fov, SMOOTH_TIME, dt);
      // Intro → Connect: zoom in only once the accounts are on their way, or the closer framing would push
      // the scattered ones off the stage edges first.
      const filing = live.step === STEP.connect && live.prev === STEP.intro && live.since < FILING_ZOOM_WAIT;
      if (!filing) r.half.to(half, SMOOTH_TIME, dt);
    }

    const fov = r.fov.value;
    const distance = r.half.value / Math.tan(MathUtils.degToRad(fov / 2));
    if (camera.fov !== fov || camera.aspect !== live.width / live.height) {
      camera.fov = fov;
      camera.aspect = live.width / live.height;
    }
    camera.near = Math.max(0.1, distance * 0.1);
    camera.far = distance * 3 + 10;
    camera.updateProjectionMatrix();
    aim(camera, target.set(r.tx.value, r.ty.value, r.tz.value), r.azimuth.value, r.elevation.value, distance);
    // The chips are projected later this frame: give them this frame's camera, not last frame's.
    camera.updateMatrixWorld();

    live.azimuth = r.azimuth.value;
    live.distance = distance;
  }, -9);

  return null;
}
