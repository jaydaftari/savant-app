"use client";

/**
 * The words the 3D picture needs, as plain DOM laid over the canvas: the question and its answer (headed
 * "Answered by …" in "Any AI"), a date under each source, the vault names, "Hidden from Claude" — and, for the finale, the real
 * SVG logo that the flattened vault cross-fades into. They render once, in the page's own React tree, and
 * the scene pins them to points in 3D and fades them every frame through `domRef` (annotations.tsx).
 * Decorative: the stage is aria-hidden, and the step text says the same thing in words.
 */
import type { RefObject } from "react";
import { Lock } from "lucide-react";
import { LogoMark } from "@/components/brand/logo";
import { ServiceIcon } from "@/components/brand/service-icon";
import type { ServiceId } from "@/lib/types";
import type { DomRegistry } from "./live";
import { ANSWER, MODELS, QUESTION, SOURCES, VAULT_DOTS, VAULT_NAMES } from "./poses";

const CONNECTED: readonly ServiceId[] = ["gmail", "gdrive", "gcal", "outlook", "slack", "notion", "chatgpt"];

/** The finale's SVG mark is drawn at this size and scaled to the ring on screen. */
export const LOGO_PX = 256;

const PIN = "pointer-events-none absolute top-0 left-0 origin-top-left opacity-0 [visibility:hidden] will-change-transform";
const CHIP = "flex items-center gap-1.5 rounded-full bg-panel font-medium whitespace-nowrap shadow-raise ring-1";

export function Overlay({ domRef }: { domRef: RefObject<DomRegistry> }) {
  return (
    <div className="pointer-events-none absolute inset-0 overflow-hidden select-none">
      <div
        ref={(el) => {
          domRef.current.chips.question = el;
        }}
        className={PIN}
      >
        <p className="rounded-2xl rounded-br-md bg-data px-3.5 py-2 text-[14px] font-medium whitespace-nowrap text-white shadow-raise">{QUESTION}</p>
      </div>

      <div
        ref={(el) => {
          domRef.current.chips.answer = el;
        }}
        className={PIN}
      >
        <div className="relative w-[17.5rem] rounded-2xl rounded-bl-md bg-panel px-3.5 py-2.5 shadow-raise ring-1 ring-line">
          {/* A tag on the card's top edge, so showing it never changes the card's size. */}
          <p
            ref={(el) => {
              domRef.current.chips.answered = el;
            }}
            className="absolute -top-2.5 left-3 rounded-full bg-panel px-2 py-0.5 text-[12px] leading-4 font-medium whitespace-nowrap text-ink-3 opacity-0 shadow-raise ring-1 ring-ai/20"
          >
            Answered by{" "}
            <span
              ref={(el) => {
                domRef.current.modelNames.card = el;
              }}
              className="font-semibold text-ai transition-opacity duration-200"
            >
              {MODELS[0]!.name}
            </span>
          </p>
          <p className="text-[13.5px] leading-[1.45] text-pretty text-ink">{ANSWER}</p>
        </div>
      </div>

      <div
        ref={(el) => {
          domRef.current.chips["answered-pill"] = el;
        }}
        className={PIN}
      >
        <p className={`${CHIP} px-3 py-1 text-[12.5px] text-ink-2 ring-ai/20`}>
          Answered by
          <span
            ref={(el) => {
              domRef.current.modelNames.pill = el;
            }}
            className="font-semibold text-ai transition-opacity duration-200"
          >
            {MODELS[0]!.name}
          </span>
        </p>
      </div>

      {SOURCES.map((s, k) => (
        <div
          key={s.service}
          ref={(el) => {
            domRef.current.chips[`date-${k}`] = el;
          }}
          className={PIN}
        >
          <span className="text-[11.5px] font-medium whitespace-nowrap text-ink-3">{s.date}</span>
        </div>
      ))}

      {VAULT_NAMES.map((name, i) => (
        <div
          key={name}
          ref={(el) => {
            domRef.current.chips[`vault-${i}`] = el;
          }}
          className={PIN}
        >
          <span className={`${CHIP} px-2.5 py-1 text-[12.5px] text-ink ring-line`}>
            <span aria-hidden className="size-2 rounded-full" style={{ background: VAULT_DOTS[i] }} />
            {name}
          </span>
        </div>
      ))}

      <div
        ref={(el) => {
          domRef.current.chips.hidden = el;
        }}
        className={PIN}
      >
        <span className={`${CHIP} px-2.5 py-1 text-[12.5px] text-deny ring-deny/25`}>
          <Lock aria-hidden className="size-3" strokeWidth={2.4} />
          Hidden from Claude
        </span>
      </div>

      <div
        ref={(el) => {
          domRef.current.chips.accounts = el;
        }}
        className={PIN}
      >
        {/* "Connect" at rest: the accounts now in the vault, as a row under it — icons only, no counts. */}
        <span className="flex items-center gap-1.5 rounded-full bg-panel px-2 py-1.5 shadow-raise ring-1 ring-line">
          {CONNECTED.map((service) => (
            <ServiceIcon key={service} service={service} size={20} variant="glyph" />
          ))}
        </span>
      </div>

      <div
        ref={(el) => {
          domRef.current.chips.logo = el;
        }}
        className={PIN}
      >
        <LogoMark size={LOGO_PX} />
      </div>
    </div>
  );
}
