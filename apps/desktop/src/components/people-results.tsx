import { SaveToDriveButton } from "@/components/album-save-button";
import type { Ctx } from "@/components/page";
import { useEffect, useState } from "react";
import { Check, ExternalLink, FolderSearch, Image, X } from "lucide-react";
import { Button, Dialog, Field, TextInput } from "@/components/ui/kit";
import { api, errorText } from "@/lib/api";
import { acceptedMatches, base64, peopleApi, referenceFaces, type Confirmations, type FaceId, type PersonMatch, type PersonResult } from "@/lib/people-api";

function Photo({ match, onOpen, onError }: { match: PersonMatch; onOpen: (path: string) => void; onError: (error: string) => void }) {
  const [url, setUrl] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let current = true;
    let objectUrl: string | undefined;
    setUrl(null); setFailed(false);
    void (async () => {
      const preview = await peopleApi.preview(match.path).catch(() => null);
      if (!current) return;
      if (preview) { setUrl(`data:image/jpeg;base64,${base64(new Uint8Array(preview))}`); return; }
      const original = await api.previewBytes(match.path);
      if (!current) return;
      objectUrl = URL.createObjectURL(new Blob([original]));
      setUrl(objectUrl);
    })().catch(() => { if (current) setFailed(true); });
    return () => { current = false; if (objectUrl) URL.revokeObjectURL(objectUrl); };
  }, [match.path]);
  const filename = match.path.split("/").at(-1)!;
  return <>
    <button type="button" onClick={() => onOpen(match.path)} className="block w-full overflow-hidden rounded-lg border border-line bg-fill text-left" aria-label={`Preview ${filename}`}>
      <div className="flex aspect-square items-center justify-center">{url && !failed ? <img src={url} alt={filename} loading="lazy" onError={() => setFailed(true)} className="size-full object-cover" /> : <Image className="size-7 text-ink-3" />}</div>
      <p className="truncate px-2 py-1.5 text-[12px] text-ink-2" title={filename}>{failed ? "Preview unavailable" : filename}</p>
    </button>
    {/* The photo's own actions, so the answer never repeats it as a separate file card. */}
    <div className="mt-2 flex flex-wrap gap-1.5">
      <Button size="sm" onClick={() => void api.openOriginal(match.path).catch((e) => onError(errorText(e)))}><ExternalLink />Open</Button>
      <Button size="sm" onClick={() => void api.reveal(match.path).catch((e) => onError(errorText(e)))}><FolderSearch />Show in Finder</Button>
    </div>
  </>;
}

export function PeopleResults({ ctx, result, chosenFace, onOpen, onError }: {
  ctx: Ctx; result: PersonResult; chosenFace?: FaceId; onOpen: (path: string) => void; onError: (error: string) => void;
}) {
  const [decisions, setDecisions] = useState<Confirmations>({});
  const [cloud, setCloud] = useState(false);
  const [naming, setNaming] = useState(false);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [limit, setLimit] = useState(24);
  useEffect(() => { let current = true; void api.storageStatus().then((status) => { if (current) setCloud(status.location === "cloud"); }).catch(() => {}); return () => { current = false; }; }, []);
  const matches = acceptedMatches(result.matches, decisions);
  const borderline = result.matches.filter((match) => match.classification === "borderline");
  const references = referenceFaces(chosenFace, result.matches, decisions);
  const work = async (action: () => Promise<void>) => {
    if (busy) return;
    setBusy(true); setNotice("");
    try { await action(); } catch (e) { onError(errorText(e)); } finally { setBusy(false); }
  };
  return <section aria-label="People search results" className="my-4 rounded-xl border border-line bg-panel p-4">
    <h3 className="text-[15px] font-semibold">{matches.length.toLocaleString()} {matches.length === 1 ? "photo" : "photos"}</h3>
    {!matches.length && <p className="mt-2 text-[13px] text-ink-3">No matching photos yet. Photos may still be indexing; try again when indexing finishes.</p>}
    <div className="mt-3 grid grid-cols-2 gap-3 sm:grid-cols-3">{matches.slice(0, limit).map((match) => <div key={match.path}><Photo match={match} onOpen={onOpen} onError={onError} />{match.classification === "match" && <label className="mt-2 flex items-center gap-2 text-[12px] text-ink-2"><input type="checkbox" className="accent-data" disabled={busy} checked={decisions[match.path] === true} onChange={(event) => setDecisions((current) => ({ ...current, [match.path]: event.target.checked }))} />Use face for naming</label>}</div>)}</div>
    {matches.length > limit && <Button size="sm" className="mt-3" onClick={() => setLimit((count) => count + 24)}>Show more photos</Button>}
    {borderline.length > 0 && <details className="mt-5">
      <summary className="cursor-pointer text-[13px] text-ink-2 hover:text-ink">{borderline.length} possible {borderline.length === 1 ? "match" : "matches"} to check</summary>
      <p className="mt-2 text-[12px] text-ink-3">These faces look somewhat alike but may be someone else. Answer Yes for the ones that are this person; only those are included.</p>
      <div className="mt-3 grid grid-cols-2 gap-3 sm:grid-cols-3">{borderline.slice(0, limit).map((match) => <div key={match.path}>
        <Photo match={match} onOpen={onOpen} onError={onError} />
        <div className="mt-2 flex items-center justify-center gap-2">
          <Button size="sm" disabled={busy} variant={decisions[match.path] === true ? "blue" : "secondary"} aria-label={`Confirm ${match.path.split("/").at(-1)}`} aria-pressed={decisions[match.path] === true} onClick={() => setDecisions((current) => ({ ...current, [match.path]: true }))}><Check />Yes</Button>
          <Button size="sm" disabled={busy} variant={decisions[match.path] === false ? "danger" : "secondary"} aria-label={`Reject ${match.path.split("/").at(-1)}`} aria-pressed={decisions[match.path] === false} onClick={() => setDecisions((current) => ({ ...current, [match.path]: false }))}><X />No</Button>
        </div>
      </div>)}</div>
      {borderline.length > limit && <Button size="sm" className="mt-3" onClick={() => setLimit((count) => count + 24)}>Review more photos</Button>}
    </details>}
    <div className="mt-4 flex flex-wrap gap-2">
      <Button size="sm" disabled={busy || !references.length} title={!references.length ? "Confirm a face in your drive to use for naming." : undefined} onClick={() => setNaming(true)}>Name this person…</Button>
      {/* An album: a saved list of these photos, no copies (T15). */}
      <SaveToDriveButton ctx={ctx} name={name.trim() || "People"} paths={matches.map((match) => match.path)} />
      {cloud && <Button size="sm" busy={busy} disabled={!matches.length} onClick={() => void work(async () => {
        let downloaded = 0;
        const failures: string[] = [];
        for (const match of matches) {
          setNotice(`Downloading originals · ${downloaded + failures.length} of ${matches.length}`);
          try { await peopleApi.download(match.path); downloaded++; }
          catch { failures.push(match.path); }
        }
        setNotice(`${downloaded} originals downloaded to this Mac.${failures.length ? ` ${failures.length} could not be downloaded. Try again.` : ""}`);
      })}>Download originals</Button>}
    </div>
    {references.length > 100 && <p role="alert" className="mt-2 text-[12px] text-deny">Choose up to 100 faces for naming.</p>}
    <p className="mt-2 text-[12px] text-ink-3">Saving albums is coming in the next update.{cloud ? " Download originals keeps a copy in your drive on this Mac." : ""}</p>
    {notice && <p role="status" className="mt-2 text-[13px] text-ink-2">{notice}</p>}
    <Dialog open={naming} onClose={() => { if (!busy) setNaming(false); }} title="Name this person" footer={<>
      <Button disabled={busy} onClick={() => setNaming(false)}>Cancel</Button>
      <Button variant="primary" busy={busy} disabled={!name.trim() || references.length > 100} onClick={() => void work(async () => { await peopleApi.name(name.trim(), references); setNaming(false); setNotice(`Saved as ${name.trim()}. Ask for “photos of ${name.trim()}” next time.`); })}>Save name</Button>
    </>}><Field label="Name" hint="Confirmed faces in your drive will be used to find this person."><TextInput autoFocus maxLength={80} value={name} disabled={busy} onChange={(event) => setName(event.target.value)} placeholder="Maya" /></Field></Dialog>
  </section>;
}
