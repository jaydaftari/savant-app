"use client";

/**
 * Runs first every frame (priority −10) and keeps the stage's timeline in `live`:
 * - Step changes. Neighbouring steps play their choreography. A jump of three or more steps (or Start over)
 *   dips instead: the canvas fades out, every actor snaps to the new pose, and it fades back in — replaying
 *   five steps at once would be noise. With reduced motion every change is a quick dip; nothing travels.
 * - Idle motion fades in once a step settles and out again, so all motion ends within five seconds of a
 *   change (WCAG 2.2.2). After that the canvas stops rendering until something changes (frameloop "demand").
 * - "Start": the scene flattens into a flat drawing of the logo, then the canvas cross-fades to the real SVG
 *   mark laid exactly over it.
 * - Fog that tracks the camera, so the back of the scene melts into the page at any distance.
 */
import { useFrame, useThree } from "@react-three/fiber";
import { useEffect, type RefObject } from "react";
import { Fog } from "three";
import { FLATTEN } from "./finale";
import { COLOR, approach, clamp01, smoothstep } from "./kit";
import type { DomRegistry, SceneLive } from "./live";
import { COMPACT_STAGE_PX, NARROW_STAGE_PX, STEP } from "./poses";

const DIP = { out: 0.18, in: 0.32 };
const DIP_REDUCED = { out: 0.11, in: 0.14 };
/** Seconds after a change during which something may still move (choreography, then idle motion). */
const BUSY_S = 5.4;
const BUSY_REDUCED_S = 0.6;
/** Frames to keep drawing after a resize: chips re-measure, the camera re-frames, the overlay follows. */
const RESIZE_SETTLE_S = 0.5;
/**
 * The finale: once the scene has flattened (FLATTEN, finale.ts) the SVG mark fades in over the still-opaque
 * canvas from 2.0 s, then the canvas fades out beneath it.
 */
const LOGO_IN = [2.0, 2.2] as const;
const CANVAS_OUT = [2.2, 2.45] as const;

export function Director({
  step,
  reduced,
  liveRef,
  domRef,
}: {
  step: number;
  reduced: boolean;
  liveRef: RefObject<SceneLive>;
  domRef: RefObject<DomRegistry>;
}) {
  // A step change re-renders this component but changes no scene props: ask for a frame explicitly.
  const invalidate = useThree((s) => s.invalidate);
  useEffect(() => {
    invalidate();
  }, [step, reduced, invalidate]);

  useFrame((state, delta) => {
    const live = liveRef.current;
    const now = state.clock.elapsedTime;
    // One time step for everyone. A frame after a pause (hidden tab, idle canvas) counts as an ordinary one.
    const dt = delta > 0.25 ? 1 / 60 : Math.min(delta, 0.1);
    live.dt = dt;
    live.reduced = reduced;
    live.snap = false;

    if (state.size.width !== live.width || state.size.height !== live.height) live.resizedAt = now;
    live.width = state.size.width;
    live.height = state.size.height;
    live.narrow = state.size.width < NARROW_STAGE_PX;
    live.compact = state.size.height < COMPACT_STAGE_PX;
    live.chipScale = Math.min(1, Math.max(0.9, state.size.height / 600));

    if (!Number.isFinite(live.changedAt)) {
      // First frame: start at the step's pose; the page's opening drift plays from here.
      live.step = step;
      live.prev = step;
      live.changedAt = now;
      live.since = 0;
      live.snap = true;
    } else if (step !== live.step) {
      const jump = Math.abs(step - live.step);
      live.prev = live.step;
      live.step = step;
      live.first = false;
      // A change during a dip keeps dipping (it was heading somewhere not yet shown), continuing from the
      // canvas's current opacity rather than popping back.
      const wasDipping = live.dipping;
      live.dipping = wasDipping || reduced || jump >= 3;
      live.changedAt = now;
      // A dip starts the new step's timeline once the canvas has faded out.
      const out = (reduced ? DIP_REDUCED : DIP).out;
      live.since = live.dipping ? -out * (wasDipping ? Math.min(1, live.canvasOpacity) : 1) : 0;
    } else {
      live.since += dt;
    }

    // Dips: hold still while fading out, snap at the bottom, fade back in.
    let canvasOpacity = 1;
    if (live.dipping) {
      const d = reduced ? DIP_REDUCED : DIP;
      if (live.since < 0) {
        live.hold = true;
        canvasOpacity = clamp01(-live.since / d.out);
      } else {
        if (live.hold) live.snap = true;
        live.hold = false;
        canvasOpacity = smoothstep(0, d.in, live.since);
        if (live.since >= d.in) live.dipping = false;
      }
    } else {
      live.hold = false;
    }

    // Idle motion: in after the step settles, out before five seconds.
    live.ambient = reduced ? 0 : smoothstep(1.0, 1.8, live.since) * (1 - smoothstep(4.2, 5.0, live.since));

    // The finale. Leaving it, the 3D comes straight back and un-flattens quickly.
    const atStart = live.step === STEP.start && !live.hold;
    const flat = atStart ? (reduced ? 1 : smoothstep(FLATTEN[0], FLATTEN[1], live.since)) : 0;
    live.flatten = flat >= live.flatten ? flat : approach(live.flatten, flat, 14, dt);
    // Damping never quite lands: settle at 0, so the vault stops repainting what no longer changes.
    if (live.flatten < 1e-4 && flat === 0) live.flatten = 0;
    live.logo = atStart ? (reduced ? 1 : smoothstep(LOGO_IN[0], LOGO_IN[1], live.since)) : 0;
    canvasOpacity *= 1 - (atStart ? (reduced ? 1 : smoothstep(CANVAS_OUT[0], CANVAS_OUT[1], live.since)) : 0);
    live.canvasOpacity = canvasOpacity;

    const canvas = domRef.current.canvas;
    if (canvas) canvas.style.opacity = canvasOpacity.toFixed(3);

    // Light: flattening turns the studio reflections off (three uses the scene's intensity for every material
    // lit by the environment); idle motion glides the highlights around the rims.
    const scene = state.scene;
    scene.environmentIntensity = 1 - live.flatten;
    scene.environmentRotation.y = 0.35 * Math.sin((now / 18) * Math.PI * 2) * live.ambient;

    // Fog just behind the vault, wherever the camera is.
    if (!(scene.fog instanceof Fog)) scene.fog = new Fog(COLOR.page, 10, 14);
    scene.fog.near = live.distance + 1.1;
    scene.fog.far = live.distance + 3.6;

    // Keep rendering only while something can move.
    if (live.since < (reduced ? BUSY_REDUCED_S : BUSY_S) || live.dipping || now - live.resizedAt < RESIZE_SETTLE_S) state.invalidate();
  }, -10);

  return null;
}
