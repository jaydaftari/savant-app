import { useEffect, useState } from "react";
import { ChevronRight, FolderSearch } from "lucide-react";
import { Button, Dialog, Switch } from "@/components/ui/kit";
import type { Ctx } from "@/components/page";
import { api, errorText, readingApi, type ReadingStatus } from "@/lib/api";
import { cn } from "@/lib/cn";

const windows = navigator.userAgent.includes("Windows");
const modeName = windows ? "My whole PC" : "My whole Mac";
export const syncWholeLabel = windows ? "Sync your whole PC" : "Sync your whole Mac";

/** Whether Savant reads the whole computer (null while loading), re-read when the drive changes. */
export function useWholeMac(ctx: Ctx): boolean | null {
  const [on, setOn] = useState<boolean | null>(null);
  useEffect(() => {
    let alive = true;
    readingApi.status().then((s) => { if (alive) setOn(s.settings.whole_mac); }).catch(() => {});
    return () => { alive = false; };
  }, [ctx.version]);
  return on;
}

/** The welcome screen's choice, offered again from the sidebar and the Drive home. */
export function ReadingDialog({ ctx, onClose }: { ctx: Ctx; onClose: () => void }) {
  const current = useWholeMac(ctx);
  const [choice, setChoice] = useState(true);
  const [photos, setPhotos] = useState(true);
  const [busy, setBusy] = useState(false);
  const apply = async () => {
    if (choice === current) return onClose();
    setBusy(true);
    try {
      await readingApi.mode(choice, photos);
      ctx.refresh();
      onClose();
      if (choice) {
        ctx.toast(`Syncing your ${windows ? "PC" : "Mac"} — progress is in the sidebar`);
        ctx.navigate({ name: "drive", path: "/mac" });
      } else ctx.toast("Folders unlinked. Nothing on your computer was changed.");
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return <Dialog open onClose={busy ? () => {} : onClose} width={720} title="What should Savant read?" footer={<>
    <Button onClick={onClose} disabled={busy}>Cancel</Button>
    <Button variant="primary" busy={busy} disabled={current === null} onClick={() => void apply()}>{choice ? `Use ${modeName.toLowerCase()}` : "Keep a Savant folder"}</Button>
  </>}>
    <ReadingChoice value={choice} onChange={setChoice} photos={photos} onPhotos={setPhotos} disabled={busy} />
    <p className="mt-3 text-[12px] text-ink-3">You can change this any time in Settings → What Savant reads.</p>
  </Dialog>;
}
const excluded = "Library, Apple Photos libraries, hidden files and folders (.ssh, .gnupg, .aws, .config, .git), the Trash, node_modules, target, build and cache folders, virtual machines, disk images, keychain and password-manager files, and the Savant drive itself.";

type ReadingChoiceProps = { value: boolean; onChange: (value: boolean) => void; photos?: boolean; onPhotos?: (photos: boolean) => void; disabled: boolean };

export function ReadingChoice({ value, onChange, photos, onPhotos, disabled }: ReadingChoiceProps) {
  return <div className="mt-5 grid w-full max-w-[760px] gap-3 text-left sm:grid-cols-2" role="radiogroup" aria-label="What Savant reads">
    {[false, true].map((whole) => <button key={String(whole)} type="button" role="radio" aria-checked={value === whole} disabled={disabled} onClick={() => onChange(whole)} className={cn("rounded-xl border p-4 text-left", value === whole ? "border-data bg-data/5 shadow-glow-data" : "border-line-strong bg-panel")}>
      <span className="block text-[15px] font-semibold text-ink">{whole ? modeName : "A Savant folder"}</span>
      <span className="mt-2 block text-[13px] leading-relaxed text-ink-2">{whole ? "Savant reads your folders where they are. Nothing is copied or moved." : "Only what you bring in: accounts you connect, exports you import, files you add."}</span>
      {whole && <span className="mt-2 block text-[12px] leading-relaxed text-ink-3">Desktop, Documents, Downloads, Pictures, {windows ? "Videos" : "Movies"}, Music, and any other folder you choose. History from installed browsers: Chrome, Safari, Brave, Arc and Edge.</span>}
    </button>)}
    {value && onPhotos && <label className="flex items-start gap-2.5 rounded-xl border border-line-strong bg-panel p-3 sm:col-span-2">
      <input type="checkbox" className="mt-0.5" checked={photos ?? false} disabled={disabled} onChange={(e) => onPhotos(e.target.checked)} />
      <span className="text-[13px] leading-relaxed text-ink-2"><span className="font-medium text-ink">Also find photos by what's in them</span> ("the beach photo"). Downloads a 540 MB model once, then reads each photo on this computer as it syncs.</span>
    </label>}
    {value && <div className="space-y-1 text-[12px] leading-relaxed text-ink-3 sm:col-span-2">
      <p>Left out by default: {excluded} You can edit exclusions in Settings; hidden files and the drive itself always stay out. Apple Photos needs an export for now.</p>
      <p>{windows ? "Windows" : "macOS"} may ask permission for some folders. Linked folders stay on this computer and are never uploaded to Cloud. Turning on Cloud backs up only your Savant drive.</p>
      <p>Indexing happens on this computer. When you ask a connected AI to answer, only the files it reads are sent to that AI. Other AI apps need your permission to see this vault.</p>
    </div>}
  </div>;
}

export function WhatSavantReads({ ctx }: { ctx: Ctx }) {
  const [status, setStatus] = useState<ReadingStatus | null>(null);
  const [draft, setDraft] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState(false);
  useEffect(() => {
    let alive = true;
    const load = () => readingApi.status().then((s) => { if (alive) setStatus(s); }).catch((e) => { if (alive) ctx.error(errorText(e)); });
    void load();
    const timer = setInterval(() => void load(), 2000);
    return () => { alive = false; clearInterval(timer); };
  }, [ctx.version]);
  const run = async (work: () => Promise<unknown>) => {
    setBusy(true);
    try { await work(); setStatus(await readingApi.status()); ctx.refresh(); }
    catch (e) { ctx.error(errorText(e)); }
    finally { setBusy(false); }
  };
  return <section className="rounded-xl border border-line bg-panel p-5 shadow-raise">
    <h2 className="mb-2 flex items-center gap-2.5 text-[15.5px] font-semibold text-ink"><FolderSearch className="size-[18px] text-ink-3" />What Savant reads</h2>
    {!status ? <p className="text-sm text-ink-3">Loading…</p> : <div className="space-y-3 text-[13px] leading-relaxed text-ink-2">
      <div className="flex items-center justify-between gap-4"><p>{status.settings.whole_mac ? modeName : "A Savant folder"}</p><Switch label={modeName} on={status.settings.whole_mac} disabled={busy} onChange={(on) => void run(() => readingApi.mode(on, on))} /></div>
      {!open && status.progress.running && <ProgressBlock progress={status.progress} />}
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="flex items-center gap-1 text-[12.5px] font-medium text-ink-3 hover:text-ink"><ChevronRight className={cn("size-3.5 transition-transform", open && "rotate-90")} />{open ? "Hide details" : "Show details"}</button>
      {open && <>
      <p>Reads folders where they are and makes photos findable by what's in them (photo search, which you can switch off in Features). Turning this off unlinks the folders; nothing on your computer is changed. Your Savant drive still holds imports, chats and notes.</p>
      <p>Linked folders are never uploaded to Cloud. Indexing stays on this computer. A connected AI receives only what it reads when you ask it a question. Allow other AI apps access per vault in AI access.</p>
      {status.settings.whole_mac && <>
        <p>{windows ? "Windows" : "macOS"} may ask permission to read some folders. Apple Photos needs an export for now.</p>
        <div className="divide-y divide-line rounded-lg border border-line">
          {status.folders.map(({ link, bytes, files, last_scan }) => <div key={`${link.kind}/${link.browser}/${link.name}`} className="flex items-start gap-3 p-3">
            <div className="min-w-0 flex-1"><p className="font-medium text-ink">{link.browser ?? link.name}</p><p className="break-all text-xs text-ink-3">{link.path}</p><p className="text-xs text-ink-3">{link.kind === "browser" ? "History and bookmarks read live" : `${files.toLocaleString()} files · ${(bytes / 1024 / 1024).toFixed(1)} MB · ${last_scan ? `Last scan ${new Date(last_scan).toLocaleString()}` : "Waiting for first scan"}`}</p></div>
            <Button size="sm" disabled={busy} onClick={() => void run(async () => { await api.unlink(`/mac/${link.kind === "folder" ? "local" : link.browser}/${link.name}`); await readingApi.scan(); })}>Remove</Button>
          </div>)}
        </div>
        <div className="flex gap-2"><Button size="sm" disabled={busy} onClick={() => void run(async () => { const path = await api.pickFolder(); if (path) { await api.linkFolder(path, "mac"); await readingApi.scan(); } })}>Add folder…</Button><Button size="sm" disabled={busy || status.progress.running} onClick={() => void run(() => readingApi.scan())}>Scan now</Button></div>
        {status.progress.running ? <ProgressBlock progress={status.progress} /> : <p role="status">{status.photos_searchable > 0 ? `${status.photos_searchable.toLocaleString()} photos can be found by what's in them. ` : ""}Folders are checked every 15 minutes while Savant is open.</p>}
        {status.progress.errors.length > 0 && <details><summary>{status.progress.errors.length} files or folders could not be read</summary><ul className="max-h-40 overflow-auto">{status.progress.errors.map((e, i) => <li key={i}>{e}</li>)}</ul></details>}
      </>}
      <label className="block font-medium text-ink" htmlFor="reading-exclusions">Left out of linked folders</label>
      <p className="text-xs text-ink-3">One folder name, path or file pattern per line (for example *.kdbx). Hidden files and folders, the Trash, app bundles and the Savant drive itself always stay out.</p>
      <textarea id="reading-exclusions" className="min-h-32 w-full rounded-lg border border-line-strong bg-void p-3 font-mono text-xs text-ink" value={draft ?? status.settings.exclusions.join("\n")} onChange={(e) => setDraft(e.target.value)} />
      <Button size="sm" disabled={busy || draft === null} onClick={() => void run(async () => { await readingApi.exclusions((draft ?? "").split("\n").map((s) => s.trim()).filter(Boolean)); setDraft(null); })}>Save exclusions</Button>
      </>}
    </div>}
  </section>;
}

const mb = (n: number) => `${Math.round(n / 1024 / 1024).toLocaleString()} MB`;

/** What the sync is doing, in words and a bar: getting the photo model, then reading files. */
function progressText(p: ReadingStatus["progress"]): { title: string; detail: string; share: number | null } {
  if (p.model) return { title: "Getting photo search ready", detail: `Downloading the model: ${mb(p.model.done)} of ${mb(p.model.total)}`, share: p.model.total ? p.model.done / p.model.total : null };
  // Nothing is copied: the work is photos (and recordings), so that's what it counts.
  if (p.photos_total > 0) return { title: "Preparing photos for search", detail: `${p.photos_done.toLocaleString()} of ${p.photos_total.toLocaleString()} photos`, share: p.photos_done / p.photos_total };
  return { title: `Checking your ${windows ? "PC" : "Mac"} for new photos`, detail: "Recordings and scans too", share: p.total ? p.done / p.total : null };
}

function Bar({ share }: { share: number | null }) {
  return <div className="h-1.5 w-full overflow-hidden rounded-full bg-fill-strong">
    <div className={cn("h-full rounded-full bg-data transition-[width] duration-500", share === null && "w-1/3 animate-pulse")} style={share === null ? undefined : { width: `${Math.max(2, Math.round(share * 100))}%` }} />
  </div>;
}

function ProgressBlock({ progress }: { progress: ReadingStatus["progress"] }) {
  const { title, detail, share } = progressText(progress);
  return <div role="status" className="space-y-1.5">
    <div className="flex items-center justify-between text-[13px]"><span className="font-medium text-ink">{title}</span>{share !== null && <span className="text-ink-3 tabular-nums">{Math.floor(share * 100)}%</span>}</div>
    <Bar share={share} />
    <p className="text-xs text-ink-3">{detail}</p>
  </div>;
}

/** What Savant reads, re-read often while a sync runs and now and then otherwise. */
export function useReadingStatus(ctx: Ctx): ReadingStatus | null {
  const [status, setStatus] = useState<ReadingStatus | null>(null);
  useEffect(() => {
    let alive = true;
    let timer: ReturnType<typeof setTimeout>;
    const load = async () => {
      const next = await readingApi.status().catch(() => null);
      if (!alive) return;
      setStatus(next);
      timer = setTimeout(() => void load(), next?.progress.running ? 1500 : 8000);
    };
    void load();
    return () => { alive = false; clearTimeout(timer); };
  }, [ctx.version]);
  return status;
}

/** The folders a vault reads in place, with their sizes. */
export function linkedFolders(status: ReadingStatus | null, vault: string) {
  return (status?.folders ?? []).filter((f) => f.link.vault === vault && f.link.kind === "folder");
}

/** The sync's progress for the sidebar, shown only while it has real work: new photos or the model's download. */
export function ReadingProgress({ ctx, status }: { ctx: Ctx; status: ReadingStatus | null }) {
  if (!status?.progress.running || !(status.progress.model || status.progress.photos_total > 0)) return null;
  const { title, detail, share } = progressText(status.progress);
  return <button type="button" onClick={() => ctx.navigate({ name: "settings" })} title="See what Savant reads" className="mb-3 block w-full space-y-1.5 rounded-lg border border-line bg-panel p-2.5 text-left hover:border-data/50">
    <div className="flex items-center justify-between text-[12px]"><span className="font-medium text-ink">{title}</span>{share !== null && <span className="text-ink-3 tabular-nums">{Math.floor(share * 100)}%</span>}</div>
    <Bar share={share} />
    <p className="text-[11.5px] leading-snug text-ink-3">{detail}</p>
  </button>;
}
