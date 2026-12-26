/**
 * The app window, laid out like the product video's MockApp: a title-bar strip (the real macOS
 * traffic lights sit in it), the sidebar with Ask / Drive / Vaults / Connections / Storage /
 * AI access / Settings, and a header above the current view.
 */
import { useEffect, useState, type ReactNode } from "react";
import { Database, History, HardDrive, Laptop, Lock, MessageSquare, PanelLeftClose, PanelLeftOpen, Plug, Plus, Settings, ShieldCheck, UserRound } from "lucide-react";
import { Logo } from "@/components/brand/logo";
import { VaultIcon } from "@/components/brand/vault-icon";
import type { Ctx } from "@/components/page";
import { AddVaultDialog, useVaultDetails } from "@/components/vault-dialogs";
import { ReadingDialog, ReadingProgress, linkedFolders, syncWholeLabel, useReadingStatus } from "@/components/what-savant-reads";
import { api, type AccountStatus, type DriveStatus } from "@/lib/api";
import { cn } from "@/lib/cn";
import { bytes, vaultMeta } from "@/lib/display";

export type Route =
  | { name: "ask" }
  | { name: "drive"; path: string; preview?: string }
  | { name: "connections" }
  | { name: "storage" }
  | { name: "access" }
  | { name: "activity" }
  | { name: "settings" };

export const TITLEBAR_H = 40;

export function AppShell({
  ctx,
  route,
  status,
  onNavigate,
  title,
  headerRight,
  aside,
  children,
}: {
  ctx: Ctx;
  route: Route;
  status: DriveStatus;
  onNavigate: (route: Route) => void;
  title: ReactNode;
  headerRight?: ReactNode;
  aside?: ReactNode;
  children: ReactNode;
}) {
  const vaultDetails = useVaultDetails(ctx);
  const activeVault = route.name === "drive" ? route.path.split("/").filter(Boolean)[0] : undefined;
  const is = (name: Route["name"]) => route.name === name && !(name === "drive" && activeVault);
  const [addingVault, setAddingVault] = useState(false);
  const [choosingReading, setChoosingReading] = useState(false);
  // A vault that reads folders in place is as big as they are, though nothing is copied.
  const readBytes = (vault: DriveStatus["vaults"][number]) => vault.bytes + linkedFolders(reading, vault.id).reduce((sum, f) => sum + f.bytes, 0);
  const reading = useReadingStatus(ctx);
  const wholeMac = reading ? reading.settings.whole_mac : null;
  return (
    <div className="flex h-full flex-col bg-panel">
      {/* Title bar: draggable, with room for the window buttons on the left. */}
      <div
        data-tauri-drag-region
        className="flex shrink-0 items-center justify-center border-b border-line bg-[#f8f9fb] text-[13px] font-medium text-ink-3"
        style={{ height: TITLEBAR_H }}
      >
        <span data-tauri-drag-region>Savant</span>
      </div>

      <div className="flex min-h-0 flex-1">
        <aside id="main-sidebar" hidden={ctx.sidebarCollapsed} className={cn("w-[232px] shrink-0 flex-col border-r border-line bg-[#f8f9fb]", ctx.sidebarCollapsed ? "hidden" : "flex")}>
          <div className="flex h-16 items-center px-5">
            <Logo size={22} />
          </div>
          <nav className="flex flex-col px-3" aria-label="Main">
            <NavItem icon={<MessageSquare />} label="Ask" active={is("ask")} onClick={() => onNavigate({ name: "ask" })} />
            <NavItem icon={<HardDrive />} label="Drive" active={is("drive")} onClick={() => onNavigate({ name: "drive", path: "/" })} />
            <div className="flex items-center justify-between pt-3 pr-1 pb-1 pl-3">
              <p className="text-[12px] font-medium text-ink-3">Vaults</p>
              <button
                type="button"
                onClick={() => setAddingVault(true)}
                aria-label="Add a vault"
                title="Add a vault"
                className="rounded-md p-1 text-ink-3 hover:bg-fill-strong hover:text-ink"
              >
                <Plus className="size-3.5" />
              </button>
            </div>
            {status.vaults.map((vault) => {
              const meta = vaultMeta(vault.id);
              const detail = vaultDetails.find((v) => v.id === vault.id);
              return (
                <button
                  key={vault.id}
                  type="button"
                  onClick={() => onNavigate({ name: "drive", path: `/${vault.id}` })}
                  className={cn(navClass(activeVault === vault.id), "gap-2.5")}
                >
                  <VaultIcon icon={detail?.icon ?? meta.icon} accent={meta.accent} size={20} />
                  <span className="min-w-0 flex-1 text-left">{vault.name}{detail?.description && <span className="block truncate text-[11px] font-normal text-ink-3" title={detail.description}>{detail.description}</span>}</span>
                  {vault.isolated && <Lock className="size-3.5 text-ink-3" aria-label="Isolated" />}
                  <span className="text-[12px] text-ink-3 tabular-nums">{readBytes(vault) ? bytes(readBytes(vault)) : "—"}</span>
                </button>
              );
            })}
            {wholeMac === false && (
              <button
                type="button"
                onClick={() => setChoosingReading(true)}
                className="mt-1 flex h-[38px] w-full items-center gap-2.5 rounded-lg border border-dashed border-line-strong px-3 text-[13.5px] text-ink-2 hover:border-data/60 hover:bg-fill-strong hover:text-ink"
              >
                <Laptop className="size-[17px] text-ink-3" />
                {syncWholeLabel}
              </button>
            )}
            <div className="h-[18px]" />
            <NavItem icon={<Plug />} label="Connections" active={is("connections")} onClick={() => onNavigate({ name: "connections" })} />
            <NavItem icon={<Database />} label="Storage" active={is("storage")} onClick={() => onNavigate({ name: "storage" })} />
            <NavItem icon={<ShieldCheck />} label="AI access" active={is("access")} onClick={() => onNavigate({ name: "access" })} />
            <NavItem icon={<History />} label="Activity" active={is("activity")} onClick={() => onNavigate({ name: "activity" })} />
            <NavItem icon={<Settings />} label="Settings" active={is("settings")} onClick={() => onNavigate({ name: "settings" })} />
          </nav>
          <div className="mt-auto px-4 pb-3">
            <ReadingProgress ctx={ctx} status={reading} />
            <AccountButton ctx={ctx} onClick={() => onNavigate({ name: "settings" })} />
          </div>
        </aside>

        <section className="relative flex min-w-0 flex-1 flex-col">
          <header className="flex h-14 shrink-0 items-center gap-3 border-b border-line px-6">
            <button
              type="button"
              onClick={ctx.toggleSidebar}
              aria-label={ctx.sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"}
              title={ctx.sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"}
              aria-expanded={!ctx.sidebarCollapsed}
              aria-controls="main-sidebar"
              className="flex size-8 shrink-0 items-center justify-center rounded-md text-ink-3 hover:bg-fill-strong hover:text-ink"
            >
              {ctx.sidebarCollapsed ? <PanelLeftOpen className="size-[18px]" aria-hidden /> : <PanelLeftClose className="size-[18px]" aria-hidden />}
            </button>
            <h1 className="min-w-0 flex-1 truncate text-[17px] font-semibold tracking-[-0.01em] text-ink">{title}</h1>
            {headerRight}
          </header>
          <div className="relative flex min-h-0 flex-1">
            <div className="relative min-w-0 flex-1 overflow-auto">{children}</div>
            {aside && <div className="relative w-[360px] shrink-0 overflow-auto border-l border-line bg-[#fbfcfd]">{aside}</div>}
          </div>
        </section>
      </div>
      {addingVault && <AddVaultDialog ctx={ctx} onClose={() => setAddingVault(false)} />}
      {choosingReading && <ReadingDialog ctx={ctx} onClose={() => setChoosingReading(false)} />}
    </div>
  );
}

function navClass(active: boolean) {
  return cn(
    "flex h-[38px] w-full items-center rounded-lg px-3 text-[14px] transition-colors",
    active ? "bg-panel font-medium text-ink shadow-[0_1px_2px_rgb(15_23_42/0.08),0_0_0_1px_rgb(15_23_42/0.06)]" : "text-ink-2 hover:bg-fill-strong hover:text-ink",
  );
}

/** Who is logged in to Savant, or an invitation to log in; opens the account card in Settings. */
function AccountButton({ ctx, onClick }: { ctx: Ctx; onClick: () => void }) {
  const [account, setAccount] = useState<AccountStatus | null>(null);
  useEffect(() => {
    api.accountStatus().then(setAccount).catch(() => {});
  }, [ctx.version]);
  if (!account?.available) return null;
  const user = account.user;
  return (
    <button type="button" onClick={onClick} title={user ? user.email : "Log in or sign up"}
      className="flex w-full items-center gap-2.5 rounded-lg border border-line bg-panel px-3 py-2 text-left text-[13.5px] hover:border-data/50 [&_svg]:size-[17px]">
      <UserRound className="shrink-0 text-ink-3" />
      {user ? <span className="min-w-0 flex-1 truncate font-medium text-ink">{user.name || user.email}</span>
        : <span className="font-medium text-data">Log in or sign up</span>}
    </button>
  );
}

function NavItem({ icon, label, active, onClick }: { icon: ReactNode; label: string; active: boolean; onClick: () => void }) {
  return (
    <button type="button" onClick={onClick} aria-current={active ? "page" : undefined} className={cn(navClass(active), "gap-2.5 [&_svg]:size-[17px]")}>
      <span className={active ? "text-data" : "text-ink-3"}>{icon}</span>
      {label}
    </button>
  );
}
