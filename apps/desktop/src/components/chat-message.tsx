import type { Ctx } from "@/components/page";
import { useEffect, useState } from "react";
import { ChevronDown, ChevronLeft, ChevronRight, Copy, Paperclip, Pencil, RotateCcw } from "lucide-react";
import { progressLine as legacyProgressLine, stepDetail, savedSteps, originalSources } from "@/components/chat-extras";
import { PeopleResults } from "@/components/people-results";
import { parsePersonResult } from "@/lib/people-api";
import { ChatOriginalCard } from "@/components/chat-original-card";
import { ChatMarkdown } from "@/components/chat-markdown";
import { SourcesButton } from "@/components/sources-button";
import { Button, Spinner } from "@/components/ui/kit";
import { api, errorText, modelName } from "@/lib/api";
import { messageText, type Message, type PendingReply, type ToolStep } from "@/lib/chat-api";
import { serviceNameForPath } from "@/lib/display";
import { cn } from "@/lib/cn";

/** Live events carry their search path; old saved steps can still use their original labels. */
export function searchProgressLine(steps: ToolStep[], writing: boolean): string {
  if (writing) return "Writing the answer…";
  const places = [...new Set(steps.flatMap((step) => {
    const place = serviceNameForPath(step.path);
    return place ? [place] : [];
  }))];
  if (!places.length) return legacyProgressLine(steps, false);
  const names = places.length === 1 ? places[0] : `${places.slice(0, -1).join(", ")} and ${places.at(-1)}`;
  return `Searching ${names}…`;
}

export function toolSummary(steps: ToolStep[]): string {
  const reads = steps.filter((step) => ["cat", "read", "read_file", "get_original"].includes(step.name));
  const other = steps.filter((step) => !reads.includes(step));
  return [
    other[0]?.label || (other.length ? "Searched your drive" : ""),
    other.length > 1 ? `${other.length - 1} more steps` : "",
    reads.length ? `Read ${reads.length} ${reads.length === 1 ? "file" : "files"}` : "",
  ]
    .filter(Boolean)
    .join(" · ");
}

export function ChatMessage({
  ctx,
  message,
  question = "",
  siblings,
  pending,
  more = [],
  active,
  disabled,
  canRun = true,
  onOpen,
  onError,
  onEdit,
  onRegenerate,
  onShow,
  onApprove,
  details = false,
}: {
  /** Answer details (feature toggle): when a question was sent, how long an answer took and its tokens. */
  details?: boolean;
  message: Message;
  question?: string;
  siblings: Message[];
  pending?: PendingReply;
  more?: string[];
  active: string | null;
  disabled: boolean;
  canRun?: boolean;
  onOpen: (path: string) => void;
  ctx: Ctx;
  onError: (error: string) => void;
  onEdit: (text: string) => Promise<boolean>;
  onRegenerate: () => void;
  onShow: (id: string) => void;
  onApprove: (requestId: string, allow: boolean) => Promise<void>;
}) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  const [saving, setSaving] = useState(false);
  const [showSteps, setShowSteps] = useState(false);
  const [approving, setApproving] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const text = messageText(message);
  const working = pending?.status === "working";
  useEffect(() => {
    if (!editing) return;
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !saving) setEditing(false);
    };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [editing, saving]);
  const copy = () =>
    void api
      .copyText(text)
      .then(() => setCopied(true))
      .catch((error) => onError(errorText(error)));
  const index = siblings.findIndex((sibling) => sibling.id === message.id);
  const versions = siblings.length > 1 && index >= 0 && (
    <span className="inline-flex items-center gap-1 text-[12px] text-ink-3" aria-label="Message versions">
      <button
        type="button"
        aria-label="Previous version"
        disabled={disabled || index === 0}
        onClick={() => onShow(siblings[index - 1].id)}
        className="rounded p-1 hover:bg-fill-strong disabled:opacity-30"
      >
        <ChevronLeft className="size-3.5" />
      </button>
      <span>
        {index + 1}/{siblings.length}
      </span>
      <button
        type="button"
        aria-label="Next version"
        disabled={disabled || index === siblings.length - 1}
        onClick={() => onShow(siblings[index + 1].id)}
        className="rounded p-1 hover:bg-fill-strong disabled:opacity-30"
      >
        <ChevronRight className="size-3.5" />
      </button>
    </span>
  );
  if (message.role === "user")
    return (
      <article aria-label="Your message" className="group mb-6 flex flex-col items-end">
        {editing ? (
          <form
            className="w-full rounded-xl border border-line-strong bg-panel p-3"
            onSubmit={async (event) => {
              event.preventDefault();
              if (!draft.trim() || saving || disabled || !canRun) return;
              setSaving(true);
              try {
                if (await onEdit(draft.trim())) setEditing(false);
              } finally {
                setSaving(false);
              }
            }}
          >
            <textarea
              autoFocus
              aria-label="Edit message"
              value={draft}
              disabled={saving}
              onChange={(event) => setDraft(event.target.value)}
              rows={4}
              className="w-full resize-y bg-transparent text-[15px] outline-none"
            />
            <div className="mt-2 flex justify-end gap-2">
              <Button size="sm" disabled={saving} onClick={() => setEditing(false)}>
                Cancel
              </Button>
              <Button type="submit" size="sm" variant="primary" busy={saving} disabled={disabled || !canRun || !draft.trim()}>
                Send
              </Button>
            </div>
          </form>
        ) : (
          <>
            {attachedPhoto(text) && (
              <p className="mb-1 flex max-w-[85%] items-center gap-1.5 rounded-lg border border-line bg-panel px-2.5 py-1 text-[12.5px] text-ink-2">
                <Paperclip className="size-3.5 shrink-0 text-ink-3" />
                <span className="truncate">{attachedPhoto(text)!.name}</span>
              </p>
            )}
            <div className="selectable max-w-[85%] whitespace-pre-wrap break-words rounded-2xl rounded-br-md bg-fill-strong px-4 py-2.5 text-[15px] text-ink">
              {attachedPhoto(text)?.rest ?? text}
            </div>
            <div className="mt-1 flex items-center gap-2">
              {details && message.at && <span className="text-[12px] text-ink-3 tabular-nums" title={new Date(message.at).toLocaleString()}>{sentAt(message.at)}</span>}
              {versions}
              <div className="flex items-center gap-2 text-[12px] text-ink-3 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100">
                <button type="button" onClick={copy} className="flex items-center gap-1 rounded p-1 hover:text-ink">
                  <Copy className="size-3.5" />
                  {copied ? "Copied" : "Copy"}
                </button>
                <button
                  type="button"
                  disabled={disabled || !canRun}
                  onClick={() => {
                    setDraft(text);
                    setEditing(true);
                  }}
                  className="flex items-center gap-1 rounded p-1 hover:text-ink disabled:opacity-40"
                >
                  <Pencil className="size-3.5" />
                  Edit
                </button>
              </div>
            </div>
          </>
        )}
      </article>
    );

  const steps = working ? pending.steps : savedSteps(message);
  const sources = [...new Set(message.sources ?? [])];
  const people = message.parts.flatMap((part) => {
    if (part.type !== "tool" || part.name !== "find_person" || part.error) return [];
    const result = parsePersonResult(part.output);
    return result ? [{ id: part.id, result }] : [];
  });
  // A photo already shown in the people results isn't shown again as a file card.
  const inPeople = new Set(people.flatMap(({ result }) => result.matches.map((match) => match.path)));
  const failure = pending?.error || (message.failed ? message.note || "The answer could not be completed." : "");
  return (
    <article aria-label="AI answer" aria-busy={working} className="mb-8 min-w-0">
      {working && <p role="status" className="mb-3 flex items-center gap-2 text-[14px] text-ink-3"><Spinner />{searchProgressLine(steps, !!text)}</p>}
      {steps.length > 0 && (
        <div className="mb-3 text-[12.5px] text-ink-3">
          <button
            type="button"
            aria-expanded={showSteps}
            onClick={() => setShowSteps(!showSteps)}
            className="flex max-w-full items-center gap-1 text-left hover:text-ink-2"
          >
            How it found this · {toolSummary(steps)}{" "}
            <ChevronDown className={cn("size-3.5 shrink-0", showSteps && "rotate-180")} />
          </button>
          {showSteps && (
            <div><ol className="mt-2 list-decimal space-y-1 pl-5">
              {steps.map((step) => (
                <li key={step.id}>{stepDetail(step)}</li>
              ))}
            </ol><p className="mt-2">{working ? "Only what it reads is sent to the model, not your whole drive." : <>Sent only what it read to {message.model_name || (message.model ? modelName(message.model) : "the model")}, not your whole drive.</>}</p></div>
          )}
        </div>
      )}
      <ChatMarkdown text={text} onOpen={onOpen} onError={onError} />
      {!working && people.map(({ id, result }) => <PeopleResults key={id} ctx={ctx} result={result} onOpen={onOpen} onError={onError} />)}
      {pending?.approvals.map((request) => (
        <div key={request.id} className="my-3 rounded-xl border border-line-strong bg-void p-4">
          <p className="text-[14px] font-medium text-ink">{request.label}</p>
          <p className="selectable mt-1 whitespace-pre-wrap break-words text-[13px] text-ink-2">{request.detail}</p>
          {request.decision !== undefined ? (
            <p className="mt-2 text-[13px] text-ink-3">{request.decision ? "Allowed" : "Not allowed"}</p>
          ) : working ? (
            <div className="mt-3 flex gap-2">
              {[true, false].map((allow) => (
                <Button
                  key={String(allow)}
                  size="sm"
                  variant={allow ? "primary" : "secondary"}
                  disabled={approving !== null}
                  onClick={async () => {
                    if (approving) return;
                    setApproving(request.id);
                    try {
                      await onApprove(request.id, allow);
                    } catch (error) {
                      onError(errorText(error));
                    } finally {
                      setApproving(null);
                    }
                  }}
                >
                  {allow ? "Allow" : "Don't allow"}
                </Button>
              ))}
            </div>
          ) : (
            <p className="mt-2 text-[13px] text-ink-3">No longer waiting for approval.</p>
          )}
        </div>
      ))}
      {failure && (
        <div role="alert" className="my-3 rounded-lg border border-deny/20 bg-deny/5 p-3 text-[14px] text-ink-2">
          <p>{failure}</p>
          <Button size="sm" className="mt-2" disabled={disabled || !canRun || !message.parent} onClick={onRegenerate}>
            Try again
          </Button>
        </div>
      )}
      {!working && (
        <>
          {message.note && !message.failed && <p role="status" className="mt-2 text-[13px] text-ink-3">{/^stopped\.?$/i.test(message.note) ? "Stopped. The partial answer has been kept." : message.note}</p>}
          {!message.failed && originalSources(question, sources).filter((path) => !inPeople.has(path)).map((path) => <ChatOriginalCard key={path} path={path} onOpen={onOpen} onError={onError} />)}
          <SourcesButton sources={sources} more={[...new Set(more)].filter((path) => !sources.includes(path))} active={active} onOpen={onOpen} />
          <div className="mt-3 flex flex-wrap items-center gap-x-3 gap-y-1 text-[12px] text-ink-3">
            <button type="button" onClick={copy} className="flex items-center gap-1 rounded py-1 hover:text-ink">
              <Copy className="size-3.5" />
              {copied ? "Copied" : "Copy"}
            </button>
            <button
              type="button"
              disabled={disabled || !canRun || !message.parent}
              onClick={onRegenerate}
              className="flex items-center gap-1 rounded py-1 hover:text-ink disabled:opacity-40"
            >
              <RotateCcw className="size-3.5" />
              Regenerate
            </button>
            {versions}
            {(message.model_name || message.model) && <span>{message.model_name || modelName(message.model!)}</span>}
            {message.provider === "chatgpt" && <span>Using your ChatGPT plan</span>}
            {message.provider === "claudecode" && <span>Using your Claude plan</span>}
            {details && answerDetails(message) && <span className="tabular-nums" title="Time from sending to the finished answer, and tokens sent to and written by the AI">{answerDetails(message)}</span>}
            {(message.failed || pending?.status === "error") && <span>failed</span>}
          </div>
        </>
      )}
    </article>
  );
}

/** A message sent with a photo ends with `[Attached photo: <name>]` and the text read from it (what the model sees): shown as a label. */
function attachedPhoto(text: string): { name: string; rest: string } | null {
  const found = /\n*\[Attached photo: ([^\]\n]+)\](?:\n<photo-text>[\s\S]*<\/photo-text>)?\s*$/.exec(text);
  return found ? { name: found[1], rest: text.slice(0, found.index) } : null;
}

/** When a question was sent: the time today, otherwise the date and time. */
function sentAt(at: string): string {
  const when = new Date(at);
  if (Number.isNaN(when.getTime())) return "";
  const time = when.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  return when.toDateString() === new Date().toDateString() ? `Sent ${time}` : `Sent ${when.toLocaleDateString([], { month: "short", day: "numeric" })}, ${time}`;
}

/** "4.2 s · 12,345 in · 678 out tokens", from what was saved with the answer. */
export function answerDetails(message: Pick<Message, "took_ms" | "tokens">): string {
  const took = message.took_ms === undefined ? null : message.took_ms < 60_000 ? `${(message.took_ms / 1000).toFixed(1)} s` : `${Math.floor(message.took_ms / 60_000)} min ${Math.round((message.took_ms % 60_000) / 1000)} s`;
  const tokens = message.tokens ? `${message.tokens.input.toLocaleString()} in · ${message.tokens.output.toLocaleString()} out tokens` : null;
  return [took, tokens].filter(Boolean).join(" · ");
}
