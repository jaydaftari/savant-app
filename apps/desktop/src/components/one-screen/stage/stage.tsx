"use client";

/**
 * The 3D stage: one transparent canvas over the page, with the overlay's DOM chips on top. Loaded client-
 * only (next/dynamic with ssr: false, from the shell, inside an error boundary that leaves the 2D poster in
 * view if WebGL can't start).
 *
 * - No tone mapping (`flat`): white stays white on the near-white page and brand colors stay exact.
 * - Renders on demand: the director keeps asking for frames only while something moves.
 * - Never takes pointer events — nothing in it is interactive, and touches fall through to the swipe handler.
 * - If the GPU drops the context (a phone backgrounding the tab, a driver reset), the poster shows and the
 *   canvas is rebuilt a moment later — twice at most in a minute, then the poster stays.
 */
import { Canvas } from "@react-three/fiber";
import { useRef, useState } from "react";
import { cn } from "@/lib/cn";
import { createDomRegistry, type DomRegistry } from "./live";
import { Overlay } from "./overlay";
import { Scene } from "./scene";

const REBUILD_DELAY_MS = 1200;
const MAX_LOSSES_PER_MINUTE = 2;

export interface StageProps {
  /** Index into STEPS. */
  step: number;
  reducedMotion: boolean;
  /** True once the first 3D frame is on screen; false while the canvas is lost or rebuilding. */
  onReadyChange: (ready: boolean) => void;
}

export function Stage({ step, reducedMotion, onReadyChange }: StageProps) {
  const [ready, setReady] = useState(false);
  const [lost, setLost] = useState(false);
  const [build, setBuild] = useState(0);
  const losses = useRef<number[]>([]);
  const domRef = useRef<DomRegistry>(createDomRegistry());

  return (
    <div className={cn("absolute inset-0 transition-opacity duration-500 ease-out", ready ? "opacity-100" : "opacity-0")}>
      <div
        ref={(el) => {
          domRef.current.canvas = el;
        }}
        className="absolute inset-0"
      >
        {!lost && (
          <Canvas
            key={build}
            flat
            frameloop="demand"
            dpr={[1, 2]}
            style={{ pointerEvents: "none" }}
            camera={{ fov: 27, near: 0.1, far: 100, position: [0, 3, 12] }}
            gl={{ antialias: true, alpha: true, powerPreference: "default" }}
            onCreated={({ gl }) => {
              gl.domElement.addEventListener(
                "webglcontextlost",
                (e) => {
                  e.preventDefault();
                  setReady(false);
                  setLost(true);
                  onReadyChange(false);
                  const now = performance.now();
                  losses.current = [...losses.current.filter((t) => now - t < 60_000), now];
                  if (losses.current.length > MAX_LOSSES_PER_MINUTE) return;
                  setTimeout(() => {
                    setLost(false);
                    setBuild((n) => n + 1);
                  }, REBUILD_DELAY_MS);
                },
                { once: true },
              );
              requestAnimationFrame(() => {
                setReady(true);
                onReadyChange(true);
              });
            }}
          >
            <Scene step={step} reducedMotion={reducedMotion} domRef={domRef} />
          </Canvas>
        )}
      </div>
      <Overlay domRef={domRef} />
    </div>
  );
}
