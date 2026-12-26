"use client";

/**
 * The overlay's chips pinned to the scene, and the threads that show an AI reading from your memory
 * (priority −1, after the camera and every actor have moved, so nothing trails by a frame).
 *
 * Chips follow simple rules: they fade out the moment a step changes, and fade in only once the camera has
 * settled, so they never slide with it; they pin to edge points (never behind geometry), at whole pixels;
 * and they shrink a little on short stages. Their measured sizes go back to the camera fit.
 *
 * - "Ask": the question once the camera settles, then a date under each source, then the answer.
 * - "Any AI": the question and answer stay; the docked model's threads reach the three sources — never the
 *   whole vault — and the answer is headed "Answered by" it. The threads retract before each turn of the
 *   wheel and draw again once the next model docks.
 * - "Control": Claude's threads into Work and Startup, each ending in a dot; the vault names beside the
 *   platters; "Hidden from Claude" under Personal.
 * - "Start": the real SVG mark, laid exactly over the flattened vault's ring.
 */
import { QuadraticBezierLine } from "@react-three/drei";
import { useFrame } from "@react-three/fiber";
import { useRef, type ComponentRef, type RefObject } from "react";
import { MathUtils, Vector3, type Mesh } from "three";
import { COLOR, approach, smoothstep } from "./kit";
import type { DomRegistry, SceneLive } from "./live";
import { LOGO_PX } from "./overlay";
import { ASK_ANCHOR, DATA_SERVICES, DOCK, FIRST_DOCK_AT, LOGO, MODELS, MODEL_TURNS_AT, RIM_OUTER, SOURCES, SOURCE_EDGE, STEP } from "./poses";

type Thread = ComponentRef<typeof QuadraticBezierLine>;

const ORIGIN: [number, number, number] = [0, 0, 0];
/** QuadraticBezierLine's default (its typings don't accept the prop): the threads draw on segment by segment. */
const SEGMENTS = 20;
const SOURCE_TILE = SOURCES.map((s) => DATA_SERVICES.indexOf(s.service));
/** Seconds after a step change by which the camera has settled (≈95 % of its S-curve). */
const SETTLED = 0.9;

/** Where Claude's threads land on a platter's rim: the point facing the camera in "Control". */
const RIM_POINT = { x: 0.988, z: 0.461 };

const v = new Vector3();
const a = new Vector3();
const b = new Vector3();
const m = new Vector3();
const right = new Vector3();

/** When the docked model's threads are drawn in "Any AI": from docking until just before the next turn. */
function threadsDrawn(since: number, reduced: boolean): boolean {
  if (reduced) return true;
  const docks = [FIRST_DOCK_AT, ...MODEL_TURNS_AT.map((t) => t + 0.62)];
  return docks.some((start, i) => {
    const end = MODEL_TURNS_AT[i] !== undefined ? MODEL_TURNS_AT[i]! - 0.15 : Infinity;
    return since >= start && since < end;
  });
}

export function Annotations({ liveRef, domRef }: { liveRef: RefObject<SceneLive>; domRef: RefObject<DomRegistry> }) {
  const answerThreads = useRef<(Thread | null)[]>([]);
  const controlThreads = useRef<(Thread | null)[]>([]);
  const dots = useRef<(Mesh | null)[]>([]);
  const state = useRef<{ o: Record<string, number>; drawn: number[]; ends: Float64Array[]; shownModel: number } | null>(null);

  useFrame(({ camera }) => {
    const live = liveRef.current;
    const dom = domRef.current;
    const dt = liveRef.current.dt;
    if (!state.current) state.current = { o: {}, drawn: [0, 0, 0, 0, 0], ends: [0, 1, 2, 3, 4].map(() => new Float64Array(6).fill(NaN)), shownModel: 0 };
    const s = state.current;
    const { step, since, reduced } = live;
    const W = live.width;
    const H = live.height;
    const scale = live.chipScale;

    /** Fades chip `name` toward shown when `on`; quick out, gentle in. */
    const fade = (name: string, on: boolean) => {
      const current = s.o[name] ?? 0;
      const o = live.snap ? (on ? 1 : 0) : approach(current, on ? 1 : 0, reduced ? 40 : on ? 14 : 25, dt);
      s.o[name] = o;
      return o;
    };
    const project = (p: Vector3) => {
      v.copy(p).project(camera);
      return { x: ((v.x + 1) / 2) * W, y: ((1 - v.y) / 2) * H };
    };
    // Read every chip's size first (for placing them and for the camera fit), then write: interleaving
    // layout reads with style writes forces the browser to recompute styles once per chip.
    for (const [name, el] of Object.entries(dom.chips)) {
      if (!el || name === "logo" || name === "answered") continue;
      const w = el.offsetWidth;
      const h = el.offsetHeight;
      const known = live.chips[name];
      if (!known || Math.abs(known.w - w) > 1 || Math.abs(known.h - h) > 1) live.chips[name] = { w, h };
    }
    /** Writes a chip's fade, and its place from its scaled size. */
    const place = (name: string, o: number, at: (w: number, h: number) => { left: number; top: number }) => {
      const el = dom.chips[name];
      const size = live.chips[name];
      if (!el || !size) return;
      const { w, h } = size;
      // Chips dip with the canvas (a jump, reduced motion) so they never sit on the outgoing picture.
      const shown = o * live.canvasOpacity;
      el.style.opacity = shown.toFixed(3);
      el.style.visibility = shown < 0.01 ? "hidden" : "visible";
      if (shown < 0.01) return;
      const { left, top } = at(w * scale, h * scale);
      el.style.transform = `translate3d(${Math.round(left)}px,${Math.round(top + (1 - o) * 4)}px,0) scale(${scale.toFixed(3)})`;
    };
    const ready = (delay: number) => !live.hold && (reduced || since >= delay);

    /* Ask: question, dates, answer ------------------------------------------------ */
    const askAt = project(ASK_ANCHOR);
    const answerH = (live.chips.answer?.h ?? 64) * scale;
    const asking = step === STEP.ask || step === STEP["any-ai"];
    // In "Any AI" the answer is tagged with the model that wrote it.
    const header = dom.chips.answered;
    if (header) header.style.opacity = fade("answered", step === STEP["any-ai"] && ready(FIRST_DOCK_AT)).toFixed(3);
    // Compact stages keep one chip: the question in "Ask", who answered in "Any AI".
    const full = !live.compact;
    place("answer", fade("answer", full && asking && ready(step === STEP.ask ? 1.75 : SETTLED + 0.1)), (w, h) => ({ left: askAt.x - w / 2, top: askAt.y - 14 - h }));
    place("question", fade("question", (full ? asking : step === STEP.ask) && ready(SETTLED)), (w, h) => ({
      left: askAt.x - w / 2,
      top: full ? askAt.y - 14 - answerH - 14 - h : askAt.y - 12 - h,
    }));
    place("answered-pill", fade("answered-pill", !full && step === STEP["any-ai"] && ready(FIRST_DOCK_AT)), (w, h) => ({ left: askAt.x - w / 2, top: askAt.y - 12 - h }));
    SOURCES.forEach((_, k) => {
      const tile = live.tiles[SOURCE_TILE[k]!]!;
      // Dates belong to "Ask"; in "Any AI" the threads land where they would sit.
      const on = !live.narrow && !live.compact && step === STEP.ask && ready(1.55 + k * 0.08);
      const at = project(a.set(tile.x, tile.y - SOURCE_EDGE / 2 - 0.02, tile.z));
      place(`date-${k}`, fade(`date-${k}`, on), (w) => ({ left: at.x - w / 2, top: at.y + 6 }));
    });

    /* Any AI: the answering model's name, and its threads to the three sources ---------- */
    {
      // The name changes while the wheel turns (threads retracted), or while the tag is out of sight.
      const turning = step === STEP["any-ai"] && !threadsDrawn(since, reduced) && since > FIRST_DOCK_AT;
      const tagHidden = (s.o.answered ?? 0) < 0.05 && (s.o["answered-pill"] ?? 0) < 0.05;
      const rename = s.shownModel !== live.docked && (turning || tagHidden);
      for (const name of Object.values(dom.modelNames)) {
        if (!name) continue;
        if (rename) name.textContent = MODELS[live.docked]!.name;
        name.style.opacity = turning ? "0.35" : "1";
      }
      if (rename) s.shownModel = live.docked;
    }
    const answerOn = step === STEP["any-ai"] && threadsDrawn(since, reduced);
    a.set(DOCK.x - 0.26, DOCK.y, DOCK.z);
    SOURCES.forEach((src, k) => {
      b.set(src.position.x, src.position.y - SOURCE_EDGE / 2, src.position.z);
      m.lerpVectors(a, b, 0.5).add(v.set(0, 0.32, 0.2));
      thread(k, answerThreads.current[k], answerOn, k * 0.06, a, b, m);
    });

    /* Connect: once the accounts have landed, they stay listed under the vault ---------- */
    const below = project(a.set(0, -live.spacing - LOGO.rimTube, RIM_OUTER));
    place("accounts", fade("accounts", step === STEP.connect && (live.arrived >= 0.95 || reduced) && ready(0.4)), (w) => ({
      left: below.x - w / 2,
      top: below.y + 14,
    }));

    /* Control: Claude's threads, vault names, "Hidden from Claude" --------------------- */
    const inControl = step === STEP.control;
    const az = MathUtils.degToRad(live.azimuth);
    const claude = live.models[0]!;
    a.set(claude.x - 0.26, claude.y, claude.z);
    for (let i = 0; i < 2; i++) {
      b.set(RIM_POINT.x, (1 - i) * live.spacing, RIM_POINT.z);
      m.lerpVectors(a, b, 0.5).add(v.set(0, 0.18, 0.15));
      thread(3 + i, controlThreads.current[i], inControl && ready(0.9), i * 0.1, a, b, m);
    }
    for (let i = 0; i < 3; i++) {
      const at = project(a.set(-Math.cos(az) * RIM_OUTER, (1 - i) * live.spacing, Math.sin(az) * RIM_OUTER));
      place(`vault-${i}`, fade(`vault-${i}`, inControl && ready(1.45 + i * 0.05)), (w, h) => ({ left: at.x - 10 - w, top: at.y - h / 2 }));
    }
    const hiddenAt = project(a.set(Math.sin(az) * RIM_OUTER, -live.spacing - LOGO.rimTube, Math.cos(az) * RIM_OUTER));
    place("hidden", fade("hidden", inControl && ready(1.5)), (w) => ({ left: hiddenAt.x - w / 2, top: hiddenAt.y + 10 }));

    /* Start: the SVG mark over the ring --------------------------------------------- */
    const ringCenter = project(a.set(0, LOGO.ringY, 0));
    right.setFromMatrixColumn(camera.matrixWorld, 0);
    const ringEdge = project(b.set(0, LOGO.ringY, 0).addScaledVector(right, LOGO.ringRadius));
    const ringPx = 2 * Math.hypot(ringEdge.x - ringCenter.x, ringEdge.y - ringCenter.y);
    const logo = dom.chips.logo;
    if (logo) {
      const size = (ringPx * 48) / 42;
      logo.style.opacity = live.logo.toFixed(3);
      logo.style.visibility = live.logo < 0.01 ? "hidden" : "visible";
      if (live.logo >= 0.01) {
        logo.style.transform = `translate3d(${(ringCenter.x - size / 2).toFixed(2)}px,${(ringCenter.y - size / 2).toFixed(2)}px,0) scale(${(size / LOGO_PX).toFixed(4)})`;
      }
    }

    /** Draws thread `slot` on (or retracts it) from a to b through m, with a dot where it lands. */
    function thread(slot: number, line: Thread | null, on: boolean, delay: number, from: Vector3, to: Vector3, mid: Vector3) {
      if (!line) return;
      // setPoints rebuilds the line's buffers: only when an end has actually moved.
      const ends = s.ends[slot]!;
      const now = [from.x, from.y, from.z, to.x, to.y, to.z];
      if (now.some((x, i) => !(Math.abs(x - ends[i]!) < 1e-4))) {
        line.setPoints(from, to, mid);
        ends.set(now);
      }
      const target = on && (reduced || since >= (step === STEP.control ? 0.9 : 0) + delay) ? 1 : 0;
      const drawn = live.snap ? target : approach(s.drawn[slot]!, target, reduced ? 40 : target ? 10 : 22, dt);
      s.drawn[slot] = drawn;
      line.geometry.instanceCount = Math.round(SEGMENTS * smoothstep(0, 1, drawn));
      line.visible = drawn > 0.01;
      const dot = dots.current[slot];
      if (dot) {
        dot.position.copy(to);
        dot.scale.setScalar(Math.max(0.0001, smoothstep(0.9, 1, drawn)));
        dot.visible = drawn > 0.9;
      }
    }
  }, -1);

  return (
    <group>
      {[0, 1, 2, 3, 4].map((slot) => (
        <group key={slot}>
          <QuadraticBezierLine
            ref={(el) => {
              if (slot < 3) answerThreads.current[slot] = el;
              else controlThreads.current[slot - 3] = el;
            }}
            start={ORIGIN}
            end={ORIGIN}
            color={COLOR.ai}
            lineWidth={1.5}
            layers={1}
          />
          <mesh
            ref={(el) => {
              dots.current[slot] = el;
            }}
            layers={1}
            visible={false}
          >
            <sphereGeometry args={[0.03, 16, 12]} />
            <meshBasicMaterial color={COLOR.ai} />
          </mesh>
        </group>
      ))}
    </group>
  );
}
