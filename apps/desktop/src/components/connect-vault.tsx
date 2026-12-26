import { useState } from "react";
import { VaultIcon } from "@/components/brand/vault-icon";
import { AddVaultDialog } from "@/components/vault-dialogs";
import { Button } from "@/components/ui/kit";
import type { Ctx } from "@/components/page";
import { PERSONA, vaultMeta } from "@/lib/display";
import { cn } from "@/lib/cn";

export function ConnectVault({ ctx, value, onChange, onOpenChange }: { ctx: Ctx; value: string; onChange: (id: string) => void; onOpenChange?: (open: boolean) => void }) {
  const [adding, setAdding] = useState(false);
  // The persona holds who you are, never data: an account goes into a vault you make.
  const vaults = ctx.status.vaults.filter(v => v.id !== PERSONA);
  return <div className="space-y-3">
    {!vaults.length && <p className="text-[13px] text-ink-3">Make a vault for it first, such as Personal or Work.</p>}
    <div className="flex flex-wrap gap-2" role="group" aria-label="Which vault">
      {vaults.map(v => <button key={v.id} type="button" aria-pressed={v.id === value} onClick={() => onChange(v.id)}
        className={cn("flex items-center gap-2 rounded-lg border px-4 py-3 text-[14px]", value === v.id ? "border-data bg-data/5 text-ink" : "border-line text-ink-2")}>
        <VaultIcon icon={vaultMeta(v.id).icon} accent={vaultMeta(v.id).accent} size={22} />{v.name}
      </button>)}
      <Button onClick={() => { setAdding(true); onOpenChange?.(true); }}>New vault…</Button>
    </div>
    {adding && <AddVaultDialog ctx={{ ...ctx, navigate: route => {
      if (route.name === "drive" && route.path) onChange(route.path.split("/")[1]);
    } }} onClose={() => { setAdding(false); onOpenChange?.(false); }} />}
  </div>;
}
