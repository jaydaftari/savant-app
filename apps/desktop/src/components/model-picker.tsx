/** The catalog shared with Settings. Native buttons support Tab, with arrows/Home/End in the menu. */
import { useEffect, useId, useRef, useState } from "react";
import { Check, ChevronDown, Settings as SettingsIcon } from "lucide-react";
import type { Ctx } from "@/components/page";
import { Spinner } from "@/components/ui/kit";
import { errorText, modelName, type AiStatus } from "@/lib/api";
import { modelsApi, tierLabel, type ModelList, type ModelInfo } from "@/lib/models-api";
import { cn } from "@/lib/cn";

const FAMILY = { custom: "Your models", premium: "Premium models", open: "Open models" };

export function ModelPicker({ ctx, ai, value, onChange }: {
  ctx: Ctx; ai: AiStatus; value?: string; onChange?: (id: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [list, setList] = useState<ModelList | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState("");
  const box = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const id = useId();
  useEffect(() => {
    let active = true;
    modelsApi.list().then((data) => { if (active) { setList(data); setError(""); } })
      .catch((e) => { if (active) setError(errorText(e)); });
    return () => { active = false; };
  }, [open, ctx.version]);
  useEffect(() => {
    if (!open) return;
    const away = (e: MouseEvent) => {
      if (!box.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", away);
    return () => document.removeEventListener("mousedown", away);
  }, [open]);
  useEffect(() => {
    if (open && list) (menu.current?.querySelector<HTMLButtonElement>('[aria-checked="true"]') ?? menu.current?.querySelector<HTMLButtonElement>("button"))?.focus();
  }, [open, list]);
  const selected = value ?? list?.default_model ?? (ai.provider === "chatgpt" ? ai.chatgpt_model : ai.provider === "claudecode" ? ai.claude_code_model : ai.model);
  const current = list?.models.find((m) => m.id === selected)?.name ?? modelName(selected ?? "Choose a model");
  const close = () => { setOpen(false); trigger.current?.focus(); };
  const settings = () => { close(); ctx.navigate({ name: "settings" }); };
  const pick = async (model: ModelInfo) => {
    if (model.readiness !== "ready") { settings(); return; }
    setBusy(model.id);
    try {
      if (onChange) onChange(model.id);
      else { await modelsApi.setDefault(model.id); ctx.refresh(); }
      close();
    } catch (e) { ctx.error(errorText(e)); }
    finally { setBusy(null); }
  };
  return (
    <div ref={box} className="relative" onKeyDown={(e) => {
      if (e.key === "Escape") { e.preventDefault(); close(); }
      if (e.key === "Tab" && open) { setTimeout(() => { if (!box.current?.contains(document.activeElement)) setOpen(false); }, 0); }
    }}>
      <button ref={trigger} type="button" aria-haspopup="menu" aria-controls={open ? id : undefined} aria-expanded={open}
        onClick={() => setOpen(!open)} onKeyDown={(e) => { if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); setOpen(true); } }}
        className="flex h-8 items-center gap-1.5 rounded-full border border-line px-3 text-[13px] text-ink-2 hover:text-ink" title="Choose which AI answers">
        <span className="font-medium text-ink">{current}</span><ChevronDown className="size-3.5 text-ink-3" />
      </button>
      {open && <div ref={menu} id={id} role="menu" aria-label="Choose which AI answers"
        className="absolute right-0 z-30 mt-2 max-h-[min(32rem,75vh)] w-[360px] max-w-[90vw] overflow-y-auto rounded-xl border border-line bg-panel p-2 shadow-raise"
        onKeyDown={(e) => {
          if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) return;
          e.preventDefault();
          const buttons = Array.from(menu.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? []);
          const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
          const next = e.key === "Home" ? 0 : e.key === "End" ? buttons.length - 1 : (at + (e.key === "ArrowDown" ? 1 : -1) + buttons.length) % buttons.length;
          buttons[next]?.focus();
        }}>
        {error && <p role="alert" className="p-3 text-[13px]">{error}</p>}
        {!list && !error && <p className="flex gap-2 p-3 text-[13px]"><Spinner /> Loading models…</p>}
        {(["custom", "premium", "open"] as const).filter((family) => family !== "custom" || list?.models.some((m) => m.family === "custom")).map((family) => <div key={family} role="group" aria-label={FAMILY[family]}>
          <p className="px-3 pt-2 pb-1 text-[12px] font-medium uppercase tracking-wide text-ink-3">{FAMILY[family]}</p>
          {list?.models.filter((m) => m.family === family).map((m) => <button key={m.id} type="button" role="menuitemradio" aria-checked={selected === m.id}
            disabled={busy !== null} onClick={() => void pick(m)}
            className={cn("flex w-full items-center gap-3 rounded-lg px-3 py-2 text-left text-[13px] focus-visible:outline-2 focus-visible:outline-data", selected === m.id ? "bg-data/5 text-ink" : "text-ink-2 hover:bg-hover")}>
            <span className="min-w-0 flex-1"><span className="block font-medium">{m.name}</span>
              <span className="block text-[12px] text-ink-3">{m.strengths}</span>
              <span className="block text-[11px] text-ink-3">{m.endpoint ?? (m.provider === "chatgpt" ? "ChatGPT · your plan" : m.provider === "claudecode" ? "Claude Code · your Claude plan" : "Anthropic · your API key")}</span>
            </span>
            <span className="shrink-0 text-right text-[12px] text-ink-3">{tierLabel[m.tier]}
              {m.readiness !== "ready" && <span className="block text-data underline">{m.readiness === "needs key" ? "needs key" : m.readiness === "needs sign-in" ? "sign in" : "set up"}</span>}
            </span>
            {busy === m.id ? <Spinner /> : selected === m.id && <Check className="size-3.5 text-data" />}
          </button>)}
        </div>)}
        <button type="button" role="menuitem" className="mt-2 flex w-full items-center gap-1.5 border-t border-line px-3 pt-2.5 pb-1 text-left text-[12.5px] text-ink-3" onClick={settings}>
          <SettingsIcon className="size-3.5" /> Manage in Settings
        </button>
      </div>}
    </div>
  );
}
