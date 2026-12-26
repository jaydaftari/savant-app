/** WhatsApp's two ways in, inside the shared connect wizard: the chats WhatsApp for Mac keeps on this computer, or one exported chat at a time. */
import { useCallback, useEffect, useState } from "react";
import { Button } from "@/components/ui/kit";
import { api, errorText, type WhatsappStatus } from "@/lib/api";
import { timeAgo } from "@/lib/display";

const DAY = 24 * 60 * 60 * 1000;

export function ConnectWhatsAppAccount({ onReady, onExport }: {
  /** Whether WhatsApp on this Mac has chats to bring in. */
  onReady: (ready: boolean) => void;
  /** The person would rather import an exported chat. */
  onExport: () => void;
}) {
  const [status, setStatus] = useState<WhatsappStatus | null>(null);
  const [checking, setChecking] = useState(true);
  const [error, setError] = useState("");
  const check = useCallback(async () => {
    setChecking(true); setError("");
    try {
      const now = await api.whatsappStatus();
      setStatus(now); onReady(!!now.found);
    } catch (e) { setError(errorText(e)); onReady(false); }
    finally { setChecking(false); }
  }, [onReady]);
  useEffect(() => { void check(); }, [check]);

  const found = status?.found;
  const stale = !!found?.newest && Date.now() - new Date(found.newest).getTime() > DAY;
  return <div className="space-y-3">
    <section className="space-y-2 rounded-lg border border-line p-4">
      <p className="font-semibold text-ink">Sync from WhatsApp on this Mac</p>
      <p>Savant reads the chats WhatsApp for Mac keeps on this computer and keeps them up to date. There is no sign-in, and Savant never contacts WhatsApp or sends anything.</p>
      {checking && <p role="status">Looking for WhatsApp on this Mac…</p>}
      {!checking && found && <>
        <p className="text-ink">Found {found.chats.toLocaleString()} chats with {found.messages.toLocaleString()} messages{found.newest ? `, the newest from ${timeAgo(found.newest)}` : ""}. Continue to choose what comes in.</p>
        {stale && <p>WhatsApp hasn&apos;t been open for a while, so newer messages aren&apos;t on this Mac yet. Savant can open it in the background for you: that&apos;s on the next step.</p>}
      </>}
      {!checking && status && !found && <>
        {!status.supported ? <p className="text-ink">This works on a Mac for now. On this computer, import exported chats instead.</p>
          : status.problem ? <p role="alert" className="text-deny">{status.problem}</p>
          : status.installed ? <p className="text-ink">WhatsApp is installed but not linked to your phone yet. Open WhatsApp on this Mac, then on your phone go to WhatsApp → Settings → Linked devices → Link a device, and scan the code.</p>
          : <p className="text-ink">WhatsApp for Mac isn&apos;t on this computer. Install it, open it and link it to your phone (WhatsApp → Settings → Linked devices on the phone), then check again.</p>}
        {status.supported && <div className="flex gap-2">
          {!status.installed && !status.problem && <Button onClick={() => api.openLink("https://www.whatsapp.com/download").catch(e => setError(errorText(e)))}>Get WhatsApp for Mac</Button>}
          <Button onClick={() => void check()}>Check again</Button>
        </div>}
      </>}
      {error && <p role="alert" className="text-deny">{error}</p>}
    </section>
    <section className="space-y-2 rounded-lg border border-line p-4">
      <p className="font-semibold text-ink">Or import an exported chat</p>
      <p>Export one chat at a time from your phone. It works without WhatsApp for Mac and reaches further back, and both ways file a chat in the same folder without doubling its messages.</p>
      <Button onClick={onExport}>Import an exported chat</Button>
    </section>
  </div>;
}
