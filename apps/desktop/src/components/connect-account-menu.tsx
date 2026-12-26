import { useState } from "react";
import { Button, Dialog } from "@/components/ui/kit";
import { ConnectVault } from "@/components/connect-vault";
import type { Ctx } from "@/components/page";
import { api, connectionKey, errorText, type Connection } from "@/lib/api";
import { bytes } from "@/lib/display";

export type ConnectionDetails = Awaited<ReturnType<typeof api.connectionDetails>>[number];
export function ConnectAccountMenu({ ctx, connection, detail, syncing, onSync, onReconnect, onChanged }: {
  ctx: Ctx; connection: Connection; detail?: ConnectionDetails; syncing: boolean;
  onSync: () => void; onReconnect: () => void; onChanged: () => void;
}) {
  const [dialog, setDialog] = useState<"move" | "disconnect" | null>(null);
  const [vault, setVault] = useState(connection.vault);
  const [deleteData, setDeleteData] = useState(false);
  const [addingVault, setAddingVault] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const key = connectionKey(connection);
  const act = async (work: () => Promise<void>, message: string) => {
    setBusy(true); setError("");
    try { await work(); setDialog(null); ctx.toast(message); onChanged(); ctx.refresh(); }
    catch (e) { setError(errorText(e)); onChanged(); }
    finally { setBusy(false); }
  };
  return <>
    <details className="relative shrink-0" onClick={e => {
      if ((e.target as HTMLElement).closest("button")) e.currentTarget.removeAttribute("open");
    }}>
      <summary aria-label={`Options for ${connection.account}`} className="cursor-pointer list-none rounded-lg border border-line px-3 py-1.5 hover:bg-hover">•••</summary>
      <div className="absolute right-0 z-20 mt-1 min-w-48 rounded-xl border border-line bg-panel p-1.5 shadow-xl">
        {[
          { label: "Sync now", disabled: syncing || busy || detail?.paused, action: onSync },
          { label: detail?.paused ? "Resume sync" : "Pause sync", disabled: busy || !detail, action: () => act(() => api.pauseConnection(key, !detail?.paused), detail?.paused ? "Sync resumed" : "Sync paused. Files stay in your drive.") },
          { label: "Move to vault…", disabled: busy || syncing, action: () => { setError(""); setVault(connection.vault); setDialog("move"); } },
          { label: "Reconnect", disabled: busy || syncing, action: onReconnect },
          { label: "Disconnect…", disabled: busy || syncing || !detail, action: () => { setError(""); setDeleteData(false); setDialog("disconnect"); } },
        ].map(item => <button key={item.label} type="button" disabled={item.disabled} onClick={item.action} className="block w-full rounded-lg px-3 py-2 text-left text-[13px] text-ink hover:bg-hover disabled:opacity-40">{item.label}</button>)}
      </div>
    </details>
    {error && !dialog && <p role="alert" className="max-w-48 text-[12px] text-deny">{error}</p>}
    {dialog && <Dialog open onClose={busy || addingVault ? () => {} : () => setDialog(null)} title={dialog === "move" ? `Move ${connection.account}` : `Disconnect ${connection.account}?`} width={560} footer={<>
      <Button disabled={busy} onClick={() => setDialog(null)}>Cancel</Button>
      <Button variant={dialog === "disconnect" && deleteData ? "danger" : "primary"} busy={busy} disabled={dialog === "move" && (vault === connection.vault || !ctx.status.vaults.some(v => v.id === vault))} onClick={() => dialog === "move"
        ? act(() => api.moveConnection(key, vault), "Account moved. Future syncs use this vault.")
        : act(() => api.disconnectConnection(key, deleteData), deleteData ? "Disconnected. Its local data was moved to the Trash." : "Disconnected. Its data stays in your drive.")}>{dialog === "move" ? "Move account" : deleteData ? "Disconnect and move data to Trash" : "Disconnect"}</Button>
    </>}>
      <div className="space-y-4 text-[14px] text-ink-2">
        {dialog === "move" ? <><p>Move its folders and future syncs to this vault. The destination vault’s AI permissions apply.</p><ConnectVault ctx={ctx} value={vault} onChange={setVault} onOpenChange={setAddingVault} /></> : <>
          <p>Stop syncing this account and forget its sign-in. The originals at {connection.provider === "google" ? "Google" : connection.provider} stay unchanged.</p>
          <fieldset className="space-y-3"><legend className="mb-2 font-medium text-ink">What happens to its data?</legend>
            <label className="flex gap-2"><input type="radio" name={`disconnect-${key}`} checked={!deleteData} onChange={() => setDeleteData(false)} />Keep its data</label>
            <label className="flex gap-2"><input type="radio" name={`disconnect-${key}`} checked={deleteData} onChange={() => setDeleteData(true)} />Delete its data too — move it to the Trash</label>
          </fieldset>
          <p>{detail?.files.toLocaleString()} files · {bytes(detail?.bytes ?? 0)} stored on this computer</p>
          <ul className="selectable list-disc space-y-1 break-all pl-5">{detail?.folders.map(path => <li key={path}>{path}</li>)}</ul>
          <p>{deleteData ? "All local copies in these folders, including earlier exports and attachments, go to the Trash. Their searchable text and indexes are removed. Deleted paths stay excluded from later imports and syncs." : "These folders and their searchable text stay available in Drive. You can reconnect later."}</p>
        </>}
        {error && <p role="alert" className="text-deny">{error}</p>}
      </div>
    </Dialog>}
  </>;
}
