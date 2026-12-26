/**
 * The pitch deck's cover picture (copied from the website's components/deck/cover-stage.tsx): the Savant
 * vault through its six steps, ending on the logo, on a loop while the window is visible.
 *
 * - The 2D poster of each step shows while the 3D loads, and stays if WebGL can't run.
 * - The clock starts once the first 3D frame is drawn (or after a short wait, so a slow or missing GPU still
 *   moves through the posters), so the first step isn't spent loading.
 * - Reduced motion shows the last step, the logo, and never plays.
 * - Decorative (aria-hidden): the page's words carry the message.
 */
import { lazy, Suspense, useEffect, useState } from "react";
import { Poster } from "@/components/one-screen/poster";
import { StageBoundary } from "@/components/one-screen/stage-boundary";
import { LAST_STEP, STEPS } from "@/components/one-screen/steps";
import { usePrefersReducedMotion } from "@/lib/motion";

const Stage = lazy(() => import("@/components/one-screen/stage/stage").then((m) => ({ default: m.Stage })));

/** How long the clock waits for the first 3D frame before playing through the posters instead. */
const START_ANYWAY_MS = 2500;
/** How long the last step, the logo, holds before the story starts over (it has no seconds of its own). */
const LAST_STEP_SECONDS = 4;

export function CoverStage() {
  const reduced = usePrefersReducedMotion();
  const [step, setStep] = useState(0);
  const [ready, setReady] = useState(false);
  const [waited, setWaited] = useState(false);
  const [visible, setVisible] = useState(true);

  useEffect(() => {
    const onVisibility = () => setVisible(document.visibilityState === "visible");
    onVisibility();
    document.addEventListener("visibilitychange", onVisibility);
    return () => document.removeEventListener("visibilitychange", onVisibility);
  }, []);

  // Start with the first 3D frame, or after a short wait without one.
  useEffect(() => {
    const t = setTimeout(() => setWaited(true), START_ANYWAY_MS);
    return () => clearTimeout(t);
  }, []);
  const started = ready || waited;

  // Each step holds for its seconds while the window is visible; after the last step the story starts over.
  const playing = started && visible && !reduced;
  useEffect(() => {
    if (!playing) return;
    const t = setTimeout(() => setStep((s) => (s >= LAST_STEP ? 0 : s + 1)), (STEPS[step]?.seconds ?? LAST_STEP_SECONDS) * 1000);
    return () => clearTimeout(t);
  }, [playing, step]);

  const shown = reduced ? LAST_STEP : step;
  return (
    <div className="relative isolate size-full overflow-hidden">
      <div aria-hidden className="absolute inset-0">
        <Poster step={shown} hidden={ready} />
        <StageBoundary>
          <Suspense fallback={null}>
            <Stage step={shown} reducedMotion={reduced} onReadyChange={setReady} />
          </Suspense>
        </StageBoundary>
      </div>
    </div>
  );
}
