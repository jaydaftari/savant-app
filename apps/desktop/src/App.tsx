import { ReadingChoice } from "@/components/what-savant-reads";
import { readingApi } from "@/lib/api";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AlertCircle, Check, Lock } from "lucide-react";
import { Logo } from "@/components/brand/logo";
import { CloudSetup } from "@/components/drive-location";
import { FilePreview } from "@/components/preview";
import type { Ctx } from "@/components/page";
import type { Route } from "@/components/shell";
import { TITLEBAR_H } from "@/components/shell";
import { Button, Dialog, Field, Spinner, TextInput, Toast } from "@/components/ui/kit";
import { api, errorText, type AccountStatus, type DriveStatus } from "@/lib/api";
import { AuthScreen } from "@/components/auth-screen";
import { ActivityView } from "@/views/activity";
import { AccessView } from "@/views/access";
import { AskView } from "@/views/ask";
import { ConnectionsView } from "@/views/connections";
import { DriveView } from "@/views/drive";
import { SettingsView } from "@/views/settings";
import { StorageView } from "@/views/storage";

export function App() {
  const [sidebarCollapsed, setSidebarCollapsed] = useState(() => {
    try {
      return localStorage.getItem("savant.sidebarCollapsed") === "true";
    } catch {
      return false;
    }
  });
  const [status, setStatus] = useState<DriveStatus | null>(null);
  const [route, setRoute] = useState<Route>({ name: "drive", path: "/" });
  const [version, setVersion] = useState(0);
  const [toast, setToast] = useState<{ text: string; error: boolean } | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [account, setAccount] = useState<AccountStatus | null>(null);
  const opened = useRef(false);
  const timer = useRef<number | undefined>(undefined);

  const show = useCallback((text: string, error = false) => {
    setToast({ text, error });
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setToast(null), error ? 6000 : 3200);
  }, []);

  const load = useCallback(async () => {
    try {
      setStatus(await api.driveStatus());
      setFailed(null);
      opened.current = true;
    } catch (e) {
      setFailed(errorText(e));
      // Before the drive has opened, the error screen says it; after, a toast does.
      if (opened.current) show(errorText(e), true);
    }
  }, [show]);

  useEffect(() => {
    void load();
  }, [load]);

  // Who is logged in, re-checked on refresh so logging out in Settings returns here. If the check itself
  // fails, the app opens anyway: the account must never lock anyone out of their own drive.
  useEffect(() => {
    api.accountStatus().then(setAccount).catch(() => setAccount({ available: false, user: null }));
  }, [version]);

  useEffect(() => {
    try {
      localStorage.setItem("savant.sidebarCollapsed", String(sidebarCollapsed));
    } catch {
      // The toggle still works when this window cannot save preferences.
    }
  }, [sidebarCollapsed]);

  const toggleSidebar = useCallback(() => setSidebarCollapsed((collapsed) => !collapsed), []);

  const ctx: Ctx | null = useMemo(
    () =>
      status && {
        route,
        status,
        sidebarCollapsed,
        toggleSidebar,
        navigate: setRoute,
        toast: (text: string) => show(text),
        error: (text: string) => show(text, true),
        refresh: () => {
          void load();
          setVersion((v) => v + 1);
        },
        version,
      },
    [status, route, version, show, load, sidebarCollapsed, toggleSidebar],
  );

  let content;
  if (account?.available && !account.user) {
    content = <AuthScreen onDone={(user) => { setAccount({ available: true, user }); setRoute({ name: "drive", path: "/" }); }} />;
  } else if (failed && !status) {
    content = <Unavailable reason={failed} onRetry={() => void load()} />;
  } else if (!status || !ctx || !account) {
    content = (
      <div className="flex h-full items-center justify-center">
        <Spinner />
      </div>
    );
  } else if (status.locked) {
    content = <Locked reason={status.locked} onUnlocked={() => void load()} onError={(t) => show(t, true)} />;
  } else if (!status.exists) {
    content = <Welcome root={status.root} onRestored={() => void load()} onError={(text) => show(text, true)} onCreate={async (wholeMac, photos) => {
      try {
        await readingApi.createDrive(wholeMac, photos);
        await load();
      } catch (e) {
        show(errorText(e), true);
      }
    }} />;
  } else {
    switch (route.name) {
      case "ask":
        content = <AskView ctx={ctx} />;
        break;
      case "drive":
        content = <>
          <DriveView key={route.path} ctx={ctx} path={route.path} />
          {route.preview && <Dialog open title="File in Drive" width={760} onClose={() => setRoute({ name: "drive", path: route.path })}>
            <FilePreview path={route.preview} onOpen={(preview) => setRoute({ ...route, preview })} onError={ctx.error} />
          </Dialog>}
        </>;
        break;
      case "connections":
        content = <ConnectionsView ctx={ctx} />;
        break;
      case "storage":
        content = <StorageView ctx={ctx} />;
        break;
      case "access":
        content = <AccessView ctx={ctx} />;
        break;
      case "activity":
        content = <ActivityView ctx={ctx} />;
        break;
      case "settings":
        content = <SettingsView ctx={ctx} />;
        break;
    }
  }

  return (
    <div className="relative h-full">
      {content}
      {toast && (
        <Toast>
          {toast.error ? <AlertCircle className="size-4 text-[#fca5a5]" /> : <Check className="size-4 text-[#86efac]" />}
          {toast.text}
        </Toast>
      )}
    </div>
  );
}

function Welcome({ root, onCreate, onRestored, onError }: { root: string; onCreate: (wholeMac: boolean, photos: boolean) => Promise<void>; onRestored: () => void; onError: (text: string) => void }) {
  const [wholeMac, setWholeMac] = useState(false);
  const [photos, setPhotos] = useState(true);
  const [busy, setBusy] = useState(false);
  return (
    <div className="flex h-full flex-col bg-void">
      <div data-tauri-drag-region style={{ height: TITLEBAR_H }} />
      <div className="flex flex-1 flex-col items-center overflow-y-auto px-8 py-8 text-center">
        <Logo size={34} />
        <h1 className="mt-8 text-[30px] font-semibold tracking-[-0.02em] text-ink">One memory. Any AI.</h1>
        <p className="mt-3 max-w-[480px] text-[16px] text-ink-2">
          Savant keeps your accounts, files and chat history in one private drive on this Mac — and lets the AI apps you choose search only what you allow.
        </p>
        <ReadingChoice value={wholeMac} onChange={setWholeMac} photos={photos} onPhotos={setPhotos} disabled={busy} />
        <Button
          variant="primary"
          size="lg"
          className="mt-5"
          busy={busy}
          onClick={async () => {
            setBusy(true);
            await onCreate(wholeMac, photos);
            setBusy(false);
          }}
        >
          Create my drive
        </Button>
        <div className="mt-3"><CloudSetup welcome onRestored={onRestored} onError={onError} /></div>
        <p className="mt-3 text-[13px] text-ink-3">
          It will live in <span className="font-mono">{root.replace(/^\/Users\/[^/]+/, "~")}</span> with a Personal vault to start. You can add others, like Work, any time.
        </p>
      </div>
    </div>
  );
}

/** The drive couldn't be opened (e.g. its disk image is damaged or busy). */
function Unavailable({ reason, onRetry }: { reason: string; onRetry: () => void }) {
  return (
    <div className="flex h-full flex-col bg-void">
      <div data-tauri-drag-region style={{ height: TITLEBAR_H }} />
      <div className="mx-auto flex max-w-[460px] flex-1 flex-col items-center justify-center px-8 pb-16 text-center">
        <span className="flex size-14 items-center justify-center rounded-2xl bg-panel text-ink-2 shadow-raise">
          <AlertCircle className="size-6" />
        </span>
        <h1 className="mt-6 text-[26px] font-semibold tracking-[-0.02em] text-ink">Your drive couldn't be opened</h1>
        <p className="mt-2 text-[15px] text-ink-2">{reason}</p>
        <Button variant="primary" size="lg" className="mt-7" onClick={onRetry}>
          Try again
        </Button>
      </div>
    </div>
  );
}

/** The drive is encrypted and closed: unlock with the key in the Keychain, or a recovery key. */
function Locked({ reason, onUnlocked, onError }: { reason: "you" | "no-key"; onUnlocked: () => void; onError: (text: string) => void }) {
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const unlock = async (recoveryKey?: string) => {
    setBusy(true);
    try {
      await api.unlockDrive(recoveryKey);
      onUnlocked();
    } catch (e) {
      onError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="flex h-full flex-col bg-void">
      <div data-tauri-drag-region style={{ height: TITLEBAR_H }} />
      <div className="mx-auto flex max-w-[460px] flex-1 flex-col items-center justify-center px-8 pb-16 text-center">
        <span className="flex size-14 items-center justify-center rounded-2xl bg-panel text-ink-2 shadow-raise">
          <Lock className="size-6" />
        </span>
        <h1 className="mt-6 text-[26px] font-semibold tracking-[-0.02em] text-ink">Your drive is locked</h1>
        {reason === "you" ? (
          <>
            <p className="mt-2 text-[15px] text-ink-2">Nothing in it can be read — not by Savant, not by any AI app — until you unlock it.</p>
            <Button variant="primary" size="lg" className="mt-7" busy={busy} onClick={() => unlock()}>
              Unlock
            </Button>
          </>
        ) : (
          <>
            <p className="mt-2 text-[15px] text-ink-2">This Mac doesn't have its key yet. Enter the recovery key you saved when you encrypted it.</p>
            <div className="mt-6 w-full text-left">
              <Field label="Recovery key">
                <TextInput value={key} onChange={(e) => setKey(e.target.value)} placeholder="XXXX-XXXX-XXXX-…" autoFocus />
              </Field>
            </div>
            <Button variant="primary" size="lg" className="mt-5" busy={busy} disabled={!key.trim()} onClick={() => unlock(key)}>
              Unlock
            </Button>
          </>
        )}
      </div>
    </div>
  );
}
