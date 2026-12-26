import { useEffect, useState, type ReactNode } from "react";
import { api, errorText } from "@/lib/api";
import { Spinner } from "@/components/ui/kit";
import { calendarEvents, delimitedRows, extension, extractedSections, previewKind } from "./preview-format";

export function RichPreview({ path, text, fallback }: { path: string; text: string; fallback: ReactNode }) {
  const kind = previewKind(path);
  if (kind === "pdf" || kind === "image" || kind === "video") return <OriginalPreview key={path} path={path} kind={kind} fallback={fallback} />;
  if (!text) return <>{fallback}</>;
  if (kind === "sheet") {
    const ext = extension(path);
    const sections = /^(csv|tsv)$/.test(ext) ? [{ name: "Spreadsheet", text }] : extractedSections(text, "sheet");
    let remaining = 200;
    return <div className="space-y-4">{sections.map((section, i) => {
      if (!remaining) return null;
      // Extracted sheets use literal tabs; only CSV has CSV quoting.
      const rows = ext === "csv" ? delimitedRows(section.text, ",", remaining) : section.text.replace(/\n+$/, "").split("\n").slice(0, remaining).map((line) => line.split("\t"));
      remaining -= rows.length;
      return <div key={i} className="overflow-x-auto rounded-lg border border-line"><table className="w-full border-collapse text-left text-[12px]">
        <caption className="p-2 text-left font-medium">{section.name}</caption>
        <tbody>{rows.map((row, r) => <tr key={r} className="border-t border-line"><th scope="row" className="w-8 bg-fill px-2 py-1 text-ink-3 tabular-nums">{r + 1}</th>{row.map((cell, c) => <td key={c} className="max-w-80 min-w-20 border-l border-line px-2 py-1 break-words whitespace-pre-wrap">{cell}</td>)}</tr>)}</tbody>
      </table></div>;
    })}<p className="text-[12px] text-ink-3">Preview shows up to 200 rows. Open the original for all cells and formatting.</p></div>;
  }
  if (kind === "slides") return <div className="space-y-4">{extractedSections(text, "slides").map((slide, i) => <article key={i} className="rounded-xl border border-line bg-panel p-5 shadow-raise"><h3 className="mb-3 text-[12px] font-medium text-ink-3">{slide.name}</h3><p className="selectable text-[14px] whitespace-pre-wrap">{slide.text.trim()}</p></article>)}</div>;
  if (kind === "code") return <div className="selectable overflow-x-auto rounded-lg border border-line py-2 font-mono text-[12px]">{text.split("\n").map((line, i) => <div key={i} className="flex"><span aria-hidden className="w-12 shrink-0 select-none pr-3 text-right text-ink-3">{i + 1}</span><code className="whitespace-pre pr-3">{highlightCode(line, extension(path))}{!line && " "}</code></div>)}</div>;
  if (kind === "calendar") {
    const events = calendarEvents(text);
    if (events.length) return <div className="space-y-4">{events.map((event, i) => <article key={i} className="selectable rounded-xl border border-line p-4"><h3 className="text-[16px] font-semibold">{event.SUMMARY?.[0] ?? "Calendar event"}</h3><dl className="mt-3 space-y-2 text-[13px]">{[["DTSTART", "Starts"], ["DTEND", "Ends (exclusive for all-day events)"], ["LOCATION", "Location"], ["ORGANIZER", "Organizer"], ["ATTENDEE", "Guests"], ["RRULE", "Repeats"], ["DESCRIPTION", "Notes"]].map(([key, label]) => event[key] && <div key={key}><dt className="text-ink-3">{label}</dt><dd className="break-words whitespace-pre-wrap">{event[key].join("\n")}</dd></div>)}</dl></article>)}</div>;
  }
  return <>{fallback}</>;
}

function highlightCode(line: string, ext: string) {
  const hash = /^(py|rb|sh|bash|zsh|yaml|yml|toml)$/.test(ext);
  const pattern = hash ? /("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|#.*|\b\d+(?:\.\d+)?\b|\b(?:def|class|return|if|else|elif|for|while|import|from|as|in|True|False|None)\b)/g
    : /("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\/\/.*|\b\d+(?:\.\d+)?\b|\b(?:const|let|var|fn|pub|use|impl|struct|enum|function|return|if|else|for|while|import|export|class|interface|type|true|false|null|async|await)\b)/g;
  return line.split(pattern).map((token, i) => i % 2 ? <span key={i} className={/^(#|\/\/)/.test(token) ? "italic text-ink-3" : /^["']/.test(token) ? "text-data-deep" : "font-semibold text-ink"}>{token}</span> : token);
}

function OriginalPreview({ path, kind, fallback }: { path: string; kind: "pdf" | "image" | "video"; fallback: ReactNode }) {
  const [url, setUrl] = useState("");
  const [error, setError] = useState("");
  useEffect(() => {
    let live = true, objectUrl = "";
    const ext = extension(path);
    const mime = kind === "pdf" ? "application/pdf" : kind === "image" ? `image/${({ jpg: "jpeg", svg: "svg+xml", tif: "tiff" } as Record<string, string>)[ext] ?? ext}` : `video/${({ mov: "quicktime", m4v: "mp4" } as Record<string, string>)[ext] ?? ext}`;
    api.previewBytes(path).then((bytes) => {
      if (!live) return;
      objectUrl = URL.createObjectURL(new Blob([bytes], { type: mime }));
      setUrl(objectUrl);
    }).catch((e) => { if (live) setError(errorText(e)); });
    return () => { live = false; if (objectUrl) URL.revokeObjectURL(objectUrl); };
  }, [path, kind]);
  if (error) return <><p role="status" className="mb-3 text-[13px] text-ink-3">{error}</p>{fallback}</>;
  if (!url) return <Spinner />;
  const failed = () => setError("This format cannot be previewed here. Open the original to see it.");
  if (kind === "image") return <img src={url} alt={path.split("/").pop()} className="max-h-[600px] max-w-full rounded-lg object-contain" onError={failed} />;
  if (kind === "video") return <video src={url} controls preload="metadata" className="max-h-[600px] w-full rounded-lg" onError={failed} />;
  return <><object data={url} type="application/pdf" aria-label="PDF pages" className="h-[640px] w-full rounded-lg border border-line"><p className="text-[13px] text-ink-3">PDF pages aren't available in this viewer. Use Open to see the original.</p>{fallback}</object><p className="mt-2 text-[12px] text-ink-3">If pages don't appear, use Open to see the original.</p></>;
}
