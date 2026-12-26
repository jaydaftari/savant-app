/**
 * Web access: Claude and ChatGPT on the web (and their phone apps) reaching this Savant while it's
 * open. The card in Settings switches it on or off and, the first time, walks through getting the
 * person's own free ngrok token; each AI app then gets its own link on its AI access page
 * (WebLinkCard), which can be copied or replaced. Off means nothing outside this computer can reach
 * the drive.
 */
import { useEffect, useState } from "react";
import { Check, Copy, ExternalLink, Globe, RefreshCw } from "lucide-react";
import type { Ctx } from "@/components/page";
import { Button, Dialog, Spinner, Switch, TextInput } from "@/components/ui/kit";
import { api, errorText, type WebStatus } from "@/lib/api";

const NGROK_SIGNUP = "https://dashboard.ngrok.com/signup";
const NGROK_TOKEN = "https://dashboard.ngrok.com/get-started/your-authtoken";
const NGROK_DASHBOARD = "https://dashboard.ngrok.com/endpoints";

/** Web access as it stands, and why it couldn't be read, so a card can say so instead of vanishing. */
function useWebStatus(ctx: Ctx) {
  const [status, setStatus] = useState<WebStatus | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  useEffect(() => {
    api.webStatus()
      .then((next) => {
        setStatus(next);
        setFailed(null);
      })
      .catch((e) => {
        setStatus(null);
        setFailed(errorText(e));
      });
  }, [ctx.version]);
  return [status, setStatus, failed] as const;
}

export function WebAccessCard({ ctx }: { ctx: Ctx }) {
  const [status, setStatus, failed] = useWebStatus(ctx);
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState<"switch" | "token" | null>(null);
  const [changingToken, setChangingToken] = useState(false);
  if (!status) {
    return failed ? (
      <div className="rounded-xl border border-line bg-panel p-5">
        <div className="flex items-start gap-3">
          <Globe className="mt-0.5 size-5 text-ink-2" />
          <div className="min-w-0 flex-1">
            <p className="text-[15px] font-semibold text-ink">Claude & ChatGPT on the web</p>
            <p className="mt-1 text-[14px] text-ink-2">Savant couldn't check this: {failed}</p>
          </div>
        </div>
      </div>
    ) : null;
  }

  const run = async (which: "switch" | "token", work: () => Promise<WebStatus>) => {
    setBusy(which);
    try {
      const next = await work();
      setStatus(next);
      if (next.error) ctx.error(next.error);
      ctx.refresh();
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setBusy(null);
    }
  };
  const needsToken = status.mode === "ngrok" && (!status.has_token || changingToken);

  return (
    <div className="rounded-xl border border-line bg-panel p-5">
      <div className="flex items-start gap-3">
        <Globe className="mt-0.5 size-5 text-ink-2" />
        <div className="min-w-0 flex-1">
          <div className="flex items-center justify-between gap-4">
            <p className="text-[15px] font-semibold text-ink">Claude & ChatGPT on the web</p>
            <div className="flex items-center gap-2">
              {busy === "switch" && <Spinner />}
              <Switch
                on={status.enabled}
                label="Let AI apps on the web reach Savant"
                disabled={busy !== null || status.mode === "off"}
                onChange={(on) => run("switch", () => api.setWebAccess(on))}
              />
            </div>
          </div>
          <p className="mt-1 text-[14px] text-ink-2">
            Lets Claude and ChatGPT on the web, and on your phone, search your drive while Savant is open. Each AI app gets its own link and sees only what you
            switch on for it. Turn this off and nothing outside this computer can reach your drive.
          </p>

          {status.enabled && (
            <p className="mt-3 flex items-center gap-2 text-[13.5px]">
              {status.online ? (
                <>
                  <span className="size-2 rounded-full bg-allow" /> <span className="text-ink">On</span>
                  <span className="selectable truncate text-ink-3">· {status.url?.replace(/^https:\/\//, "")}</span>
                </>
              ) : status.error ? (
                <>
                  <span className="size-2 rounded-full bg-deny" /> <span className="text-ink-2">{status.error}</span>
                </>
              ) : (
                <>
                  <Spinner /> <span className="text-ink-3">Opening…</span>
                </>
              )}
            </p>
          )}

          {status.online && (
            <p className="mt-3 text-[13.5px] text-ink-2">
              Each AI's link is in{" "}
              <button type="button" className="font-medium text-data hover:underline" onClick={() => ctx.navigate({ name: "access" })}>
                AI access
              </button>
              , next to the vaults it can see.
            </p>
          )}

          {status.mode === "ngrok" && needsToken && (
            <div className="mt-4 rounded-lg border border-line bg-[#fbfcfd] p-4">
              <p className="text-[13.5px] font-medium text-ink">One-time setup, with your own free ngrok account</p>
              <ol className="mt-2 list-decimal space-y-2 pl-5 text-[13.5px] text-ink-2">
                <li>
                  <button type="button" className="font-medium text-data hover:underline" onClick={() => api.openLink(NGROK_SIGNUP)}>
                    Create a free ngrok account <ExternalLink className="inline size-3" />
                  </button>{" "}
                  (signing in with Google is quickest).
                </li>
                <li>
                  <button type="button" className="font-medium text-data hover:underline" onClick={() => api.openLink(NGROK_TOKEN)}>
                    Open your token page <ExternalLink className="inline size-3" />
                  </button>{" "}
                  and copy the token.
                </li>
                <li>
                  Paste it here:
                  <div className="mt-1.5 flex gap-2">
                    <TextInput value={token} onChange={(e) => setToken(e.target.value)} placeholder="2abc…" spellCheck={false} />
                    <Button
                      variant="primary"
                      busy={busy === "token"}
                      disabled={!token.trim() || busy !== null}
                      onClick={() =>
                        run("token", async () => {
                          const next = await api.setNgrokToken(token);
                          setToken("");
                          setChangingToken(false);
                          return next.enabled ? next : await api.setWebAccess(true);
                        })
                      }
                    >
                      Save
                    </Button>
                  </div>
                </li>
              </ol>
              <p className="mt-2 text-[12.5px] text-ink-3">The token is kept in your Mac's keychain. Savant only uses it to open your tunnel.</p>
            </div>
          )}
          {status.mode === "ngrok" && status.has_token && !changingToken && (
            <div className="mt-4 flex items-center gap-4 text-[13px] text-ink-3">
              <button type="button" className="hover:text-ink-2" onClick={() => setChangingToken(true)}>
                Use a different ngrok token
              </button>
              <button type="button" className="flex items-center gap-1 hover:text-ink-2" onClick={() => api.openLink(NGROK_DASHBOARD)}>
                Your ngrok account <ExternalLink className="size-3" />
              </button>
            </div>
          )}
          {status.mode === "relay" && <p className="mt-3 text-[13px] text-ink-3">Connects through your Savant relay.</p>}
          {status.mode === "off" && <p className="mt-3 text-[13px] text-ink-3">Web access is turned off for this Savant.</p>}
        </div>
      </div>
    </div>
  );
}

/** Who a link is for: Claude and ChatGPT each have their own screen to paste it into. */
export type WebLinkKind = "claude" | "chatgpt" | "other";

/**
 * One AI app's link for reaching Savant from outside this Mac, on its AI access page: the link,
 * then where to put it, step by step. When there's no link yet it says why and what to do.
 */
export function WebLinkCard({ ctx, app, appName, kind }: { ctx: Ctx; app: string; appName: string; kind: WebLinkKind }) {
  const [status, setStatus, failed] = useWebStatus(ctx);
  const [link, setLink] = useState<string | null>(null);
  const [busy, setBusy] = useState<"on" | "renew" | null>(null);
  const [copied, setCopied] = useState(false);
  const [confirming, setConfirming] = useState(false);

  useEffect(() => {
    setCopied(false);
    if (!status?.online) {
      setLink(null);
      return;
    }
    api.webLink(app).then(setLink).catch((e) => ctx.error(errorText(e)));
  }, [app, status?.online]);

  if (!status && !failed) return null;
  const copy = async () => {
    if (!link) return;
    try {
      await api.copyText(link);
      setCopied(true);
      ctx.toast("Link copied");
    } catch (e) {
      ctx.error(errorText(e));
    }
  };
  const turnOn = async () => {
    setBusy("on");
    try {
      const next = await api.setWebAccess(true);
      setStatus(next);
      if (next.error) ctx.error(next.error);
      ctx.refresh();
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setBusy(null);
    }
  };
  const renew = async () => {
    setBusy("renew");
    try {
      const fresh = await api.resetWebLink(app);
      setLink(fresh);
      if (fresh) await api.copyText(fresh);
      setCopied(Boolean(fresh));
      ctx.toast("New link copied — the old one no longer works");
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setBusy(null);
      setConfirming(false);
    }
  };
  const toSettings = (label: string) => (
    <button type="button" className="font-medium text-data hover:underline" onClick={() => ctx.navigate({ name: "settings" })}>
      {label}
    </button>
  );

  // The link is `<address>/mcp/<key>`; a caller can also send the key as a header instead.
  const [base, key] = link?.split("/mcp/") ?? [];
  const mono = "selectable font-mono text-[12px] break-all";
  return (
    <div className={kind === "other" ? "mt-4" : "mt-4 rounded-xl border border-line bg-[#fbfcfd] p-5"}>
      {kind !== "other" && (
        <p className="flex items-center gap-2 text-[15px] font-semibold text-ink">
          <Globe className="size-4 text-ink-2" /> Use {appName} on the web and your phone
        </p>
      )}
      {!status ? (
        <p className="mt-2 text-[13.5px] text-ink-2">Savant couldn't check whether it can be reached from outside this Mac: {failed}</p>
      ) : status.online ? (
        <>
          <ol className="mt-3 list-decimal space-y-3 pl-5 text-[13.5px] text-ink-2">
            <li>
              Copy {appName}'s link.
              <div className="mt-1.5 flex items-center gap-2">
                <code className="selectable min-w-0 flex-1 truncate rounded-lg border border-line bg-panel px-3 py-2 font-mono text-[12px] text-ink-2">{link ?? "…"}</code>
                <Button size="sm" variant="blue" disabled={!link} onClick={copy}>
                  {copied ? <Check /> : <Copy />} {copied ? "Copied" : "Copy link"}
                </Button>
              </div>
            </li>
            {kind === "claude" && (
              <>
                <li>In Claude, open Customize → Connectors → Add custom connector.</li>
                <li>Paste the link and choose No sign-in.</li>
              </>
            )}
            {kind === "chatgpt" && (
              <>
                <li>In ChatGPT, open Settings → Apps & Connectors and turn on Developer mode.</li>
                <li>Choose Create and paste the link.</li>
              </>
            )}
            {kind === "other" && (
              <li>
                Give it to {appName}.
                <ul className="mt-1.5 list-disc space-y-1.5 pl-4">
                  <li>
                    <span className="font-medium text-ink">If it can add an MCP server or connector:</span> paste the link as the server's address. It needs no
                    sign-in.
                  </li>
                  <li>
                    <span className="font-medium text-ink">If it only makes web requests, like your own assistant or a script:</span> give it the link. Opening
                    the link tells it what it may do and how.
                  </li>
                </ul>
              </li>
            )}
            <li>Keep Savant open on this Mac. The link works only while it is.</li>
          </ol>
          {kind === "other" && link && base && key && (
            <details className="mt-3 text-[12.5px] text-ink-3">
              <summary className="cursor-pointer hover:text-ink-2">Technical details</summary>
              <ul className="mt-1.5 space-y-1 text-ink-2">
                <li>
                  <code className={mono}>GET {link}/api</code> lists every tool and its arguments.
                </li>
                <li>
                  <code className={mono}>POST {link}/api/&lt;tool&gt;</code> runs one, with its arguments as JSON.
                </li>
                <li>
                  To keep the key out of the address, call <code className={mono}>{base}/api/…</code> with the header{" "}
                  <code className={mono}>Authorization: Bearer {key}</code>.
                </li>
              </ul>
            </details>
          )}
          <div className="mt-3 flex items-center justify-between gap-3">
            <p className="text-[12.5px] text-ink-3">Anyone with this link gets the access above, so keep it to yourself.</p>
            <button type="button" className="flex shrink-0 items-center gap-1 text-[13px] text-ink-3 hover:text-ink-2" disabled={busy !== null} onClick={() => setConfirming(true)}>
              <RefreshCw className="size-3.5" /> New link
            </button>
          </div>
        </>
      ) : status.mode === "off" ? (
        <p className="mt-2 text-[13.5px] text-ink-2">
          Reaching Savant from outside this Mac is turned off. To allow it, change <span className="font-medium text-ink">Web access</span> under Features in{" "}
          {toSettings("Settings")}.
        </p>
      ) : status.mode === "ngrok" && !status.has_token ? (
        <p className="mt-2 text-[13.5px] text-ink-2">
          Savant can't be reached from outside this Mac yet. That takes a one-time setup with a free ngrok account: {toSettings("set it up in Settings")}, under{" "}
          <span className="font-medium text-ink">Claude & ChatGPT on the web</span>. Then {appName}'s link appears here.
        </p>
      ) : (
        <div className="mt-2 flex items-center justify-between gap-4">
          <p className="min-w-0 text-[13.5px] text-ink-2">
            {status.error ?? "Savant can't be reached from outside this Mac yet."} Turn that on and {appName}'s link appears here.
          </p>
          <Button variant="primary" className="shrink-0" busy={busy === "on"} disabled={busy !== null} onClick={turnOn}>
            {status.enabled ? "Try again" : "Turn it on"}
          </Button>
        </div>
      )}
      <Dialog
        open={confirming}
        onClose={() => setConfirming(false)}
        title={`New link for ${appName}?`}
        footer={
          <>
            <Button onClick={() => setConfirming(false)}>Cancel</Button>
            <Button variant="primary" busy={busy === "renew"} onClick={renew}>
              Make and copy new link
            </Button>
          </>
        }
      >
        <p className="text-[14px] text-ink-2">
          The current link stops working right away, so {appName} can't reach Savant from outside this Mac until you give it the new link. Do this if a link was
          shared by mistake.
        </p>
      </Dialog>
    </div>
  );
}
