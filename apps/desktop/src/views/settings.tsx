/**
 * Settings: where your data lives, how it's protected, answers from Claude (key + model), Google
 * sign-in for live sync, and using your memory in other AI apps. Every claim here is true of the
 * app today.
 */
import { useEffect, useState, type ReactNode } from "react";
import { FlaskConical, FolderSearch, HardDrive, KeyRound, Lock, Mic, Sparkles, UserRound } from "lucide-react";
import { ProviderIcon, ServiceIcon } from "@/components/brand/service-icon";
import { Page, type Ctx } from "@/components/page";
import { AiServices } from "@/components/ai-services";
import { ClaudePlan } from "@/components/claude-plan";
import { PeopleCard } from "@/components/people-card";
import { WhatSavantReads } from "@/components/what-savant-reads";
import { DriveLocation } from "@/components/drive-location";
import { WebAccessCard } from "@/components/web-access";
import { Button, Dialog, Field, Switch, TextInput } from "@/components/ui/kit";
import { api, errorText, events, type AccountStatus, type AiStatus, type FeatureSetting, type GoogleStatus } from "@/lib/api";
import { cn } from "@/lib/cn";
import { modelsApi, type ModelList } from "@/lib/models-api";

export function SettingsView({ ctx }: { ctx: Ctx }) {
  return (
    <Page ctx={ctx} title="Settings">
      <div className="max-w-[760px] space-y-4 px-8 py-7">
        <DriveLocation ctx={ctx} />
        <WhatSavantReads ctx={ctx} />
        <Card icon={<HardDrive />} title="Your working copy">
          <p className="selectable font-mono text-[13px] break-all text-ink">{ctx.status.root}</p>
          <p className="mt-2">
            Your working copy stays on this Mac, as ordinary files and folders you can open in Finder.
          </p>
          <Button size="sm" className="mt-3" onClick={() => api.reveal("/").catch((e) => ctx.error(errorText(e)))}>
            <FolderSearch /> Show in Finder
          </Button>
        </Card>
        <AnswersCard ctx={ctx} />
        <WebAccessCard ctx={ctx} />
        <SpeechCard ctx={ctx} />
        <PeopleCard ctx={ctx} />
        <FeaturesCard ctx={ctx} />
        <GoogleCard ctx={ctx} />
        <EncryptionCard ctx={ctx} />
        <AccountCard ctx={ctx} />
        <p className="pt-2 text-[12.5px] text-ink-3">Savant 0.1 · prototype</p>
      </div>
    </Page>
  );
}

/** Who is logged in to Savant. Logging out returns to the log-in screen; the session stays in the Keychain. */
function AccountCard({ ctx }: { ctx: Ctx }) {
  const [status, setStatus] = useState<AccountStatus | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    api.accountStatus().then(setStatus).catch((e) => ctx.error(errorText(e)));
  }, [ctx.version]);
  const user = status?.user;
  if (!user) return null;
  return (
    <Card icon={<UserRound />} title="Savant account">
      <div className="flex items-center justify-between gap-4">
        <p>Logged in as <span className="font-medium text-ink">{user.name || user.email}</span>{user.name && <span className="text-ink-3"> · {user.email}</span>}</p>
        <Button size="sm" busy={busy} onClick={async () => {
          setBusy(true);
          try { await api.accountSignOut(); ctx.refresh(); }
          catch (e) { ctx.error(errorText(e)); setBusy(false); }
        }}>Log out</Button>
      </div>
    </Card>
  );
}

function EncryptionCard({ ctx }: { ctx: Ctx }) {
  const [status, setStatus] = useState<{ state: "plain" | "locked" | "unlocked"; supported: boolean } | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<{ recovery_key: string; backup: string } | null>(null);
  useEffect(() => {
    api.encryptionStatus().then(setStatus).catch(() => setStatus(null));
  }, [done]);
  if (!status) return null;
  const encrypted = status.state !== "plain";
  return (
    <Card icon={<Lock />} title="Encryption">
      {encrypted ? (
        <>
          <p>
            Your drive is encrypted (AES-256) with a key only you hold, kept in your Mac's Keychain. If the drive is copied — a backup, a synced folder —
            nothing in it can be read without that key.
          </p>
          <Button
            size="sm"
            className="mt-3"
            onClick={async () => {
              try {
                await api.lockDrive();
                ctx.refresh();
              } catch (e) {
                ctx.error(errorText(e));
              }
            }}
          >
            <Lock /> Lock now
          </Button>
        </>
      ) : (
        <>
          <p>
            Right now your drive is protected by your Mac's disk encryption (FileVault). Encrypt it with its own key so it stays unreadable even when copied
            somewhere else. Everything keeps working the same.
          </p>
          {status.supported ? (
            <Button size="sm" className="mt-3" onClick={() => setConfirming(true)}>
              Encrypt my drive
            </Button>
          ) : (
            <p className="mt-2 text-[13px] text-ink-3">On Windows, turn on BitLocker for the same protection.</p>
          )}
        </>
      )}
      <Dialog
        open={confirming}
        onClose={busy ? () => {} : () => setConfirming(false)}
        title={done ? "Your drive is encrypted" : "Encrypt your drive?"}
        footer={
          done ? (
            <Button
              variant="primary"
              onClick={() => {
                setConfirming(false);
                setDone(null);
              }}
            >
              I've saved my recovery key
            </Button>
          ) : (
            <>
              <Button onClick={() => setConfirming(false)} disabled={busy}>
                Cancel
              </Button>
              <Button
                variant="primary"
                busy={busy}
                onClick={async () => {
                  setBusy(true);
                  try {
                    setDone(await api.encryptDrive());
                    ctx.refresh();
                  } catch (e) {
                    ctx.error(errorText(e));
                  } finally {
                    setBusy(false);
                  }
                }}
              >
                {busy ? "Encrypting…" : "Encrypt"}
              </Button>
            </>
          )
        }
      >
        {done ? (
          <div className="space-y-3 text-[14px] text-ink-2">
            <p>Write down this recovery key. It's the only way to open your drive on another Mac.</p>
            <p className="selectable rounded-lg border border-line bg-fill px-3 py-2 text-center font-mono text-[14px] tracking-wide text-ink">{done.recovery_key}</p>
            <Button size="sm" onClick={() => api.copyText(done.recovery_key).then(() => ctx.toast("Recovery key copied"))}>
              Copy
            </Button>
            <p className="text-[13px] text-ink-3">
              Your unencrypted copy is at <span className="selectable font-mono">{done.backup}</span>. Delete it once you've checked everything is there.
            </p>
          </div>
        ) : (
          <p className="text-[14px] text-ink-2">
            Savant copies your drive into an encrypted disk image at the same place. Your current files are kept as a separate copy until you delete it, so
            nothing can be lost. This can take a while for a large drive.
          </p>
        )}
      </Dialog>
    </Card>
  );
}

/** Who writes answers: ChatGPT or Claude with your own plan, Claude with your Anthropic key, or another service with your own key. Also shown in Ask until one is set up. */
export function AnswersCard({ ctx }: { ctx: Ctx }) {
  const [status, setStatus] = useState<AiStatus | null>(null);
  const [catalog, setCatalog] = useState<ModelList | null>(null);
  const [chatgptModels, setChatgptModels] = useState<[string, string][]>([]);
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState<"key" | "chatgpt" | null>(null);
  const load = async () => {
    try {
      const s = await api.aiStatus();
      setStatus(s);
      if (s.chatgpt.plan) setChatgptModels(await api.chatgptModels().catch(() => []));
    } catch (e) {
      ctx.error(errorText(e));
    }
  };
  // After a change, the rest of the app (Ask) re-reads who answers.
  const changed = async () => {
    setCatalog(await modelsApi.list());
    await load();
    ctx.refresh();
  };
  useEffect(() => {
    void load();
    modelsApi.list().then(setCatalog).catch((e) => ctx.error(errorText(e)));
  }, []);
  if (!status) return null;

  const choose = async (provider: "anthropic" | "chatgpt") => {
    try {
      await api.setAiProvider(provider);
      await changed();
    } catch (e) {
      ctx.error(errorText(e));
    }
  };
  const signIn = async (allowPlan = false) => {
    setBusy("chatgpt");
    try {
      const s = await api.chatgptSignIn(allowPlan);
      await changed();
      ctx.toast(s.plan ? "Signed in — answers now use your ChatGPT plan" : "Signed in, but this account's plan can't be used here");
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setBusy(null);
    }
  };
  const chip = (selected: boolean) =>
    cn(
      "rounded-lg border px-3 py-1.5 text-[13.5px]",
      selected ? "border-data/60 bg-data/5 font-medium text-ink shadow-glow-data" : "border-line-strong text-ink-2 hover:bg-hover",
    );
  const option = (provider: "anthropic" | "chatgpt") =>
    cn(
      "rounded-xl border p-4",
      status.provider === provider ? "border-data/60 bg-data/5 shadow-glow-data" : "border-line-strong",
    );

  return (
    <Card icon={<Sparkles />} title="Answers">
      <p>
        When you ask a question, the AI reads only the vaults you choose and answers with the files it used. Only what it reads is sent — never your whole
        drive.
      </p>
      <div className="mt-4 space-y-3">
        <div className={option("chatgpt")}>
          <div className="flex items-start gap-3">
            <input
              type="radio"
              className="mt-1"
              checked={status.provider === "chatgpt"}
              disabled={!status.chatgpt.plan}
              onChange={() => choose("chatgpt")}
              aria-label="Answer with ChatGPT"
            />
            <div className="min-w-0 flex-1">
              <p className="text-[14.5px] font-semibold text-ink">ChatGPT, with your ChatGPT plan</p>
              <p className="text-[13px] text-ink-3">Uses your Plus or Pro plan — no API key. It doesn't give Savant your ChatGPT conversations.</p>
              {status.chatgpt.signed_in ? (
                <div className="mt-3 space-y-3">
                  <p className="text-[13.5px] text-ink-2">
                    Signed in as <span className="font-medium text-ink">{status.chatgpt.email ?? "your ChatGPT account"}</span>
                    {status.chatgpt.plan ? " · Using ChatGPT plan" : " · this account's plan can't be used here"}
                  </p>
                  {chatgptModels.length > 0 && (
                    <div className="flex flex-wrap gap-2">
                      {chatgptModels.map(([id, name]) => (
                        <button
                          key={id}
                          type="button"
                          className={chip(status.chatgpt_model === id)}
                          onClick={async () => {
                            try {
                              await api.setChatgptModel(id, name);
                              await changed();
                            } catch (e) {
                              ctx.error(errorText(e));
                            }
                          }}
                        >
                          {name}
                        </button>
                      ))}
                    </div>
                  )}
                  <div className="flex items-center gap-2">
                    {!status.chatgpt.plan && (
                      <Button size="sm" variant="primary" busy={busy === "chatgpt"} onClick={() => signIn(true)}>
                        Allow plan use
                      </Button>
                    )}
                    <Button size="sm" onClick={() => api.openLink(status.manage_usage_url).catch((e) => ctx.error(errorText(e)))}>
                      Manage usage
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={async () => {
                        await api.chatgptSignOut().catch((e) => ctx.error(errorText(e)));
                        await changed();
                      }}
                    >
                      Sign out
                    </Button>
                  </div>
                </div>
              ) : (
                <button
                  type="button"
                  disabled={busy === "chatgpt"}
                  onClick={() => signIn()}
                  className="mt-3 inline-flex h-10 items-center gap-2.5 rounded-lg bg-[#0d0d0d] px-4 text-[14px] font-medium text-white hover:bg-black disabled:opacity-60"
                >
                  <ServiceIcon service="chatgpt" variant="glyph" size={18} className="brightness-0 invert" />
                  {busy === "chatgpt" ? "Waiting for ChatGPT…" : "Continue with ChatGPT"}
                </button>
              )}
            </div>
          </div>
        </div>

        <ClaudePlan
          ctx={ctx}
          selected={status.provider === "claudecode"}
          chosen={status.claude_code_model ?? null}
          catalog={catalog}
          onChanged={changed}
        />

        <div className={option("anthropic")}>
          <div className="flex items-start gap-3">
            <input
              type="radio"
              className="mt-1"
              checked={status.provider === "anthropic"}
              onChange={() => choose("anthropic")}
              aria-label="Answer with Claude"
            />
            <div className="min-w-0 flex-1 space-y-3">
              <div>
                <p className="text-[14.5px] font-semibold text-ink">Claude, with your Anthropic API key</p>
                <p className="text-[13px] text-ink-3">Billed to your Anthropic account. The key is stored in your Mac's Keychain.</p>
              </div>
              <div className="flex flex-wrap gap-2">
                {status.models.map(([id, name]) => (
                  <button
                    key={id}
                    type="button"
                    className={chip(status.model === id)}
                    onClick={async () => {
                      try {
                        await api.setAiModel(id);
                        await changed();
                      } catch (e) {
                        ctx.error(errorText(e));
                      }
                    }}
                  >
                    {name}
                  </button>
                ))}
              </div>
              {(catalog?.has_anthropic_key ?? status.has_key) ? (
                <div className="flex items-center gap-3">
                  <span className="flex items-center gap-1.5 text-[13.5px] text-allow">
                    <KeyRound className="size-4" /> API key saved in your Keychain
                  </span>
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={async () => {
                      await api.forgetAiKey().catch((e) => ctx.error(errorText(e)));
                      await changed();
                    }}
                  >
                    Remove
                  </Button>
                </div>
              ) : (
                <Field label="Anthropic API key" hint="Create one at console.anthropic.com → API keys.">
                  <div className="flex gap-2">
                    <TextInput type="password" value={key} onChange={(e) => setKey(e.target.value)} placeholder="sk-ant-…" />
                    <Button
                      variant="primary"
                      busy={busy === "key"}
                      disabled={!key.trim()}
                      onClick={async () => {
                        setBusy("key");
                        try {
                          await api.setAiKey(key);
                          setKey("");
                          await changed();
                          ctx.toast("Saved — ask away");
                        } catch (e) {
                          ctx.error(errorText(e));
                        } finally {
                          setBusy(null);
                        }
                      }}
                    >
                      Save
                    </Button>
                  </div>
                </Field>
              )}
            </div>
          </div>
        </div>

        <AiServices
          ctx={ctx}
          selected={status.provider === "compatible"}
          chosen={status.compatible_model ?? null}
          catalog={catalog}
          onChanged={changed}
        />
      </div>
    </Card>
  );
}

function GoogleCard({ ctx }: { ctx: Ctx }) {
  const [status, setStatus] = useState<GoogleStatus | null>(null);
  const [id, setId] = useState("");
  const [secret, setSecret] = useState("");
  const [editing, setEditing] = useState(false);
  const load = () => api.googleStatus().then(setStatus).catch((e) => ctx.error(errorText(e)));
  useEffect(() => {
    void load();
  }, []);
  if (!status) return null;
  return (
    <Card icon={<ProviderIcon provider="google" size={18} variant="glyph" />} title="Google sign-in (for live sync)">
      {status.configured && !editing ? (
        <div className="flex items-center gap-3">
          <p>Set up. Connect Gmail and Google Drive accounts in Connections.</p>
          <Button size="sm" variant="ghost" onClick={() => setEditing(true)}>
            Change
          </Button>
        </div>
      ) : (
        <>
          <p>To sign in to Google, this copy of Savant needs its own Google OAuth client (free, about five minutes):</p>
          <ol className="mt-2 list-decimal space-y-1 pl-5 text-[13.5px]">
            <li>
              In <span className="font-medium text-ink">console.cloud.google.com</span>, create a project and enable the APIs for what you'll sync:{" "}
              <span className="font-medium text-ink">Gmail API</span>, <span className="font-medium text-ink">Google Drive API</span>,{" "}
              <span className="font-medium text-ink">Google Calendar API</span>, <span className="font-medium text-ink">People API</span> (contacts) and{" "}
              <span className="font-medium text-ink">YouTube Data API v3</span>.
            </li>
            <li>
              Google Auth Platform → Audience: choose <span className="font-medium text-ink">External</span> and add your Google addresses as test users.
            </li>
            <li>
              Clients → Create client → <span className="font-medium text-ink">Desktop app</span>. Copy its ID and secret here.
            </li>
          </ol>
          <div className="mt-4 grid gap-3">
            <Field label="Client ID">
              <TextInput value={id} onChange={(e) => setId(e.target.value)} placeholder="1234-abc.apps.googleusercontent.com" />
            </Field>
            <Field label="Client secret">
              <TextInput type="password" value={secret} onChange={(e) => setSecret(e.target.value)} placeholder="GOCSPX-…" />
            </Field>
            <div className="flex gap-2">
              <Button
                variant="primary"
                disabled={!id.trim() || !secret.trim()}
                onClick={async () => {
                  try {
                    await api.setGoogleClient(id, secret);
                    setEditing(false);
                    setId("");
                    setSecret("");
                    await load();
                    ctx.toast("Google sign-in is set up");
                  } catch (e) {
                    ctx.error(errorText(e));
                  }
                }}
              >
                Save
              </Button>
              {editing && <Button onClick={() => setEditing(false)}>Cancel</Button>}
            </div>
          </div>
          <p className="mt-3 text-[12.5px] text-ink-3">
            Until Google verifies your app, up to 100 test users can sign in, and they're asked to sign in again every 7 days.
          </p>
        </>
      )}
    </Card>
  );
}

/**
 * Feature toggles (savant-core's features::ALL), listed as they are, so a new one shows up here by
 * itself: an on/off choice as a switch, other choices as buttons, free text as a field.
 */
function FeaturesCard({ ctx }: { ctx: Ctx }) {
  const [features, setFeatures] = useState<FeatureSetting[] | null>(null);
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);
  useEffect(() => {
    api.listFeatures().then(setFeatures).catch(() => setFeatures(null));
  }, [ctx.version]);
  // Work a feature starts in the background when it's switched on (getting photo search ready).
  useEffect(() => {
    const off = events.photosDone(({ ok, message }) => (ok ? ctx.toast(message) : ctx.error(message)));
    return () => {
      off.then((stop) => stop());
    };
  }, []);
  if (!features?.length) return null;
  const set = async (name: string, value: string) => {
    setBusy(name);
    try {
      setFeatures(await api.setFeature(name, value));
      ctx.refresh();
    } catch (e) {
      ctx.error(errorText(e));
    } finally {
      setBusy(null);
    }
  };
  const label = (name: string) => name.replace(/_/g, " ").replace(/^./, (c) => c.toUpperCase());
  return (
    <Card icon={<FlaskConical />} title="Features">
      <p>Switches for features that are new or come in more than one way. Changes apply right away.</p>
      <div className="mt-3 divide-y divide-line rounded-lg border border-line">
        {features.map((f) => {
          const onOff = f.choices.length === 2 && f.choices.includes("on") && f.choices.includes("off");
          return (
            <div key={f.name} className="flex items-start gap-4 px-4 py-3">
              <div className="min-w-0 flex-1">
                <p className="text-[14px] font-medium text-ink">{label(f.name)}</p>
                <p className="text-[12.5px] text-ink-3">{f.about}</p>
                {f.source === "environment" && <p className="mt-1 text-[12px] text-ink-3">Set for now by SAVANT_FEATURE_{f.name.toUpperCase()}.</p>}
              </div>
              <div className="shrink-0 pt-0.5">
                {onOff ? (
                  <Switch on={f.value === "on"} label={label(f.name)} disabled={busy !== null} onChange={(on) => set(f.name, on ? "on" : "off")} />
                ) : f.choices.length ? (
                  <div className="flex gap-1">
                    {f.choices.map((c) => (
                      <button
                        key={c}
                        type="button"
                        disabled={busy !== null}
                        onClick={() => set(f.name, c)}
                        className={cn(
                          "rounded-lg border px-2.5 py-1 text-[12.5px]",
                          f.value === c ? "border-data/60 bg-data/5 font-medium text-ink" : "border-line-strong text-ink-2 hover:bg-hover",
                        )}
                      >
                        {c}
                      </button>
                    ))}
                  </div>
                ) : (
                  <div className="flex w-[260px] gap-2">
                    <TextInput
                      value={drafts[f.name] ?? f.value}
                      placeholder={f.default || "not set"}
                      onChange={(e) => setDrafts({ ...drafts, [f.name]: e.target.value })}
                    />
                    <Button size="sm" disabled={busy !== null || (drafts[f.name] ?? f.value) === f.value} onClick={() => set(f.name, drafts[f.name] ?? "")}>
                      Save
                    </Button>
                  </div>
                )}
              </div>
            </div>
          );
        })}
      </div>
    </Card>
  );
}

/**
 * Recordings are transcribed without a setting: Savant shows macOS's own prompt the first time it
 * meets one. This card appears only after a no, when System Settings is the one place to change it.
 */
function SpeechCard({ ctx }: { ctx: Ctx }) {
  const [status, setStatus] = useState<{ allowed: boolean; undecided: boolean; waiting: boolean } | null>(null);
  useEffect(() => {
    api.speechStatus().then(setStatus).catch(() => setStatus(null));
  }, [ctx.version]);
  if (!status || status.allowed || status.undecided || !status.waiting) return null;
  return (
    <Card icon={<Mic />} title="Recordings aren't transcribed">
      <p>
        macOS's Speech Recognition permission is off for Savant, so what's said in voice memos and videos can't be searched. Transcription runs on this
        Mac; nothing is sent anywhere.
      </p>
      <Button size="sm" className="mt-3" onClick={() => api.openSpeechSettings().catch((e) => ctx.error(errorText(e)))}>
        Open System Settings
      </Button>
    </Card>
  );
}

function Card({ icon, title, children }: { icon: ReactNode; title: string; children: ReactNode }) {
  return (
    <section className="rounded-xl border border-line bg-panel p-5 shadow-raise">
      <div className="mb-2 flex items-center gap-2.5 text-ink [&_svg]:size-[18px] [&>svg]:text-ink-3">
        {icon}
        <h2 className="text-[15.5px] font-semibold">{title}</h2>
      </div>
      <div className="text-[14px] leading-relaxed text-ink-2">{children}</div>
    </section>
  );
}
