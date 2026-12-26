/**
 * Savant logo: the vault mark (a circle holding three stacked platters in ink, crowned by a pastel Rubik's-cube ball
 * in a soft shadow grey) and the wordmark in Archivo — semibold, slightly expanded, tight tracking, "AI" in the same ink.
 */
import { cn } from "@/lib/cn";
import { PRODUCT_NAME } from "@/lib/constants";
import { LogoBallBreath } from "./logo-core";
import { MarkSvg } from "./mark-svg";
import { LOGO_BODY, LOGO_MARK } from "./marks";

export interface LogoMarkProps {
  /** Height of the mark in px (default 24). */
  size?: number;
  className?: string;
  /** The ball gently breathes while on screen (never with reduced motion). */
  animated?: boolean;
  /** Accessible label; when omitted the mark is decorative (aria-hidden). */
  title?: string;
}

export function LogoMark({ size = 24, className, animated = false, title }: LogoMarkProps) {
  if (animated) {
    return (
      <MarkSvg mark={LOGO_BODY} size={size} title={title} className={className}>
        <LogoBallBreath size={size} />
      </MarkSvg>
    );
  }
  return <MarkSvg mark={LOGO_MARK} size={size} title={title} className={className} />;
}

export interface LogoProps {
  /** Height of the mark in px (default 24). */
  size?: number;
  withWordmark?: boolean;
  className?: string;
  /** The ball gently breathes while on screen (never with reduced motion). */
  animated?: boolean;
}

export function Logo({ size = 24, withWordmark = true, className, animated = false }: LogoProps) {
  if (!withWordmark) return <LogoMark size={size} animated={animated} title={PRODUCT_NAME} className={className} />;
  return (
    <span className={cn("inline-flex shrink-0 items-center whitespace-nowrap text-ink", className)} style={{ gap: Math.round(size * 0.38) }}>
      <LogoMark size={size} animated={animated} />
      <span
        className="font-sans leading-none font-semibold"
        style={{ fontSize: Math.round(size * 0.74 * 2) / 2, fontStretch: "112%", letterSpacing: "-0.03em" }}
      >
        {PRODUCT_NAME}
      </span>
    </span>
  );
}
