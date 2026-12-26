/**
 * Drive: browse everything like Finder. The top shows your vaults; a vault shows its sources as
 * tiles (Gmail, Google Drive, ChatGPT…); folders list their items, emails appear as emails, and
 * selecting an item previews it on the right. Items can be changed as in Finder (file-actions):
 * right-click, rename, copy/cut/paste (with Finder too), drag onto folders, drop files in from
 * Finder, new folder, move to the Trash.
 */
import { useEffect, useMemo, useRef, useState } from "react";
import { Images, ChevronRight, ClipboardPaste, Ellipsis, Folder, FolderPlus, FolderSearch, Laptop, Trash2, X } from "lucide-react";
import { FileTypeIcon } from "@/components/brand/file-type-icon";
import { ServiceIcon } from "@/components/brand/service-icon";
import { ConnectorIcon } from "@/components/connector-icon";
import { VaultIcon } from "@/components/brand/vault-icon";
import { Page, type Ctx } from "@/components/page";
import {
  ContextMenu,
  DragGhost,
  DropFrame,
  changeable,
  copyItems,
  pasteInto,
  report,
  useCutPaths,
  useFinderDrop,
  useItemDrag,
  type MenuItem,
} from "@/components/file-actions";
import { fileQuestionRoute } from "@/components/preview-format";
import { MoveDialog } from "@/components/preview-move";
import { AlbumDialog } from "@/components/album-save-button";
import { FilePreview } from "@/components/preview";
import { DeleteVaultDialog, EditVaultDialog, useVaultDetails } from "@/components/vault-dialogs";
import { ReadingDialog, syncWholeLabel, useWholeMac } from "@/components/what-savant-reads";
import { Button, Empty, Spinner } from "@/components/ui/kit";
import { api, errorText, type Entry, type StorageMode } from "@/lib/api";
import { cn } from "@/lib/cn";
import {
  PERSONA,
  bytes,
  fileType,
  isEmailFolder,
  parts,
  pathDate,
  plural,
  previewTarget,
  serviceInfo,
  shortDate,
  title,
  vaultMeta,
} from "@/lib/display";

const isAlbum = (path: string) => /\.album$/i.test(path);

export function DriveView({ ctx, path }: { ctx: Ctx; path: string }) {
  const p = parts(path);
  const vault = ctx.status.vaults.find((v) => v.id === p[0]);
  const [entries, setEntries] = useState<Entry[] | null>(null);
  const [preview, setPreview] = useState<string | null>(null);
  const [deleting, setDeleting] = useState(false);
  const onlyVault = ctx.status.vaults.length <= 1;
  const persona = vault?.id === PERSONA;
  // Files dropped from Finder land here (inside a vault), or in the folder they're dropped on.
  const dropping = useFinderDrop(ctx, vault && !isAlbum(path) ? path : null, () => {});

  // A new folder starts blank; a change in this one reloads it in place (keeping its scroll).
  useEffect(() => {
    setEntries(null);
    setPreview(null);
  }, [path]);

  useEffect(() => {
    let live = true;
    api
      .list(path)
      .then((list) => live && setEntries(list))
      .catch((e) => {
        if (!live) return;
        ctx.error(errorText(e));
        setEntries([]);
      });
    return () => {
      live = false;
    };
  }, [path, ctx.version]);

  const open = (entry: Entry) => {
    const target = previewTarget(entry.path, entry.kind);
    if (entry.kind === "folder" && !target) ctx.navigate({ name: "drive", path: entry.path });
    else if (target) setPreview(target);
  };
  const showPreview = (entry: Entry) => setPreview(previewTarget(entry.path, entry.kind));

  const headerRight = (
    <div className="flex items-center gap-1">
      {isAlbum(path) && <AlbumDownload ctx={ctx} path={path} />}
      {vault && !isAlbum(path) && (
        <>
          <Button size="sm" variant="ghost" title="New folder (⇧⌘N)" onClick={() => void newFolderIn(ctx, path)}>
            <FolderPlus /> New folder
          </Button>
          <Button size="sm" variant="ghost" title="Paste (⌘V)" onClick={() => void pasteInto(ctx, path)}>
            <ClipboardPaste /> Paste
          </Button>
        </>
      )}
      <Button size="sm" variant="ghost" onClick={() => api.reveal(path).catch((e) => ctx.error(errorText(e)))}>
        <FolderSearch /> Show in Finder
      </Button>
      {vault && p.length === 1 && (
        <Button
          size="sm"
          variant="ghost"
          disabled={onlyVault || persona}
          title={persona ? "Your Persona always stays: it's who you are" : onlyVault ? "Your drive keeps at least one vault" : undefined}
          onClick={() => setDeleting(true)}
        >
          <Trash2 /> Delete vault…
        </Button>
      )}
      {deleting && vault && <DeleteVaultDialog ctx={ctx} vaultId={vault.id} onClose={() => setDeleting(false)} />}
    </div>
  );
  const aside = preview ? (
    <FilePreview version={ctx.version} onAsk={(path) => ctx.navigate(fileQuestionRoute(path))} path={preview} onClose={() => setPreview(null)} onOpen={setPreview} onError={ctx.error} />
  ) : undefined;

  let body;
  if (!entries) {
    body = (
      <div className="flex h-40 items-center justify-center">
        <Spinner />
      </div>
    );
  } else if (p.length === 0) {
    body = <DriveHome ctx={ctx} />;
  } else if (p.length === 1 && vault) {
    body = <VaultHome ctx={ctx} vaultId={vault.id} entries={entries} onPreview={showPreview} onOpen={open} />;
  } else {
    body = (
      <div className="px-6 pt-4 pb-10">
        <Breadcrumbs ctx={ctx} path={path} />
        <FileTable ctx={ctx} folder={path} entries={entries} onPreview={showPreview} onOpen={open} />
      </div>
    );
  }

  return (
    <Page ctx={ctx} title={vault?.name ?? "Drive"} headerRight={headerRight} aside={aside}>
      <DropFrame show={dropping}>{body}</DropFrame>
    </Page>
  );
}

/** Folders made with New folder, to start renaming once they're on screen. */
let renameWhenShown: string | null = null;

async function newFolderIn(ctx: Ctx, folder: string) {
  try {
    renameWhenShown = await api.newFolder(folder);
    ctx.refresh();
  } catch (e) {
    ctx.error(errorText(e));
  }
}

const hideWholeMacKey = "savant.hideWholeMacCard";

/** Offers the whole-Mac choice on the Drive home until it's on or the card is closed. */
function WholeMacCard({ ctx }: { ctx: Ctx }) {
  const wholeMac = useWholeMac(ctx);
  const [choosing, setChoosing] = useState(false);
  const [hidden, setHidden] = useState(() => {
    try {
      return localStorage.getItem(hideWholeMacKey) === "1";
    } catch {
      return false;
    }
  });
  if (wholeMac !== false || hidden) return null;
  return (
    <div className="mb-5 flex items-start gap-3 rounded-xl border border-line bg-panel p-4 shadow-raise">
      <Laptop className="mt-0.5 size-5 shrink-0 text-data" />
      <div className="min-w-0 flex-1">
        <p className="text-[14.5px] font-semibold text-ink">{syncWholeLabel}</p>
        <p className="mt-1 text-[13px] leading-relaxed text-ink-2">
          Let Savant read Desktop, Documents, Downloads, Pictures and your browser history where they are, so Ask and your AI apps can find them. Nothing
          is copied or uploaded.
        </p>
        <Button size="sm" variant="primary" className="mt-3" onClick={() => setChoosing(true)}>
          Choose what Savant reads…
        </Button>
      </div>
      <button
        type="button"
        aria-label="Close"
        className="rounded-md p-1 text-ink-3 hover:bg-fill-strong hover:text-ink"
        onClick={() => {
          setHidden(true);
          try {
            localStorage.setItem(hideWholeMacKey, "1");
          } catch {
            /* the card just comes back next time */
          }
        }}
      >
        <X className="size-4" />
      </button>
      {choosing && <ReadingDialog ctx={ctx} onClose={() => setChoosing(false)} />}
    </div>
  );
}

function DriveHome({ ctx }: { ctx: Ctx }) {
  const { status } = ctx;
  const details = useVaultDetails(ctx);
  const [editing, setEditing] = useState<string | null>(null);
  const edited = details.find((v) => v.id === editing);
  return (
    <div className="px-6 py-6">
      <WholeMacCard ctx={ctx} />
      <p className="mb-5 text-[15px] text-ink-2">
        {bytes(status.total_bytes)} · {plural(status.total_files, "file")} across your vaults.
      </p>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(240px,1fr))] gap-3">
        {status.vaults.map((vault) => {
          const meta = vaultMeta(vault.id);
          const detail = details.find((v) => v.id === vault.id);
          return (
            <div key={vault.id} className="rounded-xl border border-line bg-panel shadow-raise">
              <button
                type="button"
                onClick={() => ctx.navigate({ name: "drive", path: `/${vault.id}` })}
                className="flex w-full items-center gap-3 rounded-xl p-4 text-left hover:bg-hover"
              >
                <VaultIcon icon={detail?.icon ?? meta.icon} accent={meta.accent} size={40} />
                <div className="min-w-0">
                  <p className="text-[15px] font-semibold text-ink">{vault.name}</p>
                  {detail?.description && <p className="mt-0.5 text-[13px] text-ink-2">{detail.description}</p>}
                  {vault.isolated && <p className="text-[12px] text-ink-3">Kept separate</p>}
                  <p className="text-[13px] text-ink-3">
                    {vault.files ? `${bytes(vault.bytes)} · ${plural(vault.services.length, "source")}` : "Empty"}
                  </p>
                </div>
              </button>
              <Button variant="ghost" size="sm" className="mb-2 ml-3" disabled={!detail} onClick={() => setEditing(vault.id)} aria-label={`Edit ${vault.name}`}>Edit vault</Button>
            </div>
          );
        })}
      </div>
      {status.total_files === 0 && <div className="mt-5 text-[14px] text-ink-2">Your vaults are ready. <Button variant="text" onClick={() => ctx.navigate({ name: "connections" })}>Bring something in</Button></div>}
      {edited && <EditVaultDialog ctx={ctx} vault={edited} onClose={() => setEditing(null)} />}
    </div>
  );
}

function VaultHome({
  ctx,
  vaultId,
  entries,
  onPreview,
  onOpen,
}: {
  ctx: Ctx;
  vaultId: string;
  entries: Entry[];
  onPreview: (entry: Entry) => void;
  onOpen: (entry: Entry) => void;
}) {
  const vault = ctx.status.vaults.find((v) => v.id === vaultId);
  const usage = useMemo(() => new Map(vault?.services.map((s) => [s.service, s]) ?? []), [vault]);
  const folders = entries.filter((e) => e.kind === "folder");
  const files = entries.filter((e) => e.kind === "file");
  const [menu, setMenu] = useState<{ x: number; y: number; on: Entry } | null>(null);
  // A folder read in place is only taken out of Savant: the files themselves stay where they are.
  const removeLinked = async (folder: string) => {
    try {
      const links = await api.links();
      for (const link of links.filter((l) => l.path === folder || l.path.startsWith(`${folder}/`))) await api.unlink(link.path);
      ctx.toast("Removed from Savant. The files stay where they are.");
      ctx.refresh();
    } catch (e) {
      ctx.error(errorText(e));
    }
  };
  const menuFor = (folder: Entry): (MenuItem | null)[] => [
    { label: "Open", run: () => ctx.navigate({ name: "drive", path: folder.path }) },
    { label: "Show in Finder", run: () => api.reveal(folder.path).catch((e) => ctx.error(errorText(e))) },
    null,
    folder.live
      ? { label: "Remove from Savant", danger: true, run: () => void removeLinked(folder.path) }
      : { label: "Move to Trash", danger: true, disabled: !changeable(folder), run: () => void report(ctx, api.trashItems([folder.path]), "Moved to the Trash:") },
  ];
  if (!entries.length) {
    return (
      <Empty
        icon={<Folder />}
        title={`Nothing in ${vault?.name ?? "this vault"} yet`}
        action={
          <Button variant="primary" onClick={() => ctx.navigate({ name: "connections" })}>
            Add data
          </Button>
        }
      >
        Bring in a folder, a mailbox or a chat export and choose {vault?.name ?? "this vault"} for it.
      </Empty>
    );
  }
  return (
    <div className="px-6 py-6">
      <p className="mb-5 text-[15px] text-ink-2">
        {bytes(vault?.bytes ?? 0)} · {plural(folders.length, "source")}
        {vault?.isolated && " · Kept out of everyday searches"}
      </p>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(200px,1fr))] gap-3">
        {folders.map((folder) => {
          const info = serviceInfo(folder.name);
          const use = usage.get(folder.name);
          // Every card says something under its name, so they all stand the same height: what it
          // holds, or that nothing of it is kept here (a service read live, a folder read where it is).
          const holds = use && use.bytes > 0 ? bytes(use.bytes) : folder.live ? (info.named ? "Read live" : "Read in place") : use ? "Empty" : null;
          const detail = [use && use.accounts > 1 ? plural(use.accounts, "account") : null, holds].filter(Boolean).join(" · ");
          return (
            <div key={folder.path} className="group relative">
            <button
              type="button"
              data-drop={folder.live || isAlbum(folder.path) ? undefined : folder.path}
              onClick={() => ctx.navigate({ name: "drive", path: folder.path })}
              onContextMenu={(e) => { e.preventDefault(); setMenu({ x: e.clientX, y: e.clientY, on: folder }); }}
              className="flex h-full w-full flex-col items-start gap-3 rounded-xl border border-line bg-panel p-4 text-left shadow-raise hover:border-line-strong"
            >
              {isAlbum(folder.path) ? <Images className="size-9 text-data" /> : info.icon ? <ServiceIcon service={info.icon} size={36} /> : info.named ? <ConnectorIcon id={folder.name} size={36} /> : <Folder className="size-9 text-ink-3" />}
              <div>
                <p className="text-[15px] font-semibold text-ink">{info.label}</p>
                <p className="text-[13px] text-ink-3">{detail || "\u00a0"}</p>
              </div>
            </button>
            <button
              type="button"
              aria-label={`More for ${info.label}`}
              onClick={(e) => { const r = e.currentTarget.getBoundingClientRect(); setMenu({ x: r.left, y: r.bottom + 4, on: folder }); }}
              className="absolute top-2.5 right-2.5 rounded-md p-1 text-ink-3 hover:bg-fill-strong hover:text-ink"
            >
              <Ellipsis className="size-4" />
            </button>
            </div>
          );
        })}
      </div>
      {files.length > 0 && (
        <div className="mt-8">
          <FileTable ctx={ctx} folder={`/${vaultId}`} entries={files} onPreview={onPreview} onOpen={onOpen} />
        </div>
      )}
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menuFor(menu.on)} onClose={() => setMenu(null)} />}
    </div>
  );
}

function Breadcrumbs({ ctx, path }: { ctx: Ctx; path: string }) {
  const p = parts(path);
  const crumbs = p.map((part, i) => {
    const crumbPath = `/${p.slice(0, i + 1).join("/")}`;
    const label =
      i === 0 ? (ctx.status.vaults.find((v) => v.id === part)?.name ?? part) : i === 1 ? serviceInfo(part).label : isEmailFolder(crumbPath) ? title(crumbPath) : part;
    return { path: crumbPath, label };
  });
  return (
    <nav className="mb-4 flex flex-wrap items-center gap-1 text-[13.5px]" aria-label="Folder path">
      {crumbs.map((crumb, i) => (
        <span key={crumb.path} className="flex items-center gap-1">
          {i > 0 && <ChevronRight className="size-3.5 text-ink-3" />}
          <button
            type="button"
            data-drop={isAlbum(crumb.path) ? undefined : crumb.path}
            onClick={() => ctx.navigate({ name: "drive", path: crumb.path })}
            className={cn("rounded px-1 py-0.5 hover:bg-fill-strong", i === crumbs.length - 1 ? "font-medium text-ink" : "text-ink-3")}
          >
            {crumb.label}
          </button>
        </span>
      ))}
    </nav>
  );
}

function FileTable({
  ctx,
  folder,
  entries,
  onPreview,
  onOpen,
}: {
  ctx: Ctx;
  /** The folder these items are in: pastes and new folders go here. */
  folder: string;
  entries: Entry[];
  onPreview: (entry: Entry) => void;
  onOpen: (entry: Entry) => void;
}) {
  const [savingAlbum, setSavingAlbum] = useState<string[] | null>(null);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [moving, setMoving] = useState<{ paths: string[]; copy: boolean } | null>(null);
  const [renaming, setRenaming] = useState<string | null>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; on: Entry | null } | null>(null);
  const anchor = useRef<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const selectWhenShown = useRef<string[] | null>(null);
  const cutPaths = useCutPaths();
  const [modes, setModes] = useState<Record<string, StorageMode>>({});
  const [pins, setPins] = useState<string[]>([]);
  const [previews, setPreviews] = useState<Record<string, string>>({});
  useEffect(() => {
    let live = true;
    setPreviews({});
    const photos = entries.filter((entry) => !entry.live && entry.kind === "file" && /\.(jpe?g|png|gif|webp|bmp|tiff?|hei[cf]|avif|dng|cr[23]|nef|arw|raf|orf|rw2)$/i.test(entry.path));
    void Promise.all(photos.map(async (entry) => {
      const preview = await api.photoPreview(entry.path).catch(() => null);
      if (live && preview) setPreviews((previous) => ({ ...previous, [entry.path]: preview }));
    }));
    return () => { live = false; };
  }, [entries]);

  const isKept = (path: string) => pins.some((pin) => path === pin || path.startsWith(pin === "/" ? "/" : `${pin}/`));
  useEffect(() => {
    let live = true;
    api.originalsStatus().then((status) => { if (live) setPins(status.pins); }).catch((e) => { if (live) ctx.error(errorText(e)); });
    return () => { live = false; };
  }, [folder, ctx.version]);

  useEffect(() => {
    let live = true;
    api.storageModes(folder).then((result) => { if (live) setModes(result.modes); })
      .catch((e) => { if (live) ctx.error(errorText(e)); });
    return () => { live = false; };
  }, [folder, ctx.version]);


  // What's now in this folder after a change gets selected once the list reloads.
  const landed = (paths: string[]) => {
    const here = paths.filter((p) => p.slice(0, p.lastIndexOf("/")) === folder);
    if (here.length) selectWhenShown.current = here;
  };
  const { drag, press, justDropped } = useItemDrag(ctx, landed);

  useEffect(() => {
    const has = (p: string) => entries.some((e) => e.path === p);
    if (renameWhenShown && has(renameWhenShown)) {
      setSelected(new Set([renameWhenShown]));
      setRenaming(renameWhenShown);
      renameWhenShown = null;
      return;
    }
    const want = selectWhenShown.current?.filter(has);
    if (want?.length) {
      setSelected(new Set(want));
      selectWhenShown.current = null;
    } else {
      setSelected((current) => new Set([...current].filter(has)));
    }
  }, [entries]);

  const chosen = entries.filter((e) => selected.has(e.path));
  const paths = chosen.map((e) => e.path);
  const canChange = chosen.length > 0 && chosen.every(changeable);

  const selectOnly = (entry: Entry) => {
    setSelected(new Set([entry.path]));
    anchor.current = entry.path;
    onPreview(entry);
  };
  const click = (entry: Entry, e: React.MouseEvent) => {
    box.current?.focus();
    if (e.metaKey || e.ctrlKey) {
      const next = new Set(selected);
      if (next.has(entry.path)) next.delete(entry.path);
      else next.add(entry.path);
      setSelected(next);
      anchor.current = entry.path;
    } else if (e.shiftKey && anchor.current) {
      const a = entries.findIndex((x) => x.path === anchor.current);
      const b = entries.findIndex((x) => x.path === entry.path);
      const [from, to] = a < b ? [a, b] : [b, a];
      setSelected(new Set(entries.slice(from, to + 1).map((x) => x.path)));
    } else {
      selectOnly(entry);
    }
  };

  const trash = (items: string[]) => items.length && void report(ctx, api.trashItems(items), "Moved to the Trash:");
  const paste = async (into: string, move = false) => landed(await pasteInto(ctx, into, move));

  const onKey = (e: React.KeyboardEvent) => {
    if (renaming) return;
    const cmd = e.metaKey || e.ctrlKey;
    const single = chosen.length === 1 ? chosen[0] : null;
    if (cmd && e.code === "KeyC") {
      e.preventDefault();
      void copyItems(ctx, paths, false);
    } else if (cmd && e.code === "KeyX") {
      e.preventDefault();
      if (canChange) void copyItems(ctx, paths, true);
    } else if (cmd && e.code === "KeyV") {
      e.preventDefault();
      if (!isAlbum(folder)) void paste(folder, e.altKey);
    } else if (cmd && e.code === "KeyA") {
      e.preventDefault();
      setSelected(new Set(entries.map((x) => x.path)));
    } else if (cmd && e.shiftKey && e.code === "KeyN") {
      e.preventDefault();
      if (!isAlbum(folder)) void newFolderIn(ctx, folder);
    } else if ((cmd && e.key === "Backspace") || e.key === "Delete") {
      e.preventDefault();
      if (canChange) trash(paths);
    } else if (e.key === "Enter" && single) {
      e.preventDefault();
      if (changeable(single)) setRenaming(single.path);
    } else if (cmd && (e.code === "KeyO" || e.key === "ArrowDown") && single) {
      e.preventDefault();
      onOpen(single);
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const at = entries.findIndex((x) => x.path === (anchor.current ?? ""));
      const next = entries[Math.max(0, Math.min(entries.length - 1, at + (e.key === "ArrowDown" ? 1 : -1)))];
      if (next) selectOnly(next);
    } else if (e.key === "Escape") {
      setSelected(new Set());
    }
  };

  const menuFor = (on: Entry | null): (MenuItem | null)[] => {
    if (!on) {
      return [
        { label: "New folder", disabled: isAlbum(folder), shortcut: "⇧⌘N", run: () => void newFolderIn(ctx, folder) },
        { label: "Paste", disabled: isAlbum(folder), shortcut: "⌘V", run: () => void paste(folder) },
        null,
        { label: "Show in Finder", run: () => api.reveal(folder).catch((e) => ctx.error(errorText(e))) },
      ];
    }
    const items = selected.has(on.path) ? chosen : [on];
    const itemPaths = items.map((e) => e.path);
    const ok = items.every(changeable);
    const one = items.length === 1 ? items[0] : null;
    const menu: (MenuItem | null)[] = [];
    if (one) {
      menu.push({ label: "Open", shortcut: "⌘O", run: () => onOpen(one) });
      if (one.kind === "file") menu.push({ label: "Ask about this file", run: () => ctx.navigate(fileQuestionRoute(one.path)) });
      if (one.kind === "file") menu.push({ label: "Open in its app", run: () => api.openOriginal(one.path).catch((e) => ctx.error(errorText(e))) });
    }
    menu.push({ label: "Show in Finder", run: () => api.reveal(itemPaths[0]).catch((e) => ctx.error(errorText(e))) }, null);
    if (one && !one.live && !isAlbum(one.path)) menu.push({
      label: pins.includes(one.path) ? "Allow removal from this Mac" : "Keep on this Mac",
      disabled: isKept(one.path) && !pins.includes(one.path),
      run: () => api.keepOnMac(one.path, !pins.includes(one.path)).then(() => ctx.refresh()).catch((e) => ctx.error(errorText(e))),
    });
    menu.push({ label: "Add to album…", disabled: items.some((item) => item.live), run: () => setSavingAlbum(itemPaths) });
    if (isAlbum(folder)) menu.push({ label: "Remove from album", run: () => api.albumRemove(folder, itemPaths).then(() => ctx.refresh()).catch((e) => ctx.error(errorText(e))) });
    if (one) menu.push({ label: "Rename", shortcut: "↩", disabled: !ok, run: () => setRenaming(one.path) });
    menu.push(
      { label: "Move…", disabled: !ok, run: () => setMoving({ paths: itemPaths, copy: false }) },
      { label: "Copy to…", disabled: items.some((item) => item.live), run: () => setMoving({ paths: itemPaths, copy: true }) },
      { label: "Copy", shortcut: "⌘C", run: () => void copyItems(ctx, itemPaths, false) },
      { label: "Cut", shortcut: "⌘X", disabled: !ok, run: () => void copyItems(ctx, itemPaths, true) },
    );
    if (one?.kind === "folder" && !one.live && !isAlbum(one.path)) menu.push({ label: "Paste into folder", run: () => void paste(one.path) });
    else menu.push({ label: "Paste", disabled: isAlbum(folder), shortcut: "⌘V", run: () => void paste(folder) });
    menu.push(
      null,
      { label: "Archive", run: () => void report(ctx, api.setMode(itemPaths, "archive"), "Archived") },
      { label: "Exclude from AI", run: () => void report(ctx, api.setMode(itemPaths, "excluded"), "Excluded from AI:") },
      { label: "Make active", run: () => void report(ctx, api.setMode(itemPaths, "active"), "Cleared storage mode for") },
      null,
      { label: "New folder", disabled: isAlbum(folder), shortcut: "⇧⌘N", run: () => void newFolderIn(ctx, folder) },
      null,
      { label: "Move to Trash", shortcut: "⌘⌫", danger: true, disabled: !ok, run: () => trash(itemPaths) },
    );
    return menu;
  };

  return (
    <div
      ref={box}
      tabIndex={0}
      onKeyDown={onKey}
      onClick={(e) => e.target === e.currentTarget && setSelected(new Set())}
      onContextMenu={(e) => {
        if ((e.target as HTMLElement).closest("[role=row]")) return;
        e.preventDefault();
        setSelected(new Set());
        setMenu({ x: e.clientX, y: e.clientY, on: null });
      }}
      className="min-h-[160px] outline-none"
    >
      {chosen.length > 0 && <div className="mb-3 flex gap-2" onKeyDown={(e) => e.stopPropagation()}>
        <Button size="sm" disabled={chosen.some((item) => item.live)} onClick={() => setSavingAlbum(paths)}>Add to album…</Button>
        <Button size="sm" disabled={!canChange} onClick={() => setMoving({ paths, copy: false })}>Move…</Button>
        <Button size="sm" disabled={chosen.some((item) => item.live)} onClick={() => setMoving({ paths, copy: true })}>Copy to…</Button>
      </div>}
      {!entries.length ? (
        <p className="py-10 text-center text-[14px] text-ink-3">{isAlbum(folder) ? "This album is empty. Add files with Add to album… in Drive." : "This folder is empty. Drop files here, or paste."}</p>
      ) : (
        <div role="grid" aria-label="Items" aria-multiselectable className="overflow-hidden rounded-xl border border-line">
          <div className="grid grid-cols-[1fr_120px_90px] gap-4 border-b border-line bg-[#fbfcfd] px-4 py-2 text-[12px] font-medium text-ink-3">
            <span>Name</span>
            <span>Modified</span>
            <span className="text-right">Size</span>
          </div>
          {entries.map((entry) => {
            const type = fileType(entry.path, entry.kind);
            const date = pathDate(entry.path) ?? entry.modified;
            const depth = parts(entry.path).length;
            const service = depth === 2 ? serviceInfo(entry.name) : null;
            const isSelected = selected.has(entry.path);
            return (
              <div
                key={entry.path}
                role="row"
                aria-selected={isSelected}
                data-drop={entry.kind === "folder" && !entry.live && !isAlbum(entry.path) ? entry.path : undefined}
                onPointerDown={(e) => {
                  if (renaming === entry.path) return;
                  const dragged = isSelected ? chosen : [entry];
                  if (dragged.every(changeable)) press(e, dragged.map((x) => x.path));
                }}
                onClick={(e) => !justDropped() && click(entry, e)}
                onDoubleClick={() => renaming !== entry.path && onOpen(entry)}
                onContextMenu={(e) => {
                  e.preventDefault();
                  box.current?.focus();
                  if (!isSelected) selectOnly(entry);
                  setMenu({ x: e.clientX, y: e.clientY, on: entry });
                }}
                className={cn(
                  "grid grid-cols-[1fr_120px_90px] items-center gap-4 border-b border-line px-4 py-2.5 text-[14px] last:border-b-0",
                  isSelected ? "bg-data/8" : "hover:bg-fill",
                  cutPaths.includes(entry.path) && "opacity-50",
                )}
              >
                <span className="flex min-w-0 items-center gap-2.5">
                  {isAlbum(entry.path) ? <Images className="size-5 shrink-0 text-data" /> : previews[entry.path] ? (
                    <img src={previews[entry.path]} alt="" className="size-8 shrink-0 rounded object-cover" />
                  ) : service?.icon ? (
                    <ServiceIcon service={service.icon} size={20} />
                  ) : service?.named ? (
                    <ConnectorIcon id={entry.name} size={20} />
                  ) : type ? (
                    <FileTypeIcon type={type} size={20} />
                  ) : (
                    <Folder className="size-5 shrink-0 text-ink-3" />
                  )}
                  {renaming === entry.path ? (
                    <RenameField
                      entry={entry}
                      onDone={(newPath) => {
                        setRenaming(null);
                        box.current?.focus();
                        if (newPath) {
                          selectWhenShown.current = [newPath];
                          ctx.refresh();
                        }
                      }}
                      onError={ctx.error}
                    />
                  ) : (
                    <span className="truncate text-ink">{service ? service.label : title(entry.path)}</span>
                  )}
                  {isKept(entry.path) && <span className="shrink-0 rounded-full bg-data/10 px-1.5 py-0.5 text-[11px] font-medium text-data">Kept on this Mac</span>}
                  {modes[entry.path] && modes[entry.path] !== "active" && (
                    <span className={cn("shrink-0 rounded-full px-1.5 py-0.5 text-[11px] font-medium", modes[entry.path] === "archive" ? "bg-archive/12 text-archive" : "bg-exclude/10 text-exclude")}>
                      {modes[entry.path] === "archive" ? "Archive" : "Excluded"}
                    </span>
                  )}
                  {entry.live && (entry.kind === "file" || parts(entry.path).length === 3) && (
                    <span className="shrink-0 rounded-full bg-data/10 px-1.5 py-0.5 text-[11px] font-medium text-data" title="Read live from the service, not kept in your drive">
                      Live
                    </span>
                  )}
                  {entry.kind === "folder" && !isEmailFolder(entry.path) && <ChevronRight className="size-3.5 shrink-0 text-ink-3" />}
                </span>
                <span className="text-[13px] text-ink-3">{shortDate(date)}</span>
                <span className="text-right text-[13px] text-ink-3 tabular-nums">{entry.size !== undefined ? bytes(entry.size) : ""}</span>
              </div>
            );
          })}
        </div>
      )}
      {menu && <ContextMenu x={menu.x} y={menu.y} items={menuFor(menu.on)} onClose={() => setMenu(null)} />}
      {savingAlbum && <AlbumDialog ctx={ctx} paths={savingAlbum} folder={isAlbum(folder) ? folder.slice(0, folder.lastIndexOf("/")) : folder} onClose={() => setSavingAlbum(null)} />}
      {moving && <MoveDialog ctx={ctx} paths={moving.paths} copy={moving.copy} onClose={() => setMoving(null)} />}
      <DragGhost drag={drag} />
    </div>
  );
}

/** Renaming in place: the name without its extension starts selected, as in Finder. */
function RenameField({ entry, onDone, onError }: { entry: Entry; onDone: (newPath: string | null) => void; onError: (message: string) => void }) {
  const [name, setName] = useState(entry.name);
  const input = useRef<HTMLInputElement>(null);
  const finished = useRef(false);
  useEffect(() => {
    const el = input.current;
    if (!el) return;
    el.focus();
    const dot = entry.kind === "file" || isAlbum(entry.path) ? entry.name.lastIndexOf(".") : -1;
    el.setSelectionRange(0, dot > 0 ? dot : entry.name.length);
  }, []);
  const finish = async (save: boolean) => {
    if (finished.current) return;
    finished.current = true;
    if (!save || !name.trim() || name === entry.name) return onDone(null);
    try {
      onDone(await api.renameItem(entry.path, name));
    } catch (e) {
      onError(errorText(e));
      onDone(null);
    }
  };
  return (
    <input
      ref={input}
      value={name}
      spellCheck={false}
      onChange={(e) => setName(e.target.value)}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === "Enter") void finish(true);
        if (e.key === "Escape") void finish(false);
      }}
      onBlur={() => void finish(true)}
      onClick={(e) => e.stopPropagation()}
      onPointerDown={(e) => e.stopPropagation()}
      className="selectable min-w-0 flex-1 rounded border border-data/50 bg-panel px-1.5 py-0.5 text-[14px] text-ink outline-none"
    />
  );
}

/** Download the album's real originals, retaining completed pins if a fetch fails. */
function AlbumDownload({ ctx, path }: { ctx: Ctx; path: string }) {
  const [cloud, setCloud] = useState(false);
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<{ files_done: number; files_total: number } | null>(null);
  const lock = useRef(false);
  useEffect(() => {
    let live = true;
    api.storageStatus().then((status) => { if (live) setCloud(status.location === "cloud"); })
      .catch((e) => { if (live) ctx.error(errorText(e)); });
    return () => { live = false; };
  }, [path, ctx.version]);
  const download = async () => {
    if (lock.current) return;
    lock.current = true; setBusy(true); setProgress(null);
    let unlisten: (() => void) | undefined;
    try {
      unlisten = await api.albumProgress((event) => { if (event.path === path) setProgress(event.progress); });
      await api.albumDownload(path);
      ctx.toast("Album originals are kept on this Mac");
      ctx.refresh();
    } catch (e) { ctx.error(errorText(e)); }
    finally { unlisten?.(); lock.current = false; setBusy(false); }
  };
  if (!cloud) return null;
  return <Button size="sm" disabled={busy} onClick={() => void download()}>
    {busy && <Spinner />} <span role={busy ? "status" : undefined}>{busy ? progress ? `Downloading ${progress.files_done} of ${progress.files_total}` : "Preparing originals…" : "Download originals"}</span>
  </Button>;
}
