import { useEffect, useState } from "react";
import { Cloud, HardDrive, KeyRound } from "lucide-react";
import { type Ctx } from "@/components/page";
import { Button, Dialog, Field, TextInput } from "@/components/ui/kit";
import { api, errorText, events, type StorageProgress, type BucketStorageStatus, type CloudSettings, type CloudChoice, type OriginalsStatus } from "@/lib/api";
import { cn } from "@/lib/cn";

type Action = "cloud" | "mac" | "export" | "import" | "restore" | "recovery" | "pair";

const presets = [
  { name: "IDrive e2", region: "us-east-1", endpoint: "", hint: "Copy the endpoint and region from your IDrive e2 bucket." },
  { name: "Backblaze B2", region: "us-west-004", endpoint: "https://s3.us-west-004.backblazeb2.com", hint: "Use the S3 endpoint and region shown for your bucket." },
  { name: "Cloudflare R2", region: "auto", endpoint: "", hint: "Use https://<account-id>.r2.cloudflarestorage.com." },
  { name: "Wasabi", region: "us-east-1", endpoint: "https://s3.wasabisys.com", hint: "Match the endpoint and region to your bucket." },
  { name: "AWS S3", region: "us-east-1", endpoint: "https://s3.us-east-1.amazonaws.com", hint: "Match the endpoint and region to your bucket." },
  { name: "Other", region: "us-east-1", endpoint: "", hint: "Enter your service's S3 endpoint and signing region." },
];
const emptySettings: CloudSettings = { provider: "stand-in", endpoint: "", region: "us-east-1", bucket: "", addressing: "path" };

export function DriveLocation({ ctx }: { ctx: Ctx }) {
  const [status, setStatus] = useState<BucketStorageStatus | null>(null);
  const [originals, setOriginals] = useState<OriginalsStatus | null>(null);
  const [limitGb, setLimitGb] = useState("10");
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<StorageProgress | null>(null);
  const [action, setAction] = useState<Action | null>(null);
  const [passphrase, setPassphrase] = useState("");
  const [repeat, setRepeat] = useState("");
  const [deleteCloud, setDeleteCloud] = useState(false);
  const [recovery, setRecovery] = useState("");
  const [pairing, setPairing] = useState<{ code: string; expires: number } | null>(null);
  const [deviceName, setDeviceName] = useState("My Mac");
  const [restored, setRestored] = useState<string | null>(null);
  const [settings, setSettings] = useState<CloudSettings>(emptySettings);
  const [preset, setPreset] = useState("Other");
  const [accessKey, setAccessKey] = useState("");
  const [secret, setSecret] = useState("");
  const [tested, setTested] = useState(false);
  const [, tick] = useState(0);
  const load = () => Promise.all([api.bucketStorageStatus(), api.originalsStatus()]).then(([storage, cache]) => {
    setStatus(storage); setOriginals(cache); setLimitGb(String(cache.settings.limit_bytes / 1024 ** 3));
  }).catch((e) => ctx.error(errorText(e)));
  useEffect(() => { void load(); }, [ctx.version]);
  useEffect(() => {
    const stop = events.storageProgress(setProgress);
    const done = events.syncDone(() => { void load(); setProgress(null); });
    const timer = window.setInterval(() => tick((t) => t + 1), 60_000);
    return () => { void stop.then((off) => off()); void done.then((off) => off()); window.clearInterval(timer); };
  }, []);
  const close = () => {
    if (busy) return;
    setPairing(null); setAction(null); setPassphrase(""); setRepeat(""); setRecovery(""); setDeleteCloud(false); setAccessKey(""); setSecret(""); setTested(false);
  };
  const run = async (work: () => Promise<unknown>) => {
    setBusy(true); setProgress(null);
    try { await work(); await load(); ctx.refresh(); }
    catch (e) { ctx.error(errorText(e)); }
    finally { setBusy(false); setProgress(null); }
  };
  const choice = (): CloudChoice => ({ settings, ...(accessKey || secret ? { credentials: { access_key: accessKey, secret } } : {}) });
  const editCloud = (next: Action) => {
    setSettings(status?.settings ?? emptySettings); setAccessKey(""); setSecret(""); setTested(false); setAction(next);
  };
  const update = (patch: Partial<CloudSettings>) => { setSettings((s) => ({ ...s, ...patch })); setTested(false); };
  const validBucket = settings.provider === "stand-in" || (!!settings.endpoint && !!settings.region && !!settings.bucket && ((!accessKey && !secret && status?.provider === "s3") || (!!accessKey && !!secret)));
  const transfer = async () => {
    const result = action === "export" ? await api.exportDrive(passphrase)
      : action === "restore" ? (settings.provider === "s3" ? await api.restoreBucket(passphrase, choice()) : await api.restoreCloud(passphrase)) : await api.importDrive(passphrase);
    if (result) {
      if (action === "export") ctx.toast(`Export saved to ${result}`);
      else setRestored(result);
      setAction(null); setPassphrase(""); setRepeat(""); setAccessKey(""); setSecret("");
    }
  };
  const cloud = status?.location === "cloud";
  const minutes = status?.last_synced ? Math.max(0, Math.floor((Date.now() - Date.parse(status.last_synced)) / 60_000)) : null;
  const synced = minutes === null ? "not synced yet" : minutes < 1 ? "last synced just now" : `last synced ${minutes} min ago`;
  return (
    <section className="rounded-xl border border-line bg-panel p-5 shadow-raise">
      <h2 className="mb-3 flex items-center gap-2.5 text-[15.5px] font-semibold text-ink"><HardDrive className="size-[18px] text-ink-3" />Where your drive lives</h2>
      <div className="grid grid-cols-2 gap-3">
        {([false, true] as const).map((isCloud) => (
          <button key={String(isCloud)} type="button" disabled={busy || !status}
            aria-pressed={!!status && cloud === isCloud}
            onClick={() => { if (cloud !== isCloud) { if (isCloud) editCloud("cloud"); else setAction("mac"); } }}
            className={cn("rounded-xl border p-4 text-left disabled:opacity-60", status && cloud === isCloud ? "border-data/60 bg-data/5" : "border-line hover:bg-hover")}>
            {isCloud ? <Cloud className="mb-2 size-5 text-data" /> : <HardDrive className="mb-2 size-5 text-data" />}
            <span className="block text-[15px] font-semibold text-ink">{isCloud ? "Cloud" : "This Mac"}{status && cloud === isCloud ? " · Current" : ""}</span>
            <span className="mt-1 block text-[12.5px] leading-relaxed text-ink-3">{isCloud
              ? "Copied there encrypted with a key only you have, with a copy on this Mac for fast search."
              : "Your files and chats stay in your drive folder on this Mac."}</span>
          </button>
        ))}
      </div>
      <p className="mt-3 text-[12.5px] text-ink-3">{status?.provider === "s3" ? `Your bucket: ${status.settings.bucket}. Your files are encrypted before upload.` : "Savant Cloud (preview) uses a stand-in folder on this computer until a storage service is connected. It does not yet protect against losing this Mac."}</p>
      <div className="mt-3 flex flex-wrap items-center gap-3 text-[13px] text-ink-2">
        {cloud ? <><span>Kept in the cloud · {synced}</span><Button size="sm" disabled={busy} onClick={() => void run(api.syncCloudNow)}>Sync now</Button><Button size="sm" disabled={busy} onClick={() => editCloud("cloud")}>Change cloud storage…</Button></>
          : <Button size="sm" variant="blue" disabled={!status || busy} onClick={() => editCloud("cloud")}>Move to cloud</Button>}
        {cloud && <Button size="sm" disabled={busy} onClick={() => setAction("pair")}>Add another device…</Button>}
        {busy && <span role="status">Working…</span>}
      </div>
      {cloud && originals && <div className="mt-4 space-y-3 rounded-lg border border-line p-3 text-[13px] text-ink-2">
        <label className="flex items-center gap-2"><input type="checkbox" checked={originals.settings.optimize} disabled={busy}
          onChange={(e) => void run(() => api.optimizeOriginals(e.target.checked, originals.settings.limit_bytes))} />Optimize Mac storage</label>
        <label className="flex flex-wrap items-center gap-2">Keep up to
          <input className="w-20 rounded border border-line bg-panel px-2 py-1" aria-label="Originals cache limit in GB" type="number" min="0" step="1" value={limitGb} disabled={busy} onChange={(e) => setLimitGb(e.target.value)} />
          GB of originals on this Mac
        </label>
        <Button size="sm" disabled={busy || limitGb.trim() === "" || !Number.isFinite(Number(limitGb)) || Number(limitGb) < 0 || Number(limitGb) > 100000}
          onClick={() => void run(() => api.optimizeOriginals(originals.settings.optimize, Math.round(Number(limitGb) * 1024 ** 3)))}>Apply limit</Button>
        <p className="text-[12px] text-ink-3">Can free up to {(originals.freeable_bytes / 1024 ** 3).toFixed(2)} GB at the saved limit. {(originals.evicted_bytes / 1024 ** 3).toFixed(2)} GB of originals are in the cloud. Text and photo previews stay here. Files kept on this Mac can exceed the limit.</p>
      </div>}
      {progress && <div className="mt-3 text-[12px] text-ink-3" role="status">
        <progress className="h-2 w-full accent-data" aria-label="Drive copy progress" max={Math.max(1, progress.bytes_total)} value={progress.bytes_done} />
        {progress.files_done} of {progress.files_total} files · {Math.round(progress.bytes_done / 1024)} of {Math.round(progress.bytes_total / 1024)} KB
      </div>}
      <div className="mt-4 flex flex-wrap items-center gap-2 border-t border-line pt-4 text-[13px] text-ink-2">
        <span>Move to another Mac:</span>
        <Button size="sm" disabled={busy} onClick={() => setAction("export")}>Export…</Button>
        <Button size="sm" disabled={busy} onClick={() => setAction("import")}>Import…</Button>
        <CloudSetup onRestored={(path) => { setRestored(path); ctx.refresh(); }} onError={ctx.error} />
      </div>
      <Button size="sm" variant="ghost" className="mt-2" disabled={busy || !status?.recovery_available}
        onClick={() => setAction("recovery")}><KeyRound />Save your recovery key</Button>
      {status?.drive_id && <p className="mt-2 selectable text-[12px] text-ink-3">Cloud drive id: {status.drive_id}. Save this with your recovery key to restore your bucket on another Mac.</p>}
      {status?.drive_id && !status.recovery_available && <p className="mt-1 text-[12px] text-ink-3">The recovery key has already been shown, or is not in this Mac's Keychain.</p>}
      {restored && <p role="status" className="mt-3 selectable text-[13px] text-ink-2">Restored to {restored}. Your currently open drive was kept. To use this copy as your default drive on another Mac, quit Savant and place it at ~/Savant before opening Savant.</p>}
      <Dialog open={action !== null} onClose={close} title={action === "pair" ? "Add another device" : action === "cloud" ? "Choose cloud storage" : action === "mac" ? "Move to This Mac" : action === "recovery" ? "Save your recovery key" : action === "restore" ? "Restore a cloud copy" : action === "export" ? "Export your drive" : "Import your drive"}
        footer={<><Button disabled={busy} onClick={close}>{recovery ? "I've saved it" : "Cancel"}</Button>
          {action === "pair" && <Button variant="blue" busy={busy} disabled={!deviceName.trim()} onClick={() => void run(async () => setPairing(await api.addDevice(deviceName)))}>{pairing ? "Make a new code" : "Show pairing code"}</Button>}
          {action === "cloud" && <Button variant="blue" busy={busy} disabled={!validBucket} onClick={() => void run(async () => { await api.chooseCloud(choice()); setAction(null); setAccessKey(""); setSecret(""); })}>{cloud ? "Use this cloud storage" : "Move to cloud"}</Button>}
          {action === "mac" && <Button variant="blue" busy={busy} onClick={() => void run(async () => { await api.moveToMac(deleteCloud); setAction(null); setDeleteCloud(false); })}>Move to This Mac</Button>}
          {action === "recovery" && !recovery && <Button busy={busy} onClick={() => void run(async () => setRecovery(await api.storageRecoveryKey()))}>Show once</Button>}
          {(action === "export" || action === "import" || action === "restore") && <Button variant="blue" busy={busy} disabled={!passphrase || (action === "restore" && (!validBucket || (settings.provider === "s3" && !settings.drive_id))) || (action === "export" && passphrase !== repeat)} onClick={() => void run(transfer)}>Choose {action === "export" ? "where to save" : "a copy and empty folder"}…</Button>}
        </>}>
        {(action === "cloud" || action === "restore") && <div className="mb-4 space-y-3">
          <Field label="Cloud storage"><select className="h-10 w-full rounded-lg border border-line bg-panel px-3 text-ink" disabled={busy} value={settings.provider} onChange={(e) => update({ provider: e.target.value as CloudSettings["provider"] })}>
            <option value="stand-in">Savant Cloud (preview)</option><option value="s3">Your own bucket</option>
          </select></Field>
          {settings.provider === "stand-in" ? <p className="text-[13px] text-ink-3">The preview keeps an encrypted copy in a folder on this computer. It does not protect against losing this Mac.</p> : <>
            <Field label="Service"><select className="h-10 w-full rounded-lg border border-line bg-panel px-3 text-ink" value={preset} disabled={busy} onChange={(e) => { const p = presets.find((p) => p.name === e.target.value)!; setPreset(p.name); update({ endpoint: p.endpoint, region: p.region }); }}>
              {presets.map((p) => <option key={p.name}>{p.name}</option>)}
            </select></Field>
            <p className="text-[12px] text-ink-3">{presets.find((p) => p.name === preset)?.hint}</p>
            <div className="grid grid-cols-2 gap-3">
              <Field label="Endpoint"><TextInput value={settings.endpoint} disabled={busy} placeholder="https://…" onChange={(e) => update({ endpoint: e.target.value })} /></Field>
              <Field label="Region"><TextInput value={settings.region} disabled={busy} onChange={(e) => update({ region: e.target.value })} /></Field>
              <Field label="Bucket"><TextInput value={settings.bucket} disabled={busy} onChange={(e) => update({ bucket: e.target.value })} /></Field>
              <Field label="Bucket address"><select className="h-10 w-full rounded-lg border border-line bg-panel px-3 text-ink" value={settings.addressing} disabled={busy} onChange={(e) => update({ addressing: e.target.value as CloudSettings["addressing"] })}><option value="path">Bucket in the path</option><option value="virtual-host">Bucket in the host name</option></select></Field>
              <Field label="Access key"><TextInput type="password" autoComplete="off" value={accessKey} disabled={busy} onChange={(e) => { setAccessKey(e.target.value); setTested(false); }} /></Field>
              <Field label="Secret"><TextInput type="password" autoComplete="off" value={secret} disabled={busy} onChange={(e) => { setSecret(e.target.value); setTested(false); }} /></Field>
            </div>
            {status?.provider === "s3" && <p className="text-[12px] text-ink-3">Leave both key fields empty to use the sign-in saved in this Mac's Keychain.</p>}
            {action === "restore" && <Field label="Cloud drive id"><TextInput value={settings.drive_id ?? ""} disabled={busy} onChange={(e) => update({ drive_id: e.target.value })} /></Field>}
            <Button disabled={busy || !validBucket} onClick={() => void run(async () => { await api.testBucket(choice()); setTested(true); })}>Test connection</Button>
            {tested && <p role="status" className="text-[13px] text-ink-2">Connection works. An encrypted test file was written, read and deleted.</p>}
          </>}
          {action === "cloud" && <p className="text-[13px] text-ink-3">Your local files stay here. When changing providers, the previous cloud copy is kept after the new copy is verified.</p>}
        </div>}
        {action === "pair" ? <div className="space-y-3 text-[14px] text-ink-2">
          <Field label="Name for this Mac"><TextInput value={deviceName} disabled={busy} onChange={(e) => setDeviceName(e.target.value)} /></Field>
          <p>On the new Mac choose Set up this Mac from the cloud, choose the same storage, and enter this drive id and pairing code. Keep the code private.</p>
          <p className="selectable">Cloud drive id: {status?.drive_id}</p>
          {pairing && (Date.now() / 1000 < pairing.expires ? <><code className="selectable block break-all rounded-lg bg-fill-strong p-3">{pairing.code}</code><p>Works once. Expires at {new Date(pairing.expires * 1000).toLocaleTimeString()}.</p></> : <p role="status">This code has expired. Make a new code.</p>)}
        </div> : action === "cloud" ? null : action === "mac" ? <div className="space-y-3 text-[14px] text-ink-2">
          <p>Any originals stored only in the cloud will download first. Cloud updates will then stop.</p>
          <label className="flex items-center gap-2"><input type="checkbox" checked={deleteCloud} disabled={busy} onChange={(e) => setDeleteCloud(e.target.checked)} />Delete the cloud copy too</label>
          <p className="text-[12.5px] text-ink-3">Leave unchecked to keep the encrypted cloud copy.</p>
        </div> : action === "recovery" ? <div className="space-y-3 text-[14px] text-ink-2">
          <p>This key is shown once. Save it somewhere private outside Savant. Without it, your cloud copy cannot be restored on another Mac.</p>
          {recovery && <code className="selectable block break-all rounded-lg bg-fill-strong p-3">{recovery}</code>}
        </div> : <div className="space-y-3 text-[14px] text-ink-2">
          <p>{action === "restore" ? settings.provider === "s3" ? "Enter the recovery key and cloud drive id saved from your original Mac. Choose an empty folder to restore into." : "Copy the preview bucket folder from the other Mac's application support folder first. Choose that copy, then an empty folder to restore into." : "Your files, chats and settings are included. Account sign-ins and keys stay in the Keychain. Without the passphrase, the export cannot be opened."}</p>
          {action === "import" && <p>Choose an empty folder for the restored drive. Existing files will never be replaced.</p>}
          <Field label={action === "restore" ? "Recovery key" : "Passphrase"}><TextInput type="password" autoComplete="off" disabled={busy} value={passphrase} onChange={(e) => setPassphrase(e.target.value)} /></Field>
          {action === "export" && <Field label="Type the passphrase again"><TextInput type="password" autoComplete="off" disabled={busy} value={repeat} onChange={(e) => setRepeat(e.target.value)} /></Field>}
        </div>}
      </Dialog>
    </section>
  );
}

/** Shared by the welcome screen and Settings; the native command chooses folders. */
export function CloudSetup({ welcome = false, onRestored, onError }: { welcome?: boolean; onRestored: (path: string) => void; onError: (text: string) => void }) {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [settings, setSettings] = useState<CloudSettings>(emptySettings);
  const [preset, setPreset] = useState("Other");
  const [accessKey, setAccessKey] = useState("");
  const [secret, setSecret] = useState("");
  const [code, setCode] = useState("");
  const [recovery, setRecovery] = useState(false);
  const [deviceName, setDeviceName] = useState("My new Mac");
  const [progress, setProgress] = useState<StorageProgress | null>(null);
  useEffect(() => {
    if (!busy) return;
    const stop = events.storageProgress(setProgress);
    return () => { void stop.then((off) => off()); };
  }, [busy]);
  const update = (patch: Partial<CloudSettings>) => setSettings((s) => ({ ...s, ...patch }));
  const close = () => { if (!busy) { setOpen(false); setCode(""); setAccessKey(""); setSecret(""); setProgress(null); } };
  const valid = !!code.trim() && !!deviceName.trim() && /^[a-f\d]{32}$/i.test(settings.drive_id ?? "") && (settings.provider === "stand-in" || (!!settings.endpoint && !!settings.region && !!settings.bucket && !!accessKey && !!secret));
  const restore = async () => {
    setBusy(true); setProgress(null);
    try {
      const path = await api.setupCloud({ settings, ...(settings.provider === "s3" ? { credentials: { access_key: accessKey, secret } } : {}) }, code, recovery, deviceName, welcome);
      if (path) { setCode(""); setAccessKey(""); setSecret(""); setOpen(false); onRestored(path); }
    } catch (e) { onError(errorText(e)); }
    finally { setBusy(false); setProgress(null); }
  };
  return <>
    <Button size="sm" onClick={() => setOpen(true)}>Set up this Mac from the cloud…</Button>
    <Dialog open={open} onClose={close} title="Set up this Mac from the cloud" footer={<><Button disabled={busy} onClick={close}>Cancel</Button><Button variant="blue" busy={busy} disabled={!valid} onClick={() => void restore()}>Set up this Mac</Button></>}>
      <div className="space-y-3 text-left text-[13px] text-ink-2">
        <p>Your folders, text, previews, chats and settings arrive first. Originals download when you open them.</p>
        <Field label="Cloud storage"><select className="h-10 w-full rounded-lg border border-line bg-panel px-3" value={settings.provider} disabled={busy} onChange={(e) => update({ provider: e.target.value as CloudSettings["provider"] })}><option value="stand-in">Savant Cloud (preview)</option><option value="s3">Your own bucket</option></select></Field>
        {settings.provider === "stand-in" ? <p className="text-ink-3">The preview uses a folder on this computer. Copy the preview bucket from the other Mac first; you will choose that folder. Live sync between Macs needs a shared bucket.</p> : <>
          <Field label="Service"><select className="h-10 w-full rounded-lg border border-line bg-panel px-3" value={preset} disabled={busy} onChange={(e) => { const p = presets.find((p) => p.name === e.target.value)!; setPreset(p.name); update({ endpoint: p.endpoint, region: p.region }); }}>{presets.map((p) => <option key={p.name}>{p.name}</option>)}</select></Field>
          <p className="text-ink-3">{presets.find((p) => p.name === preset)?.hint}</p>
          <div className="grid grid-cols-2 gap-3">
            <Field label="Endpoint"><TextInput disabled={busy} value={settings.endpoint} placeholder="https://…" onChange={(e) => update({ endpoint: e.target.value })} /></Field>
            <Field label="Region"><TextInput disabled={busy} value={settings.region} onChange={(e) => update({ region: e.target.value })} /></Field>
            <Field label="Bucket"><TextInput disabled={busy} value={settings.bucket} onChange={(e) => update({ bucket: e.target.value })} /></Field>
            <Field label="Bucket address"><select className="h-10 w-full rounded-lg border border-line bg-panel px-3" value={settings.addressing} disabled={busy} onChange={(e) => update({ addressing: e.target.value as CloudSettings["addressing"] })}><option value="path">Bucket in the path</option><option value="virtual-host">Bucket in the host name</option></select></Field>
            <Field label="Access key"><TextInput disabled={busy} type="password" autoComplete="off" value={accessKey} onChange={(e) => setAccessKey(e.target.value)} /></Field>
            <Field label="Secret"><TextInput disabled={busy} type="password" autoComplete="off" value={secret} onChange={(e) => setSecret(e.target.value)} /></Field>
          </div>
        </>}
        <Field label="Cloud drive id"><TextInput disabled={busy} value={settings.drive_id ?? ""} onChange={(e) => update({ drive_id: e.target.value.trim() })} /></Field>
        <Field label="Name for this Mac"><TextInput disabled={busy} value={deviceName} onChange={(e) => setDeviceName(e.target.value)} /></Field>
        <Field label="Unlock with"><select className="h-10 w-full rounded-lg border border-line bg-panel px-3" disabled={busy} value={recovery ? "recovery" : "pairing"} onChange={(e) => { setRecovery(e.target.value === "recovery"); setCode(""); }}><option value="pairing">Pairing code from the other Mac</option><option value="recovery">Recovery key</option></select></Field>
        <Field label={recovery ? "Recovery key" : "Pairing code (32 hex characters)"}><TextInput disabled={busy} type="password" autoComplete="off" value={code} onChange={(e) => setCode(e.target.value)} /></Field>
        {!recovery && <p className="text-ink-3">On the other Mac, open Settings → Where your drive lives → Add another device. The code works once, for 15 minutes.</p>}
        {progress && <div role="status"><progress className="h-2 w-full accent-data" aria-label="Setup progress" max={Math.max(1, progress.bytes_total)} value={progress.bytes_done} />{progress.files_done} of {progress.files_total} files · {Math.round(progress.bytes_done / 1024)} of {Math.round(progress.bytes_total / 1024)} KB</div>}
      </div>
    </Dialog>
  </>;
}
