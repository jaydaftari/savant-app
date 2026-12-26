"use client";

/**
 * The scene: studio light, the director, the camera, the actors and the annotations, sharing one live
 * state object (live.ts explains the frame order).
 *
 * The light is an environment built from in-scene light panels — nothing is fetched. A mid-grey surround
 * with a big overhead softbox, a back sweep that turns the platter tops white, a front fill, two thin
 * kickers for the rim highlights and a dark panel underneath to shade the rims' undersides: white ceramic
 * on a near-white page gets its form from the rims and shading, not from contrast with the background.
 * It is memoised with no props, so it captures once and never re-captures on a step change.
 */
import { Environment, Lightformer } from "@react-three/drei";
import { useThree } from "@react-three/fiber";
import { memo, useEffect, useRef, type RefObject } from "react";
import { Annotations } from "./annotations";
import { CameraRig } from "./camera-rig";
import { DataTiles } from "./data-tiles";
import { Director } from "./director";
import { COLOR, retainStageResources } from "./kit";
import { createLive, type DomRegistry, type SceneLive } from "./live";
import { ModelTiles } from "./model-tiles";
import { Vault } from "./vault";

const StudioLight = memo(function StudioLight() {
  return (
    <Environment resolution={256} frames={1}>
      <color attach="background" args={["#8e95a1"]} />
      <Lightformer form="rect" intensity={3} position={[0, 7, 2]} scale={[10, 6, 1]} />
      <Lightformer form="rect" intensity={1.6} position={[0, 2.6, -8]} scale={[16, 5, 1]} />
      <Lightformer form="rect" intensity={2.2} position={[0, 2, 8]} scale={[7, 2.5, 1]} />
      <Lightformer form="rect" intensity={2.2} position={[-6, 1.5, -2]} scale={[0.5, 6, 1]} />
      <Lightformer form="rect" intensity={2.2} position={[6, 1.5, -2]} scale={[0.5, 6, 1]} />
      <Lightformer form="rect" color={COLOR.ink} intensity={1} position={[0, -6, 3]} scale={[12, 4, 1]} />
    </Environment>
  );
});

/**
 * Compiles every material once, right after the first frame — including the model pucks, threads and ring
 * that aren't visible yet — so nothing compiles in the middle of a step's animation.
 */
function Precompile() {
  const gl = useThree((s) => s.gl);
  const scene = useThree((s) => s.scene);
  const camera = useThree((s) => s.camera);
  useEffect(() => {
    const frame = requestAnimationFrame(() => {
      gl.compileAsync(scene, camera).catch(() => {});
    });
    return () => cancelAnimationFrame(frame);
  }, [gl, scene, camera]);
  return null;
}

export function Scene({ step, reducedMotion, domRef }: { step: number; reducedMotion: boolean; domRef: RefObject<DomRegistry> }) {
  const liveRef = useRef<SceneLive>(createLive());
  useEffect(() => retainStageResources(), []);

  return (
    <>
      <StudioLight />
      <Precompile />
      <Director step={step} reduced={reducedMotion} liveRef={liveRef} domRef={domRef} />
      <CameraRig liveRef={liveRef} />
      <Vault liveRef={liveRef} />
      <DataTiles liveRef={liveRef} />
      <ModelTiles liveRef={liveRef} />
      <Annotations liveRef={liveRef} domRef={domRef} />
    </>
  );
}
