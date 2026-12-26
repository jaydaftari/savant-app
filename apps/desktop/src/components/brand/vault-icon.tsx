/**
 * Vault tile: the vault's icon on a tile tinted with its accent color — the light "tinted badge": a
 * 10% wash, a soft accent hairline, and the icon in a slightly deeper shade of the accent so it reads on white.
 */
import { Briefcase, Fingerprint, Folder, GraduationCap, Heart, House, Plane, Rocket, User, type LucideIcon } from "lucide-react";
import { cn } from "@/lib/cn";
import type { VaultIconId } from "@/lib/types";

export interface VaultIconProps {
  icon: VaultIconId;
  /** Vault accent (hex from data, e.g. "#5ce1ff"). Any CSS color works. */
  accent: string;
  /** px, default 20 */
  size?: number;
  className?: string;
  /** Accessible label; when omitted the icon is decorative (aria-hidden). */
  title?: string;
}

const ICONS: Record<VaultIconId, LucideIcon> = {
  persona: Fingerprint,
  user: User,
  briefcase: Briefcase,
  rocket: Rocket,
  house: House,
  heart: Heart,
  graduation: GraduationCap,
  plane: Plane,
  folder: Folder,
};

/** Ink (#0f1729) as rgb, for deepening accents. */
const INK_RGB = [15, 23, 41] as const;

function hexRgb(color: string): [number, number, number] | null {
  const hex = color.trim().replace(/^#/, "");
  if (!/^[0-9a-f]{3}$|^[0-9a-f]{6}$/i.test(hex)) return null;
  const full = hex.length === 3 ? [...hex].map((c) => c + c).join("") : hex;
  const [r, g, b] = [0, 2, 4].map((i) => parseInt(full.slice(i, i + 2), 16));
  return [r!, g!, b!];
}

/** `color` at `alpha`: exact rgb() for hex accents, color-mix() for anything else. */
function tint(color: string, alpha: number): string {
  const rgb = hexRgb(color);
  if (rgb) return `rgb(${rgb[0]} ${rgb[1]} ${rgb[2]} / ${alpha})`;
  return `color-mix(in srgb, ${color} ${Math.round(alpha * 100)}%, transparent)`;
}

/** `color` deepened toward ink by `amount` (0–1): exact rgb() for hex accents, color-mix() otherwise. */
function deepen(color: string, amount: number): string {
  const rgb = hexRgb(color);
  if (rgb) {
    const [r, g, b] = rgb.map((c, i) => Math.round(c * (1 - amount) + INK_RGB[i]! * amount));
    return `rgb(${r} ${g} ${b})`;
  }
  return `color-mix(in srgb, ${color} ${Math.round((1 - amount) * 100)}%, #0f1729)`;
}

export function VaultIcon({ icon, accent, size = 20, className, title }: VaultIconProps) {
  const Icon = Object.hasOwn(ICONS, icon) ? ICONS[icon] : Folder;
  const glyph = Math.round(size * 0.58 * 2) / 2;
  // Lucide strokes are drawn on a 24 grid; keep them near 1.25–1.6px on screen at every size.
  const strokeWidth = size <= 20 ? 2.4 : size <= 32 ? 2.1 : size <= 56 ? 1.9 : 1.6;
  return (
    <span
      role={title ? "img" : undefined}
      aria-label={title || undefined}
      aria-hidden={title ? undefined : true}
      className={cn("inline-flex shrink-0 items-center justify-center align-middle", className)}
      style={{
        width: size,
        height: size,
        borderRadius: Math.round(size * 0.23 * 10) / 10,
        color: deepen(accent, 0.16),
        background: tint(accent, 0.1),
        boxShadow: `inset 0 0 0 1px ${tint(accent, 0.2)}`,
      }}
    >
      <Icon aria-hidden focusable="false" width={glyph} height={glyph} strokeWidth={strokeWidth} />
    </span>
  );
}
