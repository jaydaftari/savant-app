/**
 * Connectors: bring your data in. Every source Savant knows (savant-core's catalog) with how to get
 * its export — ChatGPT and Claude history, Google Takeout, YouTube, Spotify, WhatsApp, X… — and the
 * accounts that sync live after you sign in.
 */
import { useCallback, useEffect, useMemo, useState } from "react";
import { RefreshCw, Search } from "lucide-react";
import { ProviderIcon } from "@/components/brand/service-icon";
import { VaultIcon } from "@/components/brand/vault-icon";
import { ConnectorIcon } from "@/components/connector-icon";
import { Page, type Ctx } from "@/components/page";
import { Button, Dialog, Spinner, Switch } from "@/components/ui/kit";
import {
  api,
  connectionKey,
  errorText,
  events,
  type Connector,
  type ConnectorCategory,
  type GoogleStatus,
  type LinkInfo,
  type SyncProgress,
} from "@/lib/api";
import type { ProviderId } from "@/lib/types";
import { bytes, timeAgo, vaultMeta } from "@/lib/display";
import { useReadingStatus } from "@/components/what-savant-reads";
import { ConnectWizard, ONE_ACCOUNT, connectorChoice, type ConnectChoice, type ConnectProvider } from "@/components/connect-wizard";
import { cn } from "@/lib/cn";
import { ConnectAccountMenu, type ConnectionDetails } from "@/components/connect-account-menu";

const SERVICE_LABELS: Record<string, string> = {
  gmail: "Gmail",
  drive: "Google Drive",
  calendar: "Calendar",
  contacts: "Contacts",
  youtube: "YouTube",
  listening: "listening",
  library: "library",
  playlists: "playlists",
  top: "top tracks",
  repos: "repositories",
  starred: "stars",
  issues: "issues and pull requests",
  gists: "gists",
  chats: "chats",
  groups: "groups",
  channels: "channels",
  background: "opened in the background",
};

/** Providers drawn with their connector's icon rather than a brand icon. */
const CONNECTOR_ICONS = new Set(["notion", "slack", "telegram", "linkedin", "whatsapp"]);

function serviceLabel(service: string): string {
  return SERVICE_LABELS[service] ?? service;
}

const CATEGORIES: [ConnectorCategory, string][] = [
  ["ai", "AI chats"],
  ["google", "Google"],
  ["messages", "Messages"],
  ["email", "Email"],
  ["social", "Social"],
  ["media", "Music, video & books"],
  ["notes", "Notes, calendars & contacts"],
  ["money", "Money & payments"],
  ["health", "Health & fitness"],
  ["shopping", "Orders & shopping"],
  ["browsing", "Browsing"],
  ["files", "Files"],
];

export function ConnectionsView({ ctx }: { ctx: Ctx }) {
  const [catalog, setCatalog] = useState<Connector[] | null>(null);
  const [wizard, setWizard] = useState<{ initial: ConnectChoice | null } | null>(null);
  const [details, setDetails] = useState<ConnectionDetails[]>([]);
  const [query, setQuery] = useState("");
  const [google, setGoogle] = useState<GoogleStatus | null>(null);
  const [progress, setProgress] = useState<SyncProgress | null>(null);
  const [syncing, setSyncing] = useState<string | null>(null);

  const load = useCallback(() => {
    api.connectors().then(setCatalog).catch((e) => ctx.error(errorText(e)));
    api.googleStatus().then(setGoogle).catch((e) => ctx.error(errorText(e)));
    api.connectionDetails().then(setDetails).catch((e) => ctx.error(errorText(e)));
  }, [ctx]);
  useEffect(() => {
    load();
  }, [load, ctx.version]);
  useEffect(() => {
    const offProgress = events.syncProgress(setProgress);
    const offDone = events.syncDone(() => {
      setProgress(null);
      load();
    });
    return () => {
      void offProgress.then((f) => f());
      void offDone.then((f) => f());
    };
  }, [load]);

  const syncNow = async (account: string) => {
    setSyncing(account);
    try {
      const summary = (await api.syncNow(account)).join("\n");
      ctx.toast(summary ?? "Up to date");
      ctx.refresh();
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setSyncing(null);
    }
  };

  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (catalog ?? []).filter((c) => !q || `${c.name} ${c.brings} ${c.id}`.toLowerCase().includes(q));
  }, [catalog, query]);

  return (
    <Page ctx={ctx} title="Connections" headerRight={<Button variant="primary" disabled={!google || !catalog} onClick={() => setWizard({ initial: null })}>Connect an account</Button>}>
      <div className="max-w-[980px] px-8 py-7">
        <div className="flex items-end justify-between gap-6">
          <div>
            <h2 className="text-[24px] font-semibold tracking-[-0.02em] text-ink">Connect your digital life.</h2>
            <p className="mt-1 text-[15px] text-ink-2">
              Bring in your history from {catalog ? catalog.length : "dozens of"} places. Keep a copy or search supported services live.
            </p>
          </div>
          <label className="flex h-10 w-[260px] shrink-0 items-center gap-2 rounded-lg border border-line-strong bg-panel px-3 focus-within:border-data/60">
            <Search className="size-4 text-ink-3" />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Find a connector…"
              className="min-w-0 flex-1 bg-transparent text-[14px] text-ink outline-none placeholder:text-ink-3"
            />
          </label>
        </div>

        {!query && <BrowsersCard ctx={ctx} onConnect={(id, name) => setWizard({ initial: { browser: { id, name } } })} />}

        {!query && (
          <>
            <h3 className="mt-8 text-[15px] font-semibold text-ink">Live sync</h3>
            <p className="mt-1 text-[13.5px] text-ink-3">
              Sign in once. Gmail and Drive are searched where they are, with nothing downloaded; what Savant copies is kept up to date every 15 minutes while it's open. Each account signs in separately, read-only.
            </p>
            {progress && (
              <div className="mt-4 flex items-center gap-3 rounded-xl border border-data/30 bg-data/5 px-4 py-3 text-[13.5px] text-ink">
                <RefreshCw className="size-4 animate-spin text-data" />
                <span className="min-w-0 flex-1 truncate">
                  {progress.account}: {progress.phase}
                  {progress.total > 0 && ` · ${progress.done.toLocaleString()} of ${progress.total.toLocaleString()}`}
                </span>
              </div>
            )}
            <div className="mt-4 rounded-xl border border-line">
              {google?.connections.map((c) => {
                const meta = vaultMeta(c.vault);
                const key = connectionKey(c);
                const detail = details.find(d => d.key === key);
                const active = syncing === key || progress?.account === c.account && (c.provider === "google" ? c.services.includes(progress.service) : c.provider === progress.service);
                return (
                  <div key={key} className="flex items-center gap-3 border-b border-line px-4 py-3">
                    {CONNECTOR_ICONS.has(c.provider) ? (
                      <ConnectorIcon id={c.provider} size={28} />
                    ) : (
                      <ProviderIcon provider={c.provider as ProviderId} size={28} />
                    )}
                    <div className="min-w-0 flex-1">
                      <p className="truncate text-[14.5px] font-medium text-ink">{c.provider === "whatsapp" ? "WhatsApp on this Mac" : c.account}</p>
                      <p className="flex items-center gap-1.5 text-[12.5px] text-ink-3">
                        <VaultIcon icon={meta.icon} accent={meta.accent} size={14} />
                        {ctx.status.vaults.find((v) => v.id === c.vault)?.name ?? c.vault} ·{" "}
                        {c.services.map((s) => (c.live?.includes(s) ? `${serviceLabel(s)} (live)` : serviceLabel(s))).join(", ")} ·{" "}
                        {c.provider === "notion" || c.provider === "slack"
                          ? "searched live"
                          : c.last_sync
                            ? `synced ${timeAgo(c.last_sync)}`
                            : "not synced yet"}
                      </p>
                      <p className="mt-1 text-[12px] text-ink-3">{detail ? `${detail.files.toLocaleString()} files · ${bytes(detail.bytes)} stored` : "Measuring stored files…"}</p>
                      {detail?.problem && !active && <p className="selectable mt-1 text-[12px] text-deny">Last sync didn't finish: {detail.problem}</p>}
                    </div>
                    {c.provider === "google" && (
                      <ModeButton
                        ctx={ctx}
                        account={key}
                        live={c.live ?? []}
                        services={c.services}
                        onChanged={() => {
                          load();
                          ctx.refresh();
                        }}
                      />
                    )}
                    {c.provider === "linkedin" && google?.linkedin !== "off" && (
                      <Button
                        size="sm"
                        variant="ghost"
                        title="Sign in again, or ask LinkedIn for a new archive"
                        onClick={() => api.linkedinShowArchive().catch((e) => ctx.error(errorText(e)))}
                      >
                        Open LinkedIn
                      </Button>
                    )}
                    <span className={cn("shrink-0 text-[12px]", !active && !detail?.paused && detail?.problem ? "text-deny" : "text-ink-3")}>{active ? "Syncing…" : detail?.paused ? "Paused" : detail?.problem ? "Needs attention" : "Connected"}</span>
                    <ConnectAccountMenu ctx={ctx} connection={c} detail={detail} syncing={!!active}
                      onSync={() => syncNow(key)} onChanged={load}
                      onReconnect={() => setWizard({ initial: { provider: c.provider as ConnectProvider, reconnect: c } })} />
                  </div>
                );
              })}
              {(
                [
                  ["google", "Google", "Gmail, Drive, Calendar, Contacts and YouTube — sign in with Google in your browser"],
                  ["spotify", "Spotify", "What you play, your library and playlists — sign in with Spotify"],
                  ["github", "GitHub", "Your repositories, stars, issues, pull requests and gists — with a token"],
                  ["telegram", "Telegram", "Your chats and groups — sign in with your phone number"],
                  ["whatsapp", "WhatsApp", "Your chats and groups — read from WhatsApp on this Mac, or from an exported chat"],
                  ["linkedin", "LinkedIn", "Your messages, connections and history — sign in to LinkedIn inside Savant"],
                  ["notion", "Notion", "Your pages, searched live through Notion — nothing copied, nothing to set up"],
                  ["slack", "Slack", "Your messages, searched live through Slack — with your own Slack app"],
                ] as const
              ).map(([provider, name, blurb]) => {
                // The linkedin feature toggle can switch LinkedIn off.
                if (provider === "linkedin" && google?.linkedin === "off") return null;
                const has = google?.connections.some((c) => c.provider === provider);
                // These take one account (WhatsApp's exported chats still come in from its card below).
                if (ONE_ACCOUNT.includes(provider) && has) return null;
                return (
                  <button
                    key={provider}
                    type="button"
                    onClick={() => setWizard({ initial: { provider } })}
                    className="flex w-full items-center gap-3 border-b border-line px-4 py-3 text-left last:border-b-0 hover:bg-fill"
                  >
                    {CONNECTOR_ICONS.has(provider) ? (
                      <ConnectorIcon id={provider} size={28} />
                    ) : (
                      <ProviderIcon provider={provider as ProviderId} size={28} />
                    )}
                    <div className="min-w-0 flex-1">
                      <p className="text-[14.5px] font-medium text-ink">{has ? `Connect another ${name} account` : `Connect ${name}`}</p>
                      <p className="text-[12.5px] text-ink-3">{blurb}</p>
                    </div>
                    <span className="text-[13px] font-medium text-data">{has ? "Add account" : "Connect"}</span>
                  </button>
                );
              })}
            </div>
          </>
        )}

        {CATEGORIES.map(([category, title]) => {
          const items = shown.filter((c) => c.category === category);
          if (!items.length) return null;
          return (
            <section key={category} className="mt-9">
              <h3 className="text-[15px] font-semibold text-ink">{title}</h3>
              <div className="mt-3 grid grid-cols-3 gap-3">
                {items.map((c) => {
                  const next = connectorChoice(c, google);
                  return (
                    <ConnectorCard key={c.id} connector={c} live={!!next && "provider" in next}
                      more={!!next && !("provider" in next && ONE_ACCOUNT.includes(next.provider))}
                      onOpen={next ? () => setWizard({ initial: next }) : undefined} />
                  );
                })}
              </div>
            </section>
          );
        })}
        {catalog && !shown.length && <p className="mt-10 text-center text-[14px] text-ink-3">Nothing called “{query}” yet.</p>}
      </div>
      {wizard && google && catalog && <ConnectWizard ctx={ctx} catalog={catalog} status={google} initial={wizard.initial}
        onClose={() => setWizard(null)} onDone={load} />}
    </Page>
  );
}

/**
 * A source in the catalog. Without `onOpen` it can't be connected from the app yet: blurred, with a
 * tag saying so. One that's added names its account and, when `more`, offers to add another.
 */
function ConnectorCard({ connector: c, live, more, onOpen }: { connector: Connector; live: boolean; more: boolean; onOpen?: () => void }) {
  const added = c.accounts.length;
  const soon = !onOpen;
  return (
    <button
      type="button"
      disabled={soon}
      onClick={onOpen}
      aria-label={soon ? `${c.name}, coming soon` : undefined}
      className={cn(
        "relative flex items-start rounded-xl border border-line bg-panel p-4 text-left shadow-raise",
        !soon && "hover:border-line-strong",
      )}
    >
      {soon && (
        <span className="absolute right-3 top-3 z-10 rounded-full bg-fill px-2 py-0.5 text-[10.5px] font-medium text-ink-2">
          Coming soon
        </span>
      )}
      <div
        aria-hidden={soon || undefined}
        className={cn("flex min-w-0 flex-1 items-start gap-3", soon && "select-none opacity-60 blur-[2px]")}
      >
        <ConnectorIcon id={c.id} size={38} />
        <div className="min-w-0 flex-1">
          <p className={cn("flex items-center gap-2 text-[14.5px] font-semibold text-ink", soon && "pr-[84px]")}>
            <span className="truncate">{c.name}</span>
            {live && <span className="shrink-0 rounded-full bg-data/10 px-1.5 py-px text-[10.5px] font-medium text-data">Live</span>}
          </p>
          <p className="mt-0.5 line-clamp-2 text-[12.5px] leading-snug text-ink-3">{c.brings}</p>
          {added > 0 && (
            <p className="mt-1.5 truncate text-[12px] font-medium text-allow">
              Added · {added > 1 ? `${added} accounts` : c.accounts[0][1]}
            </p>
          )}
          {added > 0 && more && <p className="mt-0.5 text-[12px] font-medium text-data">+ Add another account</p>}
        </div>
      </div>
    </button>
  );
}

/**
 * Browser history and bookmarks, read where they are: one switch per browser (installed now, or
 * linked before it was removed). Below, folders linked into a vault in place, other than the ones
 * What Savant reads looks after, each with Unlink.
 */
function BrowsersCard({ ctx, onConnect }: { ctx: Ctx; onConnect: (id: string, name: string) => void }) {
  const [links, setLinks] = useState<LinkInfo[] | null>(null);
  const [browsers, setBrowsers] = useState<[string, string][]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const reading = useReadingStatus(ctx);
  const load = () => {
    api.links().then(setLinks).catch(() => setLinks([]));
    api.installedBrowsers().then(setBrowsers).catch(() => setBrowsers([]));
  };
  useEffect(load, [ctx.version]);
  if (!links) return null;
  const linked = (id: string) => links.filter((l) => l.kind === "browser" && l.path.split("/")[2] === id);
  const gone = links.filter((l) => l.kind === "browser" && !browsers.some(([id]) => id === l.path.split("/")[2]));
  const rows: [string, string][] = [...browsers, ...gone.map((l): [string, string] => [l.path.split("/")[2], l.target])]
    .filter(([id], i, all) => all.findIndex(([other]) => other === id) === i);
  // What Savant reads lists (and removes) its own folders only while it's on.
  const listedThere = (l: LinkInfo) => !!reading?.settings.whole_mac && reading.folders.some((f) => f.link.path === l.target);
  const folders = links.filter((l) => l.kind === "folder" && !listedThere(l));
  const unlink = async (key: string, paths: string[], done: string) => {
    setBusy(key);
    try {
      for (const path of paths) await api.unlink(path);
      ctx.toast(done);
      load();
      ctx.refresh();
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setBusy(null);
    }
  };
  if (rows.length === 0 && folders.length === 0) return null;
  return (
    <div className="mt-8">
      {rows.length > 0 && <>
        <h3 className="text-[15px] font-semibold text-ink">Browser history</h3>
        <p className="mt-1 text-[13.5px] text-ink-3">History and bookmarks, including videos you watched. Read on this Mac, never copied.</p>
        <div className="mt-4 overflow-hidden rounded-xl border border-line">
          {rows.map(([id, name]) => {
            const installed = browsers.some(([b]) => b === id);
            return (
              <div key={id} className="flex items-center gap-3 border-b border-line px-4 py-3 last:border-b-0">
                <span className="min-w-0 flex-1 text-[14px] font-medium text-ink">{name}{!installed && <span className="font-normal text-ink-3"> · not on this Mac now</span>}</span>
                {busy === id && <Spinner />}
                <Switch on={linked(id).length > 0} disabled={busy !== null || (!installed && linked(id).length === 0)} label={`Read ${name} history`}
                  onChange={(on) => (on ? onConnect(id, name) : void unlink(id, linked(id).map((l) => l.path), `${name} history unlinked. Nothing in ${name} was touched.`))} />
              </div>
            );
          })}
        </div>
      </>}
      {folders.length > 0 && <>
        <h3 className="mt-8 text-[15px] font-semibold text-ink">Folders read in place</h3>
        <div className="mt-4 overflow-hidden rounded-xl border border-line">
          {folders.map((l) => (
            <div key={l.path} className="flex items-center gap-3 border-b border-line px-4 py-3 last:border-b-0">
              <span className="selectable min-w-0 flex-1 truncate text-[14px] text-ink">{l.target}</span>
              <Button size="sm" variant="ghost" busy={busy === l.path} disabled={busy !== null} onClick={() => void unlink(l.path, [l.path], "Unlinked. Nothing on your Mac was touched.")}>Unlink</Button>
            </div>
          ))}
        </div>
      </>}
    </div>
  );
}

/** Gmail and Drive read live (the default), or a full copy for offline use. */
function ModeButton({
  ctx,
  account,
  live,
  services,
  onChanged,
}: {
  ctx: Ctx;
  account: string;
  live: string[];
  services: string[];
  onChanged: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState(false);
  const [freeUp, setFreeUp] = useState(false);
  const capable = services.filter((s) => s === "gmail" || s === "drive");
  if (!capable.length) return null;
  const isLive = live.length > 0;
  const switchMode = async (removeCopy: boolean) => {
    setBusy(true);
    try {
      await api.setLive(account, isLive ? [] : capable, null, removeCopy);
      ctx.toast(
        isLive
          ? "A full copy will be kept: the next sync brings in what's missing."
          : "Gmail and Drive are now read live through Google. No email is downloaded.",
      );
      setAsking(false);
      onChanged();
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <Button
        size="sm"
        variant="ghost"
        busy={busy && !asking}
        onClick={() => (isLive ? switchMode(false) : setAsking(true))}
        title={isLive ? "Read live through Google: nothing old is copied" : "Everything is copied into your drive"}
      >
        {isLive ? "Keep a full copy" : "Read live"}
      </Button>
      {asking && (
        <Dialog
          open
          onClose={busy ? () => {} : () => setAsking(false)}
          title="Read Gmail and Drive live?"
          width={500}
          footer={
            <>
              <Button onClick={() => setAsking(false)} disabled={busy}>
                Cancel
              </Button>
              <Button variant="primary" busy={busy} onClick={() => switchMode(freeUp)}>
                Read live
              </Button>
            </>
          }
        >
          <div className="space-y-4 text-[14px] text-ink-2">
            <p>
              Savant will search them through Google instead of copying them, and stops downloading email. Email copies that Google still has are
              removed at the next sync. Drive files already copied stay unless you free up the space below.
            </p>
            <label className="flex items-start gap-2.5">
              <input type="checkbox" className="mt-1" checked={freeUp} onChange={(e) => setFreeUp(e.target.checked)} />
              <span>
                Free up space now: delete the copies <span className="font-medium text-ink">that Google still has</span>. Email and files you've
                deleted in Google, and Takeout imports Google doesn't have, are always kept.
              </span>
            </label>
          </div>
        </Dialog>
      )}
    </>
  );
}
