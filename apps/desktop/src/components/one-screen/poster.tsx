/**
 * A flat picture of each step, drawn with the brand icons. It fills the stage while the 3D loads (and
 * cross-fades out once the first 3D frame is drawn), and stays as the picture when WebGL can't run — so
 * every step still shows its example, not just a logo. Decorative: the stage is aria-hidden.
 */
import { Check, Lock } from "lucide-react";
import { LogoMark } from "@/components/brand/logo";
import { ModelIcon } from "@/components/brand/model-icon";
import { ServiceIcon } from "@/components/brand/service-icon";
import { cn } from "@/lib/cn";
import type { ServiceId } from "@/lib/types";
import { STEPS } from "./steps";

/** Loose scatter around the vault for "Intro": [service, left %, top %]. */
const SCATTER: [ServiceId, number, number][] = [
  ["gmail", 22, 22],
  ["gcal", 44, 12],
  ["outlook", 64, 16],
  ["notion", 80, 30],
  ["slack", 84, 56],
  ["gdrive", 70, 80],
  ["dropbox", 46, 86],
  ["spotify", 22, 76],
  ["chatgpt", 12, 50],
];

const SOURCES: { service: ServiceId; label: string }[] = [
  { service: "gmail", label: "Gmail · May 12" },
  { service: "gcal", label: "Calendar · May 14" },
  { service: "chatgpt", label: "ChatGPT · May 16" },
];

const VAULTS = [
  { name: "Work", color: "var(--color-vault-work)", allowed: true },
  { name: "Startup", color: "var(--color-vault-startup)", allowed: true },
  { name: "Personal", color: "var(--color-vault-personal)", allowed: false },
];

function SourceChips() {
  return (
    <div className="flex flex-wrap justify-center gap-1.5">
      {SOURCES.map((s) => (
        <span
          key={s.label}
          className="inline-flex items-center gap-1.5 rounded-full bg-panel py-1 pr-2.5 pl-1.5 text-[12px] leading-none whitespace-nowrap text-ink-2 shadow-raise ring-1 ring-line"
        >
          <ServiceIcon service={s.service} size={16} variant="glyph" />
          {s.label}
        </span>
      ))}
    </div>
  );
}

function Art({ step }: { step: number }) {
  switch (STEPS[step]?.id) {
    case "intro":
      return (
        <div className="relative h-full w-full">
          <div className="absolute top-1/2 left-1/2 -translate-x-1/2 -translate-y-1/2 opacity-35">
            <LogoMark size={120} />
          </div>
          {SCATTER.map(([service, left, top]) => (
            <span key={service} className="absolute -translate-x-1/2 -translate-y-1/2" style={{ left: `${left}%`, top: `${top}%` }}>
              <ServiceIcon service={service} size={34} />
            </span>
          ))}
        </div>
      );
    case "connect":
      return (
        <div className="flex flex-col items-center gap-6">
          <LogoMark size={120} />
          <div className="flex gap-2">
            {(["gmail", "gdrive", "outlook", "slack", "notion", "chatgpt"] as const).map((s) => (
              <ServiceIcon key={s} service={s} size={30} />
            ))}
          </div>
        </div>
      );
    case "ask":
      return (
        <div className="flex w-full max-w-[330px] flex-col items-center gap-2.5 px-4">
          <p className="self-end rounded-2xl rounded-br-md bg-data px-3.5 py-2 text-[13.5px] font-medium text-white">What did Sarah tell me about fundraising?</p>
          <div className="self-start rounded-2xl rounded-bl-md bg-panel px-3.5 py-2.5 text-[13.5px] leading-[1.45] text-ink shadow-raise ring-1 ring-line">
            Raise once the prototype works, about $2.5M for 18–24 months of runway.
          </div>
          <SourceChips />
        </div>
      );
    case "any-ai":
      return (
        <div className="flex w-full max-w-[330px] flex-col items-center gap-3 px-4">
          <div className="flex items-center gap-2">
            {(["claude", "gpt", "gemini", "llama", "qwen"] as const).map((m, i) => (
              <ModelIcon key={m} model={m} size={i === 0 ? 34 : 26} className={i === 0 ? undefined : "opacity-60"} />
            ))}
          </div>
          <p className="rounded-full bg-panel px-3 py-1 text-[12.5px] text-ink-2 shadow-raise ring-1 ring-ai/20">
            Answered by <span className="font-semibold text-ai">Claude</span>
          </p>
          <SourceChips />
        </div>
      );
    case "control":
      return (
        <ul className="flex w-full max-w-[300px] flex-col gap-2 px-4">
          {VAULTS.map((v) => (
            <li key={v.name} className="flex items-center justify-between rounded-xl bg-panel px-3.5 py-2.5 text-[13.5px] shadow-raise ring-1 ring-line">
              <span className="flex items-center gap-2 font-medium text-ink">
                <span aria-hidden className="size-2 rounded-full" style={{ background: v.color }} />
                {v.name}
              </span>
              <span className={cn("flex items-center gap-1 text-[12.5px] font-medium", v.allowed ? "text-allow" : "text-deny")}>
                {v.allowed ? <Check aria-hidden className="size-3.5" /> : <Lock aria-hidden className="size-3.5" />}
                {v.allowed ? "Claude can see" : "Hidden from Claude"}
              </span>
            </li>
          ))}
        </ul>
      );
    default:
      return <LogoMark size={200} />;
  }
}

export function Poster({ step, hidden }: { step: number; hidden: boolean }) {
  return (
    <div
      className={cn(
        "pointer-events-none absolute inset-0 flex items-center justify-center transition-opacity",
        hidden ? "opacity-0 duration-200" : "opacity-100 duration-500",
      )}
    >
      <Art step={step} />
    </div>
  );
}
