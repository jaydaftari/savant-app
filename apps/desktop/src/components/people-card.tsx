import { useEffect, useState } from "react";
import { Users } from "lucide-react";
import { type Ctx } from "@/components/page";
import { Button, Dialog, Field, Spinner, Switch, TextInput } from "@/components/ui/kit";
import { errorText } from "@/lib/api";
import { faceProgressText, peopleApi, type FaceProgress, type FaceStatus, type Person } from "@/lib/people-api";

export function PeopleCard({ ctx }: { ctx: Ctx }) {
  const [status, setStatus] = useState<FaceStatus | null>(null);
  const [people, setPeople] = useState<Person[]>([]);
  const [progress, setProgress] = useState<FaceProgress | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  const [action, setAction] = useState<{ kind: "delete" | "rename" | "forget"; name?: string } | null>(null);
  const [name, setName] = useState("");
  useEffect(() => {
    let current = true;
    void Promise.all([peopleApi.status(), peopleApi.list()]).then(([next, names]) => {
      if (current) { setStatus(next); setPeople(names); setError(""); }
    }).catch((e) => { if (current) setError(errorText(e)); });
    const off = peopleApi.progress((next) => {
      if (!current) return;
      setProgress(next);
      if (next.error) setError(next.error);
      if (["done", "stopped"].includes(next.phase)) setRevision((value) => value + 1);
      // Re-read the count and readiness once the models are here, and after an error (keeping it shown).
      else if (next.phase === "error" || (next.phase === "index" && next.completed === 1)) peopleApi.status().then((s) => { if (current) setStatus(s); }, () => {});
    });
    void off.catch((e) => { if (current) setError(errorText(e)); });
    return () => { current = false; void off.then((stop) => stop(), () => {}); };
  }, [ctx.version, revision]);
  const run = async (work: () => Promise<void>) => {
    if (busy) return;
    setBusy(true); setError("");
    try { await work(); setAction(null); setProgress(null); setRevision((value) => value + 1); }
    catch (e) { setError(errorText(e)); }
    finally { setBusy(false); }
  };
  return <section className="rounded-xl border border-line bg-panel p-5 shadow-raise" aria-label="People">
    <div className="mb-2 flex items-center gap-2.5"><Users className="size-[18px] text-ink-3" /><h2 className="text-[15.5px] font-semibold">People</h2></div>
    <p className="text-[14px] leading-relaxed text-ink-2">Find people in your photos, on this Mac. Savant stores face measurements and the names you choose in your drive, on this Mac or encrypted in your cloud storage. You can delete them at any time. Your photos stay unchanged.</p>
    <div className="mt-4 flex items-center justify-between gap-4">
      <div><p className="text-[14px] font-medium">Find people in photos</p><p className="mt-1 text-[12px] text-ink-3">Turning this off stops indexing; stored face data stays until you delete it.</p></div>
      <Switch label="Find people in photos" on={status?.on ?? false} disabled={!status || busy} onChange={(on) => void run(() => peopleApi.setOn(on))} />
    </div>
    {!status && !error && <Spinner className="mt-3" />}
    {status && <p role="status" className="mt-3 text-[13px] text-ink-3">{status.indexed_count.toLocaleString()} photos indexed{status.on && !status.model_ready ? " · Getting face search ready…" : ""}</p>}
    {progress && progress.phase !== "error" && <div role="status" className="mt-2 text-[13px] text-ink-2"><p>{faceProgressText(progress)}</p>{(progress.total ?? 0) > 0 && <progress aria-label="Indexing photos" value={progress.completed} max={progress.total} className="mt-2 w-full accent-data" />}</div>}
    {error && <div role="alert" className="mt-3 text-[13px] text-deny">{error} <Button size="sm" variant="ghost" disabled={busy} onClick={() => setRevision((value) => value + 1)}>Try again</Button></div>}
    {status && <>
      <h3 className="mt-5 text-[14px] font-medium">Named people</h3>
      {!people.length && <p className="mt-1 text-[13px] text-ink-3">No names yet. Attach a photo in Ask, find the person, then give them a name.</p>}
      <ul className="mt-2 divide-y divide-line">{people.map((person) => <li key={person.name} className="flex items-center gap-2 py-2">
        <span className="min-w-0 flex-1 break-words text-[14px]">{person.name}</span>
        <Button size="sm" disabled={busy} onClick={() => { setAction({ kind: "rename", name: person.name }); setName(person.name); }}>Rename</Button>
        <Button size="sm" disabled={busy} variant="ghost" onClick={() => setAction({ kind: "forget", name: person.name })}>Forget</Button>
      </li>)}</ul>
      <Button size="sm" variant="danger" className="mt-4" disabled={busy} onClick={() => setAction({ kind: "delete" })}>Delete all face data</Button>
    </>}
    <Dialog open={!!action} onClose={() => { if (!busy) setAction(null); }} title={action?.kind === "delete" ? "Delete all face data?" : action?.kind === "forget" ? `Forget ${action.name}?` : "Rename person"} footer={<>
      <Button disabled={busy} onClick={() => setAction(null)}>Cancel</Button>
      <Button busy={busy} variant={action?.kind === "rename" ? "primary" : "danger"} disabled={action?.kind === "rename" && !name.trim()} onClick={() => void run(async () => {
        if (action?.kind === "delete") { await peopleApi.deleteAll(); }
        else if (action?.kind === "forget") await peopleApi.forget(action.name!);
        else if (action?.kind === "rename") await peopleApi.rename(action.name!, name.trim());
      })}>{action?.kind === "delete" ? "Delete all face data" : action?.kind === "forget" ? "Forget" : "Save name"}</Button>
    </>}>
      {action?.kind === "rename" ? <Field label="Name"><TextInput autoFocus maxLength={80} value={name} disabled={busy} onChange={(event) => setName(event.target.value)} /></Field> : <p className="text-[14px] text-ink-2">{action?.kind === "delete" ? "This turns off face search and deletes all stored face measurements and names. Your original photos are kept." : "This removes the saved name and its reference faces from the people list. Your photos are kept."}</p>}
      {error && <p role="alert" className="mt-3 text-[13px] text-deny">{error}</p>}
    </Dialog>
  </section>;
}
