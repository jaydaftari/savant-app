/**
 * The first screen when no one is logged in: the pitch deck's 3D cover story above a log-in / sign-up
 * form. Logging in (or creating an account) opens the app.
 */
import { useState } from "react";
import { Logo } from "@/components/brand/logo";
import { CoverStage } from "@/components/one-screen/cover-stage";
import { TITLEBAR_H } from "@/components/shell";
import { Button, Field, TextInput } from "@/components/ui/kit";
import { api, errorText, type AccountUser } from "@/lib/api";
import { cn } from "@/lib/cn";

export function AuthScreen({ onDone }: { onDone: (user: AccountUser) => void }) {
  const [mode, setMode] = useState<"in" | "up">("up");
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const ready = !!email.trim() && password.length >= 8 && (mode === "in" || !!name.trim());
  const submit = async () => {
    setBusy(true);
    setError("");
    try {
      onDone(mode === "up" ? await api.accountSignUp(name, email, password) : await api.accountSignIn(email, password));
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };
  return (
    <div className="flex h-full flex-col bg-void">
      <div data-tauri-drag-region style={{ height: TITLEBAR_H }} />
      <div className="flex flex-1 flex-col items-center justify-center overflow-y-auto px-8 pb-8">
        <div className="h-[clamp(180px,32vh,330px)] w-full max-w-[640px]">
          <CoverStage />
        </div>
        <div className="mt-2 w-full max-w-[380px]">
          <div className="flex flex-col items-center text-center">
            <Logo size={28} />
            <p className="mt-2 text-[14.5px] text-ink-2">{mode === "up" ? "Create your account to get started." : "Welcome back. Log in to continue."}</p>
          </div>
          <form className="mt-4 grid gap-3" onSubmit={(e) => { e.preventDefault(); if (ready && !busy) void submit(); }}>
            <div role="tablist" aria-label="Log in or sign up" className="grid grid-cols-2 rounded-lg border border-line bg-panel p-0.5 text-[13.5px]">
              {(["up", "in"] as const).map((m) => <button key={m} type="button" role="tab" aria-selected={mode === m} disabled={busy} onClick={() => { setMode(m); setError(""); }}
                className={cn("rounded-md py-1.5", mode === m ? "bg-fill-strong font-medium text-ink" : "text-ink-3 hover:text-ink")}>{m === "up" ? "Sign up" : "Log in"}</button>)}
            </div>
            {mode === "up" && <Field label="Name"><TextInput autoFocus autoComplete="name" value={name} disabled={busy} onChange={(e) => setName(e.target.value)} /></Field>}
            <Field label="Email"><TextInput type="email" autoFocus={mode === "in"} autoComplete="email" value={email} disabled={busy} onChange={(e) => setEmail(e.target.value)} /></Field>
            <Field label="Password" hint={mode === "up" ? "At least 8 characters." : undefined}>
              <TextInput type="password" autoComplete={mode === "up" ? "new-password" : "current-password"} value={password} disabled={busy} onChange={(e) => setPassword(e.target.value)} />
            </Field>
            {error && <p role="alert" className="text-[13px] text-deny">{error}</p>}
            <Button type="submit" variant="primary" size="lg" busy={busy} disabled={!ready}>{mode === "up" ? "Create account" : "Log in"}</Button>
          </form>
        </div>
      </div>
    </div>
  );
}
