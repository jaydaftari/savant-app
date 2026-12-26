import { useEffect, useRef, useState } from "react";
import { AlertCircle, File, History, User } from "lucide-react";
import { ClientIcon } from "@/components/brand/model-icon";
import { Page, type Ctx } from "@/components/page";
import { Button, Dialog, Empty, Spinner } from "@/components/ui/kit";
import { api, errorText, type ActivityPage, type ActivityFilter, type FeedEvent } from "@/lib/api";
import { aiAppIcon, previewTarget } from "@/lib/display";

const filters: { value: ActivityFilter; label: string }[] = [
  { value: "all", label: "All" }, { value: "ai", label: "AI apps" }, { value: "you", label: "You" },
];
const empty: Record<ActivityFilter, string> = {
  all: "No activity yet.", ai: "No AI apps have used your drive yet.", you: "You haven't changed anything yet.",
};

function day(at: string) {
  const date = new Date(at);
  const today = new Date();
  const yesterday = new Date(today);
  yesterday.setDate(today.getDate() - 1);
  const key = date.toDateString();
  return { key, label: key === today.toDateString() ? "Today" : key === yesterday.toDateString() ? "Yesterday" : date.toLocaleDateString(undefined, { month: "long", day: "numeric", year: "numeric" }) };
}

/** Older MCP entries contain tool names; Ask and owner entries already use plain sentences. */
function description(event: FeedEvent) {
  const words: Record<string, string> = {
    grep: "Searched for", find: "Looked for files", cat: "Read", ls: "Opened folder",
    stat: "Checked file details", tally: "Counted", get_original: "Opened original",
    get_permissions: "Checked its access", add_note: "Added a note", add_file: "Added a file",
  };
  if (event.actor === "you" || !words[event.tool]) return event.detail;
  return event.detail.startsWith(event.tool) ? words[event.tool] + event.detail.slice(event.tool.length) : event.detail;
}

function failure(event: FeedEvent) {
  const error = event.error;
  if (!error) return null;
  if (error === "not allowed by the person") return "Not allowed by you";
  // A missing path and a hidden path intentionally have the same backend error. Never claim
  // that an absent file was definitely withheld, or that a hidden file definitely exists.
  if (error.startsWith("not found:")) return "Unavailable: missing or outside its permissions";
  if (/outside.*permissions|not allowed to|no longer has access|unknown AI app/i.test(error)) return "Withheld: outside its permissions";
  return `Couldn't finish: ${error}`;
}

export function ActivityView({ ctx }: { ctx: Ctx }) {
  const [filter, setFilter] = useState<ActivityFilter>("all");
  const [page, setPage] = useState<ActivityPage | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);
  const [revoke, setRevoke] = useState<{ id: string; name: string } | null>(null);
  const [revoking, setRevoking] = useState(false);
  const generation = useRef(0);
  const fetching = useRef(false);

  useEffect(() => {
    const current = ++generation.current;
    fetching.current = true;
    setPage(null);
    setLoading(true);
    setError(null);
    api.activityFeed(filter, null, 30).then((result) => {
      if (current === generation.current) setPage(result);
    }).catch((e) => {
      if (current === generation.current) setError(errorText(e));
    }).finally(() => {
      if (current === generation.current) { fetching.current = false; setLoading(false); }
    });
    return () => { generation.current++; };
  }, [filter, ctx.version, reload]);

  async function more() {
    if (!page?.before || fetching.current) return;
    const current = generation.current;
    fetching.current = true;
    setLoading(true);
    setError(null);
    try {
      const result = await api.activityFeed(filter, page.before, 30);
      if (current === generation.current) setPage((previous) => ({ ...result, events: [...(previous?.events ?? []), ...result.events] }));
    } catch (e) {
      if (current === generation.current) setError(errorText(e));
    } finally {
      if (current === generation.current) { fetching.current = false; setLoading(false); }
    }
  }

  async function showInDrive(path: string) {
    try {
      const entry = await api.details(path);
      ctx.navigate({ name: "drive", path: entry.kind === "folder" ? entry.path : entry.path.slice(0, entry.path.lastIndexOf("/")) || "/", preview: previewTarget(entry.path, entry.kind) ?? undefined });
    } catch (e) {
      ctx.error(errorText(e));
    }
  }

  async function confirmRevoke() {
    if (!revoke || revoking) return;
    setRevoking(true);
    try {
      await api.revokeApp(revoke.id);
      ctx.toast(`Access revoked for ${revoke.name}.`);
      setRevoke(null);
      ctx.refresh();
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setRevoking(false);
    }
  }

  const apps = new Map(page?.apps.map((app) => [app.id, app]));
  const name = (id: string) => apps.get(id)?.name ?? (id === "savant-ask" ? "Ask" : id);
  const groups: { key: string; label: string; events: FeedEvent[] }[] = [];
  for (const event of page?.events ?? []) {
    const group = day(event.at);
    if (groups.at(-1)?.key !== group.key) groups.push({ ...group, events: [] });
    groups.at(-1)!.events.push(event);
  }

  return (
    <Page ctx={ctx} title="Activity" headerRight={<Button size="sm" disabled={loading} onClick={() => setReload((n) => n + 1)}>Refresh</Button>}>
      <div className="mx-auto max-w-[960px] space-y-6 p-6">
        <p className="text-[15px] text-ink-2">What AI apps read and what you changed in your drive.</p>
        {page && <section aria-label="Last 7 days">
          <h2 className="mb-3 text-[14px] font-medium text-ink-3">Last 7 days</h2>
          {page.summary.length ? <ul className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
            {page.summary.map((summary) => <li key={summary.client} className="flex items-center gap-3 rounded-xl border border-line p-4">
              <ClientIcon client={aiAppIcon(summary.client)} size={30} />
              <div className="min-w-0"><p className="truncate text-[14px] font-medium">{name(summary.client)}</p>
                <p className="text-[13px] text-ink-3">{summary.requests.toLocaleString()} requests · {summary.files_shared.toLocaleString()} files shared</p>
              </div>
            </li>)}
          </ul> : <p className="text-[14px] text-ink-3">No AI requests in the last 7 days.</p>}
          <p className="mt-2 text-[12px] text-ink-3">Files shared counts distinct files recorded by read requests.</p>
        </section>}
        <div role="group" aria-label="Show activity from" className="inline-flex rounded-lg bg-fill-strong p-0.5">
          {filters.map((option) => <button key={option.value} type="button" aria-pressed={filter === option.value} onClick={() => setFilter(option.value)} className={`h-8 rounded-md px-3 text-[13px] font-medium ${filter === option.value ? "bg-panel text-ink shadow-sm" : "text-ink-2 hover:text-ink"}`}>{option.label}</button>)}
        </div>
        <div aria-live="polite" aria-busy={loading}>
          {!page && loading && <div className="flex h-32 items-center justify-center" role="status" aria-label="Loading activity"><Spinner /></div>}
          {page && !groups.length && <Empty icon={<History />} title={empty[filter]} />}
          <div className="space-y-6">
            {groups.map((group) => <section key={group.key} aria-label={group.label}>
              <h2 className="mb-2 text-[14px] font-medium text-ink-3">{group.label}</h2>
              <ol className="overflow-hidden rounded-2xl border border-line">
                {group.events.map((event, index) => {
                  const owner = event.actor === "you";
                  const app = apps.get(event.client);
                  const problem = failure(event);
                  return <li key={`${event.at}-${index}`} className="flex gap-3 border-b border-line p-4 last:border-b-0">
                    {owner ? <span className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-fill-strong text-ink-2"><User className="size-4" aria-hidden /></span> : <ClientIcon client={aiAppIcon(event.client)} size={32} />}
                    <div className="min-w-0 flex-1">
                      <p className="text-[14px] font-medium">{owner ? "You" : name(event.client)}</p>
                      <p className="break-words text-[14px] text-ink-2">{description(event)}</p>
                      {problem && <p className="mt-1 flex items-start gap-1.5 break-words text-[13px] text-deny"><AlertCircle className="mt-0.5 size-3.5 shrink-0" aria-hidden />{problem}</p>}
                      {!!event.paths.length && <ul aria-label="Files and folders touched" className="mt-1.5 flex flex-wrap gap-x-4 gap-y-1">
                        {event.paths.map((path) => <li key={path} className="min-w-0 max-w-full"><button type="button" title={path} onClick={() => void showInDrive(path)} className="inline-flex max-w-full items-center gap-1.5 rounded px-1 py-1 text-[13px] text-data hover:bg-data/5"><File className="size-3.5 shrink-0" aria-hidden /><span className="truncate">{path}</span></button></li>)}
                      </ul>}
                    </div>
                    <div className="flex shrink-0 flex-col items-end gap-2">
                      <time dateTime={event.at} title={new Date(event.at).toLocaleString()} className="text-[12px] text-ink-3 tabular-nums">{new Date(event.at).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}</time>
                      {!owner && app?.connected && <button type="button" onClick={() => setRevoke(app)} aria-label={`Revoke access for ${app.name}`} className="rounded px-1 py-1 text-[12px] text-ink-3 hover:bg-deny/5 hover:text-deny">Revoke access</button>}
                      {!owner && app && !app.connected && <span className="text-[12px] text-ink-3">No access</span>}
                      {!owner && !app && event.client !== "savant-ask" && <span className="text-[12px] text-ink-3">App removed</span>}
                    </div>
                  </li>;
                })}
              </ol>
            </section>)}
          </div>
          {error && <div role="alert" className="mt-4 text-[14px] text-deny">{error}{!page && <Button size="sm" className="ml-3" onClick={() => setReload((n) => n + 1)}>Try again</Button>}</div>}
          {page?.before && <Button className="mt-4" busy={loading} onClick={() => void more()}>Show more</Button>}
        </div>
      </div>
      <Dialog open={!!revoke} onClose={() => { if (!revoking) setRevoke(null); }} title={`Revoke ${revoke?.name ?? "this app"}'s access?`} footer={<>
        <Button disabled={revoking} onClick={() => setRevoke(null)}>Cancel</Button>
        <Button variant="danger" busy={revoking} onClick={() => void confirmRevoke()}>Revoke access</Button>
      </>}>
        <p className="text-[14px] text-ink-2">This AI app will no longer be able to read your drive. This applies to its next request. You can allow it again in AI access.</p>
      </Dialog>
    </Page>
  );
}
