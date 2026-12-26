/**
 * Storage: how much is in your drive, by vault and by source.
 */
import { useEffect, useState } from "react";
import { Ellipsis, Folder } from "lucide-react";
import { ServiceIcon } from "@/components/brand/service-icon";
import { ConnectorIcon } from "@/components/connector-icon";
import { VaultIcon } from "@/components/brand/vault-icon";
import { ContextMenu, report, type MenuItem } from "@/components/file-actions";
import { Button, Dialog } from "@/components/ui/kit";
import { api, errorText, type StorageModes } from "@/lib/api";
import { Page, type Ctx } from "@/components/page";
import { linkedFolders, useReadingStatus } from "@/components/what-savant-reads";
import { bytes, plural, serviceInfo, vaultMeta } from "@/lib/display";

export function StorageView({ ctx }: { ctx: Ctx }) {
  const { status } = ctx;
  const total = Math.max(status.total_bytes, 1);
  const [modes, setModes] = useState<StorageModes | null>(null);
  const reading = useReadingStatus(ctx);
  useEffect(() => {
    let live = true;
    api.storageModes("/", true).then((result) => { if (live) setModes(result); })
      .catch((e) => { if (live) ctx.error(errorText(e)); });
    return () => { live = false; };
  }, [ctx.version]);
  return (
    <Page ctx={ctx} title="Storage">
      <div className="max-w-[860px] px-8 py-7">
        <p className="text-[28px] font-semibold tracking-[-0.02em] text-ink tabular-nums">{bytes(status.total_bytes)}</p>
        <p className="text-[14.5px] text-ink-3">
          {plural(status.total_files, "file")} · in <span className="selectable">{status.root.replace(/^\/Users\/[^/]+/, "~")}</span> on this Mac
        </p>

        <div className="mt-5 flex h-3 overflow-hidden rounded-full bg-fill-strong">
          {status.vaults.map((vault) => (
            <div key={vault.id} style={{ width: `${(vault.bytes / total) * 100}%`, background: vaultMeta(vault.id).accent }} title={vault.name} />
          ))}
        </div>
        <div className="mt-3 flex flex-wrap gap-5 text-[13px] text-ink-2">
          {status.vaults.map((vault) => (
            <span key={vault.id} className="flex items-center gap-1.5">
              <span className="size-2.5 rounded-full" style={{ background: vaultMeta(vault.id).accent }} />
              {vault.name} <span className="text-ink-3 tabular-nums">{bytes(vault.bytes)}</span>
            </span>
          ))}
        </div>

        <section className="mt-8" aria-label="How it's kept">
          <h2 className="text-[18px] font-semibold text-ink">How it’s kept</h2>
          <p className="mt-1 text-[14px] text-ink-3">Change a whole service below, or one file from its menu.</p>
          {modes ? <div className="mt-4 overflow-hidden rounded-xl border border-line bg-panel">
            <div className="mx-4 mt-4 flex h-2.5 overflow-hidden rounded-full bg-fill-strong" role="img" aria-label={MODE_ROWS.map((m) => `${m.label}: ${bytes(modes[m.id])}`).join(", ")}>
              {MODE_ROWS.map((m) => <div key={m.id} className={m.bar} style={{ width: `${modes[m.id] / Math.max(modes.active + modes.archive + modes.excluded, 1) * 100}%` }} />)}
            </div>
            {MODE_ROWS.map((m) => <div key={m.id} className="flex items-center gap-3 border-b border-line px-4 py-3 last:border-0">
              <div className="flex-1"><p className="text-[15px] font-medium text-ink">{m.label}</p><p className="text-[13px] text-ink-3">{m.description}</p></div>
              <span className="text-[15px] font-semibold text-ink tabular-nums">{bytes(modes[m.id])}</span>
            </div>)}
          </div> : <p className="mt-3 text-[14px] text-ink-3">Reading storage modes…</p>}
        </section>

        {status.vaults.map((vault) => {
          const meta = vaultMeta(vault.id);
          const linked = linkedFolders(reading, vault.id);
          const linkedBytes = linked.reduce((sum, f) => sum + f.bytes, 0);
          return (
            <section key={vault.id} className="mt-8">
              <div className="mb-2 flex items-center gap-2.5">
                <VaultIcon icon={meta.icon} accent={meta.accent} size={24} />
                <h2 className="text-[16px] font-semibold text-ink">{vault.name}</h2>
                <span className="text-[13px] text-ink-3 tabular-nums">
                  {linked.length ? `${vault.bytes ? `${bytes(vault.bytes)} · ` : ""}${bytes(linkedBytes)} read in place` : bytes(vault.bytes)}
                </span>
              </div>
              {linked.length > 0 && (
                <>
                  <p className="mb-2 text-[12.5px] text-ink-3">Read where they are on this Mac. Nothing is copied, so they don't count toward your drive's size.</p>
                  <div className="mb-3 overflow-hidden rounded-xl border border-line">
                    {linked.map((f) => (
                      <button
                        key={f.link.path}
                        type="button"
                        onClick={() => ctx.navigate({ name: "drive", path: `/${vault.id}/local/${f.link.name}` })}
                        className="flex w-full items-center gap-3 border-b border-line px-4 py-3 text-left last:border-b-0 hover:bg-fill"
                      >
                        <Folder className="size-6 text-ink-3" />
                        <div className="min-w-0 flex-1">
                          <p className="text-[14.5px] font-medium text-ink">{f.link.name}</p>
                          <p className="truncate text-[12.5px] text-ink-3">{plural(f.files, "file")} · {f.link.path.replace(/^\/Users\/[^/]+/, "~")}</p>
                        </div>
                        <span className="w-20 text-right text-[13px] text-ink-2 tabular-nums">{bytes(f.bytes)}</span>
                      </button>
                    ))}
                  </div>
                </>
              )}
              {vault.services.length === 0 ? linked.length > 0 ? null : (
                <p className="text-[13.5px] text-ink-3">Nothing here yet.</p>
              ) : (
                <div className="overflow-hidden rounded-xl border border-line">
                  {vault.services.map((s) => {
                    const info = serviceInfo(s.service);
                    return (
                      <div key={s.service} className="flex items-center border-b border-line pr-2 last:border-b-0">
                      <button
                        type="button"
                        onClick={() => ctx.navigate({ name: "drive", path: `/${vault.id}/${s.service}` })}
                        className="flex min-w-0 flex-1 items-center gap-3 px-4 py-3 text-left hover:bg-fill"
                      >
                        {info.icon ? <ServiceIcon service={info.icon} size={24} /> : info.named ? <ConnectorIcon id={s.service} size={24} /> : <Folder className="size-6 text-ink-3" />}
                        <div className="min-w-0 flex-1">
                          <p className="text-[14.5px] font-medium text-ink">{info.label}</p>
                          <p className="text-[12.5px] text-ink-3">
                            {[s.accounts > 1 ? plural(s.accounts, "account") : null, plural(s.files, "file")].filter(Boolean).join(" · ")}
                          </p>
                        </div>
                        <div className="h-1.5 w-32 overflow-hidden rounded-full bg-fill-strong">
                          <div className="h-full rounded-full" style={{ width: `${Math.max(2, (s.bytes / total) * 100)}%`, background: meta.accent }} />
                        </div>
                        <span className="w-20 text-right text-[13px] text-ink-2 tabular-nums">{bytes(s.bytes)}</span>
                      </button>
                      <ServiceActions ctx={ctx} path={`/${vault.id}/${s.service}`} service={s.service} size={s.bytes} />
                      </div>
                    );
                  })}
                </div>
              )}
            </section>
          );
        })}
      </div>
    </Page>
  );
}

const MODE_ROWS = [
  { id: "active", label: "Active", description: "Searched every day. Available instantly.", bar: "bg-data" },
  { id: "archive", label: "Archive", description: "Stored cheaply. Searched only when you ask.", bar: "bg-archive" },
  { id: "excluded", label: "Excluded", description: "Stored, but no AI is allowed to read it.", bar: "bg-exclude" },
] as const;

function ServiceActions({ ctx, path, service, size }: { ctx: Ctx; path: string; service: string; size: number }) {
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  const [deleting, setDeleting] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);
  const name = serviceInfo(service).label;

  async function archiveOldMail() {
    setBusy(true);
    try {
      const accounts = (await api.list(path)).filter((e) => e.kind === "folder");
      const years = (await Promise.all(accounts.map((a) => api.list(a.path)))).flat();
      // Only whole years entirely older than two years; never archive a partly recent year.
      const old = years.filter((e) => e.kind === "folder" && /^\d{4}$/.test(e.name) && Number(e.name) < new Date().getFullYear() - 2);
      if (old.length) await report(ctx, api.setMode(old.map((e) => e.path), "archive"), "Archived");
      else ctx.toast("No mail year folders older than 2 years.");
    } catch (e) { ctx.error(errorText(e)); }
    finally { setBusy(false); }
  }

  async function previewDeletion() {
    setBusy(true);
    try {
      setDeleting((await api.list(path)).filter((e) => e.kind === "folder" && !e.live).map((e) => e.path));
    } catch (e) { ctx.error(errorText(e)); }
    finally { setBusy(false); }
  }

  async function deleteData() {
    if (!deleting) return;
    setBusy(true);
    const removed = await report(ctx, api.trashItems(deleting), "Moved to the Trash:");
    setDeleting((current) => {
      const remaining = current?.filter((p) => !removed.includes(p)) ?? [];
      return remaining.length ? remaining : null;
    });
    setBusy(false);
  }

  const items: (MenuItem | null)[] = [
    ...(["gmail", "outlook"].includes(service) ? [{ label: "Archive mail older than 2 years", run: () => void archiveOldMail() }] : []),
    { label: "Exclude from AI", run: () => void report(ctx, api.setMode([path], "excluded"), "Excluded from AI:") },
    { label: "Make active", run: () => void report(ctx, api.setMode([path], "active"), "Cleared storage mode for") },
    null,
    { label: "Delete data…", danger: true, run: () => void previewDeletion() },
  ];
  return <>
    <button type="button" aria-label={`${name} storage options`} aria-haspopup="menu" disabled={busy} className="rounded-lg p-2 text-ink-3 hover:bg-fill disabled:opacity-50"
      onClick={(e) => { const rect = e.currentTarget.getBoundingClientRect(); setMenu({ x: rect.right - 240, y: rect.bottom }); }}>
      <Ellipsis className="size-4" />
    </button>
    {menu && <ContextMenu {...menu} items={items} onClose={() => setMenu(null)} />}
    <Dialog open={deleting !== null} onClose={() => { if (!busy) setDeleting(null); }} title={`Delete ${name} data?`}
      footer={<><Button disabled={busy} onClick={() => setDeleting(null)}>Cancel</Button><Button variant="danger" busy={busy} disabled={!deleting?.length} onClick={() => void deleteData()}>Move to Trash</Button></>}>
      <p className="text-[14px] text-ink-2">{bytes(size)} stored in this service. This removes:</p>
      <ul className="my-3 list-disc space-y-1 pl-5 text-[14px] text-ink-2"><li>The originals (moved to the Trash)</li><li>Their searchable text</li><li>Their photo search entries</li></ul>
      <p className="text-[14px] text-ink-2">The connection stays. Removed account folders won’t come back with the next sync.</p>
      <ul className="mt-3 space-y-1 text-[13px] text-ink-3">{deleting?.map((p) => <li key={p}>{p}</li>)}</ul>
      {deleting?.length === 0 && <p className="mt-3 text-[13px] text-ink-3">No stored account folders to delete. Live accounts stay connected.</p>}
    </Dialog>
  </>;
}
