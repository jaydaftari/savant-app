/** LinkedIn stays in its isolated window; this step only reads the signed-in identity. */
import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/kit";
import { api, errorText } from "@/lib/api";

export function ConnectLinkedInAccount({ onReady, onBusy }: { onReady: (name: string) => void; onBusy: (busy: boolean) => void }) {
  const [opened, setOpened] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const ready = useRef(onReady);
  useEffect(() => { ready.current = onReady; }, [onReady]);
  useEffect(() => {
    if (!opened) return;
    let current = true;
    let checking = false;
    const timer = setInterval(async () => {
      if (checking) return;
      checking = true;
      try {
        const me = await api.linkedinSignedIn();
        if (current && me) { clearInterval(timer); ready.current(me.name); }
      } catch (e) {
        if (current) { setError(errorText(e)); clearInterval(timer); }
      } finally { checking = false; }
    }, 2000);
    return () => { current = false; clearInterval(timer); };
  }, [opened]);
  const run = async () => {
    setBusy(true); onBusy(true); setError("");
    try {
      if (!opened) { await api.linkedinOpen(); setOpened(true); }
      else {
        const me = await api.linkedinSignedIn();
        if (me) onReady(me.name);
        else setError("Finish signing in in the LinkedIn window, then try again.");
      }
    } catch (e) { setError(errorText(e)); }
    finally { setBusy(false); onBusy(false); }
  };
  return <div className="space-y-4">
    <p className="text-[14px] text-ink-2">Sign in to LinkedIn in the window that opens. Your password stays between you and LinkedIn; Savant never sees it.</p>
    {error && <p role="alert" className="text-deny">{error}</p>}
    <Button variant="primary" busy={busy} onClick={run}>{opened ? "I’ve signed in" : "Open LinkedIn"}</Button>
    {opened && <Button onClick={() => api.linkedinOpen().catch(e => setError(errorText(e)))}>Show LinkedIn</Button>}
  </div>;
}
