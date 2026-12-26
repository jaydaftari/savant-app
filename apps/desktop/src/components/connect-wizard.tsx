/** One flow for sign-in, exports and folders. All drive work goes through the existing Rust commands. */
import { useEffect, useState } from "react";
import { ConnectorIcon } from "@/components/connector-icon";
import { Button, Dialog, Field, TextInput } from "@/components/ui/kit";
import type { Ctx } from "@/components/page";
import { ConnectVault } from "@/components/connect-vault";
import { ConnectTelegramAccount } from "@/views/connect-telegram";
import { ConnectLinkedInAccount } from "@/views/connect-linkedin";
import { ConnectWhatsAppAccount } from "@/views/connect-whatsapp";
import { api, connectionKey, errorText, events, type Connection, type Connector, type GoogleStatus, type SyncProgress } from "@/lib/api";
import { PERSONA, bytes, defaultVault } from "@/lib/display";
import { cn } from "@/lib/cn";

export const CONNECT_PROVIDERS = ["google", "spotify", "github", "telegram", "whatsapp", "linkedin", "notion", "slack"] as const;
export type ConnectProvider = typeof CONNECT_PROVIDERS[number];
export type ConnectChoice = { provider: ConnectProvider; reconnect?: Connection } | { connector: Connector } | { browser: { id: string; name: string } };
/** Bringing in a service's own export from the app isn't ready. Until it is, a source with a sign-in opens that, and the rest wait. */
const EXPORTS_READY: boolean = false;
/** Sources whose sign-in the catalog doesn't name. */
const SIGN_IN: Record<string, ConnectProvider> = { spotify: "spotify", telegram: "telegram", linkedin: "linkedin", notion: "notion", slack: "slack" };

/** What choosing a source from the catalog opens; null when it can't be connected from the app yet. */
export function connectorChoice(c: Connector, status: GoogleStatus | null): ConnectChoice | null {
  if (EXPORTS_READY || c.id === "folder") return { connector: c };
  const provider = CONNECT_PROVIDERS.find(p => p === c.live) ?? SIGN_IN[c.id];
  if (!provider || (provider === "linkedin" && status?.linkedin === "off")) return null;
  return { provider };
}

const NAMES: Record<ConnectProvider, string> = { google: "Google", spotify: "Spotify", github: "GitHub", telegram: "Telegram", whatsapp: "WhatsApp", linkedin: "LinkedIn", notion: "Notion", slack: "Slack" };
/** Connected without a sign-in: WhatsApp is read from WhatsApp for Mac on this computer, or from an exported chat. */
const NO_SIGN_IN: ConnectProvider[] = ["whatsapp"];
/**
 * Services that take one account for now; every other one takes as many as you sign in to. WhatsApp
 * for Mac has one account, and LinkedIn's window in Savant holds a single sign-in.
 */
export const ONE_ACCOUNT: readonly ConnectProvider[] = ["whatsapp", "linkedin"];
const CHOICES: Partial<Record<ConnectProvider, [string, string][]>> = {
  google: [["gmail", "Gmail"], ["drive", "Google Drive"], ["calendar", "Calendar"], ["contacts", "Contacts"], ["youtube", "YouTube"]],
  spotify: [["listening", "Listening history"], ["library", "Library"], ["playlists", "Playlists"], ["top", "Top tracks"]],
  github: [["repos", "Repositories"], ["starred", "Stars"], ["issues", "Issues and pull requests"], ["gists", "Gists"]],
  telegram: [["chats", "Chats"], ["groups", "Groups"], ["channels", "Channels and public groups"]],
  whatsapp: [["chats", "Chats"], ["groups", "Groups"]],
};
type Step = "service" | "account" | "data" | "vault" | "connecting" | "done";
const LABELS: Record<Step, string> = { service: "Service", account: "Account", data: "What comes in", vault: "Which vault", connecting: "Connecting", done: "Done" };

export function ConnectWizard({ ctx, catalog, status, initial, onClose, onDone }: {
  ctx: Ctx; catalog: Connector[]; status: GoogleStatus; initial: ConnectChoice | null; onClose: () => void; onDone: () => void;
}) {
  const [choice, setChoice] = useState(initial);
  const provider = choice && "provider" in choice ? choice.provider : null;
  const connector = choice && "connector" in choice ? choice.connector : null;
  const browser = choice && "browser" in choice ? choice.browser : null;
  const reconnect = choice && "provider" in choice ? choice.reconnect : undefined;
  const [step, setStep] = useState<Step>(initial ? "provider" in initial ? "account" : "data" : "service");
  const [vault, setVault] = useState(reconnect?.vault ?? defaultVault(ctx.status.vaults, connector?.default_vault ?? (provider === "github" || provider === "linkedin" ? "work" : "personal")));
  const [services, setServices] = useState<string[]>(reconnect?.services.filter(s => s !== "background") ?? (provider ? CHOICES[provider]?.filter(([s]) => s !== "channels").map(([s]) => s) : []) ?? []);
  const [since, setSince] = useState(reconnect?.since ?? "");
  const [fullCopy, setFullCopy] = useState(reconnect ? !(reconnect.live?.length) : false);
  const [liveMessages, setLiveMessages] = useState(reconnect?.services.includes("messages") ?? false);
  // WhatsApp only receives messages while it runs: Savant may open it in the background.
  const [background, setBackground] = useState(reconnect?.provider === "whatsapp" ? reconnect.services.includes("background") : true);
  const [account, setAccount] = useState("");
  const [path, setPath] = useState<string | null>(null);
  const [inPlace, setInPlace] = useState(true);
  const [clientId, setClientId] = useState("");
  const [secret, setSecret] = useState("");
  const [token, setToken] = useState("");
  const [authenticated, setAuthenticated] = useState(false);
  const [identity, setIdentity] = useState("");
  const [addingVault, setAddingVault] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [summary, setSummary] = useState("");
  const [stored, setStored] = useState("");
  const [openPath, setOpenPath] = useState("");
  const [progress, setProgress] = useState<SyncProgress | null>(null);
  const [query, setQuery] = useState("");
  const [configured, setConfigured] = useState(status);
  const steps: Step[] = provider ? ["service", "account", "data", "vault", "connecting", "done"] : ["service", "data", "vault", "connecting", "done"];
  const name = provider ? NAMES[provider] : connector?.name ?? browser?.name ?? "an account";
  const needsApp = provider === "google" ? !configured.configured : provider === "spotify" ? !configured.spotify_configured : provider === "slack" ? !configured.slack_configured : false;
  const accountReady = provider === "telegram" || provider === "linkedin" || provider === "whatsapp" ? authenticated : provider === "github" ? !!token.trim() : !needsApp || (!!clientId.trim() && (provider !== "google" || !!secret.trim()));
  const dataReady = connector ? !!path : CHOICES[provider!]?.length ? services.length > 0 : true;
  // Accounts of this service connected already: signing in to a different one adds it beside them.
  const connected = provider && !reconnect && !ONE_ACCOUNT.includes(provider) ? configured.connections.filter(c => c.provider === provider).map(c => c.account) : [];

  useEffect(() => {
    if (step !== "connecting") return;
    const off = events.syncProgress(p => {
      const relevant = provider === "google" ? CHOICES.google!.some(([s]) => s === p.service) : p.service === provider || p.service === connector?.id;
      if (relevant && (!reconnect || p.account.toLowerCase() === reconnect.account.toLowerCase())) setProgress(p);
    });
    return () => { void off.then(f => f()); };
  }, [step, provider, connector?.id, reconnect]);

  const cleanup = () => {
    if (provider === "telegram") void api.telegramCancel().catch(() => {});
    if (provider === "linkedin") void api.linkedinClose().catch(() => {});
  };
  // These sign in in the browser, which may never answer (a closed tab, "Back to safety").
  const waitingOnBrowser = step === "connecting" && !progress && (provider === "google" || provider === "spotify" || provider === "notion" || provider === "slack");
  // Leaving while it connects: a sign-in still waiting on the browser is called off, and nothing was
  // saved. Past that (the first sync, an import) the work carries on without the dialog.
  const leave = () => {
    void api.cancelSignIn().catch(() => {});
    if (!waitingOnBrowser) ctx.toast(`${name} keeps coming in. You can follow it in Connections.`);
    onClose();
  };
  const close = () => { if (step === "connecting") return leave(); if (busy || addingVault) return; cleanup(); onClose(); };
  const pick = (next: ConnectChoice) => {
    cleanup(); setChoice(next); setError(""); setPath(null); setAccount(""); setAuthenticated(false); setIdentity("");
    setClientId(""); setSecret(""); setToken(""); setSince(""); setFullCopy(false); setLiveMessages(false);
    const p = "provider" in next ? next.provider : null;
    setServices((p ? CHOICES[p]?.filter(([s]) => s !== "channels").map(([s]) => s) : []) ?? []);
    setVault(defaultVault(ctx.status.vaults, "connector" in next ? next.connector.default_vault : p === "github" || p === "linkedin" ? "work" : "personal"));
    setStep(p ? "account" : "data");
  };
  const pickFile = async (folder: boolean) => {
    try {
      const picked = folder ? await api.pickFolder() : await api.pickExport(connector!.name, connector!.accepts);
      if (picked) setPath(picked);
    } catch (e) { setError(errorText(e)); }
  };
  const next = async () => {
    setError("");
    if (step === "account") {
      setBusy(true);
      try {
        if (needsApp) {
          if (provider === "google") await api.setGoogleClient(clientId.trim(), secret.trim());
          if (provider === "spotify") await api.setSpotifyClient(clientId.trim());
          if (provider === "slack") await api.setSlackClient(clientId.trim(), secret.trim() || null);
          setConfigured(await api.googleStatus()); setSecret("");
        }
        setStep("data");
      } catch (e) { setError(errorText(e)); }
      finally { setBusy(false); }
    } else if (step === "data") setStep("vault");
    else if (step === "vault") await connect();
  };
  const connect = async () => {
    setStep("connecting"); setBusy(true); setProgress(null); setError("");
    let result = "";
    try {
      if (connector && path) {
        if (connector.id === "folder" && inPlace) {
          const at = await api.linkFolder(path, vault);
          setOpenPath(at); result = "Linked. Searched where it is; nothing was copied.";
        } else {
          const outcome = await api.importDataDetails(connector.id, path, vault, account.trim() || null);
          result = outcome.summary;
          setStored(`${outcome.report.added.toLocaleString()} ${connector.unit[outcome.report.added === 1 ? 0 : 1]} added · ${bytes(outcome.report.bytes_written)} written`);
          setOpenPath(`/${vault}/${connector.service}`);
        }
      } else if (browser) {
        setOpenPath(await api.linkBrowser(browser.id, vault));
        result = "Linked. History and bookmarks are searched where they are; nothing was copied.";
      } else if (provider === "google") result = await api.connectGoogleSelection(vault, services, since || null, fullCopy);
      else if (provider === "spotify") result = await api.connectSpotifySelection(vault, services);
      else if (provider === "github") result = await api.connectGithubSelection(vault, token, services);
      else if (provider === "telegram") result = await api.connectTelegram(vault, services);
      else if (provider === "whatsapp") result = await api.connectWhatsapp(vault, background ? [...services, "background"] : services);
      else if (provider === "notion") result = await api.connectNotion(vault);
      else if (provider === "slack") result = await api.connectSlack(vault);
      else if (provider === "linkedin") {
        const key = await api.connectLinkedin(vault, liveMessages && status.linkedin === "live");
        await api.linkedinShowArchive();
        result = (await api.syncNow(key)).join("\n");
        result += "\nRequest the larger data archive in the LinkedIn window. LinkedIn emails you when it is ready; Savant checks for it on each sync.";
      }
      // The command completed. A stats refresh failing must not send the person through sign-in again.
      setSummary(result); setToken(""); setSecret(""); setStep("done"); onDone(); ctx.refresh();
      try {
        if (provider) {
          const now = await api.googleStatus();
          const c = now.connections.filter(c => c.provider === provider && c.vault === vault).at(-1);
          const detail = c && (await api.connectionDetails()).find(d => d.key === connectionKey(c));
          if (detail) {
            setStored(`${detail.files.toLocaleString()} files · ${bytes(detail.bytes)} stored`);
            setOpenPath(detail.folders.length === 1 ? detail.folders[0] : `/${vault}`);
          }
        }
      } catch { /* The completed import or sign-in is still successful. Its summary is shown. */ }
    } catch (e) { setError(errorText(e)); setStep(provider === "telegram" ? "account" : "vault"); if (provider === "telegram") setAuthenticated(false); }
    finally { setBusy(false); }
  };
  const openLink = (url: string) => api.openLink(url).catch(e => setError(errorText(e)));
  const restart = () => { cleanup(); setChoice(null); setStep("service"); setSummary(""); setStored(""); setOpenPath(""); setProgress(null); setError(""); setAuthenticated(false); };

  return <Dialog open title={`Connect ${name}`} width={680} onClose={close} footer={step === "done" ? <>
    <Button disabled={busy} onClick={restart}>Connect another</Button>
    <Button variant="primary" disabled={busy} onClick={() => { cleanup(); onClose(); ctx.navigate({ name: "drive", path: openPath || `/${vault}` }); }}>Open in Drive</Button>
  </> : <>
    <Button onClick={close} disabled={busy && step !== "connecting"}>{step === "connecting" && !waitingOnBrowser ? "Close" : "Cancel"}</Button>
    {step !== "service" && step !== "connecting" && <Button disabled={busy} onClick={() => { setError(""); setStep(steps[steps.indexOf(step) - 1]); }}>Back</Button>}
    {step !== "service" && step !== "connecting" && <Button variant="primary" busy={busy} disabled={step === "account" ? !accountReady : step === "data" ? !dataReady : !ctx.status.vaults.some(v => v.id === vault && v.id !== PERSONA)} onClick={next}>{step === "vault" ? "Connect" : "Continue"}</Button>}
  </>}>
    <ol aria-label="Connection progress" className="mb-6 flex gap-2">
      {steps.map((s, i) => <li key={s} aria-current={s === step ? "step" : undefined} className="min-w-0 flex-1">
        <div className={cn("mb-2 h-1 rounded-full", i <= steps.indexOf(step) ? "bg-data" : "bg-fill-strong")} />
        <span className={cn("text-[11px]", s === step ? "font-semibold text-ink" : "text-ink-3")}>{LABELS[s]}</span>
      </li>)}
    </ol>
    <div className="space-y-4 text-[14px] text-ink-2">
      {step === "service" && <>
        <TextInput aria-label="Find a service" placeholder="Find a service…" value={query} onChange={e => setQuery(e.target.value)} />
        <div className="grid grid-cols-2 gap-2">
          {CONNECT_PROVIDERS.filter(p => !NO_SIGN_IN.includes(p) && (p !== "linkedin" || status.linkedin !== "off") && NAMES[p].toLowerCase().includes(query.toLowerCase())).map(p => <Button key={p} onClick={() => pick({ provider: p })}>{NAMES[p]} · Sign in</Button>)}
          {catalog.filter(c => c.name.toLowerCase().includes(query.toLowerCase())).map(c => {
            const next = connectorChoice(c, status);
            return <button key={c.id} disabled={!next} aria-label={next ? undefined : `${c.name}, coming soon`} className={cn("flex items-center gap-2 rounded-lg border border-line p-3 text-left", next && "hover:bg-hover")} onClick={() => next && pick(next)}>
              <span aria-hidden={!next || undefined} className={cn("flex min-w-0 items-center gap-2", !next && "select-none opacity-60 blur-[2px]")}><ConnectorIcon id={c.id} size={24} /><span className="truncate">{c.name}</span></span>
              <span className="shrink-0">· {!next ? "Coming soon" : "provider" in next ? NO_SIGN_IN.includes(next.provider) ? "This Mac or export" : "Sign in" : c.id === "folder" ? "Folder" : "Export"}</span>
            </button>;
          })}
        </div>
      </>}
      {step === "account" && <>
        {connected.length > 0 && <p>Already connected: <b>{connected.join(", ")}</b>. To add another {name} account, sign in to a different one{provider === "google" ? ": Google asks which account to use" : ""}.</p>}
        {reconnect && provider !== "whatsapp" && <p>Sign in again as <b>{reconnect.account}</b>. Its data stays in {ctx.status.vaults.find(v => v.id === vault)?.name ?? vault}.</p>}
        {provider === "telegram" && (!authenticated ? <ConnectTelegramAccount configured={configured.telegram_configured} onBusy={setBusy} onReady={() => { setAuthenticated(true); setStep("data"); }} /> : <p>Signed in to Telegram. Continue to choose what comes in.</p>)}
        {provider === "linkedin" && (!authenticated ? <ConnectLinkedInAccount onBusy={setBusy} onReady={name => { setIdentity(name); setAuthenticated(true); setStep("data"); }} /> : <p>Signed in as {identity}.</p>)}
        {provider === "whatsapp" && <ConnectWhatsAppAccount onReady={setAuthenticated} onExport={() => { const exported = catalog.find(c => c.id === "whatsapp"); if (exported) pick({ connector: exported }); }} />}
        {provider !== "telegram" && provider !== "linkedin" && provider !== "whatsapp" && <p>{provider === "github" ? "Connect with a read-only GitHub token. It is kept in your system keychain." : `After you choose data and a vault, ${name} opens in your browser. Choose the account to connect there; Savant only asks to read.`}</p>}
        {provider === "google" && <p>Savant is new, so Google first says it hasn&apos;t verified this app. To continue, click <b>Advanced</b>, then <b>Go to savant</b>, and allow reading. Savant can only read your account: it can&apos;t send, change or delete anything.</p>}
        {provider === "github" && <><button className="text-data" onClick={() => openLink("https://github.com/settings/personal-access-tokens/new")}>Create a GitHub token</button><p>All repositories: read-only Contents, Issues, Pull requests and Metadata. Account permissions: Starring and Gists. Secret gists may need a classic token.</p><Field label="GitHub token"><TextInput type="password" value={token} onChange={e => setToken(e.target.value)} /></Field></>}
        {needsApp && <>
          {provider === "google" && <><button className="text-data" onClick={() => openLink("https://console.cloud.google.com/")}>Open Google Cloud Console</button><p>Create a Desktop app OAuth client. Enable Gmail, Drive, Calendar, People and YouTube APIs as needed, and add your address as a test user.</p></>}
          {provider === "spotify" && <><button className="text-data" onClick={() => openLink("https://developer.spotify.com/dashboard")}>Create a Spotify app (Web API)</button><p>Add this Redirect URI: <span className="selectable">{status.spotify_redirect_uri}</span></p></>}
          {provider === "slack" && <><button className="text-data" onClick={() => openLink("https://api.slack.com/apps")}>Create a Slack app in your workspace</button><p>Under OAuth & Permissions, enable PKCE, set Redirect URL <span className="selectable">{status.slack_redirect_uri}</span> and User Token Scopes: <span className="selectable">{status.slack_scopes.join(", ")}</span>. Your workspace admin may need to approve it.</p></>}
          <Field label="Client ID"><TextInput value={clientId} onChange={e => setClientId(e.target.value)} /></Field>
          {provider !== "spotify" && <Field label={provider === "slack" ? "Client secret (only if PKCE is off)" : "Client secret"}><TextInput type="password" value={secret} onChange={e => setSecret(e.target.value)} /></Field>}
        </>}
      </>}
      {step === "data" && <>
        {browser && <p>{browser.name} history and bookmarks, including videos watched in it, are searched on this computer. Nothing is copied.</p>}
        {provider && CHOICES[provider] && <fieldset className="space-y-2"><legend className="mb-3 font-semibold text-ink">What comes in</legend>{CHOICES[provider]!.map(([id, label]) => <label key={id} className="flex items-center gap-2"><input type="checkbox" checked={services.includes(id)} onChange={e => setServices(e.target.checked ? [...services, id] : services.filter(s => s !== id))} />{label}</label>)}</fieldset>}
        {provider === "google" && <>
          <label className="flex items-start gap-2"><input type="checkbox" checked={fullCopy} onChange={e => setFullCopy(e.target.checked)} />Keep a full copy of Gmail and Drive for offline use</label>
          <p>By default Gmail and Drive are searched live through Google: no email or file is downloaded. Calendar, Contacts and YouTube lists are small, so they are copied.</p>
          <Field label="Only email since (optional)"><TextInput type="date" value={since} onChange={e => setSince(e.target.value)} /></Field>
        </>}
        {provider === "spotify" && <p>Listening history starts now.{EXPORTS_READY && " Add a Spotify export too for earlier plays."}</p>}
        {provider === "github" && <p>Repository details and README files are copied. Code is searched on GitHub.</p>}
        {provider === "telegram" && <p>Channels and public groups can be very large.</p>}
        {provider === "whatsapp" && <>
          <label className="flex items-start gap-2"><input type="checkbox" className="mt-1" checked={background} onChange={e => setBackground(e.target.checked)} /><span>Open WhatsApp in the background when it&apos;s closed, so new messages keep coming in. It stays hidden and keeps running, like an app opened at login.</span></label>
          <p>This Mac has the messages since WhatsApp was linked to your phone, and about a year before. For older ones, import an exported chat: it joins the same folder. Photos and files aren&apos;t copied; a message says there was one, with its caption.</p>
        </>}
        {(provider === "notion" || provider === "slack") && <p>{name === "Notion" ? "Your pages" : "Your messages"} stay at {name} and are searched live. Nothing is copied into your drive.</p>}
        {provider === "linkedin" && <><p>LinkedIn’s data archive: messages, connections, profile, posts and comments. You request it in the LinkedIn window after connecting.</p>{status.linkedin === "live" && <label className="flex items-start gap-2"><input type="checkbox" checked={liveMessages} onChange={e => setLiveMessages(e.target.checked)} /><span>Also bring in new messages (beta). Savant reads your inbox slowly while open. LinkedIn’s terms do not allow automated access, so there is a risk LinkedIn limits your account.</span></label>}</>}
        {connector && <>
          <p>{connector.brings}</p><ol className="list-decimal space-y-2 pl-5">{connector.steps.map(s => <li key={s}>{s}</li>)}</ol>
          {connector.url && <Button onClick={() => openLink(connector.url!)}>Get your export</Button>}
          {connector.live && CONNECT_PROVIDERS.includes(connector.live as ConnectProvider) && (connector.live !== "linkedin" || status.linkedin !== "off") && <Button onClick={() => pick({ provider: connector.live as ConnectProvider })}>{connector.live === "whatsapp" ? "Sync from WhatsApp on this Mac instead" : "Sign in for live access instead"}</Button>}
          <Field label={connector.id === "folder" ? "Folder" : "Your export"}><p className="selectable mb-2 break-all">{path ?? "Nothing chosen"}</p><div className="flex gap-2">{connector.id !== "folder" && <Button onClick={() => pickFile(false)}>File…</Button>}<Button onClick={() => pickFile(true)}>Folder…</Button></div></Field>
          {connector.id === "folder" ? <fieldset className="space-y-2"><legend>How</legend><label className="flex gap-2"><input type="radio" name="folder-mode" checked={inPlace} onChange={() => setInPlace(true)} />Keep it where it is — searched in place</label><label className="flex gap-2"><input type="radio" name="folder-mode" checked={!inPlace} onChange={() => setInPlace(false)} />Copy it into your drive</label></fieldset> : <Field label="Which account is this? (optional)" hint="Leave empty to use the account in the export."><TextInput value={account} onChange={e => setAccount(e.target.value)} /></Field>}
          {connector.accounts.length > 0 && <p className="text-[12px]">Already imported: {connector.accounts.map(([v, a]) => `${a} (${v})`).join(", ")}. A newer export updates it.</p>}
        </>}
      </>}
      {step === "vault" && <><p>Choose where {name} belongs.</p>{reconnect ? <p>{ctx.status.vaults.find(v => v.id === vault)?.name ?? vault}. Use “Move to vault…” in the account menu to move its existing data.</p> : <ConnectVault ctx={ctx} value={vault} onChange={setVault} onOpenChange={setAddingVault} />}</>}
      {step === "connecting" && <div role="status" className="space-y-3">
        <p>{progress ? `${progress.phase}${progress.total > 0 ? ` · ${progress.done.toLocaleString()} of ${progress.total.toLocaleString()}` : ""}` : connector ? "Reading your export… large ones can take a few minutes." : provider === "telegram" || provider === "whatsapp" ? "Bringing in your chats…" : provider === "google" ? "Finish signing in in your browser. If Google says it hasn't verified this app, click Advanced, then Go to savant. Bringing in your data…" : "Finish signing in if your browser opened. Bringing in your data…"}</p>
        <progress className="h-2 w-full accent-data" aria-label="Connecting" {...(progress?.total ? { max: progress.total, value: progress.done } : {})} />
      </div>}
      {step === "done" && <><p className="font-semibold text-ink">{stored || "Connected"} → {ctx.status.vaults.find(v => v.id === vault)?.name ?? vault}</p><p className="selectable whitespace-pre-wrap">{summary}</p>{provider === "linkedin" && <Button onClick={() => api.linkedinShowArchive().catch(e => setError(errorText(e)))}>Request LinkedIn archive</Button>}</>}
      {error && <p role="alert" className="text-deny">{error}</p>}
    </div>
  </Dialog>;
}
