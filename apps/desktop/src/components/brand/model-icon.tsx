/**
 * Marks for AI models and AI apps — always in the violet AI family (light violet tile + violet mark), so
 * AI is visually distinct from the person's data. Models sit on a disc; apps on an app-icon tile.
 * (When ChatGPT, Claude or Gemini appear as *data sources* — exported conversations — use ServiceIcon.)
 */
import type { ClientId, ModelId } from "@/lib/types";
import { MarkSvg } from "./mark-svg";
import { MODEL_MARKS, clientMark, monogramMark } from "./marks";

export interface ModelIconProps {
  model: ModelId;
  /** px, default 20 */
  size?: number;
  /** tile: mark on a light violet disc · glyph: bare violet mark */
  variant?: "tile" | "glyph";
  /** Accessible label; when omitted the icon is decorative (aria-hidden). */
  title?: string;
  className?: string;
}

export function ModelIcon({ model, size = 20, variant = "tile", title, className }: ModelIconProps) {
  const mark = Object.hasOwn(MODEL_MARKS, model) ? MODEL_MARKS[model] : monogramMark(model);
  return <MarkSvg mark={mark} size={size} variant={variant} tile="ai-round" title={title} className={className} />;
}

export interface ClientIconProps {
  /** AI app id: "chatgpt" | "claude" | "gemini" | "cursor" | "muse" | "travel" | "internal" | custom */
  client: ClientId;
  /** px, default 20 */
  size?: number;
  /** Accessible label; when omitted the icon is decorative (aria-hidden). */
  title?: string;
  className?: string;
  /** tile (default): mark on a light violet app tile · glyph: bare violet mark */
  variant?: "tile" | "glyph";
  /** Display name used for the monogram of apps without their own mark (defaults to the id). */
  name?: string;
}

export function ClientIcon({ client, size = 20, title, className, variant = "tile", name }: ClientIconProps) {
  return <MarkSvg mark={clientMark(client, name)} size={size} variant={variant} tile="ai-square" title={title} className={className} />;
}
