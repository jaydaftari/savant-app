/** The Ask v2 command/event contract. All file access stays on the Rust side. */
import { api, type SearchResult, type StorageMode } from "@/lib/api";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Role = "user" | "assistant";
export type Part =
  { type: "text"; text: string } | { type: "tool"; id: string; name: string; args: unknown; output: string; error?: boolean; label: string };
export interface Message {
  id: string;
  parent: string | null;
  role: Role;
  parts: Part[];
  at: string;
  scope?: string[];
  model?: string;
  model_name?: string;
  provider?: string;
  sources?: string[];
  note?: string;
  failed?: boolean;
  /** An answer: milliseconds from being asked for to finished. */
  took_ms?: number;
  /** An answer: tokens the AI service counted (sent to it, written by it). */
  tokens?: { input: number; output: number };
}
export interface Chat {
  id: string;
  title: string;
  created: string;
  updated: string;
  current: string | null;
  messages: Message[];
}
export interface ChatSummary {
  id: string;
  title: string;
  updated: string;
}
export interface Reply {
  chatId: string;
  replyId: string;
}
export interface SentReply extends Reply {
  userId: string;
}
export interface ToolStep {
  path?: string | null;
  output?: string;
  error?: boolean;
  id: string;
  name: string;
  label: string;
}
export interface Approval {
  id: string;
  label: string;
  detail: string;
}
export type ChatEvent = Reply &
  (
    | { kind: "step"; tool: ToolStep }
    | { kind: "delta"; text: string }
    | { kind: "approval"; request: Approval }
    | { kind: "done"; message: Message }
    | { kind: "error"; error: string }
    | { kind: "title"; title: string }
  );

/** Local match hints may inspect archive; they never expand the model's scope. */
export async function searchWithModes(query: string, vaults: string[], includeArchive = false): Promise<{ result: SearchResult; modes: Record<string, StorageMode> }> {
  if (!vaults.length) throw new Error("Choose at least one vault to search.");
  const result = await api.search(query, vaults, includeArchive);
  const modes = await api.modesOf([...new Set(result.hits.map((hit) => hit.path))]);
  return { result, modes };
}

/** Keep archived snippets out of ordinary quick results. */
export function quickMatches(result: SearchResult, modes: Record<string, StorageMode>, includeArchive: boolean): SearchResult {
  const hits = [...new Map(result.hits.map((hit) => [hit.path, hit])).values()];
  return { ...result, hits: hits.filter((hit) => modes[hit.path] === "active" || (includeArchive && modes[hit.path] === "archive")) };
}

export async function quickSearch(query: string, vaults: string[], includeArchive: boolean): Promise<{ result: SearchResult }> {
  const { result, modes } = await searchWithModes(query, vaults, includeArchive);
  return { result: quickMatches(result, modes, includeArchive) };
}

export function archiveForReply(id: string): boolean {
  try { return localStorage.getItem(`savant.ask.archive.${id}`) === "true"; } catch { return false; }
}
export function rememberReplyArchive(id: string, include: boolean) {
  try { localStorage.setItem(`savant.ask.archive.${id}`, String(include)); } catch { /* Optional local preference. */ }
}

export const chatApi = {
  list: () => invoke<ChatSummary[]>("chat_list"),
  load: (id: string) => invoke<Chat>("chat_load", { id }),
  /** `photo`: one attached photo (base64), for finding a person; the model sees only its name. */
  send: (args: { chatId?: string; parentId?: string; text: string; vaults: string[]; model?: string; includeArchive?: boolean; photo?: { name: string; image: string } }) => invoke<SentReply>("chat_send", args),
  regenerate: (chatId: string, userId: string, model?: string, includeArchive = false, vaults?: string[]) => invoke<SentReply>("chat_regenerate", { chatId, userId, model, includeArchive, vaults }),
  edit: (chatId: string, messageId: string, text: string, includeArchive = false, vaults?: string[]) => invoke<SentReply>("chat_edit", { chatId, messageId, text, includeArchive, vaults }),
  stop: (chatId: string) => invoke<void>("chat_stop", { chatId }),
  show: (chatId: string, messageId: string) => invoke<Chat>("chat_show", { chatId, messageId }),
  rename: (chatId: string, title: string) => invoke<void>("chat_rename", { chatId, title }),
  delete: (chatId: string) => invoke<void>("chat_delete", { chatId }),
  approve: (chatId: string, requestId: string, allow: boolean) => invoke<void>("chat_approve", { chatId, requestId, allow }),
};

export function onChatEvent(handler: (event: ChatEvent) => void): Promise<UnlistenFn> {
  return listen<ChatEvent>("chat-event", (event) => handler(event.payload));
}

export function messageText(message: Message): string {
  return message.parts.flatMap((part) => (part.type === "text" ? [part.text] : [])).join("");
}

/** A damaged parent chain must never hang the window. */
export function chatBranch(chat: Chat, leaf = chat.current): Message[] {
  const byId = new Map(chat.messages.map((message) => [message.id, message]));
  const seen = new Set<string>();
  const branch: Message[] = [];
  while (leaf && !seen.has(leaf)) {
    seen.add(leaf);
    const message = byId.get(leaf);
    if (!message) break;
    branch.push(message);
    leaf = message.parent;
  }
  return branch.reverse();
}

export interface PendingReply extends Reply {
  userId?: string;
  text: string;
  steps: ToolStep[];
  approvals: (Approval & { decision?: boolean })[];
  status: "working" | "done" | "error";
  message?: Message;
  error?: string;
}

export function emptyReply(reply: Reply): PendingReply {
  return { ...reply, text: "", steps: [], approvals: [], status: "working" };
}

/** Events may arrive before the command returns its replyId. Never reset that early text. */
export function applyChatEvent(current: PendingReply | undefined, event: Exclude<ChatEvent, { kind: "title" }>): PendingReply {
  const reply = current ?? emptyReply(event);
  if (reply.status !== "working") return reply;
  switch (event.kind) {
    case "delta":
      return { ...reply, text: reply.text + event.text };
    case "step":
      return { ...reply, steps: [...reply.steps.filter((step) => step.id !== event.tool.id), event.tool] };
    case "approval":
      return { ...reply, approvals: reply.approvals.some((a) => a.id === event.request.id) ? reply.approvals : [...reply.approvals, event.request] };
    case "done":
      return { ...reply, status: "done", message: event.message };
    case "error":
      return { ...reply, status: "error", error: event.error };
  }
}
