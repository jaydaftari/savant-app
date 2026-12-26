/**
 * App-icon marks for data sources: every ServiceId and ProviderId. Brand-adjacent colors, drawn as
 * original simplified evocations. `tile` sits the mark on a white app tile (1px hairline, soft shadow);
 * `glyph` is the bare mark, drawn to read on white.
 */
import type { ProviderId, ServiceId } from "@/lib/types";
import { MarkSvg } from "./mark-svg";
import { PROVIDER_MARKS, SERVICE_MARKS, UNKNOWN_SOURCE_MARK } from "./marks";

export interface ServiceIconProps {
  service: ServiceId;
  /** px, default 20 */
  size?: number;
  /** tile: glyph on a small app-icon tile · glyph: bare mark */
  variant?: "tile" | "glyph";
  /** Accessible label; when omitted the icon is decorative (aria-hidden). */
  title?: string;
  className?: string;
}

export function ServiceIcon({ service, size = 20, variant = "tile", title, className }: ServiceIconProps) {
  const mark = Object.hasOwn(SERVICE_MARKS, service) ? SERVICE_MARKS[service] : UNKNOWN_SOURCE_MARK;
  return <MarkSvg mark={mark} size={size} variant={variant} title={title} className={className} />;
}

export interface ProviderIconProps {
  provider: ProviderId;
  /** px, default 20 */
  size?: number;
  /** tile: glyph on a small app-icon tile · glyph: bare mark */
  variant?: "tile" | "glyph";
  /** Accessible label; when omitted the icon is decorative (aria-hidden). */
  title?: string;
  className?: string;
}

export function ProviderIcon({ provider, size = 20, variant = "tile", title, className }: ProviderIconProps) {
  const mark = Object.hasOwn(PROVIDER_MARKS, provider) ? PROVIDER_MARKS[provider] : UNKNOWN_SOURCE_MARK;
  return <MarkSvg mark={mark} size={size} variant={variant} title={title} className={className} />;
}
