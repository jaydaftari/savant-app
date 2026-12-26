import { useState } from "react";
import { Check, Pencil, Plus, Search, Trash2, X } from "lucide-react";
import { Button, Dialog, Spinner, TextInput } from "@/components/ui/kit";
import type { ChatSummary } from "@/lib/chat-api";
import { cn } from "@/lib/cn";

/** Local calendar boundaries, including daylight-saving changes. */
export function chatDateGroup(updated: string, now = new Date()): string {
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const yesterday = new Date(today);
  yesterday.setDate(today.getDate() - 1);
  const week = new Date(today);
  week.setDate(today.getDate() - 7);
  const date = new Date(updated);
  return date >= today ? "Today" : date >= yesterday ? "Yesterday" : date >= week ? "Previous 7 days" : "Older";
}

export function ChatSidebar({
  chats,
  current,
  loading,
  disabled,
  working,
  onNew,
  onSelect,
  onRename,
  onDelete,
}: {
  chats: ChatSummary[];
  current: string | null;
  loading: boolean;
  disabled: boolean;
  working: Set<string>;
  onNew: () => void;
  onSelect: (id: string) => void;
  onRename: (id: string, title: string) => Promise<void>;
  onDelete: (id: string) => Promise<void>;
}) {
  const [query, setQuery] = useState("");
  const [editing, setEditing] = useState<string | null>(null);
  const [title, setTitle] = useState("");
  const [deleting, setDeleting] = useState<ChatSummary | null>(null);
  const [saving, setSaving] = useState(false);
  const filtered = chats.filter((chat) => chat.title.toLocaleLowerCase().includes(query.toLocaleLowerCase()));
  const rename = async (id: string) => {
    if (!title.trim() || saving) return;
    setSaving(true);
    try {
      await onRename(id, title.trim());
      setEditing(null);
    } catch {
      /* Parent reports the error; keep the draft. */
    } finally {
      setSaving(false);
    }
  };
  return (
    <nav aria-label="Chats" className="flex h-full w-[260px] shrink-0 flex-col border-r border-line bg-void p-3">
      <Button onClick={onNew} disabled={disabled} className="justify-start">
        <Plus /> New chat <span className="ml-auto text-[12px] text-ink-3">⌘N</span>
      </Button>
      <label className="my-3 flex items-center gap-2 rounded-lg border border-line bg-panel px-2.5">
        <Search className="size-3.5 shrink-0 text-ink-3" />
        <input
          aria-label="Search chats"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder="Search chats"
          className="h-9 min-w-0 bg-transparent text-[13px] outline-none"
        />
      </label>
      <div className="min-h-0 flex-1 overflow-y-auto">
        {loading && (
          <div className="flex justify-center py-3">
            <Spinner />
          </div>
        )}
        {!loading && !filtered.length && (
          <p className="p-2 text-[13px] text-ink-3">{query ? "No matching chats." : "Your conversations will appear here."}</p>
        )}
        {["Today", "Yesterday", "Previous 7 days", "Older"].map((group) => {
          const items = filtered.filter((chat) => chatDateGroup(chat.updated) === group);
          return (
            items.length > 0 && (
              <section key={group} className="mb-4">
                <h2 className="px-2 pb-1 text-[12px] font-medium text-ink-3">{group}</h2>
                {items.map((chat) => (
                  <div key={chat.id} className={cn("group flex items-center rounded-lg", current === chat.id ? "bg-data/8" : "hover:bg-hover")}>
                    {editing === chat.id ? (
                      <form
                        className="flex min-w-0 items-center gap-1 p-1"
                        onSubmit={(event) => {
                          event.preventDefault();
                          void rename(chat.id);
                        }}
                      >
                        <TextInput
                          autoFocus
                          aria-label="Chat title"
                          value={title}
                          disabled={saving}
                          onChange={(event) => setTitle(event.target.value)}
                          onKeyDown={(event) => {
                            if (event.key === "Escape") {
                              event.stopPropagation();
                              setEditing(null);
                            }
                          }}
                          className="h-8 min-w-0"
                        />
                        <button type="submit" aria-label="Save title" disabled={saving || !title.trim()} className="p-1 disabled:opacity-40">
                          <Check className="size-4" />
                        </button>
                        <button type="button" aria-label="Cancel rename" disabled={saving} onClick={() => setEditing(null)} className="p-1">
                          <X className="size-4" />
                        </button>
                      </form>
                    ) : (
                      <>
                        <button
                          type="button"
                          disabled={disabled}
                          aria-current={current === chat.id ? "page" : undefined}
                          onClick={() => onSelect(chat.id)}
                          title={chat.title}
                          className="min-w-0 flex-1 truncate px-2 py-2 text-left text-[13.5px] text-ink disabled:opacity-50"
                        >
                          {chat.title || "Untitled chat"}
                        </button>
                        {working.has(chat.id) && <Spinner className="mr-1 size-3" />}
                        <div className="flex opacity-0 group-hover:opacity-100 group-focus-within:opacity-100">
                          <button
                            type="button"
                            aria-label={`Rename ${chat.title}`}
                            disabled={disabled}
                            onClick={() => {
                              setEditing(chat.id);
                              setTitle(chat.title);
                            }}
                            className="rounded p-1 text-ink-3 hover:text-ink"
                          >
                            <Pencil className="size-3.5" />
                          </button>
                          <button
                            type="button"
                            aria-label={`Delete ${chat.title}`}
                            disabled={disabled || working.has(chat.id)}
                            onClick={() => setDeleting(chat)}
                            className="rounded p-1 text-ink-3 hover:text-deny disabled:opacity-30"
                          >
                            <Trash2 className="size-3.5" />
                          </button>
                        </div>
                      </>
                    )}
                  </div>
                ))}
              </section>
            )
          );
        })}
      </div>
      <Dialog
        open={!!deleting}
        onClose={() => {
          if (!saving) setDeleting(null);
        }}
        title="Delete chat?"
        width={380}
        footer={
          <>
            <Button disabled={saving} onClick={() => setDeleting(null)}>
              Cancel
            </Button>
            <Button
              variant="danger"
              busy={saving}
              disabled={!!deleting && working.has(deleting.id)}
              onClick={async () => {
                if (!deleting || saving) return;
                setSaving(true);
                try {
                  await onDelete(deleting.id);
                  setDeleting(null);
                } catch {
                  /* Parent reports the error. */
                } finally {
                  setSaving(false);
                }
              }}
            >
              Delete
            </Button>
          </>
        }
      >
        <p className="text-[14px] text-ink-2">“{deleting?.title}” will be deleted, including all its versions. This cannot be undone.</p>
      </Dialog>
    </nav>
  );
}
