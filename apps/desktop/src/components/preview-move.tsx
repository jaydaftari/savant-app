import { useEffect, useRef, useState } from "react";
import { ChevronRight, Folder } from "lucide-react";
import type { Ctx } from "@/components/page";
import { Button, Dialog, Spinner } from "@/components/ui/kit";
import { api, errorText, type Entry } from "@/lib/api";
import { cn } from "@/lib/cn";
import { validDestination } from "./preview-format";

export function MoveDialog({ ctx, paths, copy = false, onClose }: { ctx: Ctx; paths: string[]; copy?: boolean; onClose: () => void }) {
  const [pending, setPending] = useState(paths);
  const [copying, setCopying] = useState(copy);
  const [to, setTo] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const lock = useRef(false);
  const dialog = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const previous = document.activeElement;
    dialog.current?.querySelector<HTMLElement>('[data-cancel]')?.focus();
    return () => { if (previous instanceof HTMLElement) previous.focus(); };
  }, []);
  const close = () => { if (!lock.current) onClose(); };
  const submit = async () => {
    if (lock.current || !to || !validDestination(to, pending, copying)) return;
    lock.current = true; setBusy(true); setError("");
    try {
      const changed = await (copying ? api.copyItems(pending, to) : api.moveItems(pending, to));
      if (changed.paths.length) ctx.toast(`${copying ? "Copied" : "Moved"} ${changed.paths.length} ${changed.paths.length === 1 ? "item" : "items"}`);
      ctx.refresh();
      // Keep partial failures visible, without offering a retry that could duplicate successful copies.
      if (changed.errors.length) { setError(changed.errors.join("\n")); setPending([]); }
      else onClose();
    } catch (e) { setError(errorText(e)); }
    finally { lock.current = false; setBusy(false); }
  };
  return <div ref={dialog} onKeyDown={(e) => {
    e.stopPropagation();
    if (e.key === "Escape") close();
    if (e.key === "Tab") {
      const controls = [...(dialog.current?.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled)') ?? [])];
      const first = controls[0], last = controls.at(-1);
      if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last?.focus(); }
      else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first?.focus(); }
    }
  }} onContextMenu={(e) => e.stopPropagation()}>
    <Dialog open title={copying ? "Copy to folder" : "Move to folder"} onClose={close} footer={<>
      <Button data-cancel disabled={busy} onClick={close}>{pending.length ? "Cancel" : "Close"}</Button>
      <Button variant="primary" disabled={busy || !pending.length || !to || !validDestination(to, pending, copying)} onClick={() => void submit()}>{busy ? <Spinner /> : copying ? "Copy here" : "Move here"}</Button>
    </>}>
      <p className="mb-3 break-words text-[13px] text-ink-2">{paths.length === 1 ? paths[0].split("/").pop() : `${paths.length} items`}</p>
      <fieldset disabled={busy || !pending.length}>
        <label className="mb-3 flex items-center gap-2 text-[13px]"><input type="checkbox" checked={copying} onChange={(e) => setCopying(e.target.checked)} />Keep the originals (copy)</label>
        <nav aria-label="Destination folders" className="max-h-80 overflow-auto rounded-lg border border-line p-2">
          <ul>{ctx.status.vaults.map((vault) => <FolderChoice key={vault.id} path={`/${vault.id}`} name={vault.name} sources={paths} copying={copying} selected={to} onSelect={setTo} />)}</ul>
        </nav>
      </fieldset>
      <p className="mt-3 break-all text-[12px] text-ink-3">{to || "Choose a folder or vault."}</p>
      {error && <p role="alert" className="mt-3 text-[13px] whitespace-pre-wrap text-deny">{error}</p>}
    </Dialog>
  </div>;
}

function FolderChoice({ path, name, sources, copying, selected, onSelect }: { path: string; name: string; sources: string[]; copying: boolean; selected: string; onSelect: (path: string) => void }) {
  const [open, setOpen] = useState(false);
  const [children, setChildren] = useState<Entry[] | null>(null);
  const [error, setError] = useState("");
  const [retry, setRetry] = useState(0);
  const blocked = sources.some((source) => path === source || path.startsWith(`${source}/`));
  useEffect(() => {
    if (!open || blocked) return;
    let live = true;
    setError("");
    api.list(path).then((entries) => { if (live) setChildren(entries.filter((entry) => entry.kind === "folder" && !entry.live)); })
      .catch((e) => { if (live) setError(errorText(e)); });
    return () => { live = false; };
  }, [path, open, blocked, retry]);
  return <li>
    <div className={cn("flex items-center rounded-lg", selected === path && "bg-data/10")}>
      <button type="button" disabled={blocked} aria-label={`${open ? "Collapse" : "Expand"} ${name}`} aria-expanded={open} onClick={() => setOpen(!open)} className="rounded p-2 disabled:opacity-30"><ChevronRight className={cn("size-3.5", open && "rotate-90")} /></button>
      <button type="button" disabled={!validDestination(path, sources, copying)} aria-pressed={selected === path} onClick={() => onSelect(path)} className="flex min-w-0 flex-1 items-center gap-2 rounded px-2 py-1.5 text-left text-[13px] hover:bg-hover disabled:opacity-40"><Folder className="size-4 shrink-0 text-data" /><span className="truncate">{name}</span></button>
    </div>
    {open && !blocked && <ul className="ml-5 border-l border-line pl-1">
      {error ? <li className="p-2 text-[12px] text-ink-3">{error} <Button size="sm" onClick={() => setRetry(retry + 1)}>Try again</Button></li> : !children ? <li className="p-2"><Spinner /></li> : children.length ? children.map((entry) => <FolderChoice key={entry.path} path={entry.path} name={entry.name} sources={sources} copying={copying} selected={selected} onSelect={onSelect} />) : <li className="p-2 text-[12px] text-ink-3">No folders</li>}
    </ul>}
  </li>;
}
