import type { ReactNode } from "react";
import type { DriveStatus } from "@/lib/api";
import { AppShell, type Route } from "./shell";

/** What every view gets from the app. */
export interface Ctx {
  route: Route;
  status: DriveStatus;
  sidebarCollapsed: boolean;
  toggleSidebar: () => void;
  navigate: (route: Route) => void;
  toast: (message: string) => void;
  error: (message: string) => void;
  /** Re-read sizes and lists after something changed (an import, a permission). */
  refresh: () => void;
  /** Bumps on every refresh, so views can reload. */
  version: number;
}

export function Page({ ctx, title, headerRight, aside, children }: { ctx: Ctx; title: ReactNode; headerRight?: ReactNode; aside?: ReactNode; children: ReactNode }) {
  return (
    <AppShell ctx={ctx} route={ctx.route} status={ctx.status} onNavigate={ctx.navigate} title={title} headerRight={headerRight} aside={aside}>
      {children}
    </AppShell>
  );
}
