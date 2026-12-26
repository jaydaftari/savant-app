"use client";

/**
 * AI models as matte violet pucks (priority −5) — matte means AI, glossy means your data.
 *
 * - "Any AI": a wheel to the right of the vault (AI lives on the right, your data in the middle). The docked
 *   model answers from the three sources; the wheel turns once — Claude, then GPT — and rests.
 *   Models come in out of the fog and leave back into it.
 * - "Control": only Claude stays, waiting beside the vault.
 *
 * Wheel positions come from one continuous coordinate (wheelPoint), so a turn travels along the wheel
 * instead of cutting across it.
 */
import { useFrame } from "@react-three/fiber";
import { useMemo, useRef, type RefObject } from "react";
import { Vector3, type Group } from "three";
import { modelGlyphSvg } from "@/lib/glyphs";
import { CHIP_SIZE, COLOR, Smooth, chipFace, markPx, roundChipGeometry } from "./kit";
import type { SceneLive } from "./live";
import { CONTROL_AI, FOG_DEPTH, MODELS, MODEL_SIZE, MODEL_TURNS_AT, STEP, wheelPoint, wheelScale } from "./poses";

const SMOOTH_TIME = 0.42;
/** Models arrive out of the fog quickly, so the first one docks within a second. */
const ARRIVE_SMOOTH_TIME = 0.3;
const TURN_SMOOTH_TIME = 0.2;

interface Model {
  presence: Smooth;
  /** Claude only: 0 = on the wheel · 1 = beside the vault in "Control". */
  control: Smooth;
}

const pos = new Vector3();

export function ModelTiles({ liveRef }: { liveRef: RefObject<SceneLive> }) {
  const geometry = useMemo(() => roundChipGeometry(), []);
  const faces = useMemo(
    () => MODELS.map((m) => chipFace(`model-${m.id}`, modelGlyphSvg(m.id, { variant: "glyph", size: markPx() }), COLOR.aiShade)),
    [],
  );
  const tiles = useRef<(Group | null)[]>([]);
  const state = useRef<{ turn: Smooth; models: Model[]; changedAt: number; resetPending: boolean } | null>(null);

  useFrame(({ camera }) => {
    const live = liveRef.current;
    const dt = liveRef.current.dt;
    const step = live.step;
    const onWheel = step === STEP["any-ai"];
    const inControl = step === STEP.control;
    const turns = onWheel && !live.reduced ? MODEL_TURNS_AT.filter((at) => live.since >= at).length : 0;

    if (!state.current) {
      state.current = {
        changedAt: live.changedAt,
        resetPending: false,
        turn: new Smooth(turns),
        models: MODELS.map((_, k) => ({
          presence: new Smooth(onWheel || (inControl && k === 0) ? 1 : 0),
          control: new Smooth(inControl && k === 0 ? 1 : 0),
        })),
      };
    }
    const s = state.current;
    // Coming back to "Any AI", the wheel starts again at Claude rather than spinning back — once every model
    // is out of sight (a quick Back → Next may catch them still leaving).
    if (s.changedAt !== live.changedAt) {
      s.changedAt = live.changedAt;
      if (onWheel && live.prev !== STEP["any-ai"]) s.resetPending = true;
    }
    const hidden = s.models.every((m) => m.presence.value < 0.01);
    if (s.resetPending && (hidden || live.snap)) {
      s.turn.snap(0);
      s.resetPending = false;
    }

    if (live.snap || (hidden && !onWheel)) s.turn.snap(turns);
    else if (!live.hold && onWheel) s.turn.to(turns, TURN_SMOOTH_TIME, dt);
    const turn = s.turn.value;
    live.docked = Math.min(MODELS.length - 1, Math.round(turn));

    MODELS.forEach((_, k) => {
      const m = s.models[k]!;
      const present = onWheel ? (!s.resetPending && (live.reduced || live.since >= 0.15 + k * 0.05) ? 1 : 0) : inControl && k === 0 ? 1 : 0;
      const control = inControl && k === 0 ? 1 : 0;
      if (live.snap) {
        m.presence.snap(present);
        m.control.snap(control);
      } else if (!live.hold) {
        m.presence.to(present, onWheel ? ARRIVE_SMOOTH_TIME : SMOOTH_TIME, dt);
        m.control.to(control, SMOOTH_TIME, dt);
      }
      const presence = m.presence.value;
      const toControl = m.control.value;

      const u = k - turn;
      wheelPoint(u, pos);
      pos.z -= FOG_DEPTH * (1 - presence) ** 2;
      let scale = (MODEL_SIZE / CHIP_SIZE) * wheelScale(u) * presence;
      if (toControl > 0) {
        pos.lerp(CONTROL_AI, toControl);
        scale += ((MODEL_SIZE / CHIP_SIZE) * presence - scale) * toControl;
      }

      const tile = tiles.current[k];
      if (!tile) return;
      tile.position.copy(pos);
      tile.quaternion.copy(camera.quaternion);
      tile.scale.setScalar(Math.max(0.0001, scale));
      tile.visible = scale > 0.004;
      live.models[k]!.copy(pos);
      live.modelScale[k] = scale;
    });
  }, -5);

  return (
    <group>
      {MODELS.map((m, k) => (
        <group
          key={m.id}
          ref={(el) => {
            tiles.current[k] = el;
          }}
        >
          <mesh geometry={geometry} layers={1}>
            <meshStandardMaterial attach="material-0" map={faces[k]} emissive={COLOR.white} emissiveMap={faces[k]} emissiveIntensity={0.45} roughness={0.55} />
            <meshStandardMaterial attach="material-1" color={COLOR.aiShade} emissive={COLOR.aiShade} emissiveIntensity={0.4} roughness={0.55} />
          </mesh>
        </group>
      ))}
    </group>
  );
}
