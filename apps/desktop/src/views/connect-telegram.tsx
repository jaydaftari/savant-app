/** Telegram's phone, code and optional password steps, inside the shared connect wizard. */
import { useState } from "react";
import { Button, Field, TextInput } from "@/components/ui/kit";
import { api, errorText } from "@/lib/api";

export function ConnectTelegramAccount({ configured, onReady, onBusy }: {
  configured: boolean; onReady: () => void; onBusy: (busy: boolean) => void;
}) {
  const [phase, setPhase] = useState<"phone" | "code" | "password">("phone");
  const [phone, setPhone] = useState("");
  const [code, setCode] = useState("");
  const [password, setPassword] = useState("");
  const [apiId, setApiId] = useState("");
  const [apiHash, setApiHash] = useState("");
  const [hint, setHint] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const ready = phase === "phone" ? phone.replace(/\D/g, "").length >= 6 && (configured || (/^\d+$/.test(apiId) && apiHash.trim().length === 32))
    : phase === "code" ? code.replace(/\D/g, "").length >= 5 : password.length > 0;
  const next = async () => {
    if (busy || !ready) return;
    setBusy(true); onBusy(true); setError("");
    try {
      if (phase === "phone") {
        if (!configured) await api.setTelegramApp(Number(apiId), apiHash.trim());
        await api.telegramSendCode(phone);
        setPhase("code");
      } else {
        const after = phase === "code" ? await api.telegramCode(code) : await api.telegramPassword(password);
        setCode(""); setPassword("");
        if (after.password) { setHint(after.hint); setPhase("password"); }
        else onReady();
      }
    } catch (e) { setError(errorText(e)); }
    finally { setBusy(false); onBusy(false); }
  };
  return <div className="space-y-4">
    <p className="text-[14px] text-ink-2">Savant signs in like Telegram Desktop. It reads your chats and never sends messages. End the session any time under Telegram Settings → Devices.</p>
    {phase === "phone" && <>
      {!configured && <>
        <p className="text-[13px] text-ink-2">Create an app at <button className="text-data" onClick={() => api.openLink("https://my.telegram.org/apps").catch(e => setError(errorText(e)))}>my.telegram.org/apps</button>, then copy its details here.</p>
        <Field label="api_id"><TextInput inputMode="numeric" value={apiId} onChange={e => setApiId(e.target.value)} /></Field>
        <Field label="api_hash"><TextInput type="password" value={apiHash} onChange={e => setApiHash(e.target.value)} /></Field>
      </>}
      <Field label="Phone number"><TextInput type="tel" value={phone} onChange={e => setPhone(e.target.value)} placeholder="+1 555 010 0100" /></Field>
    </>}
    {phase === "code" && <Field label="Code" hint="Telegram sent this to your Telegram app, or by text message."><TextInput autoFocus inputMode="numeric" value={code} onChange={e => setCode(e.target.value)} /></Field>}
    {phase === "password" && <Field label="Two-step verification password" hint={hint ?? undefined}><TextInput autoFocus type="password" value={password} onChange={e => setPassword(e.target.value)} /></Field>}
    {error && <p role="alert" className="text-deny">{error}</p>}
    <Button variant="primary" busy={busy} disabled={!ready} onClick={next}>{phase === "phone" ? "Send code" : "Sign in"}</Button>
  </div>;
}
