/**
 * A connector's icon: the brand mark when the product video's set has one (ServiceIcon / ProviderIcon,
 * unchanged), otherwise a lettered tile drawn the same way — white rounded tile, soft shadow,
 * the service's own color.
 */
import { FolderPlus } from "lucide-react";
import { ProviderIcon, ServiceIcon } from "@/components/brand/service-icon";
import { cn } from "@/lib/cn";
import type { ProviderId, ServiceId } from "@/lib/types";

const SERVICE: Record<string, ServiceId> = {
  chatgpt: "chatgpt",
  claude: "claude",
  gemini: "gemini",
  youtube: "youtube",
  gmail: "gmail",
  calendar: "gcal",
  slack: "slack",
  notion: "notion",
  spotify: "spotify",
  reddit: "reddit",
  facebook: "facebook",
  instagram: "instagram",
  chrome: "browser",
  bookmarks: "browser",
  "google-drive": "gdrive",
};

const PROVIDER: Record<string, ProviderId> = { takeout: "google" };

/** Letter(s) and color for services without a mark in the set. */
const LETTERED: Record<string, [string, string]> = {
  grok: ["G", "#111827"],
  deepseek: ["D", "#4d6bfe"],
  whatsapp: ["W", "#1faa53"],
  telegram: ["T", "#2aabee"],
  discord: ["D", "#5865f2"],
  mail: ["M", "#2f7bf6"],
  x: ["X", "#111827"],
  linkedin: ["in", "#0a66c2"],
  netflix: ["N", "#e50914"],
  kindle: ["K", "#232f3e"],
  goodreads: ["g", "#5c4419"],
  letterboxd: ["L", "#ff8000"],
  evernote: ["E", "#00a82d"],
  keep: ["K", "#e8a600"],
  "google-tasks": ["T", "#2684fc"],
  "google-maps": ["M", "#34a853"],
  contacts: ["C", "#1a73e8"],
  paypal: ["P", "#003087"],
  venmo: ["V", "#008cff"],
  "cash-app": ["$", "#00c244"],
  wise: ["W", "#163300"],
  splitwise: ["S", "#1cc29f"],
  "google-pay": ["G", "#4285f4"],
  "apple-health": ["♥", "#ff2d55"],
  fitbit: ["F", "#00b0b9"],
  "samsung-health": ["S", "#1259c3"],
  strava: ["S", "#fc4c02"],
  pinterest: ["P", "#e60023"],
  doordash: ["D", "#eb1700"],
};

export function ConnectorIcon({ id, size = 40, className }: { id: string; size?: number; className?: string }) {
  if (id === "folder") {
    return (
      <span
        style={{ width: size, height: size }}
        className={cn("flex shrink-0 items-center justify-center rounded-[22.92%] bg-fill-strong text-ink-2", className)}
      >
        <FolderPlus style={{ width: size * 0.5, height: size * 0.5 }} />
      </span>
    );
  }
  if (SERVICE[id]) return <ServiceIcon service={SERVICE[id]} size={size} className={className} />;
  if (PROVIDER[id]) return <ProviderIcon provider={PROVIDER[id]} size={size} className={className} />;
  const [letters, color] = LETTERED[id] ?? [id.slice(0, 1).toUpperCase(), "#64748b"];
  return (
    <span
      aria-hidden
      style={{ width: size, height: size, color, fontSize: size * (letters.length > 1 ? 0.36 : 0.44) }}
      className={cn(
        "flex shrink-0 items-center justify-center rounded-[22.92%] bg-white font-semibold tracking-[-0.03em] ring-1 ring-black/[0.06]",
        size < 40 ? "shadow-[0_1px_2px_rgb(15_23_42/0.06),0_2px_6px_-2px_rgb(15_23_42/0.08)]" : "shadow-[0_1px_2px_rgb(15_23_42/0.05),0_6px_14px_-6px_rgb(15_23_42/0.12)]",
        className,
      )}
    >
      {letters}
    </span>
  );
}
