"use client";

/**
 * The person's accounts as small glossy app-icon slabs (priority −5).
 *
 * - "Intro": scattered around the empty vault, each tumbled a little; on first load they drift in out of
 *   the fog, and they bob gently while the scene is idle.
 * - "Connect": filed into the core by sign-in group (the ChatGPT history last), each along a curve that
 *   lifts over the vault and shrinks into the core; they straighten up to face you as they go —
 *   scattered becomes ordered.
 * - "Ask" / "Any AI": Gmail, Calendar and ChatGPT come back out of the core as the answer's sources.
 *
 * Each tile's position is a progress along a fixed curve (filing: scatter → core; answering: core → source),
 * eased by a critically damped value, so moves reverse along the same path when stepping back and bend
 * smoothly when interrupted.
 */
import { useFrame } from "@react-three/fiber";
import { useMemo, useRef, type RefObject } from "react";
import { Euler, Quaternion, Vector3, type Group } from "three";
import { serviceGlyphSvg } from "@/lib/glyphs";
import { CHIP_SIZE, COLOR, Smooth, bezier, chipFace, markPx, smoothstep, squareChipGeometry } from "./kit";
import type { SceneLive } from "./live";
import { DATA_SERVICES, FILING_DELAY, FOG_DEPTH, NARROW_DROP, SCATTER, SCATTER_EDGE, SOURCES, SOURCE_EDGE, STEP, jitter } from "./poses";

const SMOOTH_TIME = 0.28;
const LAST_FILED = Math.max(...Object.values(FILING_DELAY));
const SOURCE_OF = DATA_SERVICES.map((s) => SOURCES.findIndex((src) => src.service === s));

/** Each tile's tumble in "Intro": yaw ±22°, pitch ±12°, roll ±6°. */
const TUMBLE = DATA_SERVICES.map((_, i) =>
  new Quaternion().setFromEuler(new Euler(jitter(i, 4) * 0.21, jitter(i, 5) * 0.38, jitter(i, 6) * 0.1)),
);
const BOB = DATA_SERVICES.map((_, i) => ({ period: 5.5 + (jitter(i, 7) + 1), phase: (jitter(i, 8) + 1) * Math.PI }));

interface Tile {
  /** 0 = scattered · 1 = filed in the core. */
  filed: Smooth;
  /** 0 = in the core · 1 = out as a source of the answer. */
  out: Smooth;
  filedDelay: number;
  outDelay: number;
  /** The targets before the last step change: a tile keeps heading there until its turn to move comes. */
  filedBefore: number;
  outBefore: number;
}

const p0 = new Vector3();
const p1 = new Vector3();
const p2 = new Vector3();
const identity = new Quaternion();
const tumble = new Quaternion();

export function DataTiles({ liveRef }: { liveRef: RefObject<SceneLive> }) {
  const geometry = useMemo(() => squareChipGeometry(), []);
  const faces = useMemo(
    () => DATA_SERVICES.map((s) => chipFace(`service-${s}`, serviceGlyphSvg(s, { variant: "glyph", size: markPx() }), COLOR.white)),
    [],
  );
  const tiles = useRef<(Group | null)[]>([]);
  const state = useRef<{ tiles: Tile[]; changedAt: number; mountedAt: number; drift: boolean; narrow: boolean } | null>(null);

  useFrame(({ camera, clock }) => {
    const live = liveRef.current;
    const dt = liveRef.current.dt;
    const now = clock.elapsedTime;
    const step = live.step;
    const inScatter = step === STEP.intro;
    const active = (i: number) => !(live.narrow && NARROW_DROP.includes(DATA_SERVICES[i]!));
    const filedFor = (i: number, at: number) => (at === STEP.intro && active(i) ? 0 : 1);
    const outFor = (i: number, at: number) => ((at === STEP.ask || at === STEP["any-ai"]) && SOURCE_OF[i]! >= 0 ? 1 : 0);

    if (!state.current) {
      state.current = {
        changedAt: live.changedAt,
        mountedAt: now,
        // The opening drift plays when the page opens on "Intro", and runs its course even if the visitor moves on.
        drift: inScatter && !live.reduced,
        narrow: live.narrow,
        tiles: DATA_SERVICES.map((_, i) => ({
          filed: new Smooth(filedFor(i, step)),
          out: new Smooth(outFor(i, step)),
          filedDelay: 0,
          outDelay: 0,
          filedBefore: filedFor(i, step),
          outBefore: outFor(i, step),
        })),
      };
    }
    const s = state.current;
    // A resize across the narrow width adds or removes accounts while the canvas is about to idle: no flight.
    const narrowChanged = s.narrow !== live.narrow;
    s.narrow = live.narrow;

    // On a step change, stage this transition: filed in by sign-in group, back out last-in-first-out,
    // sources out one after another once the question is up.
    if (s.changedAt !== live.changedAt) {
      s.changedAt = live.changedAt;
      const intoVault = live.prev === STEP.intro;
      DATA_SERVICES.forEach((service, i) => {
        const t = s.tiles[i]!;
        t.filedBefore = filedFor(i, live.prev);
        t.outBefore = outFor(i, live.prev);
        const order = FILING_DELAY[service] ?? 0;
        t.filedDelay = intoVault ? order : (LAST_FILED - order) * 0.5;
        const k = SOURCE_OF[i]!;
        t.outDelay = live.prev === STEP.ask || live.prev === STEP["any-ai"] ? Math.max(0, k) * 0.05 : (step === STEP.ask ? 1.0 : 0.45) + Math.max(0, k) * 0.08;
      });
    }

    let landed = 0;
    let counted = 0;
    const coreY = live.spacing * 2;
    const scatterEdge = live.narrow ? SCATTER_EDGE.narrow : SCATTER_EDGE.wide;

    DATA_SERVICES.forEach((service, i) => {
      const t = s.tiles[i]!;
      const k = SOURCE_OF[i]!;
      const isActive = active(i);

      // Targets, gated so a tile goes in before coming out as a source, and back in before leaving. Until its
      // staggered turn comes, a tile keeps heading where it was going (so quick back-and-forth never freezes it).
      let filedTarget = live.reduced || live.since >= t.filedDelay ? filedFor(i, step) : t.filedBefore;
      if (filedTarget === 0 && t.out.value > 0.03) filedTarget = 1;
      let outTarget = live.reduced || live.since >= t.outDelay || outFor(i, step) === 0 ? outFor(i, step) : t.outBefore;
      if (outTarget === 1 && t.filed.value < 0.97) outTarget = 0;

      if (live.snap || (narrowChanged && NARROW_DROP.includes(service))) {
        t.filed.snap(filedFor(i, step));
        t.out.snap(outFor(i, step));
        t.filedBefore = filedFor(i, step);
        t.outBefore = outFor(i, step);
        t.filedDelay = 0;
        t.outDelay = 0;
      } else if (!live.hold) {
        t.filed.to(filedTarget, SMOOTH_TIME, dt);
        t.out.to(outTarget, SMOOTH_TIME, dt);
      }
      const filed = t.filed.value;
      const out = t.out.value;
      if (isActive) {
        counted++;
        if (filed >= 0.95) landed++;
      }

      const tile = tiles.current[i];
      if (!tile) return;

      let scale: number;
      if (out > 0.001 && k >= 0) {
        // Out of the core, up and across to its place under the question.
        const src = SOURCES[k]!.position;
        p0.set(0, coreY, 0);
        p1.set(src.x * 0.15, src.y + 0.15, src.z * 0.5);
        bezier(tile.position, p0, p1, src, out);
        scale = (SOURCE_EDGE / CHIP_SIZE) * (0.25 + 0.75 * out) * smoothstep(0, 0.12, out);
        tile.quaternion.copy(camera.quaternion);
      } else {
        // Scattered ↔ filed: over the vault and down into the core.
        const home = SCATTER[service]!;
        // First load: drift in out of the fog, 50 ms apart.
        const enter = s.drift ? smoothstep(i * 0.05, i * 0.05 + 1.4, now - s.mountedAt) : 1;
        p0.set(home[0], home[1], home[2] - FOG_DEPTH * (1 - enter) ** 2);
        if (live.ambient > 0) p0.y += 0.035 * Math.sin((now / BOB[i]!.period) * Math.PI * 2 + BOB[i]!.phase) * live.ambient * (1 - filed);
        p1.set(home[0] * 0.35, Math.max(home[1], coreY) + 1.0, home[2] * 0.35);
        p2.set(0, coreY, 0);
        bezier(tile.position, p0, p1, p2, filed);
        scale = (scatterEdge / CHIP_SIZE) * (1 - 0.82 * filed * filed) * (1 - smoothstep(0.85, 1, filed));
        if (!isActive && inScatter) scale = 0;
        // Tumbled while scattered; facing you once on the way in.
        tumble.copy(identity).slerp(TUMBLE[i]!, 1 - smoothstep(0, 0.5, filed));
        tile.quaternion.copy(camera.quaternion).multiply(tumble);
      }
      tile.scale.setScalar(Math.max(0.0001, scale));
      tile.visible = scale > 0.004;
      live.tiles[i]!.copy(tile.position);
      live.tileScale[i] = scale;
    });

    live.arrived = counted ? landed / counted : 1;
  }, -5);

  return (
    <group>
      {DATA_SERVICES.map((service, i) => (
        <group
          key={service}
          ref={(el) => {
            tiles.current[i] = el;
          }}
        >
          <mesh geometry={geometry} layers={1}>
            <meshPhysicalMaterial
              attach="material-0"
              map={faces[i]}
              emissive={COLOR.white}
              emissiveMap={faces[i]}
              emissiveIntensity={0.45}
              roughness={0.35}
              clearcoat={0.6}
              clearcoatRoughness={0.2}
            />
            <meshPhysicalMaterial attach="material-1" color={COLOR.white} emissive={COLOR.white} emissiveIntensity={0.45} roughness={0.35} clearcoat={0.6} />
          </mesh>
        </group>
      ))}
    </group>
  );
}
