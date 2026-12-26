import { useState } from "react";
import { ChevronDown } from "lucide-react";
import { PhotoResultIcon } from "@/components/chat-original-card";
import { ServiceIcon } from "@/components/brand/service-icon";
import { cn } from "@/lib/cn";
import { longDate, parts, pathDate, plural, serviceInfo, title } from "@/lib/display";

/**
 * An answer's sources behind one button ("3 sources · 12 more matches"): opening it lists them as
 * compact rows, each opening the file on the right. Collapsed, a long chat stays readable.
 */
export function SourcesButton({
  sources,
  more,
  active,
  onOpen,
}: {
  sources: string[];
  more: string[];
  active: string | null;
  onOpen: (path: string) => void;
}) {
  const [open, setOpen] = useState(false);
  if (!sources.length && !more.length) return null;
  const shown = [...sources, ...more].slice(0, 4);
  const label = [
    sources.length ? plural(sources.length, "source") : null,
    more.length ? `${plural(more.length, "more match", "more matches")}` : null,
  ]
    .filter(Boolean)
    .join(" · ");
  const row = (path: string, i: number, cited: boolean) => {
    const p = parts(path);
    const service = p[1] ? serviceInfo(p[1]) : null;
    const date = pathDate(path);
    return (
      <button
        key={path}
        type="button"
        onClick={() => onOpen(path)}
        className={cn("flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left", active === path ? "bg-data/8" : "hover:bg-fill")}
      >
        {cited && <span className="w-4 shrink-0 text-right text-[11.5px] font-semibold text-ink-3">{i + 1}</span>}
        <PhotoResultIcon path={path} size={16} photoSize={24} />
        <span className="min-w-0 flex-1 truncate text-[13.5px] text-ink">{title(path)}</span>
        <span className="flex shrink-0 items-center gap-1 text-[12px] text-ink-3">
          {service?.icon && <ServiceIcon service={service.icon} size={12} variant="glyph" />}
          {[service?.label, date && longDate(date)].filter(Boolean).join(" · ")}
        </span>
      </button>
    );
  };
  return (
    <div className="my-3">
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        className="flex items-center gap-2 rounded-full border border-line bg-panel py-1 pr-3 pl-1.5 text-[13px] text-ink-2 hover:border-line-strong hover:text-ink"
      >
        <span className="flex -space-x-1.5">
          {shown.map((path) => (
            <span key={path} className="flex size-6 items-center justify-center rounded-full border border-panel bg-fill-strong">
              <PhotoResultIcon path={path} size={13} photoSize={22} />
            </span>
          ))}
        </span>
        <span className="font-medium">{label}</span>
        <ChevronDown className={cn("size-3.5 transition-transform", open && "rotate-180")} />
      </button>
      {open && (
        <div className="mt-2 rounded-xl border border-line bg-panel p-1.5">
          {sources.map((path, i) => row(path, i, true))}
          {more.length > 0 && (
            <>
              {sources.length > 0 && (
                <p className="mt-1.5 border-t border-line px-2.5 pt-2 pb-1 text-[12px] font-medium text-ink-3">Also in your drive</p>
              )}
              {more.map((path, i) => row(path, i, false))}
            </>
          )}
        </div>
      )}
    </div>
  );
}
