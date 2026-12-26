/**
 * AI access, by model: pick Claude, ChatGPT or another AI app, set each vault to Off, Read or Read
 * & write, and connect it right there, on this Mac or by a link for the web and phone. Claude and
 * ChatGPT connect with one click; for any other app the page asks where it runs and gives the steps
 * for that. Every way it connects gets only that access, from its very next request.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { Check, Copy, Lock, Plus, ShieldCheck } from "lucide-react";
import { ClientIcon } from "@/components/brand/model-icon";
import { useVaultDetails } from "@/components/vault-dialogs";
import { VaultIcon } from "@/components/brand/vault-icon";
import { Page, type Ctx } from "@/components/page";
import { Button, Dialog, Empty, Field, Segmented, Spinner, TextInput } from "@/components/ui/kit";
import { cn } from "@/lib/cn";
import { WebLinkCard } from "@/components/web-access";
import { linkedFolders, useReadingStatus } from "@/components/what-savant-reads";
import { api, errorText, type AiApp, type DesktopLink, type Setup, type VaultAccess, type VaultUsage } from "@/lib/api";
import { aiAppIcon, bytes, parts, plural, timeAgo, vaultMeta } from "@/lib/display";

export function AccessView({ ctx }: { ctx: Ctx }) {
  const [apps, setApps] = useState<AiApp[] | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const loadId = useRef(0);

  const load = useCallback(async () => {
    const request = ++loadId.current;
    try {
      const list = await api.apps();
      if (request !== loadId.current) return;
      setApps(list);
      setSelectedId((current) => (current && list.some((a) => a.id === current) ? current : (list[0]?.id ?? null)));
    } catch (e) {
      if (request !== loadId.current) return;
      ctx.error(errorText(e));
      setApps([]);
    }
  }, [ctx]);

  useEffect(() => {
    void load();
    return () => { loadId.current += 1; };
  }, [load, ctx.version]);

  const selected = apps?.find((a) => a.id === selectedId) ?? null;
  return (
    <Page ctx={ctx} title="AI access" headerRight={<Button size="sm" onClick={() => setAdding(true)}><Plus /> Add an AI app</Button>}>
      {!apps ? (
        <div className="flex h-40 items-center justify-center"><Spinner /></div>
      ) : !selected ? (
        <Empty icon={<ShieldCheck />} title="No AI can use your drive yet" action={<Button variant="primary" onClick={() => setAdding(true)}>Add an AI app</Button>}>
          Add Claude, ChatGPT or any app that speaks MCP, tick the vaults it may see, and it can search them. Everything else stays hidden from it.
        </Empty>
      ) : (
        <div className="max-w-[720px] px-8 py-7">
          <div className="flex items-center gap-3">
            <ClientIcon client={aiAppIcon(selected.id)} name={selected.name} size={36} />
            <select aria-label="AI" value={selected.id} onChange={(e) => setSelectedId(e.target.value)} className="h-10 min-w-0 rounded-lg border border-line bg-panel px-3 text-[16px] font-semibold text-ink">
              {apps.map((app) => <option key={app.id} value={app.id}>{app.name}</option>)}
            </select>
            <span className="text-[13px] text-ink-3">{selected.last_used ? `Last used ${timeAgo(selected.last_used)}` : "Hasn't used your drive yet"}</span>
          </div>
          <AppDetail key={selected.id} ctx={ctx} app={selected} onChanged={load} />
        </div>
      )}
      <AddAppDialog open={adding} onClose={() => setAdding(false)} onError={ctx.error} onAdded={async (id) => { setAdding(false); await load(); setSelectedId(id); }} />
    </Page>
  );
}

function AppDetail({ ctx, app, onChanged }: { ctx: Ctx; app: AiApp; onChanged: () => Promise<void> }) {
  const [busy, setBusy] = useState<string | null>(null);
  // Not known yet (undefined), or not an app Savant can connect by itself (null).
  const [link, setLink] = useState<DesktopLink | null | undefined>(undefined);
  const [justConnected, setJustConnected] = useState(false);
  const vaultDetails = useVaultDetails(ctx);
  const reading = useReadingStatus(ctx);

  useEffect(() => {
    api.desktopLink(app.id).then(setLink).catch(() => setLink(null));
  }, [app.id, ctx.version]);

  // One change at a time, then the list again, with any error shown.
  const act = async (key: string, work: () => Promise<unknown>, done?: string) => {
    setBusy(key);
    try {
      await work();
      await onChanged();
      if (done) ctx.toast(done);
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setBusy(null);
    }
  };
  const connect = (on: boolean) => act("connect", async () => {
    const next = on ? await api.connectDesktop(app.id) : await api.disconnectDesktop(app.id);
    setLink(next);
    setJustConnected(on);
  });
  // Rules match a vault however they're spelled (Savant compares paths ignoring case).
  const inVault = (path: string, vault: string) => parts(path)[0]?.toLowerCase() === vault.toLowerCase();
  const hidden = (vault: string) => app.deny.some((d) => parts(d).length === 0 || (parts(d).length === 1 && inVault(d, vault)));
  const level = (vault: string): VaultAccess => {
    // Hidden folders always win, whatever else is set.
    if (hidden(vault)) return "none";
    if (app.write.includes(`/${vault}`)) return "write";
    return app.allow.includes("/") || app.allow.includes(`/${vault}`) ? "read" : "none";
  };
  // Shown as Off, but some folders inside are still shared (rules from the savant command).
  const partial = (vault: string) =>
    !hidden(vault) && level(vault) === "none" && [...app.allow, ...app.write, ...(app.notes ? [app.notes] : [])].some((p) => inVault(p, vault));
  // Folders on this Mac are read where they are: what's there, not what Savant stores.
  const describe = (vault: VaultUsage) => {
    const linked = linkedFolders(reading, vault.id);
    if (partial(vault.id)) return "Only some folders";
    if (level(vault.id) !== "none" && app.deny.some((p) => inVault(p, vault.id))) return "Some folders hidden";
    if (linked.length) return `Read in place · ${plural(linked.reduce((sum, f) => sum + f.files, 0), "file")}`;
    return vault.files ? `${plural(vault.files, "file")} · ${bytes(vault.bytes)}` : "Empty";
  };

  return (
    <>
      <section className="mt-6 rounded-xl border border-line p-5">
        <h2 className="text-[16px] font-semibold text-ink">What {app.name} can use</h2>
        <p className="mt-0.5 text-[13px] text-ink-3">
          Read lets it search a vault. Read &amp; write also lets it add notes and files there, in folders it picks; it can never change or delete anything. Everything else doesn't exist for {app.name}.
        </p>
        <div className="mt-3">
          {ctx.status.vaults.map((vault) => {
            const meta = vaultMeta(vault.id);
            return (
              <div key={vault.id} className="flex items-center gap-3 rounded-lg px-2 py-2">
                <VaultIcon icon={vaultDetails.find((v) => v.id === vault.id)?.icon ?? meta.icon} accent={meta.accent} size={26} />
                <span className="min-w-0 flex-1">
                  <span className="flex items-center gap-1 text-[14.5px] font-medium text-ink">{vault.name}{vault.isolated && <Lock className="size-3" />}</span>
                  <span className="block text-[12.5px] text-ink-3">{describe(vault)}</span>
                </span>
                {busy === vault.id && <Spinner />}
                <Segmented<VaultAccess>
                  value={level(vault.id)}
                  options={[{ value: "none", label: "Off" }, { value: "read", label: "Read" }, { value: "write", label: "Read & write" }]}
                  onChange={(access) => busy === null && (access !== level(vault.id) || partial(vault.id)) && void act(vault.id, () => api.setVaultAccess(app.id, vault.id, access))}
                />
              </div>
            );
          })}
        </div>
        {app.notes && <p className="mt-2 px-2 text-[12.5px] text-ink-3">Also adds notes to {app.notes} (set with the savant command).</p>}
      </section>

      <section className="mt-4 rounded-xl border border-line p-5">
        <h2 className="text-[16px] font-semibold text-ink">Connect {app.name}</h2>
        <p className="mt-0.5 text-[13px] text-ink-3">Every way it connects gets only the access above.</p>
        {link ? (
          <>
            <div className="mt-4 flex items-center justify-between gap-4">
              <div className="min-w-0">
                <p className="text-[14.5px] font-medium text-ink">On this Mac</p>
                <p className="mt-0.5 text-[13px] text-ink-2">
                  {!link.connected ? `One click and the ${link.app_name} app can use what's allowed above.`
                    : justConnected ? `Connected. Quit the ${link.app_name} app (⌘Q) and open it again.` : `Connected to the ${link.app_name} app.`}
                  {!link.installed && <> It isn't on this Mac yet: <button type="button" className="font-medium text-data hover:underline" onClick={() => api.openLink(link.download_url)}>get it</button>.</>}
                </p>
              </div>
              {link.connected ? (
                <button type="button" className="shrink-0 text-[13px] text-ink-3 hover:text-ink-2" disabled={busy !== null} onClick={() => void connect(false)}>Disconnect</button>
              ) : (
                <Button variant="primary" busy={busy === "connect"} disabled={busy !== null} onClick={() => void connect(true)}>Connect</Button>
              )}
            </div>
            <WebLinkCard ctx={ctx} app={app.id} appName={link.app_name} kind={link.app_name === "ChatGPT" ? "chatgpt" : "claude"} />
          </>
        ) : link === null && (
          <ConnectOther ctx={ctx} app={app} />
        )}
      </section>

      <div className="mt-6 flex items-center gap-3">
        <Button variant="ghost" disabled={busy !== null} onClick={() => void act("remove", () => api.removeApp(app.id), `Removed ${app.name}`)}>Remove {app.name}</Button>
        <span className="text-[12.5px] text-ink-3">It loses access on its very next request.</span>
      </div>
    </>
  );
}

type Where = "here" | "away";

/** Where the person last said an AI app runs, kept on this Mac so the page opens on the right steps. */
const whereKey = (id: string) => `savant.access.where.${id}`;

/**
 * Connecting an AI app Savant can't connect by itself. How depends on one thing, where the app
 * runs, so that's the question: on this Mac it's given settings to paste, anywhere else a link.
 */
function ConnectOther({ ctx, app }: { ctx: Ctx; app: AiApp }) {
  const [where, setWhere] = useState<Where>(() => {
    try { return localStorage.getItem(whereKey(app.id)) === "away" ? "away" : "here"; } catch { return "here"; }
  });
  const [setup, setSetup] = useState<Setup | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    api.appSetup(app.id).then(setSetup).catch(() => setSetup(null));
  }, [app.id, ctx.version]);

  const choose = (next: Where) => {
    setWhere(next);
    try { localStorage.setItem(whereKey(app.id), next); } catch { /* Optional local preference. */ }
  };
  const copySetup = async () => {
    if (!setup) return;
    try {
      await api.copyText(setup.json);
      setCopied(true);
    } catch (e) {
      ctx.error(errorText(e));
    }
  };
  const places: { value: Where; label: string; about: string }[] = [
    { value: "here", label: "On this Mac", about: "An app installed here that has MCP settings, like Cursor or LM Studio." },
    { value: "away", label: "Somewhere else", about: "An assistant on a server, a website or a phone app." },
  ];

  return (
    <div className="mt-4">
      <p className="text-[14.5px] font-medium text-ink">Where does {app.name} run?</p>
      <div className="mt-2 grid grid-cols-2 gap-3">
        {places.map((place) => (
          <button
            key={place.value}
            type="button"
            aria-pressed={where === place.value}
            onClick={() => choose(place.value)}
            className={cn(
              "rounded-xl border p-3 text-left transition-colors",
              where === place.value ? "border-data/60 bg-data/5 shadow-glow-data" : "border-line-strong hover:bg-hover",
            )}
          >
            <span className="block text-[14px] font-semibold text-ink">{place.label}</span>
            <span className="mt-0.5 block text-[12.5px] text-ink-3">{place.about}</span>
          </button>
        ))}
      </div>
      {where === "away" ? (
        <WebLinkCard ctx={ctx} app={app.id} appName={app.name} kind="other" />
      ) : setup && (
        <ol className="mt-4 list-decimal space-y-3 pl-5 text-[13.5px] text-ink-2">
          <li>
            Copy these settings.
            <pre className="selectable mt-1.5 max-h-72 overflow-auto rounded-lg border border-line bg-panel p-3 font-mono text-[11.5px] leading-relaxed text-ink-2">{setup.json}</pre>
            <Button size="sm" variant="blue" className="mt-2" onClick={copySetup}>{copied ? <Check /> : <Copy />} {copied ? "Copied" : "Copy settings"}</Button>
          </li>
          <li>
            Paste them into {app.name}'s MCP settings. If other servers are already listed there, add only the{" "}
            <span className="font-mono text-[12.5px] text-ink">"savant"</span> part next to them.
          </li>
          <li>Quit {app.name} and open it again.</li>
        </ol>
      )}
    </div>
  );
}

function AddAppDialog({ open, onClose, onAdded, onError }: { open: boolean; onClose: () => void; onAdded: (id: string) => void; onError: (message: string) => void }) {
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const add = async () => {
    setBusy(true);
    try {
      onAdded(await api.addApp(name));
    } catch (e) {
      onError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog open={open} onClose={onClose} title="Add an AI app"
      footer={<><Button onClick={onClose}>Cancel</Button><Button variant="primary" busy={busy} disabled={!name.trim()} onClick={add}>Add</Button></>}>
      <Field label="Name" hint="Any app that speaks MCP. It starts with no access: tick the vaults it may see next.">
        <TextInput value={name} placeholder="Gemini, LM Studio, Cursor…" onChange={(e) => setName(e.target.value)} onKeyDown={(e) => e.key === "Enter" && void add()} autoFocus />
      </Field>
    </Dialog>
  );
}
