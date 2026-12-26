/** Album saving shared by people results and Drive. T14 supplies the person's name and paths. */
import { useEffect, useRef, useState } from "react";
import type { Ctx } from "@/components/page";
import { Button, Dialog, Spinner } from "@/components/ui/kit";
import { api, errorText, type Entry } from "@/lib/api";

export function SaveToDriveButton({ ctx, name, paths }: { ctx: Ctx; name: string; paths: string[] }) {
  const [open, setOpen] = useState(false);
  return <>
    <Button disabled={!paths.length} onClick={() => setOpen(true)}>Save to my drive</Button>
    {open && <AlbumDialog ctx={ctx} paths={paths} defaultName={name} folder="/personal/people" onClose={() => setOpen(false)} />}
  </>;
}

export function AlbumDialog({ ctx, paths, defaultName = "New album", folder, onClose }: {
  ctx: Ctx; paths: string[]; defaultName?: string; folder: string; onClose: () => void;
}) {
  const [name, setName] = useState(defaultName);
  const [destination, setDestination] = useState(folder);
  const [existing, setExisting] = useState("");
  const [albums, setAlbums] = useState<Entry[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const lock = useRef(false);
  const dialog = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const previous = document.activeElement;
    dialog.current?.querySelector<HTMLInputElement>("input")?.select();
    return () => { if (previous instanceof HTMLElement) previous.focus(); };
  }, []);
  useEffect(() => {
    let live = true;
    setAlbums([]); setExisting("");
    api.list(destination).then((entries) => {
      if (live) setAlbums(entries.filter((entry) => entry.kind === "folder" && /\.album$/i.test(entry.path)));
    }).catch(() => {}); // A new /personal/people folder is created when saving.
    return () => { live = false; };
  }, [destination]);
  const close = () => { if (!lock.current) onClose(); };
  const save = async () => {
    if (lock.current || (!existing && !name.trim())) return;
    lock.current = true; setBusy(true); setError("");
    try {
      const path = existing || await api.createAlbum(destination, name, paths);
      if (existing) await api.albumAdd(existing, paths);
      ctx.refresh();
      ctx.navigate({ name: "drive", path });
      ctx.toast("Saved to your drive");
      onClose();
    } catch (e) { setError(errorText(e)); }
    finally { lock.current = false; setBusy(false); }
  };
  return <div ref={dialog} onKeyDown={(e) => {
    e.stopPropagation();
    if (e.key === "Escape") close();
    if (e.key === "Tab") {
      const controls = [...(dialog.current?.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled), select:not(:disabled)') ?? [])];
      const first = controls[0], last = controls.at(-1);
      if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last?.focus(); }
      else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first?.focus(); }
    }
  }}>
    <Dialog open title="Save to my drive" onClose={close} footer={<>
      <Button disabled={busy} onClick={close}>Cancel</Button>
      <Button variant="primary" disabled={busy || !paths.length || (!existing && !name.trim()) || !destination.trim()} onClick={() => void save()}>{busy ? <Spinner /> : "Save album"}</Button>
    </>}>
      <p className="mb-4 text-[13px] text-ink-2">An album lists your files where they are. No copies are made.</p>
      <fieldset disabled={busy} className="space-y-3 text-[14px]">
        <label className="block">Album name<input value={name} disabled={!!existing} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") void save(); }} className="mt-1 block w-full rounded-lg border border-line bg-panel px-3 py-2" /></label>
        <label className="block">Folder in your drive<input value={destination} onChange={(e) => setDestination(e.target.value)} className="mt-1 block w-full rounded-lg border border-line bg-panel px-3 py-2" /></label>
        {albums.length > 0 && <label className="block">Or add to an album<select value={existing} onChange={(e) => setExisting(e.target.value)} className="mt-1 block w-full rounded-lg border border-line bg-panel px-3 py-2">
          <option value="">Create a new album</option>
          {albums.map((album) => <option key={album.path} value={album.path}>{album.name.replace(/\.album$/i, "")}</option>)}
        </select></label>}
      </fieldset>
      {error && <p role="alert" className="mt-3 text-[13px] text-deny">{error}</p>}
    </Dialog>
  </div>;
}
