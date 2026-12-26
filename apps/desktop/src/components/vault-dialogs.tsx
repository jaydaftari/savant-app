/**
 * Adding and deleting vaults. A new drive has just Personal; people add the areas they want
 * (Work, Startup…) and delete the ones they don't. Deleting removes everything in the vault, so it
 * says what will go and, when there's anything in it, asks for the vault's name first.
 */
import { useEffect, useId, useState, type FormEvent } from "react";
import type { Ctx } from "@/components/page";
import { Button, Dialog, Field, Switch, TextInput } from "@/components/ui/kit";
import { api, errorText, type Connection, type VaultDetails } from "@/lib/api";
import { VaultIcon } from "@/components/brand/vault-icon";
import type { VaultIconId } from "@/lib/types";
import { bytes, vaultMeta } from "@/lib/display";

/** Metadata is separate from usage so older status consumers need no contract changes. */
export function useVaultDetails(ctx: Ctx) {
  const [vaults, setVaults] = useState<VaultDetails[]>([]);
  useEffect(() => {
    let current = true;
    api.vaultDetails()
      .then((value) => { if (current) setVaults(value); })
      .catch((err) => { if (current) ctx.error(errorText(err)); });
    return () => { current = false; };
  }, [ctx, ctx.version]);
  return vaults;
}

const ICONS: { id: VaultIconId; label: string }[] = [
  { id: "folder", label: "Folder" },
  { id: "house", label: "Home" },
  { id: "heart", label: "Heart" },
  { id: "graduation", label: "School" },
  { id: "plane", label: "Travel" },
  { id: "rocket", label: "Rocket" },
  { id: "briefcase", label: "Briefcase" },
  { id: "user", label: "Person" },
];

export function AddVaultDialog({ ctx, onClose }: { ctx: Ctx; onClose: () => void }) {
  return <VaultForm ctx={ctx} onClose={onClose} />;
}

export function EditVaultDialog({ ctx, vault, onClose }: { ctx: Ctx; vault: VaultDetails; onClose: () => void }) {
  return <VaultForm ctx={ctx} vault={vault} onClose={onClose} />;
}

function VaultForm({ ctx, vault, onClose }: { ctx: Ctx; vault?: VaultDetails; onClose: () => void }) {
  const [name, setName] = useState(vault?.name ?? "");
  const [icon, setIcon] = useState<VaultIconId>(vault?.icon ?? (vault ? vaultMeta(vault.id).icon : "folder"));
  const [description, setDescription] = useState(vault?.description ?? "");
  const [isolated, setIsolated] = useState(vault?.isolated ?? false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const iconGroup = useId();

  const save = async (e?: FormEvent) => {
    e?.preventDefault();
    if (!name.trim() || busy) return;
    setBusy(true);
    setError(null);
    try {
      const id = vault?.id ?? (await api.createVault(name, icon, description, isolated));
      if (vault) await api.updateVault({ id, name, icon, description, isolated });
      ctx.refresh();
      ctx.toast(`${vault ? "Updated" : "Added"} ${name.trim()}`);
      onClose();
      if (!vault) ctx.navigate({ name: "drive", path: `/${id}` });
    } catch (err) {
      setError(errorText(err));
      setBusy(false);
    }
  };

  return (
    <Dialog
      open
      onClose={busy ? () => {} : onClose}
      title={vault ? "Edit vault" : "Add a vault"}
      width={480}
      footer={
        <>
          <Button onClick={onClose} disabled={busy}>Cancel</Button>
          <Button variant="primary" busy={busy} disabled={!name.trim()} onClick={() => void save()}>
            {vault ? "Save changes" : "Add vault"}
          </Button>
        </>
      }
    >
      <form onSubmit={save} className="space-y-4">
        <p className="text-[14px] text-ink-2">A separate space in your drive, like Personal or Work. You choose which AI apps can see it.</p>
        <Field label="Name">
          <TextInput autoFocus value={name} maxLength={40} disabled={busy} onChange={(e) => setName(e.target.value)} placeholder="Work" />
        </Field>
        <fieldset disabled={busy}>
          <legend className="mb-2 text-[14px] font-medium text-ink">Icon</legend>
          <div className="grid grid-cols-8 gap-1.5">
            {ICONS.map((item) => (
              <label
                key={item.id}
                title={item.label}
                className={`flex cursor-pointer justify-center rounded-lg border p-1.5 has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-data ${icon === item.id ? "border-data bg-data/5" : "border-line"}`}
              >
                <input className="sr-only" type="radio" name={iconGroup} value={item.id} checked={icon === item.id} onChange={() => setIcon(item.id)} />
                <VaultIcon icon={item.id} accent={vaultMeta(vault?.id ?? "").accent} size={28} />
                <span className="sr-only">{item.label}</span>
              </label>
            ))}
          </div>
        </fieldset>
        <Field label="Description (optional)">
          <TextInput value={description} maxLength={80} disabled={busy} onChange={(e) => setDescription(e.target.value)} placeholder="What goes in this vault" />
        </Field>
        <div className="flex items-start gap-3 rounded-xl border border-line p-3.5">
          <div className="flex-1">
            <p className="text-[14px] font-medium text-ink">Keep separate from everyday searches</p>
            <p className="mt-1 text-[13px] text-ink-3">Ask searches it only when you include it. AI apps still follow their own permissions.</p>
          </div>
          <Switch on={isolated} onChange={setIsolated} disabled={busy} label="Keep separate from everyday searches" />
        </div>
        {error && <p role="alert" className="text-[14px] text-deny">{error}</p>}
      </form>
    </Dialog>
  );
}

export function DeleteVaultDialog({ ctx, vaultId, onClose }: { ctx: Ctx; vaultId: string; onClose: () => void }) {
  const vault = ctx.status.vaults.find((v) => v.id === vaultId);
  const [connections, setConnections] = useState<Connection[]>([]);
  const [typed, setTyped] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    api
      .googleStatus()
      .then((s) => setConnections(s.connections.filter((c) => c.vault === vaultId)))
      .catch(() => setConnections([]));
  }, [vaultId]);

  if (!vault) return null;
  const hasFiles = vault.files > 0;
  const confirmed = !hasFiles || typed.trim() === vault.name;

  const remove = async () => {
    setBusy(true);
    try {
      await api.deleteVault(vault.id);
      onClose();
      ctx.navigate({ name: "drive", path: "/" });
      ctx.refresh();
      ctx.toast(`Deleted ${vault.name}`);
    } catch (err) {
      ctx.error(errorText(err));
      setBusy(false);
    }
  };

  return (
    <Dialog
      open
      onClose={busy ? () => {} : onClose}
      title={`Delete ${vault.name}?`}
      width={480}
      footer={
        <>
          <Button onClick={onClose} disabled={busy}>
            Cancel
          </Button>
          <Button variant="danger" busy={busy} disabled={!confirmed} onClick={() => void remove()}>
            {busy ? "Deleting…" : "Delete vault"}
          </Button>
        </>
      }
    >
      <div className="space-y-4 text-[14px] text-ink-2">
        <p>
          {hasFiles ? (
            <>
              Everything in {vault.name} is deleted from this Mac:{" "}
              <span className="font-medium text-ink">
                {vault.files.toLocaleString()} {vault.files === 1 ? "file" : "files"} ({bytes(vault.bytes)})
              </span>
              . This can't be undone.
            </>
          ) : (
            <>{vault.name} is empty.</>
          )}{" "}
          AI apps that could see it lose that access.
        </p>
        {connections.length > 0 && (
          <div>
            <p>These accounts sync into it and will be disconnected:</p>
            <ul className="mt-1.5 list-disc pl-5">
              {connections.map((c) => (
                <li key={`${c.provider}:${c.account}`} className="selectable">
                  {c.account} <span className="text-ink-3">({c.provider})</span>
                </li>
              ))}
            </ul>
          </div>
        )}
        {hasFiles && (
          <Field label={`Type ${vault.name} to confirm`}>
            <TextInput autoFocus value={typed} onChange={(e) => setTyped(e.target.value)} placeholder={vault.name} />
          </Field>
        )}
      </div>
    </Dialog>
  );
}
