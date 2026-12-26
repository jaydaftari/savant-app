import { PhotoResultIcon } from "@/components/chat-original-card";
/** Saved, branching conversations. The session listener survives leaving Ask so no streamed text or approval is lost. */
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { ChevronLeft, ChevronRight, PanelLeft, ShieldCheck } from "lucide-react";
import { LogoMark } from "@/components/brand/logo";
import { ServiceIcon } from "@/components/brand/service-icon";
import { ChatScopePicker } from "@/components/chat-scope-picker";
import { ChatAttach } from "@/components/chat-attach";
import { PHOTO_LIMIT, photoAt, photoFromBytes, pickPhoto, type PhotoAttachment } from "@/lib/people-api";
import { ChatComposer } from "@/components/chat-composer";
import { ChatMessage } from "@/components/chat-message";
import { ChatSidebar } from "@/components/chat-sidebar";
import { ModelPicker } from "@/components/model-picker";
import { Page, type Ctx } from "@/components/page";
import { fileQuestionFromRoute, fileQuestionRoute } from "@/components/preview-format";
import { FilePreview, Highlighted } from "@/components/preview";
import { Button, Dialog, Spinner } from "@/components/ui/kit";
import { AnswersCard } from "@/views/settings";
import { api, canAnswer, errorText, type AiStatus, type SearchHit, type SearchResult } from "@/lib/api";
import {
  applyChatEvent,
  archiveForReply,
  rememberReplyArchive,
  quickSearch,
  chatApi,
  chatBranch,
  emptyReply,
  messageText,
  onChatEvent,
  type Chat,
  type ChatSummary,
  type PendingReply,
  type Reply,
  type SentReply,
} from "@/lib/chat-api";
import { cn } from "@/lib/cn";
import { longDate, parts, pathDate, plural, serviceInfo, title } from "@/lib/display";

const SUGGESTIONS = ["Who do I email most?", "What did I do last week?", "Find my most recent invoice", "Who do I message most?"];
const expectedReplies = new Map<string, string>();
const OPEN_CHAT = "savant.ask.open-chat";
interface Session {
  replies: Record<string, PendingReply>;
  quick: Record<string, { searching: boolean; result?: SearchResult }>;
  versions: Record<string, number>;
  listVersion: number;
}
let session: Session = { replies: {}, quick: {}, versions: {}, listVersion: 0 };
const listeners = new Set<() => void>();
const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};
const snapshot = () => session;
function updateSession(update: Partial<Session>) {
  session = { ...session, ...update };
  listeners.forEach((listener) => listener());
}
let listening: Promise<void> | null = null;
function ensureListening(): Promise<void> {
  if (!listening)
    listening = onChatEvent((event) => {
      if (event.kind === "title") {
        updateSession({
          listVersion: session.listVersion + 1,
          versions: { ...session.versions, [event.chatId]: (session.versions[event.chatId] ?? 0) + 1 },
        });
        return;
      }
      const terminal = event.kind === "done" || event.kind === "error";
      updateSession({
        replies: { ...session.replies, [event.replyId]: applyChatEvent(session.replies[event.replyId], event) },
        ...(terminal
          ? { listVersion: session.listVersion + 1, versions: { ...session.versions, [event.chatId]: (session.versions[event.chatId] ?? 0) + 1 } }
          : {}),
      });
    })
      .then(() => undefined)
      .catch((error) => {
        listening = null;
        throw error;
      });
  // One listener for this window's lifetime, deliberately not tied to a view's mount.
  return listening;
}
function registerReply(reply: Reply, userId: string) {
  expectedReplies.set(reply.chatId, reply.replyId);
  updateSession({
    replies: { ...session.replies, [reply.replyId]: { ...(session.replies[reply.replyId] ?? emptyReply(reply)), userId } },
    versions: { ...session.versions, [reply.chatId]: (session.versions[reply.chatId] ?? 0) + 1 },
    listVersion: session.listVersion + 1,
  });
}
function rememberChat(id: string | null) {
  try {
    if (id) localStorage.setItem(OPEN_CHAT, id);
    else localStorage.removeItem(OPEN_CHAT);
  } catch {
    /* Storage may be unavailable. */
  }
}
function rememberedChat(): string | null {
  try {
    return localStorage.getItem(OPEN_CHAT);
  } catch {
    return null;
  }
}
type ModelChoice = Pick<AiStatus, "provider" | "model" | "chatgpt_model" | "chatgpt_model_name" | "compatible_model" | "claude_code_model">;
const choices = new Map<string, ModelChoice>();
const archives = new Map<string, boolean>();
function defaultScope(vaults: Ctx["status"]["vaults"]): string[] {
  const shared = vaults.filter((vault) => !vault.isolated).map((vault) => vault.id);
  return shared.length ? shared : vaults.slice(0, 1).map((vault) => vault.id);
}
function choiceOf(ai: AiStatus): ModelChoice {
  // Never cache connection readiness: keys and plan access may have changed since the last visit.
  return {
    provider: ai.provider,
    model: ai.model,
    chatgpt_model: ai.chatgpt_model,
    chatgpt_model_name: ai.chatgpt_model_name,
    compatible_model: ai.compatible_model,
    claude_code_model: ai.claude_code_model,
  };
}

export function AskView({ ctx }: { ctx: Ctx }) {
  const live = useSyncExternalStore(subscribe, snapshot);
  const [id, setId] = useState<string | null>(() => fileQuestionFromRoute(ctx.route) ? null : rememberedChat());
  const [chat, setChat] = useState<Chat | null>(null);
  const [chats, setChats] = useState<ChatSummary[]>([]);
  const [listLoading, setListLoading] = useState(true);
  const [listError, setListError] = useState("");
  const [loadError, setLoadError] = useState("");
  const [reload, setReload] = useState(0);
  const [query, setQuery] = useState("");
  const [photo, setPhoto] = useState<PhotoAttachment | null>(null);
  const [photoRequest, setPhotoRequest] = useState(0);
  const [attaching, setAttaching] = useState(false);
  const attachmentSequence = useRef(0);
  useEffect(() => () => { attachmentSequence.current++; }, []);
  const [scope, setScope] = useState<string[]>(() => defaultScope(ctx.status.vaults));
  const [includeArchive, setIncludeArchive] = useState(() => archives.get(id ?? "new") ?? false);
  const [ai, setAi] = useState<AiStatus | null>(null);
  // The answer_details feature: show when questions were sent, and each answer's time and tokens.
  const [answerDetails, setAnswerDetails] = useState(false);
  useEffect(() => {
    let live = true;
    api.listFeatures()
      .then((all) => { if (live) setAnswerDetails(all.some((f) => f.name === "answer_details" && f.value === "on")); })
      .catch(() => {});
    return () => { live = false; };
  }, [ctx.version]);
  const [aiLoaded, setAiLoaded] = useState(false);
  const [modelChoice, setModelChoice] = useState<ModelChoice | null>(() => choices.get(id ?? "new") ?? null);
  const [sidebar, setSidebar] = useState(true);
  const [starting, setStarting] = useState(false);
  const [switching, setSwitching] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [preview, setPreview] = useState<{ path: string; stems?: string[] } | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const stickToBottom = useRef(true);
  const selection = useRef(id);
  const commandBusy = useRef(false);
  const restored = useRef<string | null>(null);
  const loadSequence = useRef(0);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const selectedChat = chat?.id === id ? chat : null;
  const replies = Object.values(live.replies).filter((reply) => reply.chatId === id);
  const running = replies.find((reply) => reply.status === "working");
  const latestReply = running ?? replies.at(-1);
  const userId = latestReply?.userId ?? latestReply?.message?.parent;
  const overlay =
    latestReply &&
    (running ||
      (expectedReplies.get(latestReply.chatId) === latestReply.replyId &&
        !selectedChat?.messages.some((message) => message.id === latestReply.replyId)))
      ? latestReply
      : undefined;
  // Until the conversation reloads with the question just sent, keep showing it as it was: built
  // from a question it doesn't have yet, the branch would be empty, the whole chat would vanish for a
  // moment and the view would jump to the top.
  const sentKnown = !!userId && !!selectedChat?.messages.some((message) => message.id === userId);
  const branch = selectedChat ? chatBranch(selectedChat, overlay && userId && sentKnown ? userId : selectedChat.current) : [];
  const visible = [...branch];
  if (overlay)
    visible.push(
      overlay.message ?? {
        id: overlay.replyId,
        parent: userId ?? null,
        role: "assistant" as const,
        at: "",
        parts: [{ type: "text", text: overlay.text }],
        failed: overlay.status === "error",
        note: overlay.error,
      },
    );
  const busy = !!running || starting || switching;
  const loading = !!id && !selectedChat && !loadError;
  const remembered = ai && modelChoice ? { ...ai, ...modelChoice } : ai;
  // A chat remembers who answered it. When that one can't answer any more (signed out, key removed)
  // and the one chosen in Settings can, that one answers: the chat isn't left asking to be set up.
  const effectiveAi = remembered && !canAnswer(remembered) && canAnswer(ai) ? ai : remembered;
  // The catalog id for whoever answers: the plan's model, the compatible service's, or Claude's.
  const model =
    effectiveAi?.provider === "chatgpt"
      ? (effectiveAi.chatgpt_model ?? undefined)
      : effectiveAi?.provider === "compatible"
        ? (effectiveAi.compatible_model ?? undefined)
        : effectiveAi?.provider === "claudecode"
          ? (effectiveAi.claude_code_model ?? "claude-code:default")
          : effectiveAi?.model;
  const version = id ? (live.versions[id] ?? 0) : 0;

  useEffect(() => {
    let current = true;
    api
      .aiStatus()
      .then((status) => {
        if (current) setAi(status);
      })
      .catch((error) => {
        if (current) ctx.error(errorText(error));
      })
      .finally(() => {
        if (current) setAiLoaded(true);
      });
    return () => {
      current = false;
    };
  }, [ctx.version]);

  useEffect(() => {
    let current = true;
    void ensureListening()
      .then(() => chatApi.list())
      .then((items) => {
        if (current) {
          setChats(items);
          setListError("");
        }
      })
      .catch((error) => {
        if (current) setListError(errorText(error));
      })
      .finally(() => {
        if (current) setListLoading(false);
      });
    return () => {
      current = false;
    };
  }, [live.listVersion, reload, ctx.version]);

  useEffect(() => {
    const sequence = ++loadSequence.current;
    if (!id) {
      setChat(null);
      setLoadError("");
      return;
    }
    let current = true;
    setLoadError("");
    chatApi
      .load(id)
      .then((loaded) => {
        if (!current || sequence !== loadSequence.current) return;
        setChat(loaded);
        if (restored.current !== id) {
          restored.current = id;
          const savedBranch = chatBranch(loaded);
          const question = savedBranch.findLast((message) => message.role === "user");
          if (question?.scope) {
            const kept = question.scope.filter((vault) => ctx.status.vaults.some((v) => v.id === vault));
            setScope(kept.length ? kept : defaultScope(ctx.status.vaults));
          }
          const lastAnswer = savedBranch.findLast((message) => message.role === "assistant");
          if (lastAnswer) setIncludeArchive(archiveForReply(lastAnswer.id));
          const answer = savedBranch.findLast((message) => message.role === "assistant" && message.model);
          if (!choices.has(id) && answer?.model && (answer.provider === "anthropic" || answer.provider === "chatgpt")) {
            const choice: ModelChoice = {
              provider: answer.provider,
              model: answer.provider === "anthropic" ? answer.model : (ai?.model ?? ""),
              chatgpt_model: answer.provider === "chatgpt" ? answer.model : (ai?.chatgpt_model ?? null),
              chatgpt_model_name: answer.provider === "chatgpt" ? (answer.model_name ?? null) : null,
              compatible_model: ai?.compatible_model ?? null,
              claude_code_model: ai?.claude_code_model ?? null,
            };
            choices.set(id, choice);
            setModelChoice(choice);
          }
        }
      })
      .catch((error) => {
        if (current && sequence === loadSequence.current) setLoadError(errorText(error));
      });
    return () => {
      current = false;
    };
  }, [id, version, reload, ctx.version]);

  const vaultIds = ctx.status.vaults.map((vault) => vault.id).join("\n");
  const seenVaults = useRef(ctx.status.vaults.map((vault) => vault.id));
  useEffect(() => {
    const now = ctx.status.vaults;
    setScope((current) => {
      const next = [
      ...current.filter((vault) => now.some((v) => v.id === vault)),
      ...now.filter((v) => !v.isolated && !seenVaults.current.includes(v.id) && !current.includes(v.id)).map((v) => v.id),
      ];
      return next.length ? next : defaultScope(now);
    });
    seenVaults.current = now.map((vault) => vault.id);
  }, [vaultIds]);

  const lastText = visible.at(-1) ? messageText(visible.at(-1)!) : "";
  useEffect(() => {
    if (stickToBottom.current && scroller.current) scroller.current.scrollTop = scroller.current.scrollHeight;
  }, [id, visible.length, lastText, overlay?.steps.length, overlay?.approvals.length]);
  // Follow the conversation as it grows for any reason (an answer streaming in, photos and steps
  // loading after it), unless the person scrolled up to read.
  const follow = useRef<ResizeObserver | null>(null);
  const followContent = useCallback((node: HTMLDivElement | null) => {
    follow.current?.disconnect();
    follow.current = null;
    if (!node) return;
    follow.current = new ResizeObserver(() => {
      if (stickToBottom.current && scroller.current) scroller.current.scrollTop = scroller.current.scrollHeight;
    });
    follow.current.observe(node);
  }, []);

  const select = (next: string | null) => {
    if (commandBusy.current || (next !== null && next === id)) return;
    loadSequence.current++;
    selection.current = next;
    restored.current = null;
    setId(next);
    rememberChat(next);
    setChat(null);
    setQuery("");
    attachmentSequence.current++;
    setPhoto(null);
    setPhotoRequest(0);
    setAttaching(false);
    setPreview(null);
    setLoadError("");
    setModelChoice(choices.get(next ?? "new") ?? null);
    setIncludeArchive(archives.get(next ?? "new") ?? false);
    stickToBottom.current = true;
    if (!next) setScope(defaultScope(ctx.status.vaults));
  };
  // A file handoff always starts a new draft. Its explicit path stays visible in the question
  // and is saved/replayed through the existing chat text contract. Nothing is sent on navigation.
  const consumedRoute = useRef<Ctx["route"] | null>(null);
  useEffect(() => {
    const initial = fileQuestionFromRoute(ctx.route);
    if (!initial || consumedRoute.current === ctx.route || starting) return;
    consumedRoute.current = ctx.route;
    select(null);
    setQuery(initial.question);
    const vault = parts(initial.path)[0];
    if (ctx.status.vaults.some((v) => v.id === vault)) setScope([vault]);
    const focus = window.setTimeout(() => {
      const input = document.querySelector<HTMLTextAreaElement>('textarea[aria-label="Message"]');
      input?.focus();
      input?.setSelectionRange(initial.cursor, initial.cursor);
    }, 0);
    return () => window.clearTimeout(focus);
  }, [ctx.route, starting]);

  const report = (error: unknown) => ctx.error(errorText(error));
  const copyLast = () => {
    const answer = visible.findLast((message) => message.role === "assistant");
    if (answer)
      void api
        .copyText(messageText(answer))
        .then(() => ctx.toast("Answer copied"))
        .catch(report);
  };
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "n") {
        event.preventDefault();
        select(null);
      }
      if ((event.metaKey || event.ctrlKey) && event.shiftKey && event.key.toLowerCase() === "c") {
        event.preventDefault();
        copyLast();
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  });

  const start = async (work: () => Promise<Reply | SentReply>, parent?: string, first?: { text: string; scope: string[] }, archive = includeArchive): Promise<boolean> => {
    if (commandBusy.current || busy || loading || loadError || !scope.length || !canAnswer(effectiveAi)) return false;
    commandBusy.current = true;
    setStarting(true);
    stickToBottom.current = true;
    try {
      await ensureListening();
      // A quick search is only for the first question, never a follow-up, edit or regeneration.
      const quick = first
        ? quickSearch(first.text, first.scope, archive)
            .catch((error: unknown) => ({ error }))
        : null;
      const reply = await work();
      const question = "userId" in reply ? reply.userId : parent!;
      registerReply(reply, question);
      rememberReplyArchive(reply.replyId, archive);
      if (first && quick) {
        updateSession({ quick: { ...session.quick, [question]: { searching: true } } });
        void quick.then((outcome) => {
          updateSession({
            quick: { ...session.quick, [question]: { searching: false, ...("result" in outcome ? outcome : {}) } },
          });
          if ("error" in outcome && mounted.current) report(outcome.error);
        });
      }
      if (effectiveAi) choices.set(reply.chatId, choiceOf(effectiveAi));
      archives.set(reply.chatId, archive);
      rememberChat(reply.chatId);
      if (mounted.current) {
        selection.current = reply.chatId;
        setId(reply.chatId);
        setQuery("");
      }
      return true;
    } catch (error) {
      if (mounted.current) report(error);
      return false;
    } finally {
      commandBusy.current = false;
      if (mounted.current) setStarting(false);
    }
  };
  const send = (text = query) => {
    if (!text.trim() && !photo) return;
    const asked = [...scope];
    // An attached photo goes with the message, like in ChatGPT: Ask finds that person and reads the
    // rest of the request ("3 photos in a convocation gown"). The photo stays on this Mac.
    const attached = photo ? { name: photo.name, image: photo.image } : undefined;
    void start(
      () => chatApi.send({ chatId: id ?? undefined, parentId: selectedChat?.current ?? undefined, text: text.trim(), vaults: asked, model, includeArchive, photo: attached }),
      undefined,
      !id && !attached ? { text: text.trim(), scope: asked } : undefined,
    ).then((sent) => {
      if (sent && attached) { attachmentSequence.current++; setPhoto(null); setPhotoRequest(0); }
    });
  };
  const stop = async () => {
    if (!id || stopping) return;
    setStopping(true);
    try {
      await chatApi.stop(id);
    } catch (error) {
      report(error);
    } finally {
      setStopping(false);
    }
  };
  const show = async (messageId: string) => {
    if (!id || busy || commandBusy.current) return;
    commandBusy.current = true;
    setSwitching(true);
    loadSequence.current++;
    try {
      const shown = await chatApi.show(id, messageId);
      if (mounted.current && selection.current === id) {
        expectedReplies.delete(id);
        setChat(shown);
      }
    } catch (error) {
      report(error);
    } finally {
      commandBusy.current = false;
      if (mounted.current) setSwitching(false);
    }
  };
  const approve = async (replyId: string, requestId: string, allow: boolean) => {
    if (!id) return;
    await chatApi.approve(id, requestId, allow);
    const reply = session.replies[replyId];
    if (reply)
      updateSession({
        replies: {
          ...session.replies,
          [replyId]: {
            ...reply,
            approvals: reply.approvals.map((request) => (request.id === requestId ? { ...request, decision: allow } : request)),
          },
        },
      });
  };
  const pickerCtx: Ctx = {
    ...ctx,
    refresh: () => {
      const selected = id ?? "new";
      void api
        .aiStatus()
        .then((status) => {
          const choice = choiceOf(status);
          choices.set(selected, choice);
          if (mounted.current) {
            setAi(status);
            if ((selection.current ?? "new") === selected) setModelChoice(choice);
          }
          ctx.refresh();
        })
        .catch(report);
    },
  };
  const aside = preview ? (
    <FilePreview
      path={preview.path}
      version={ctx.version}
      onAsk={(path) => ctx.navigate(fileQuestionRoute(path))}
      highlight={preview.stems}
      onClose={() => setPreview(null)}
      onOpen={(path) => setPreview((current) => ({ path, stems: current?.stems }))}
      onError={ctx.error}
    />
  ) : undefined;
  const headerRight = (
    <div className="flex flex-wrap items-center justify-end gap-3">
      <ChatScopePicker ctx={ctx} vaults={ctx.status.vaults} scope={scope} onChange={setScope} includeArchive={includeArchive} disabled={busy} onArchiveChange={(include) => { setIncludeArchive(include); archives.set(id ?? "new", include); }} />
      {effectiveAi && <ModelPicker ctx={pickerCtx} ai={effectiveAi} />}
    </div>
  );
  const attach = async (read: () => Promise<PhotoAttachment | null>) => {
    const sequence = ++attachmentSequence.current;
    setAttaching(true);
    try {
      const next = await read();
      if (sequence === attachmentSequence.current && next) { setPhoto(next); setPhotoRequest(0); }
    } catch (error) { if (sequence === attachmentSequence.current) report(error); }
    finally { if (sequence === attachmentSequence.current) setAttaching(false); }
  };
  const attachFiles = (files: File[]) => void attach(async () => {
    if (files.length !== 1) throw new Error("Attach one photo at a time.");
    const file = files[0];
    if (file.size > PHOTO_LIMIT) throw new Error("Choose a photo smaller than 20 MB.");
    return photoFromBytes(file.name, new Uint8Array(await file.arrayBuffer()));
  });
  const composer = (
    <>
      {photo && <ChatAttach ctx={ctx} chatId={id} parentId={selectedChat?.current ?? null} onRecorded={(chatId) => {
        // The search is now part of the conversation: show that conversation, and drop the attachment.
        rememberChat(chatId);
        selection.current = chatId;
        setId(chatId);
        updateSession({ listVersion: session.listVersion + 1, versions: { ...session.versions, [chatId]: (session.versions[chatId] ?? 0) + 1 } });
        attachmentSequence.current++;
        setPhoto(null);
        setPhotoRequest(0);
      }} photo={photo} request={photoRequest} vaults={scope} includeArchive={includeArchive} disabled={busy || loading || !!loadError} onRemove={() => { attachmentSequence.current++; setPhoto(null); setPhotoRequest(0); setAttaching(false); }} onOpen={(path) => setPreview({ path })} onError={ctx.error} />}
      {attaching && <p role="status" className="mb-2 text-[13px] text-ink-3">Attaching photo…</p>}
      <ChatComposer
        value={query}
        hasPhoto={!!photo}
        canSend={canAnswer(effectiveAi)}
        onAttach={() => void attach(() => pickPhoto(ctx.status.root))}
        onPhotoFiles={attachFiles}
        onPhotoPaths={(paths) => void attach(async () => {
          if (paths.length !== 1) throw new Error("Attach one photo at a time.");
          return photoAt(paths[0], ctx.status.root);
        })}
        onAttachmentError={report}
        onChange={setQuery}
        onSend={() => send()}
        onStop={() => void stop()}
        streaming={!!running}
        disabled={attaching || starting || switching || loading || !!loadError}
        noScope={!scope.length}
      />
      {stopping && (
        <p role="status" className="mt-2 text-center text-[12px] text-ink-3">
          Stopping and saving the answer…
        </p>
      )}
      {!canAnswer(effectiveAi) && <div className="mt-4"><p className="mb-3 text-[13px] text-ink-2">Attach a photo to find a person on this Mac, or connect an AI for written answers.</p><AnswersCard ctx={pickerCtx} /></div>}
      {effectiveAi && <PlanNote ai={effectiveAi} ctx={ctx} />}
    </>
  );
  if (!aiLoaded)
    return (
      <Page ctx={ctx} title="Ask">
        <div className="flex justify-center p-10">
          <Spinner />
        </div>
      </Page>
    );
  return (
    <Page
      ctx={ctx}
      title={
        <span className="flex items-center gap-2">
          <button
            type="button"
            aria-label={sidebar ? "Hide chats" : "Show chats"}
            aria-expanded={sidebar}
            onClick={() => setSidebar(!sidebar)}
            className="rounded p-1 text-ink-3 hover:bg-fill"
          >
            <PanelLeft className="size-4" />
          </button>
          Ask
        </span>
      }
      headerRight={headerRight}
      aside={aside}
    >
      <div className="absolute inset-0 flex min-h-0">
        {sidebar && (
          <ChatSidebar
            chats={chats}
            current={id}
            loading={listLoading}
            disabled={starting || switching}
            working={
              new Set(
                Object.values(live.replies)
                  .filter((reply) => reply.status === "working")
                  .map((reply) => reply.chatId),
              )
            }
            onNew={() => select(null)}
            onSelect={select}
            onRename={async (chatId, name) => {
              try {
                await chatApi.rename(chatId, name);
                updateSession({ listVersion: session.listVersion + 1 });
                setChat((current) => (current?.id === chatId ? { ...current, title: name } : current));
              } catch (error) {
                report(error);
                throw error;
              }
            }}
            onDelete={async (chatId) => {
              try {
                await chatApi.delete(chatId);
                const questions = new Set(
                  Object.values(session.replies)
                    .filter((reply) => reply.chatId === chatId)
                    .map((reply) => reply.userId),
                );
                updateSession({
                  listVersion: session.listVersion + 1,
                  replies: Object.fromEntries(Object.entries(session.replies).filter(([, reply]) => reply.chatId !== chatId)),
                  quick: Object.fromEntries(Object.entries(session.quick).filter(([question]) => !questions.has(question))),
                });
                choices.delete(chatId);
                expectedReplies.delete(chatId);
                if (selection.current === chatId) select(null);
              } catch (error) {
                report(error);
                throw error;
              }
            }}
          />
        )}
        <div className="flex min-w-0 flex-1 flex-col">
          {listError && (
            <div role="alert" className="border-b border-line px-4 py-2 text-[13px] text-ink-2">
              Chats could not be loaded: {listError}{" "}
              <button type="button" onClick={() => setReload((n) => n + 1)} className="text-data">
                Try again
              </button>
            </div>
          )}
          {loadError && (
            <div role="alert" className="border-b border-line px-4 py-3 text-[14px] text-ink-2">
              {loadError}{" "}
              <button type="button" onClick={() => setReload((n) => n + 1)} className="text-data">
                Try again
              </button>{" "}
              ·{" "}
              <button type="button" onClick={() => select(null)} className="text-data">
                New chat
              </button>
            </div>
          )}
          <div
            ref={scroller}
            className="min-h-0 flex-1 overflow-y-auto"
            onScroll={() => {
              const node = scroller.current;
              if (node) stickToBottom.current = node.scrollHeight - node.scrollTop - node.clientHeight < 80;
            }}
          >
            {loading ? (
              <div className="flex justify-center p-10">
                <Spinner />
              </div>
            ) : !id ? (
              <div className="mx-auto flex min-h-full max-w-[760px] flex-col items-center justify-center px-6 py-10">
                <LogoMark size={44} animated />
                <h2 className="mt-5 mb-6 text-center text-[26px] font-semibold tracking-[-0.02em] text-ink">Ask anything about your digital life.</h2>
                <div className="w-full">{composer}</div>
                <div className="mt-4 flex flex-wrap justify-center gap-2">
                  {SUGGESTIONS.map((suggestion) => (
                    <button
                      key={suggestion}
                      type="button"
                      disabled={starting || !scope.length || !canAnswer(effectiveAi)}
                      onClick={() => {
                        setQuery(suggestion);
                        send(suggestion);
                      }}
                      className="rounded-full border border-line bg-panel px-3.5 py-1.5 text-[13.5px] text-ink-2 hover:border-line-strong hover:text-ink disabled:opacity-40"
                    >
                      {suggestion}
                    </button>
                  ))}
                </div>
              </div>
            ) : (
              <div ref={followContent} className="mx-auto max-w-[760px] px-6 pt-6">
                {selectedChat && <h2 className="mb-6 truncate text-[13px] text-ink-3">{selectedChat.title}</h2>}
                {visible.map((message) => {
                  const question = selectedChat?.messages.find((m) => m.id === message.parent);
                  const quick = message.parent ? live.quick[message.parent] : undefined;
                  const open = (path: string) => setPreview({ path, stems: quick?.result?.stems });
                  const pending = overlay?.replyId === message.id ? overlay : undefined;
                  const failure = live.replies[message.id]?.status === "error" ? live.replies[message.id] : undefined;
                  return (
                    <div key={message.id}>
                      <ChatMessage
                        ctx={ctx}
                        details={answerDetails}
                        message={message}
                        question={question ? messageText(question) : ""}
                        siblings={selectedChat?.messages.filter((sibling) => sibling.parent === message.parent) ?? [message]}
                        pending={pending ?? failure}
                        more={quick?.result?.hits.map((hit) => hit.path)}
                        active={preview?.path ?? null}
                        disabled={busy || loading || !!loadError}
                        canRun={scope.length > 0 && canAnswer(effectiveAi)}
                        onOpen={open}
                        onError={ctx.error}
                        onEdit={(text) => start(() => chatApi.edit(id!, message.id, text, includeArchive, [...scope]))}
                        onRegenerate={() => {
                          if (message.parent) void start(() => chatApi.regenerate(id!, message.parent!, model, includeArchive, [...scope]), message.parent);
                        }}
                        onShow={(messageId) => void show(messageId)}
                        onApprove={(requestId, allow) => approve(message.id, requestId, allow)}
                      />
                      {pending?.status === "working" && quick?.result && (
                        <Results
                          result={quick.result}
                          exclude={new Set()}
                          answered
                          heading="Matches in your drive"
                          active={preview?.path ?? null}
                          onOpen={open}
                        />
                      )}
                    </div>
                  );
                })}
                {starting && (
                  <p role="status" className="mb-6 flex items-center gap-2 text-[14px] text-ink-3">
                    <Spinner /> Starting answer…
                  </p>
                )}
              </div>
            )}
          </div>
          {effectiveAi && !canAnswer(effectiveAi) && (
            <p className="px-6 py-2 text-[13px] text-ink-3">
              This chat’s model is not connected. Choose an available model above or connect it in Settings.
            </p>
          )}
          {id && <div className="mx-auto w-full max-w-[760px] shrink-0 px-6 pt-3 pb-5">{composer}</div>}
        </div>
      </div>
    </Page>
  );
}

function Results({
  result,
  exclude,
  answered,
  heading,
  active,
  onOpen,
}: {
  result: SearchResult;
  exclude: Set<string>;
  /** The AI is answering: no keyword matches is nothing to report. */
  answered: boolean;
  heading?: string;
  active: string | null;
  onOpen: (path: string) => void;
}) {
  const hits = result.hits.filter((h) => !exclude.has(h.path));
  if (!result.hits.length && answered) return null;
  if (!result.hits.length) {
    return (
      <div className="rounded-xl border border-line bg-[#fbfcfd] px-5 py-4 text-[14.5px] text-ink-2">
        <p className="font-medium text-ink">Nothing found.</p>
        <p className="mt-1">
          Searched {plural(result.files_searched, "file")} for {result.terms.map((t) => `“${t}”`).join(", ") || "your words"}. Try other words, or a
          name.
        </p>
      </div>
    );
  }
  if (!hits.length) return null;
  return (
    <div>
      <p className="mb-2 text-[15px] font-medium text-ink">
        {heading ?? `Found in ${plural(hits.length, "place")}`}
        <span className="ml-2 text-[13px] font-normal text-ink-3">
          {plural(hits.length, "match", "matches")} · searched {plural(result.files_searched, "file")}
        </span>
      </p>
      <MatchRow>
        {hits.map((hit, i) => (
          <SourceCard key={hit.path} hit={hit} index={i + 1} terms={result.stems} active={active === hit.path} onOpen={() => onOpen(hit.path)} />
        ))}
      </MatchRow>
      <p className="mt-4 flex items-center gap-1.5 text-[12.5px] text-ink-3">
        <ShieldCheck className="size-3.5" /> Searched on this Mac.
      </p>
    </div>
  );
}

/**
 * Matches side by side in one row that scrolls sideways: cards slide in one after another and snap
 * into place; edges fade and arrows appear when there's more on that side.
 */
function MatchRow({ children }: { children: React.ReactNode }) {
  const row = useRef<HTMLDivElement>(null);
  const [more, setMore] = useState({ left: false, right: false });
  const measure = useCallback(() => {
    const node = row.current;
    if (node) setMore({ left: node.scrollLeft > 4, right: node.scrollLeft + node.clientWidth < node.scrollWidth - 4 });
  }, []);
  useEffect(() => {
    const node = row.current;
    if (!node) return;
    measure();
    const resized = new ResizeObserver(measure);
    resized.observe(node);
    return () => resized.disconnect();
  }, [measure]);
  const page = (direction: 1 | -1) => row.current?.scrollBy({ left: direction * row.current.clientWidth * 0.85, behavior: "smooth" });
  const arrow = "absolute top-1/2 z-10 flex size-8 -translate-y-1/2 items-center justify-center rounded-full border border-line bg-panel text-ink-2 shadow-raise opacity-0 transition-opacity duration-200 group-hover/row:opacity-100 focus-visible:opacity-100 hover:text-ink";
  return (
    <div className="group/row relative -mx-1">
      <div
        ref={row}
        onScroll={measure}
        className="no-scrollbar flex snap-x snap-mandatory scroll-px-1 gap-3 overflow-x-auto scroll-smooth px-1 pt-1 pb-3"
      >
        {children}
      </div>
      <div className={cn("pointer-events-none absolute inset-y-0 left-0 w-10 bg-gradient-to-r from-panel to-transparent transition-opacity duration-300", more.left ? "opacity-100" : "opacity-0")} />
      <div className={cn("pointer-events-none absolute inset-y-0 right-0 w-14 bg-gradient-to-l from-panel to-transparent transition-opacity duration-300", more.right ? "opacity-100" : "opacity-0")} />
      {more.left && (
        <button type="button" aria-label="Earlier matches" onClick={() => page(-1)} className={cn(arrow, "left-0")}>
          <ChevronLeft className="size-4" />
        </button>
      )}
      {more.right && (
        <button type="button" aria-label="More matches" onClick={() => page(1)} className={cn(arrow, "right-0")}>
          <ChevronRight className="size-4" />
        </button>
      )}
    </div>
  );
}

function SourceCard({ hit, index, terms, active, onOpen }: { hit: SearchHit; index: number; terms: string[]; active: boolean; onOpen: () => void }) {
  const p = parts(hit.path);
  const service = p[1] ? serviceInfo(p[1]) : null;
  const date = pathDate(hit.path);
  return (
    <button
      type="button"
      onClick={onOpen}
      style={{ animationDelay: `${Math.min(index - 1, 8) * 55}ms` }}
      className={cn(
        "flex w-[264px] shrink-0 snap-start animate-card-in flex-col rounded-xl border bg-panel p-3.5 text-left shadow-raise transition-[border-color,box-shadow,translate] duration-200 hover:-translate-y-0.5",
        active ? "border-data/50 shadow-glow-data" : "border-line hover:border-line-strong",
      )}
    >
      <div className="flex items-center gap-2">
        <span className="flex size-5 shrink-0 items-center justify-center rounded-full bg-fill-strong text-[11px] font-semibold text-ink-2">{index}</span>
        <PhotoResultIcon path={hit.path} size={18} photoSize={40} />
        <p className="min-w-0 flex-1 truncate text-[14px] font-semibold text-ink" title={title(hit.path)}>
          {title(hit.path)}
        </p>
      </div>
      <p className="mt-1 flex items-center gap-1.5 truncate text-[12px] text-ink-3">
        {service?.icon && <ServiceIcon service={service.icon} size={12} variant="glyph" />}
        <span className="truncate">{[service?.label, p[2], date && longDate(date)].filter(Boolean).join(" · ")}</span>
      </p>
      <div className="mt-2 flex-1 space-y-1">
        {hit.lines
          .filter((l) => !/^(---|message_id|thread_id|attachments|labels):?/.test(l.text))
          .slice(0, 2)
          .map((l) => (
            <p key={l.line} className="line-clamp-2 text-[12.5px] leading-snug text-ink-2">
              <Highlighted text={l.text.replace(/^(\w+): "(.*)"$/, "$1: $2")} terms={terms} />
            </p>
          ))}
      </div>
      <span className="mt-2.5 text-[12.5px] font-medium text-data">Open →</span>
    </button>
  );
}

const WELCOMED = "savant.chatgpt-plan-welcomed";

/**
 * "Using ChatGPT plan · Manage usage" by the composer when answers use the person's ChatGPT plan,
 * and once, the first time, a note explaining it (as OpenAI's Sign in with ChatGPT guidelines ask).
 */
function PlanNote({ ai, ctx }: { ai: AiStatus; ctx: Ctx }) {
  const [welcomed, setWelcomed] = useState(() => {
    try {
      return localStorage.getItem(WELCOMED) === "1";
    } catch {
      return true;
    }
  });
  if (ai.provider !== "chatgpt" || !ai.chatgpt.plan) return null;
  const manage = () => api.openLink(ai.manage_usage_url).catch((e) => ctx.error(errorText(e)));
  const dismiss = () => {
    try {
      localStorage.setItem(WELCOMED, "1");
    } catch {
      // Private mode: it shows again next time, which is fine.
    }
    setWelcomed(true);
  };
  return (
    <>
      <p className="mt-2.5 text-center text-[12.5px] text-ink-3">
        Using ChatGPT plan
        {ai.chatgpt_model_name ? ` · ${ai.chatgpt_model_name}` : ""} ·{" "}
        <button type="button" className="font-medium text-data hover:underline" onClick={manage}>
          Manage usage
        </button>
      </p>
      {!welcomed && (
        <Dialog
          open
          onClose={dismiss}
          title="You're using your ChatGPT plan"
          width={460}
          footer={
            <Button variant="primary" onClick={dismiss}>
              Got it
            </Button>
          }
        >
          <p className="text-[14px] leading-relaxed text-ink-2">
            Eligible usage in Savant uses your ChatGPT plan. Only what the answer reads from your drive is sent, and Savant can't see your ChatGPT
            conversations. You can{" "}
            <button type="button" className="font-medium text-data hover:underline" onClick={manage}>
              manage usage
            </button>{" "}
            in your ChatGPT settings.
          </p>
        </Dialog>
      )}
    </>
  );
}
