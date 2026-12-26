import { useEffect, useId, useRef, useState } from "react";
import { Archive, ChevronDown, Lock } from "lucide-react";
import { VaultIcon } from "@/components/brand/vault-icon";
import type { VaultUsage } from "@/lib/api";
import { linkedFolders, useReadingStatus } from "@/components/what-savant-reads";
import type { Ctx } from "@/components/page";
import { PERSONA, bytes, vaultMeta } from "@/lib/display";

export function ChatScopePicker({ ctx, vaults, scope, onChange, includeArchive, onArchiveChange, disabled }: {
  ctx: Ctx; vaults: VaultUsage[]; scope: string[]; onChange: (scope: string[]) => void;
  includeArchive: boolean; onArchiveChange: (include: boolean) => void; disabled: boolean;
}) {
  const reading = useReadingStatus(ctx);
  // Folders read in place count toward their vault, though nothing is copied.
  const size = (vault: VaultUsage) => vault.bytes + linkedFolders(reading, vault.id).reduce((sum, f) => sum + f.bytes, 0);
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const id = useId();
  useEffect(() => {
    if (!open) return;
    panel.current?.querySelector<HTMLInputElement>("input:not(:disabled)")?.focus();
    const away = (event: PointerEvent) => {
      if (!box.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", away);
    return () => document.removeEventListener("pointerdown", away);
  }, [open]);
  // The persona (who you are) is always read; the other vaults are chosen.
  const selected = vaults.filter((vault) => vault.id === PERSONA || scope.includes(vault.id));
  return (
    <div ref={box} className="relative min-w-0" onKeyDown={(event) => {
      if (event.key === "Escape" && open) { event.preventDefault(); setOpen(false); trigger.current?.focus(); }
    }} onBlur={(event) => {
      // Tabbing out closes it. A blur to nothing is a click: WebKit doesn't focus a checkbox it
      // clicks, so closing then would drop the click (clicks outside close it on pointerdown).
      if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setOpen(false);
    }}>
      <button ref={trigger} type="button" disabled={disabled} aria-haspopup="dialog" aria-expanded={open} aria-controls={open ? id : undefined}
        onClick={() => setOpen(!open)} className="flex h-8 max-w-full items-center gap-2 rounded-full border border-line px-3 text-[13px] text-ink-2 disabled:opacity-50">
        <span className="truncate">Search in <span className="font-medium text-ink">{selected.map((vault) => vault.name).join(", ") || "a vault"}</span>{includeArchive && " + archive"}</span>
        <ChevronDown className="size-3.5 shrink-0" />
      </button>
      {open && <div ref={panel} id={id} role="dialog" aria-label="Vaults to search" className="absolute right-0 z-30 mt-2 w-80 max-w-[90vw] rounded-xl border border-line bg-panel p-2 shadow-raise">
        <p className="px-2 py-1 text-[12px] font-medium text-ink-3">Search in</p>
        {vaults.map((vault) => {
          const meta = vaultMeta(vault.id);
          const always = vault.id === PERSONA;
          const checked = always || scope.includes(vault.id);
          return <label key={vault.id} className="flex items-center gap-3 rounded-lg px-2 py-2 hover:bg-fill">
            <input type="checkbox" checked={checked} disabled={disabled || always || (checked && selected.length === 1)} className="accent-data"
              onChange={() => onChange(vaults.filter((v) => v.id === PERSONA || (v.id === vault.id ? !checked : scope.includes(v.id))).map((v) => v.id))} />
            <VaultIcon icon={meta.icon} accent={meta.accent} size={24} />
            <span className="min-w-0 flex-1 text-[13px] text-ink"><span className="flex items-center gap-1 font-medium">{vault.name}{vault.isolated && <Lock className="size-3" />}</span>
              {vault.isolated && <span className="block text-[12px] text-ink-3">Kept separate</span>}
              {always && <span className="block text-[12px] text-ink-3">Always included: who you are</span>}
            </span>
            <span className="text-[12px] text-ink-3">{bytes(size(vault))}</span>
          </label>;
        })}
        <p className="px-2 py-1 text-[12px] text-ink-3">Your Persona is always read; choose the other vaults to search.</p>
        <label className="mt-2 flex items-center gap-2 border-t border-line px-2 py-3 text-[13px] text-ink">
          <Archive className="size-4 text-ink-3" /><span className="flex-1">Also search archive</span>
          <input type="checkbox" role="switch" checked={includeArchive} disabled={disabled} onChange={(e) => onArchiveChange(e.target.checked)} className="accent-data" />
        </label>
        <p className="border-t border-line px-2 pt-2 pb-1 text-[12px] text-ink-3">Items excluded from AI are never searched.</p>
      </div>}
    </div>
  );
}
