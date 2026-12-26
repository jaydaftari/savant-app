/**
 * Answers with your own Claude plan, through Claude Code.
 *
 * Anthropic doesn't let other apps sign you in to Claude, so Savant doesn't: it runs the Claude Code
 * installed on this Mac, which you sign in to yourself with Anthropic's own program. Savant never
 * sees or keeps that sign-in. This card only shows whether Claude Code is there and signed in.
 */
import { useEffect, useState } from "react";
import type { Ctx } from "@/components/page";
import { Button, Spinner } from "@/components/ui/kit";
import { api, errorText, type ClaudeCodeStatus } from "@/lib/api";
import { cn } from "@/lib/cn";
import { modelsApi, type ModelList } from "@/lib/models-api";

/** The model Claude Code picks for your plan when you haven't chosen one. */
const PLAN_DEFAULT = "claude-code:default";

function planName(plan: string | null): string {
  if (!plan) return "";
  return `${plan.charAt(0).toUpperCase()}${plan.slice(1)} plan`;
}

export function ClaudePlan({ ctx, selected, chosen, catalog, onChanged }: {
  ctx: Ctx;
  /** Whether your Claude plan answers now. */
  selected: boolean;
  /** The model last chosen for it (a catalog id). */
  chosen: string | null;
  catalog: ModelList | null;
  onChanged: () => Promise<void>;
}) {
  const [status, setStatus] = useState<ClaudeCodeStatus | null>(null);
  const [checking, setChecking] = useState(false);
  const check = async () => {
    setChecking(true);
    try {
      setStatus(await api.claudeCodeStatus());
      await onChanged();
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setChecking(false);
    }
  };
  useEffect(() => {
    api.claudeCodeStatus().then(setStatus).catch((e) => ctx.error(errorText(e)));
  }, []);

  const models = (catalog?.models ?? []).filter((m) => m.provider === "claudecode");
  const ready = !!status?.installed && status.signed_in;
  const current = chosen ?? PLAN_DEFAULT;
  const use = async (id: string) => {
    try {
      await modelsApi.setDefault(id);
      await onChanged();
    } catch (e) {
      ctx.error(errorText(e));
    }
  };
  const open = async () => {
    try {
      await api.claudeCodeSignIn();
    } catch (e) {
      ctx.error(errorText(e));
    }
  };

  return (
    <div className={cn("rounded-xl border p-4", selected ? "border-data/60 bg-data/5 shadow-glow-data" : "border-line-strong")}>
      <div className="flex items-start gap-3">
        <input
          type="radio"
          className="mt-1"
          checked={selected}
          disabled={!ready}
          onChange={() => void use(current)}
          aria-label="Answer with your Claude plan"
        />
        <div className="min-w-0 flex-1 space-y-3">
          <div>
            <p className="text-[14.5px] font-semibold text-ink">Claude, with your Claude plan</p>
            <p className="text-[13px] text-ink-3">
              Uses your own Claude plan, with no API key. Savant runs Claude Code on this Mac for each answer; you sign in to it yourself, and Savant
              never sees that sign-in.
            </p>
          </div>

          {!status ? (
            <p className="flex items-center gap-2 text-[13.5px] text-ink-3">
              <Spinner /> Looking for Claude Code…
            </p>
          ) : !status.installed ? (
            <div className="space-y-2">
              <p className="text-[13.5px] text-ink-2">Claude Code isn't installed on this Mac. Install it, sign in with your Claude account, then check again.</p>
              <div className="flex items-center gap-2">
                <Button size="sm" variant="primary" onClick={open}>
                  Get Claude Code
                </Button>
                <Button size="sm" busy={checking} onClick={check}>
                  Check again
                </Button>
              </div>
            </div>
          ) : !status.signed_in ? (
            <div className="space-y-2">
              <p className="text-[13.5px] text-ink-2">
                Claude Code is installed but not signed in. Signing in opens Terminal, where Claude Code takes you to Claude in your browser.
              </p>
              <div className="flex items-center gap-2">
                <Button size="sm" variant="primary" onClick={open}>
                  Sign in with Claude Code
                </Button>
                <Button size="sm" busy={checking} onClick={check}>
                  Check again
                </Button>
              </div>
            </div>
          ) : (
            <div className="space-y-3">
              <p className="text-[13.5px] text-ink-2">
                Claude Code is signed in as <span className="font-medium text-ink">{status.email ?? "your account"}</span>
                {status.plan ? ` · ${planName(status.plan)}` : status.method && status.method !== "claude.ai" ? " · with an API key, billed to that account" : ""}
              </p>
              <div className="flex flex-wrap gap-2">
                {models.map((m) => (
                  <button
                    key={m.id}
                    type="button"
                    title={m.id === PLAN_DEFAULT ? "Claude Code picks the model for your plan" : `Always the newest ${m.name}`}
                    onClick={() => void use(m.id)}
                    className={cn(
                      "rounded-lg border px-3 py-1.5 text-[13.5px]",
                      selected && current === m.id
                        ? "border-data/60 bg-data/5 font-medium text-ink shadow-glow-data"
                        : "border-line-strong text-ink-2 hover:bg-hover",
                    )}
                  >
                    {m.id === PLAN_DEFAULT ? "Your plan's default" : m.name}
                  </button>
                ))}
              </div>
              <p className="text-[12.5px] text-ink-3">
                Answers count toward your plan's limits, the same as using Claude Code yourself.
                <button type="button" className="ml-2 underline" disabled={checking} onClick={check}>
                  Check again
                </button>
              </p>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
