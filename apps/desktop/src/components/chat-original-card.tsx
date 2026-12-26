import { useEffect, useState } from "react";
import { ExternalLink, FolderSearch } from "lucide-react";
import { FileTypeIcon } from "@/components/brand/file-type-icon";
import { Button } from "@/components/ui/kit";
import { api, errorText, type Stat } from "@/lib/api";
import { bytes, fileType, parts } from "@/lib/display";

export function ChatOriginalCard({ path, onOpen, onError }: { path: string; onOpen: (path: string) => void; onError: (error: string) => void }) {
  const [stat, setStat] = useState<Stat | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  useEffect(() => {
    let current = true;
    setStat(null);
    setUnavailable(false);
    api.details(path).then((result) => { if (current) setStat(result); }).catch(() => { if (current) setUnavailable(true); });
    return () => { current = false; };
  }, [path]);
  const type = fileType(path, "file") ?? "text";
  const typeName = ({ pdf: "PDF", image: "Photo", doc: "Document", sheet: "Spreadsheet", slides: "Slides", note: "Text" } as Record<string, string>)[type] ?? "File";
  return <article className="my-3 flex items-center gap-4 rounded-xl border border-line-strong bg-panel p-4 shadow-raise" aria-label="Original file">
    <button type="button" onClick={() => onOpen(path)} aria-label={`Preview ${parts(path).at(-1)}`} className="flex size-20 shrink-0 items-center justify-center rounded-lg bg-fill-strong">
      <PhotoResultIcon path={path} size={40} photoSize={80} />
    </button>
    <div className="min-w-0 flex-1">
      <p className="break-words text-[15px] font-semibold text-ink">{parts(path).at(-1)}</p>
      <p className="mt-1 text-[12px] text-ink-3">{unavailable ? "This file is no longer available." : stat ? [typeName, stat.size !== undefined ? bytes(stat.size) : null].filter(Boolean).join(" · ") : "Loading file details…"}</p>
      <div className="mt-3 flex flex-wrap gap-2">
        <Button size="sm" disabled={!stat || unavailable} onClick={() => void api.openOriginal(path).catch((e) => onError(errorText(e)))}><ExternalLink />Open</Button>
        {stat?.text !== "live" && <Button size="sm" disabled={!stat || unavailable} onClick={() => void api.reveal(path).catch((e) => onError(errorText(e)))}><FolderSearch />Show in Finder</Button>}
      </div>
    </div>
  </article>;
}


/** A local preview only: displaying a photo result never downloads its original. */
export function PhotoResultIcon({ path, size, photoSize = size }: { path: string; size: number; photoSize?: number }) {
  const type = fileType(path, "file") ?? "text";
  const [preview, setPreview] = useState<{ path: string; url: string } | null>(null);
  useEffect(() => {
    let current = true;
    setPreview(null);
    if (type === "image") {
      void api.photoPreview(path).then((url) => { if (current && url) setPreview({ path, url }); }).catch(() => {});
    }
    return () => { current = false; };
  }, [path, type]);
  return preview?.path === path
    ? <img src={preview.url} alt="" width={photoSize} height={photoSize} className="shrink-0 rounded object-cover" style={{ width: photoSize, height: photoSize }} />
    : <FileTypeIcon type={type} size={size} />;
}
