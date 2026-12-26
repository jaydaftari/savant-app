/**
 * Answers from any other AI service with your own key: OpenRouter, OpenAI, Groq, Gemini, a model on
 * this computer, or any service with an OpenAI-style API. Keys go straight to Rust and the system
 * keychain; nothing here keeps one after it is saved.
 */
import { useEffect, useMemo, useState } from "react";
import { KeyRound, Plus, X } from "lucide-react";
import type { Ctx } from "@/components/page";
import { Button, Dialog, Field, Spinner, TextInput } from "@/components/ui/kit";
import { api, errorText } from "@/lib/api";
import { cn } from "@/lib/cn";
import { modelsApi, type EndpointStatus, type ModelInfo, type ModelList, type ServiceModel } from "@/lib/models-api";

/** The services Savant knows the address of: what to call each, and where its keys are made. */
const SERVICES: Record<string, { label: string; keys?: string; about: string }> = {
  openrouter: {
    label: "OpenRouter",
    keys: "https://openrouter.ai/keys",
    about: "One key for models from Anthropic, OpenAI, Google, Meta and others.",
  },
  openai: { label: "OpenAI", keys: "https://platform.openai.com/api-keys", about: "GPT models, billed to your OpenAI API account." },
  groq: { label: "Groq", keys: "https://console.groq.com/keys", about: "Open models, answered fast." },
  gemini: { label: "Google Gemini", keys: "https://aistudio.google.com/apikey", about: "Gemini models, with a key from Google AI Studio." },
  lmstudio: { label: "LM Studio", about: "Models running on this computer. No key." },
  ollama: { label: "Ollama", about: "Models running on this computer. No key." },
};

/** How many models of a service's list are shown at once; searching narrows it. */
const SHOWN = 60;

type Open = { kind: "key"; name: string } | { kind: "model"; name: string } | { kind: "service" } | null;

function label(name: string): string {
  return SERVICES[name]?.label ?? name;
}

function host(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

function windowSize(tokens: number): string {
  return tokens >= 1_000_000 ? `${+(tokens / 1_000_000).toFixed(1)}M tokens` : `${Math.round(tokens / 1000)}K tokens`;
}

/** A name a service can be saved under: lowercase letters, numbers and hyphens. */
export function serviceName(typed: string): string {
  return typed
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 64);
}

export function AiServices({ ctx, selected, chosen, catalog, onChanged }: {
  ctx: Ctx;
  /** Whether one of these services answers now. */
  selected: boolean;
  /** The model on one of these services last chosen to answer. */
  chosen: string | null;
  catalog: ModelList | null;
  onChanged: () => Promise<void>;
}) {
  const [open, setOpen] = useState<Open>(null);
  const endpoints = catalog?.endpoints ?? [];
  const modelsOn = (name: string) => (catalog?.models ?? []).filter((m) => m.provider === "compatible" && m.endpoint === name);
  const chosenOn = chosen?.split(":")[0];
  // Shown as set up: a key is saved, you added it, it's running here, or its model answers now.
  const setUp = endpoints.filter((e) => e.has_key || !e.builtin || e.running === true || e.name === chosenOn);
  const toAdd = endpoints.filter((e) => !setUp.includes(e) && !e.local);
  const ready = (catalog?.models ?? []).filter((m) => m.provider === "compatible" && m.readiness === "ready");

  const run = async (work: () => Promise<void>) => {
    try {
      await work();
      await onChanged();
    } catch (e) {
      ctx.error(errorText(e));
    }
  };
  const use = (id: string) => run(() => modelsApi.setDefault(id));

  return (
    <div className={cn("rounded-xl border p-4", selected ? "border-data/60 bg-data/5 shadow-glow-data" : "border-line-strong")}>
      <div className="flex items-start gap-3">
        <input
          type="radio"
          className="mt-1"
          checked={selected}
          disabled={ready.length === 0}
          onChange={() => void use((ready.find((m) => m.id === chosen) ?? ready[0]).id)}
          aria-label="Answer with another AI service"
        />
        <div className="min-w-0 flex-1 space-y-3">
          <div>
            <p className="text-[14.5px] font-semibold text-ink">Another AI service, with your own key</p>
            <p className="text-[13px] text-ink-3">
              OpenRouter, OpenAI, Groq, Gemini, a model on this computer, or any service with an OpenAI-style API. Billed by that service. Keys are
              stored in your Mac's Keychain.
            </p>
          </div>

          {setUp.map((e) => (
            <ServiceRow
              key={e.name}
              endpoint={e}
              models={modelsOn(e.name)}
              answering={selected ? chosen : null}
              onUse={use}
              onAddKey={() => setOpen({ kind: "key", name: e.name })}
              onAddModel={() => setOpen({ kind: "model", name: e.name })}
              onRemoveModel={(id) => run(() => modelsApi.removeModel(id))}
              onRemove={() => run(() => modelsApi.removeService(e.name))}
            />
          ))}

          <div className="flex flex-wrap items-center gap-2">
            <span className="text-[13px] text-ink-3">Add a key:</span>
            {toAdd.map((e) => (
              <Button key={e.name} size="sm" onClick={() => setOpen({ kind: "key", name: e.name })}>
                {label(e.name)}
              </Button>
            ))}
            <Button size="sm" onClick={() => setOpen({ kind: "service" })}>
              <Plus /> Another service
            </Button>
          </div>
          {!setUp.some((e) => e.builtin && e.local && e.running) && (
            <p className="text-[12.5px] text-ink-3">
              To answer with a model on this Mac, start LM Studio's local server (or Ollama). It appears here by itself, with no key.
            </p>
          )}
        </div>
      </div>

      {open?.kind === "key" && (
        <KeyDialog
          ctx={ctx}
          name={open.name}
          onClose={() => setOpen(null)}
          onSaved={async () => {
            await onChanged();
            // A service with nothing to choose from yet goes straight to its list.
            setOpen(modelsOn(open.name).length === 0 ? { kind: "model", name: open.name } : null);
          }}
        />
      )}
      {open?.kind === "service" && (
        <ServiceDialog
          ctx={ctx}
          taken={endpoints.map((e) => e.name)}
          onClose={() => setOpen(null)}
          onSaved={async (name) => {
            await onChanged();
            setOpen({ kind: "model", name });
          }}
        />
      )}
      {open?.kind === "model" && (
        <ModelDialog
          ctx={ctx}
          name={open.name}
          onClose={() => setOpen(null)}
          onAdded={async (id, name) => {
            await modelsApi.setDefault(id);
            await onChanged();
            setOpen(null);
            ctx.toast(`Answers now use ${name}`);
          }}
        />
      )}
    </div>
  );
}

function ServiceRow({ endpoint: e, models, answering, onUse, onAddKey, onAddModel, onRemoveModel, onRemove }: {
  endpoint: EndpointStatus;
  models: ModelInfo[];
  answering: string | null;
  onUse: (id: string) => void;
  onAddKey: () => void;
  onAddModel: () => void;
  onRemoveModel: (id: string) => void;
  onRemove: () => void;
}) {
  const needsKey = !e.has_key && !e.local;
  return (
    <div className="rounded-lg border border-line bg-panel p-3">
      <div className="flex items-center gap-2">
        <p className="shrink-0 text-[13.5px] font-medium text-ink">{label(e.name)}</p>
        <span className="selectable min-w-0 flex-1 truncate text-[12px] text-ink-3">{host(e.url)}</span>
        {e.has_key ? (
          <span className="flex shrink-0 items-center gap-1 text-[12.5px] text-allow">
            <KeyRound className="size-3.5" /> Key saved
          </span>
        ) : e.local ? (
          <span className={cn("shrink-0 text-[12.5px]", e.running ? "text-allow" : "text-ink-3")}>
            {e.running === false ? "Not running" : e.running ? "Running on this Mac" : "On this computer"}
          </span>
        ) : (
          <Button size="sm" variant="primary" onClick={onAddKey}>
            Add key
          </Button>
        )}
        {(e.has_key || !e.builtin) && (
          <Button size="sm" variant="ghost" onClick={onRemove} title={e.builtin ? "Forget this key" : "Forget this service and its key"}>
            Remove
          </Button>
        )}
      </div>
      <div className="mt-2.5 flex flex-wrap gap-2">
        {models.map((m) => (
          <span
            key={m.id}
            className={cn(
              "inline-flex items-center rounded-lg border text-[13.5px]",
              answering === m.id ? "border-data/60 bg-data/5 font-medium text-ink shadow-glow-data" : "border-line-strong text-ink-2",
            )}
          >
            <button
              type="button"
              disabled={m.readiness !== "ready"}
              title={m.readiness === "ready" ? m.provider_model : needsKey ? "Add this service's key first" : `${m.provider_model} · ${m.readiness}`}
              onClick={() => onUse(m.id)}
              className={cn("rounded-lg px-3 py-1.5 disabled:opacity-50", m.family === "custom" && "pr-1.5", m.readiness === "ready" && "hover:bg-hover")}
            >
              {m.name}
            </button>
            {m.family === "custom" && (
              <button
                type="button"
                aria-label={`Remove ${m.name}`}
                title="Remove this model"
                onClick={() => onRemoveModel(m.id)}
                className="mr-1 rounded p-1 text-ink-3 hover:bg-hover hover:text-ink"
              >
                <X className="size-3.5" />
              </button>
            )}
          </span>
        ))}
        <button
          type="button"
          disabled={needsKey || e.running === false}
          title={e.running === false ? `Start ${label(e.name)} first` : undefined}
          onClick={onAddModel}
          className="inline-flex items-center gap-1 rounded-lg border border-dashed border-line-strong px-3 py-1.5 text-[13.5px] text-ink-2 hover:bg-hover disabled:opacity-50"
        >
          <Plus className="size-3.5" /> Add a model
        </button>
      </div>
    </div>
  );
}

/** Saves a key for a service Savant knows the address of. */
function KeyDialog({ ctx, name, onClose, onSaved }: { ctx: Ctx; name: string; onClose: () => void; onSaved: () => Promise<void> }) {
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const service = SERVICES[name];
  const save = async () => {
    setBusy(true);
    try {
      await modelsApi.setKey(name, key);
      setKey("");
      await onSaved();
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={() => !busy && onClose()}
      title={`${label(name)} key`}
      footer={
        <>
          <Button onClick={onClose} disabled={busy}>
            Cancel
          </Button>
          <Button variant="primary" busy={busy} disabled={!key.trim()} onClick={save}>
            Save
          </Button>
        </>
      }
    >
      <div className="space-y-3 text-[14px] text-ink-2">
        {service && <p>{service.about}</p>}
        <Field label="API key" hint="Stored in your Mac's Keychain. It is sent only to this service, with your questions.">
          <TextInput type="password" autoComplete="off" autoFocus value={key} onChange={(e) => setKey(e.target.value)} onKeyDown={(e) => e.key === "Enter" && key.trim() && void save()} />
        </Field>
        {service?.keys && (
          <Button size="sm" onClick={() => api.openLink(service.keys!).catch((e) => ctx.error(errorText(e)))}>
            Get a key from {service.label}
          </Button>
        )}
      </div>
    </Dialog>
  );
}

/** Adds a service by its address: anything that answers OpenAI-style requests. */
function ServiceDialog({ ctx, taken, onClose, onSaved }: {
  ctx: Ctx;
  taken: string[];
  onClose: () => void;
  onSaved: (name: string) => Promise<void>;
}) {
  const [typed, setTyped] = useState("");
  const [url, setUrl] = useState("");
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const name = serviceName(typed);
  const clash = taken.includes(name);
  const save = async () => {
    setBusy(true);
    try {
      await modelsApi.setUrl(name, url);
      if (key.trim()) await modelsApi.setKey(name, key);
      setKey("");
      await onSaved(name);
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onClose={() => !busy && onClose()}
      title="Add an AI service"
      footer={
        <>
          <Button onClick={onClose} disabled={busy}>
            Cancel
          </Button>
          <Button variant="primary" busy={busy} disabled={!name || clash || !url.trim()} onClick={save}>
            Add
          </Button>
        </>
      }
    >
      <div className="space-y-3 text-[14px] text-ink-2">
        <p>Any service that answers OpenAI-style requests works: a hosted one, your company's, or one running on this computer.</p>
        <Field label="Name" hint={clash ? "You already have a service with this name." : name && name !== typed.trim() ? `Saved as “${name}”.` : undefined}>
          <TextInput autoFocus value={typed} onChange={(e) => setTyped(e.target.value)} placeholder="together" />
        </Field>
        <Field label="Address" hint="The address its documentation gives for the OpenAI-style API, usually ending in /v1.">
          <TextInput value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://api.together.xyz/v1" />
        </Field>
        <Field label="API key" hint="Stored in your Mac's Keychain. Leave empty for a service on this computer.">
          <TextInput type="password" autoComplete="off" value={key} onChange={(e) => setKey(e.target.value)} />
        </Field>
      </div>
    </Dialog>
  );
}

/** Chooses any model the service offers, from its own list or by typing the id. */
function ModelDialog({ ctx, name, onClose, onAdded }: {
  ctx: Ctx;
  name: string;
  onClose: () => void;
  onAdded: (id: string, name: string) => Promise<void>;
}) {
  const [list, setList] = useState<ServiceModel[] | null>(null);
  const [problem, setProblem] = useState("");
  const [query, setQuery] = useState("");
  const [typed, setTyped] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  useEffect(() => {
    let active = true;
    modelsApi
      .serviceModels(name)
      .then((models) => active && setList(models))
      .catch((e) => active && setProblem(errorText(e)));
    return () => {
      active = false;
    };
  }, [name]);
  const found = useMemo(() => {
    const words = query.toLowerCase().split(/\s+/).filter(Boolean);
    return (list ?? []).filter((m) => words.every((w) => `${m.id} ${m.name}`.toLowerCase().includes(w)));
  }, [list, query]);
  const add = async (model: ServiceModel | { id: string }) => {
    setBusy(model.id);
    try {
      const id = await modelsApi.addModel(name, model);
      await onAdded(id, "name" in model ? model.name : model.id);
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setBusy(null);
    }
  };
  return (
    <Dialog open onClose={() => busy === null && onClose()} title={`Choose a model on ${label(name)}`} width={560}>
      <div className="space-y-3 text-[14px] text-ink-2">
        {!list && !problem && (
          <p className="flex items-center gap-2">
            <Spinner /> Asking {label(name)} for its models…
          </p>
        )}
        {problem && <p role="alert">{problem}</p>}
        {list && (
          <>
            <TextInput autoFocus aria-label="Find a model" placeholder={`Find a model (${list.length.toLocaleString()} offered)…`} value={query} onChange={(e) => setQuery(e.target.value)} />
            <div className="max-h-[320px] overflow-y-auto rounded-lg border border-line">
              {found.slice(0, SHOWN).map((m) => (
                <button
                  key={m.id}
                  type="button"
                  disabled={busy !== null}
                  onClick={() => void add(m)}
                  className="flex w-full items-center gap-3 border-b border-line px-3 py-2 text-left last:border-b-0 hover:bg-hover disabled:opacity-60"
                >
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-[13.5px] font-medium text-ink">{m.name}</span>
                    {m.name !== m.id && <span className="block truncate font-mono text-[11.5px] text-ink-3">{m.id}</span>}
                  </span>
                  <span className="shrink-0 text-right text-[12px] text-ink-3">
                    {m.context_window ? windowSize(m.context_window) : ""}
                    {m.tools === false && <span className="block">can't search your drive</span>}
                  </span>
                  {busy === m.id && <Spinner />}
                </button>
              ))}
              {found.length === 0 && <p className="px-3 py-4 text-center text-[13px] text-ink-3">No model matches “{query}”.</p>}
            </div>
            {found.length > SHOWN && <p className="text-[12.5px] text-ink-3">Showing the first {SHOWN} of {found.length.toLocaleString()}. Type to narrow it down.</p>}
          </>
        )}
        <Field label="Or type the model's id" hint="As the service writes it, for example anthropic/claude-opus-5.5.">
          <div className="flex gap-2">
            <TextInput value={typed} onChange={(e) => setTyped(e.target.value)} onKeyDown={(e) => e.key === "Enter" && typed.trim() && void add({ id: typed.trim() })} />
            <Button busy={busy === typed.trim() && !!typed.trim()} disabled={!typed.trim() || busy !== null} onClick={() => void add({ id: typed.trim() })}>
              Use
            </Button>
          </div>
        </Field>
      </div>
    </Dialog>
  );
}
