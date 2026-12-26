import { chatFindPerson } from "@/lib/api";
import type { Ctx } from "@/components/page";
import { useEffect, useRef, useState } from "react";
import { X } from "lucide-react";
import { Button, Spinner } from "@/components/ui/kit";
import { PeopleResults } from "@/components/people-results";
import { errorText } from "@/lib/api";
import { faceChoice, faceProgressText, peopleApi, scopedMatches, type Face, type FaceProgress, type PersonResult, type PhotoAttachment } from "@/lib/people-api";

type SearchState =
  | { phase: "attached" | "consent" | "preparing" | "detecting" | "searching" }
  | { phase: "choosing"; faces: Face[] }
  | { phase: "results"; face: Face; result: PersonResult }
  | { phase: "error"; message: string };

/** Attachment search stays local. It does not invent an assistant message or send
 * the photo to the chat model (chat_send has no attachment field).
 */
export function ChatAttach({ ctx, chatId, parentId, onRecorded, photo, request, vaults, includeArchive, disabled, onRemove, onOpen, onError }: {
  ctx: Ctx;
  /** The open conversation (none for a new one) and its newest message: the search is saved there. */
  chatId: string | null; parentId: string | null; onRecorded: (chatId: string) => void;
  photo: PhotoAttachment; request: number; vaults: string[]; includeArchive: boolean; disabled: boolean;
  onRemove: () => void; onOpen: (path: string) => void; onError: (error: string) => void;
}) {
  const [state, setState] = useState<SearchState>({ phase: "attached" });
  const [dimensions, setDimensions] = useState({ width: 1, height: 1 });
  const [progress, setProgress] = useState<FaceProgress | null>(null);
  const progressError = useRef<string | null>(null);
  useEffect(() => {
    let current = true;
    const off = peopleApi.progress((next) => {
      if (!current) return;
      setProgress(next);
      if (next.phase === "error") progressError.current = next.error || "Face search could not finish.";
    });
    void off.catch(() => {}); // status polling below also detects an unavailable engine
    return () => { current = false; void off.then((stop) => stop(), () => {}); };
  }, []);
  const sequence = useRef(0);
  const active = useRef(false);
  const scopeKey = JSON.stringify(vaults);
  useEffect(() => {
    sequence.current++; active.current = false; setState({ phase: "attached" });
    return () => { sequence.current++; active.current = false; };
  }, [photo, scopeKey, includeArchive]);
  const find = async (faces: Face[], selected: number, generation: number) => {
    setState({ phase: "searching" });
    // Saved into the conversation, so it's in the history and follow-ups can use it; the results then
    // show in the chat itself.
    try {
      const reply = await chatFindPerson({
        chatId: chatId ?? undefined, parentId: parentId ?? undefined, image: photo.image, face: faces[selected].face, vaults, includeArchive,
      });
      if (generation !== sequence.current) return;
      if (reply.chatId) { onRecorded(reply.chatId); return; }
    } catch {
      // Not saved: show the results here instead.
    }
    if (generation !== sequence.current) return;
    const result = await peopleApi.find(photo.image, faces[selected].face);
    if (generation !== sequence.current) return;
    const matches = await scopedMatches(result.matches, vaults, includeArchive);
    if (generation === sequence.current) setState({ phase: "results", face: faces[selected], result: { ...result, matches } });
  };
  const search = async (enable = false, choice?: { faces: Face[]; index: number }) => {
    if (active.current || disabled || !vaults.length) return;
    active.current = true;
    const generation = ++sequence.current;
    setState({ phase: "detecting" });
    progressError.current = null;
    try {
      if (enable) await peopleApi.setOn(true);
      if (generation !== sequence.current) return;
      let status = await peopleApi.status();
      if (generation !== sequence.current) return;
      if (!status.on) { setState({ phase: "consent" }); return; }
      if (!status.model_ready) {
        setState({ phase: "preparing" });
        if (!enable) await peopleApi.setOn(true);
        const deadline = Date.now() + 10 * 60 * 1000;
        while (!status.model_ready) {
          if (generation !== sequence.current) return;
          if (progressError.current) throw new Error(progressError.current);
          if (Date.now() > deadline) throw new Error("Face models are still downloading. Check Settings → People, then try again.");
          await new Promise((resolve) => window.setTimeout(resolve, 1000));
          if (generation !== sequence.current) return;
          status = await peopleApi.status();
          if (generation !== sequence.current) return;
          if (!status.on) { setState({ phase: "consent" }); return; }
        }
      }
      if (generation !== sequence.current) return;
      setState({ phase: "detecting" });
      const faces = choice?.faces ?? await peopleApi.detect(photo.image);
      if (generation !== sequence.current) return;
      if (!faces.length) throw new Error("No faces found. Try a clearer photo with the person's face visible.");
      const selected = faceChoice(faces, choice?.index);
      if (selected === undefined) setState({ phase: "choosing", faces });
      else await find(faces, selected, generation);
    } catch (e) { if (generation === sequence.current) setState({ phase: "error", message: errorText(e) }); }
    finally { if (generation === sequence.current) active.current = false; }
  };
  useEffect(() => { if (request > 0) void search(); }, [request]);
  const busy = state.phase === "preparing" || state.phase === "detecting" || state.phase === "searching";
  return <div className="mb-3 max-h-[55vh] overflow-y-auto rounded-xl border border-line bg-panel p-3" aria-label="Attached photo">
    <div className="flex items-center gap-3">
      <img src={photo.url} alt="Attached photo" onLoad={(event) => setDimensions({ width: event.currentTarget.naturalWidth, height: event.currentTarget.naturalHeight })} className="size-16 rounded-lg object-cover" />
      <div className="min-w-0 flex-1"><p className="truncate text-[13px] font-medium">{photo.name}</p><p className="mt-1 text-[12px] text-ink-3">Sent with your message to find this person on this Mac. The AI gets its name, never the picture.</p></div>
      <button type="button" onClick={onRemove} aria-label="Remove attached photo" className="rounded p-1 text-ink-3 hover:bg-fill"><X className="size-4" /></button>
    </div>
    {state.phase === "attached" && <Button size="sm" className="mt-3" disabled={disabled || !vaults.length} onClick={() => void search()}>Find this person</Button>}
    {busy && <p role="status" className="mt-3 flex items-center gap-2 text-[13px] text-ink-3"><Spinner />{state.phase === "preparing" ? (progress ? faceProgressText(progress) : "Downloading face models…") : state.phase === "detecting" ? "Looking for faces…" : "Finding matching photos…"}</p>}
    {state.phase === "consent" && <div className="mt-3 text-[13px] text-ink-2"><p>Turn on face search? Savant downloads the face models and stores face measurements and names in your drive, on this Mac or encrypted in your cloud storage. Photos are searched on this Mac. You can delete all face data in Settings → People.</p><div className="mt-3 flex gap-2"><Button size="sm" variant="blue" disabled={disabled} onClick={() => void search(true)}>Turn on and find</Button><Button size="sm" onClick={onRemove}>Not now</Button></div></div>}
    {state.phase === "choosing" && <div className="mt-3"><p className="text-[14px] font-medium">Which person?</p><p className="mt-1 text-[12px] text-ink-3">Choose one face to search for.</p><div className="mt-3 flex flex-wrap gap-3">{state.faces.map((face, index) => {
      const [x, y, width, height] = face.bbox;
      return <button key={face.id} type="button" disabled={disabled} onClick={() => void search(false, { faces: state.faces, index })} aria-label={`Find person ${index + 1}`} className="overflow-hidden rounded-lg border border-line-strong p-1 hover:border-data focus-visible:outline-data">
        <svg viewBox={`${x} ${y} ${width} ${height}`} role="img" aria-label={`Face ${index + 1}`} className="size-20 rounded"><image href={photo.url} width={dimensions.width} height={dimensions.height} /></svg>
        <span className="block py-1 text-[12px]">Person {index + 1}</span>
      </button>;
    })}</div></div>}
    {state.phase === "error" && <div role="alert" className="mt-3 text-[13px] text-deny"><p>{state.message}</p><Button className="mt-2" size="sm" disabled={disabled} onClick={() => void search()}>Try again</Button></div>}
    {state.phase === "results" && <>{includeArchive && <p className="mt-3 text-[12px] text-ink-3">Photo attachment searches currently check active photos only. To include archived photos, ask for a person by name.</p>}<PeopleResults ctx={ctx} result={state.result} chosenFace={state.face.id} onOpen={onOpen} onError={onError} /><Button size="sm" disabled={disabled} onClick={() => void search()}>Search again</Button></>}
  </div>;
}
