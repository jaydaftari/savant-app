/**
 * Camera fitting: the smallest distance at which everything a step shows — 3D parts as spheres, DOM chips
 * as their real pixel boxes — fits the stage with padding, at that step's angle and lens. Recomputed only
 * when the stage or a chip changes size.
 */
import { MathUtils, PerspectiveCamera, Vector3 } from "three";
import type { StepId } from "../steps";
import type { SceneLive } from "./live";
import {
  ASK_ANCHOR,
  CAMERA,
  CONTROL_AI,
  DATA_SERVICES,
  LOGO,
  NARROW_DROP,
  RIM_OUTER,
  SCATTER,
  SCATTER_EDGE,
  SOURCES,
  SOURCE_EDGE,
  VAULT,
  wheelPoint,
} from "./poses";

interface Sphere {
  p: Vector3;
  r: number;
}

/** A DOM chip pinned to `anchor`: above it (bottom), below it (top) or to its left (left), `gap` px away. */
interface Box {
  anchor: Vector3;
  w: number;
  h: number;
  side: "bottom" | "top" | "left";
  gap: number;
}

/** Estimated chip sizes (px, before chipScale) until the overlay has been measured. */
const CHIP_ESTIMATE: Record<string, { w: number; h: number }> = {
  question: { w: 300, h: 38 },
  answer: { w: 280, h: 64 },
  date: { w: 48, h: 16 },
  pill: { w: 150, h: 26 },
  accounts: { w: 196, h: 32 },
  vault: { w: 92, h: 26 },
  hidden: { w: 156, h: 24 },
};

function chip(live: SceneLive, name: string, fallback: string) {
  const measured = live.chips[name];
  const size = measured && measured.w > 0 ? measured : CHIP_ESTIMATE[fallback]!;
  return { w: size.w * live.chipScale, h: size.h * live.chipScale };
}

function vault(spacing: number): Sphere[] {
  const out: Sphere[] = [];
  for (const y of [spacing, 0, -spacing]) {
    for (const [x, z] of [
      [RIM_OUTER, 0],
      [-RIM_OUTER, 0],
      [0, RIM_OUTER],
      [0, -RIM_OUTER],
    ] as const) {
      out.push({ p: new Vector3(x, y, z), r: LOGO.rimTube + 0.02 });
    }
  }
  out.push({ p: new Vector3(0, spacing * 2, 0), r: 0.45 });
  return out;
}

function sources(): Sphere[] {
  return SOURCES.map((s) => ({ p: s.position, r: SOURCE_EDGE * 0.76 }));
}

function dates(live: SceneLive): Box[] {
  if (live.narrow || live.compact) return [];
  return SOURCES.map((s, k) => ({
    anchor: new Vector3(s.position.x, s.position.y - SOURCE_EDGE / 2 - 0.02, s.position.z),
    ...chip(live, `date-${k}`, "date"),
    side: "top" as const,
    gap: 6,
  }));
}

/** The question bubble over the answer card, stacked up from just above the middle source. */
function askStack(live: SceneLive): Box {
  const answer = chip(live, "answer", "answer");
  const question = chip(live, "question", "question");
  return { anchor: ASK_ANCHOR, w: Math.max(answer.w, question.w), h: answer.h + 14 + question.h, side: "bottom", gap: 14 };
}

/** Compact stages: one small chip over the middle source — the question in "Ask", who answered in "Any AI". */
function askChip(live: SceneLive, name: "question" | "answered-pill"): Box {
  return { anchor: ASK_ANCHOR, ...chip(live, name, name === "question" ? "question" : "pill"), side: "bottom", gap: 12 };
}

function shapes(step: StepId, live: SceneLive): { spheres: Sphere[]; boxes: Box[] } {
  switch (step) {
    case "intro": {
      const edge = live.narrow ? SCATTER_EDGE.narrow : SCATTER_EDGE.wide;
      const tiles = DATA_SERVICES.filter((s) => !(live.narrow && NARROW_DROP.includes(s))).map((s) => ({
        p: new Vector3(...SCATTER[s]!),
        r: edge * 0.78,
      }));
      return { spheres: [...vault(VAULT.intro.spacing), ...tiles], boxes: [] };
    }
    case "connect":
      return {
        spheres: vault(VAULT.connect.spacing),
        boxes: [{ anchor: new Vector3(0, -VAULT.connect.spacing - LOGO.rimTube, RIM_OUTER), ...chip(live, "accounts", "accounts"), side: "top", gap: 14 }],
      };
    case "ask":
      return {
        spheres: [...vault(VAULT.ask.spacing), ...sources()],
        boxes: [live.compact ? askChip(live, "question") : askStack(live), ...dates(live)],
      };
    case "any-ai": {
      const wheel = [-2, -1, 0, 1, 2].map((u) => ({ p: wheelPoint(u), r: u === 0 ? 0.3 : 0.2 }));
      return {
        spheres: [...vault(VAULT["any-ai"].spacing), ...sources(), ...wheel],
        boxes: [live.compact ? askChip(live, "answered-pill") : askStack(live)],
      };
    }
    case "control": {
      const spacing = VAULT.control.spacing;
      const az = MathUtils.degToRad(CAMERA.control.azimuth);
      const labels = [0, 1, 2].map((i) => ({
        anchor: new Vector3(-Math.cos(az) * RIM_OUTER, (1 - i) * spacing, Math.sin(az) * RIM_OUTER),
        ...chip(live, `vault-${i}`, "vault"),
        side: "left" as const,
        gap: 10,
      }));
      const hidden = {
        anchor: new Vector3(Math.sin(az) * RIM_OUTER, -spacing - LOGO.rimTube, Math.cos(az) * RIM_OUTER),
        ...chip(live, "hidden", "hidden"),
        side: "top" as const,
        gap: 10,
      };
      return { spheres: [...vault(spacing), { p: CONTROL_AI, r: 0.3 }], boxes: [...labels, hidden] };
    }
    default:
      return { spheres: vault(LOGO.spacing), boxes: [] };
  }
}

const probe = new PerspectiveCamera();
const v = new Vector3();

/** Places `camera` `distance` away from `target`, seen from `azimuth`/`elevation` degrees, looking at it. */
export function aim(camera: PerspectiveCamera, target: Vector3, azimuth: number, elevation: number, distance: number) {
  const az = MathUtils.degToRad(azimuth);
  const el = MathUtils.degToRad(elevation);
  camera.position.set(
    target.x + distance * Math.cos(el) * Math.sin(az),
    target.y + distance * Math.sin(el),
    target.z + distance * Math.cos(el) * Math.cos(az),
  );
  camera.lookAt(target);
}

function fits(step: StepId, distance: number, live: SceneLive, pad: number, shape: ReturnType<typeof shapes>): boolean {
  const pose = CAMERA[step];
  const W = live.width;
  const H = live.height;
  probe.fov = pose.fov;
  probe.aspect = W / H;
  probe.near = 0.05;
  probe.far = 1000;
  probe.updateProjectionMatrix();
  aim(probe, v.set(...pose.target), pose.azimuth, pose.elevation, distance);
  probe.updateMatrixWorld();
  const pxPerUnitAt1 = H / (2 * Math.tan(MathUtils.degToRad(pose.fov / 2)));
  const project = (p: Vector3) => {
    const d = probe.position.distanceTo(p);
    const s = p.clone().project(probe);
    return { x: ((s.x + 1) / 2) * W, y: ((1 - s.y) / 2) * H, scale: pxPerUnitAt1 / Math.max(0.01, d) };
  };
  for (const { p, r } of shape.spheres) {
    const { x, y, scale } = project(p);
    const rp = r * scale;
    if (x - rp < pad || x + rp > W - pad || y - rp < pad || y + rp > H - pad) return false;
  }
  for (const b of shape.boxes) {
    const { x, y } = project(b.anchor);
    let left: number;
    let top: number;
    if (b.side === "bottom") {
      left = x - b.w / 2;
      top = y - b.gap - b.h;
    } else if (b.side === "top") {
      left = x - b.w / 2;
      top = y + b.gap;
    } else {
      left = x - b.gap - b.w;
      top = y - b.h / 2;
    }
    if (left < pad || left + b.w > W - pad || top < pad || top + b.h > H - pad) return false;
  }
  return true;
}

/** The smallest camera distance at which `step` fits the stage. */
export function fitDistance(step: StepId, live: SceneLive): number {
  const pad = live.narrow ? 12 : 24;
  const shape = shapes(step, live);
  let lo = 2;
  let hi = 160;
  // Chips have a fixed pixel size: on a stage too small for them, frame the 3D alone (the chips overlap a little).
  const target = fits(step, hi, live, pad, shape) ? shape : { spheres: shape.spheres, boxes: [] };
  if (!fits(step, hi, live, pad, target)) return hi;
  for (let i = 0; i < 24; i++) {
    const mid = (lo + hi) / 2;
    if (fits(step, mid, live, pad, target)) hi = mid;
    else lo = mid;
  }
  return hi;
}
