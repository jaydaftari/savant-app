/**
 * The one-screen story: six steps told around one 3D object, the Savant vault. Each step is one idea —
 * a headline, one supporting line, and one thing the object does (stage/*). Plain words only
 * (docs/DESIGN_V2.md), the live landing page's approved wording where it exists, and honest claims: each
 * account signs in on its own, ChatGPT history is imported, and an AI only ever sees what it is allowed.
 * The text carries the whole message, so the page reads fine without the 3D.
 *
 * Copy budget, so every step fits a phone without scrolling: headlines ≤ 30 characters (the closing line
 * is the one exception and is set smaller on narrow screens), supporting lines ≤ 130.
 */
export type StepId = "intro" | "connect" | "ask" | "any-ai" | "control" | "start";

export interface Step {
  id: StepId;
  /** Short name for the step navigation. */
  label: string;
  headline: string;
  line: string;
  /**
   * Seconds the story stays on this step while playing: time for the 3D to tell its part and for the words
   * to be read. The last step has none — the story stops there.
   */
  seconds?: number;
}

export const STEPS: readonly Step[] = [
  {
    id: "intro",
    label: "Intro",
    headline: "One memory. Any AI.",
    line: "Your email, files and chats are scattered across dozens of apps. Savant gathers them into one private memory for any AI you choose.",
    seconds: 4,
  },
  {
    id: "connect",
    label: "Connect",
    headline: "Connect every account.",
    line: "Sign in to each account and import your ChatGPT history. It all lands in one private memory, in storage you control.",
    seconds: 4,
  },
  {
    id: "ask",
    label: "Ask",
    headline: "Ask like you’d ask a friend.",
    line: "Search your whole digital life in plain words. Every answer shows where it came from.",
    seconds: 4.5,
  },
  {
    id: "any-ai",
    label: "Any AI",
    headline: "AI changes. Your memory stays.",
    line: "Pick the AI for each question — or let the AI apps you already use search your memory, with your permission.",
    seconds: 5,
  },
  {
    id: "control",
    label: "Control",
    headline: "You decide what each AI sees.",
    line: "Sort your memory into vaults like Work, Startup and Personal. Hide any vault from any AI.",
    seconds: 4.5,
  },
  {
    id: "start",
    label: "Privacy",
    // A no-break space keeps the dash off the start of a line.
    headline: "Your AI should remember your world\u00a0— without owning it.",
    line: "With Savant, your memory stays on your own computer or in your private cloud, encrypted with your key.",
  },
];

export const LAST_STEP = STEPS.length - 1;

/** "#ask" → 2. Unknown or empty hashes mean the first step. */
export function stepIndexFromHash(hash: string): number {
  const id = hash.replace(/^#/, "");
  const i = STEPS.findIndex((s) => s.id === id);
  return i < 0 ? 0 : i;
}

export function clampStep(i: number): number {
  return Math.min(LAST_STEP, Math.max(0, i));
}
