/**
 * File-type icon: a page with a folded corner, colored by type (PDF coral, doc blue, sheet green,
 * slides amber…), or its own silhouette for email, threads, chats and events. Imported AI chats are
 * the person's data, so they use a data-blue bubble — never AI violet.
 */
import type { FileType } from "@/lib/types";
import { MarkSvg } from "./mark-svg";
import { FILE_MARKS } from "./marks";

export interface FileTypeIconProps {
  type: FileType;
  /** px, default 20 */
  size?: number;
  className?: string;
  /** Accessible label; when omitted the icon is decorative (aria-hidden). */
  title?: string;
}

export function FileTypeIcon({ type, size = 20, className, title }: FileTypeIconProps) {
  const mark = Object.hasOwn(FILE_MARKS, type) ? FILE_MARKS[type] : FILE_MARKS.text;
  return <MarkSvg mark={mark} size={size} variant="glyph" title={title} className={className} />;
}
