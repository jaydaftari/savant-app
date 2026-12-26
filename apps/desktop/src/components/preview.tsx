/**
 * The right-hand panel that shows one item: an email (sender, date, body, attachments), a chat, or
 * a file's text, with Open and Show in Finder. Matching words can be highlighted.
 */
import { Fragment, useEffect, useState, type ReactNode } from "react";
import { Check, MessageSquare, ExternalLink, FolderSearch, Paperclip, X } from "lucide-react";
import { RichPreview } from "./preview-body";
import { previewKind } from "./preview-format";
import { FileTypeIcon } from "@/components/brand/file-type-icon";
import { ServiceIcon } from "@/components/brand/service-icon";
import { Button, Spinner } from "@/components/ui/kit";
import { api, errorText, events, type StorageProgress, type CatResult, type Stat } from "@/lib/api";
import { bytes, fileType, join, longDate, parent, parts, serviceInfo, title } from "@/lib/display";

export function FilePreview({
  path,
  highlight = [],
  onClose,
  onOpen,
  onError,
  onAsk,
  version = 0,
}: {
  path: string;
  onAsk?: (path: string) => void;
  version?: number;
  highlight?: string[];
  onClose?: () => void;
  /** Show another item (an attachment) in this panel. */
  onOpen?: (path: string) => void;
  onError: (message: string) => void;
}) {
  const [failure, setFailure] = useState<{ path: string; message: string } | null>(null);
  const [download, setDownload] = useState<StorageProgress | null>(null);
  useEffect(() => {
    setDownload(null);
    const stop = events.originalProgress((event) => {
      if (event.path === path) setDownload(event.progress.files_done === event.progress.files_total ? null : event.progress);
    });
    return () => { void stop.then((off) => off()); };
  }, [path]);

  const [state, setState] = useState<{ path: string; stat: Stat } | null>(null);
  // The text comes separately: the buttons never wait for a long document to be read.
  const [loaded, setLoaded] = useState<{ path: string; text: CatResult | null } | null>(null);

  const [access, setAccess] = useState<{ path: string; apps?: Awaited<ReturnType<typeof api.fileAccess>>; error?: string } | null>(null);
  useEffect(() => {
    let live = true;
    api.fileAccess(path).then((apps) => { if (live) setAccess({ path, apps }); })
      .catch((e) => { if (live) setAccess({ path, error: errorText(e) }); });
    return () => { live = false; };
  }, [path, version]);

  useEffect(() => {
    let live = true;
    setFailure(null);
    api.readText(path, 1, 600).catch(() => null).then((text) => { if (live) setLoaded({ path, text }); });
    api.details(path)
      .then((stat) => {
        if (!live) return;
        setState({ path, stat });
        // A stand-in comes back from storage first (no-op for files already on this Mac).
        if (stat.kind === "file" && stat.text !== "live") {
          void api.prepareOriginal(path).catch((e) => { if (live) { setDownload(null); onError(errorText(e)); } });
        }
      })
      .catch((e) => { if (live) { setFailure({ path, message: errorText(e) }); onError(errorText(e)); } });
    return () => {
      live = false;
    };
  }, [path, onError, version]);

  if (failure?.path === path) return <p role="alert" className="p-5 text-[13px] text-ink-3">{failure.message}</p>;

  if (!state || state.path !== path) {
    return (
      <div className="flex h-40 items-center justify-center">
        <Spinner />
      </div>
    );
  }

  const { stat } = state;
  const text = loaded?.path === path ? loaded.text : undefined;
  const p = parts(path);
  const service = p[1] ? serviceInfo(p[1]) : null;
  const headers = stat.headers ?? {};
  const isEmail = fileType(path, "file") === "email" && typeof headers.from === "string";
  const body = text ? (isEmail || typeIsChat(path) ? stripHeaders(text.lines) : text.lines) : [];
  const attachments = Array.isArray(headers.attachments) ? (headers.attachments as string[]) : [];
  const type = fileType(path, "file") ?? "text";

  return (
    <div className="flex min-h-full flex-col">
      <div className="flex items-start gap-3 border-b border-line px-5 py-4">
        <FileTypeIcon type={type} size={36} />
        <div className="min-w-0 flex-1">
          <p className="text-[15px] leading-snug font-semibold break-words text-ink">{title(path)}</p>
          <p className="mt-1 flex items-center gap-1.5 truncate text-[12.5px] text-ink-3">
            {service?.icon && <ServiceIcon service={service.icon} size={14} variant="glyph" />}
            {[stat.vault, service?.label, stat.account].filter(Boolean).join(" › ")}
          </p>
        </div>
        {onClose && (
          <button type="button" onClick={onClose} aria-label="Close" className="rounded-md p-1 text-ink-3 hover:bg-fill-strong hover:text-ink">
            <X className="size-4" />
          </button>
        )}
      </div>

      {download && <div role="status" className="px-5 py-3 text-[13px] text-ink-3">
        Downloading original… {bytes(download.bytes_done)} of {bytes(download.bytes_total)}
        <progress className="w-full accent-data" aria-label="Downloading original" value={download.bytes_done} max={Math.max(1, download.bytes_total)} />
      </div>}
      <div className="space-y-2 px-5 py-4 text-[13.5px]">
        {isEmail ? (
          <>
            <Row label="From">{String(headers.from)}</Row>
            {Array.isArray(headers.to) && <Row label="To">{(headers.to as string[]).join(", ")}</Row>}
            {typeof headers.date === "string" && <Row label="Date">{longDate(headers.date)}</Row>}
            {typeof headers.subject === "string" && <Row label="Subject">{headers.subject}</Row>}
          </>
        ) : (
          <p className="text-ink-3">
            {[typeLabel(stat.file_type), stat.size !== undefined && bytes(stat.size), longDate(stat.modified)].filter(Boolean).join(" · ")}
          </p>
        )}
        <div className="flex flex-wrap gap-2 pt-2">
          <Button size="sm" variant="primary" onClick={() => api.openOriginal(path).catch((e) => { setDownload(null); onError(errorText(e)); })}>
            <ExternalLink /> {stat.text === "live" ? `Open in ${service?.label ?? "the service"}` : "Open"}
          </Button>
          {stat.text !== "live" && (
            <Button size="sm" onClick={() => api.reveal(isEmail ? parent(path) : path).catch((e) => { setDownload(null); onError(errorText(e)); })}>
              <FolderSearch /> Show in Finder
            </Button>
          )}
          {onAsk && <Button size="sm" onClick={() => onAsk(path)}><MessageSquare /> Ask about this file</Button>}
        </div>
      </div>

      <section className="border-t border-line px-5 py-3" aria-label="Who can see this">
        <h3 className="mb-2 text-[13px] font-medium">Who can see this</h3>
        {!access || access.path !== path ? <Spinner /> : access.error ? <p className="text-[12px] text-ink-3">Could not check access: {access.error}</p> : !access.apps?.length ? <p className="text-[12px] text-ink-3">No AI apps connected.</p> : <ul className="space-y-2">{access.apps.map((app) => <li key={app.id} className="flex items-start gap-2 text-[12px]">
          {app.readable ? <Check aria-label="Can read" className="mt-0.5 size-3.5 shrink-0 text-allow" /> : <X aria-label="Cannot read" className="mt-0.5 size-3.5 shrink-0 text-ink-3" />}
          <span><span className="font-medium">{app.name}</span><span className="block text-ink-3">{app.reason}</span></span>
        </li>)}</ul>}
      </section>

      {attachments.length > 0 && (
        <div className="border-t border-line px-5 py-3">
          <p className="mb-2 text-[12px] font-medium text-ink-3">Attachments</p>
          <div className="flex flex-col gap-1">
            {attachments.map((name) => (
              <button
                key={name}
                type="button"
                onClick={() => onOpen?.(join(parent(path), name))}
                className="flex items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[13.5px] text-ink hover:bg-fill-strong"
              >
                <Paperclip className="size-3.5 text-ink-3" />
                <FileTypeIcon type={fileType(name, "file") ?? "text"} size={16} />
                <span className="truncate">{name}</span>
              </button>
            ))}
          </div>
        </div>
      )}

      <div className="flex-1 border-t border-line px-5 py-4">
        <RichPreview path={path} text={body.join("\n")} fallback={
          text === undefined ? <Spinner /> : text ? (
          <>
            {text.source === "extracted" && <p className="mb-3 text-[12px] text-ink-3">Text from the original file</p>}
            {text.source === "live" && (
              <p className="mb-3 text-[12px] text-ink-3">Read live from {service?.label ?? "the service"} — not kept in your drive</p>
            )}
            <div className="selectable text-[13.5px] leading-relaxed whitespace-pre-wrap text-ink-2">
              {body.length ? <Highlighted text={body.join("\n")} terms={highlight} /> : <span className="text-ink-3">No text.</span>}
            </div>
            {text.truncated && <p className="mt-4 text-[12.5px] text-ink-3">Open the original to read the rest.</p>}
          </>
        ) : (
          <p className="text-[13.5px] text-ink-3">There's no text to show for this file. Open it to see the original.</p>
        )
        } />
        {previewKind(path) !== "text" && text?.truncated && <p className="mt-4 text-[12px] text-ink-3">Only part of this file is shown. Open the original to read the rest.</p>}
      </div>
    </div>
  );
}

function typeIsChat(path: string) { return fileType(path, "file") === "chat"; }

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex gap-3">
      <span className="w-16 shrink-0 text-ink-3">{label}</span>
      <span className="selectable min-w-0 break-words text-ink">{children}</span>
    </div>
  );
}

/** Drops the `---` header block Savant puts at the top of emails and chats. */
function stripHeaders(lines: string[]): string[] {
  if (lines[0] !== "---") return lines;
  const end = lines.indexOf("---", 1);
  if (end < 0) return lines;
  const rest = lines.slice(end + 1);
  while (rest[0] === "") rest.shift();
  return rest;
}

function typeLabel(mime?: string): string {
  if (!mime) return "";
  const map: Record<string, string> = {
    "application/pdf": "PDF",
    "text/markdown": "Note",
    "text/plain": "Text",
    "text/csv": "Spreadsheet",
    "message/rfc822": "Email",
  };
  if (map[mime]) return map[mime];
  if (mime.includes("wordprocessing")) return "Word document";
  if (mime.includes("spreadsheet")) return "Spreadsheet";
  if (mime.includes("presentation")) return "Slides";
  if (mime.startsWith("image/")) return "Image";
  if (mime.startsWith("video/")) return "Video";
  return "File";
}

export function Highlighted({ text, terms }: { text: string; terms: string[] }) {
  const usable = terms.filter((t) => t.length >= 2);
  if (!usable.length) return <>{text}</>;
  const escaped = usable.map((t) => t.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  const regex = new RegExp(`(${escaped.join("|")})`, "gi");
  const pieces = text.split(regex);
  return (
    <>
      {pieces.map((piece, i) =>
        i % 2 === 1 ? (
          <mark key={i} className="rounded-[3px] bg-data/15 px-0.5 text-ink">
            {piece}
          </mark>
        ) : (
          <Fragment key={i}>{piece}</Fragment>
        ),
      )}
    </>
  );
}
