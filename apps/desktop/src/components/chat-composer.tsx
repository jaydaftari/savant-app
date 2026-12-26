import { useEffect, useRef } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { ArrowUp, Paperclip, Square } from "lucide-react";

export function ChatComposer({
  value,
  onChange,
  onSend,
  onStop,
  streaming,
  disabled,
  noScope,
  onAttach,
  onPhotoFiles,
  onPhotoPaths,
  onAttachmentError,
  hasPhoto = false,
  canSend = true,
}: {
  value: string;
  onChange: (value: string) => void;
  onSend: () => void;
  onStop: () => void;
  streaming: boolean;
  disabled: boolean;
  noScope: boolean;
  onAttach?: () => void;
  onPhotoFiles?: (files: File[]) => void;
  onPhotoPaths?: (paths: string[]) => void;
  onAttachmentError?: (error: unknown) => void;
  hasPhoto?: boolean;
  canSend?: boolean;
}) {
  const input = useRef<HTMLTextAreaElement>(null);
  const form = useRef<HTMLFormElement>(null);
  const drop = useRef({ onPhotoPaths, onAttachmentError, disabled, streaming });
  drop.current = { onPhotoPaths, onAttachmentError, disabled, streaming };
  useEffect(() => {
    let current = true;
    const off = getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (!current || payload.type !== "drop" || drop.current.disabled || drop.current.streaming) return;
      const bounds = form.current?.getBoundingClientRect();
      const scale = window.devicePixelRatio || 1;
      const x = payload.position.x / scale, y = payload.position.y / scale;
      if (bounds && x >= bounds.left && x <= bounds.right && y >= bounds.top && y <= bounds.bottom) drop.current.onPhotoPaths?.(payload.paths);
    });
    void off.catch((error) => { if (current) drop.current.onAttachmentError?.(error); });
    return () => { current = false; void off.then((stop) => stop(), () => {}); };
  }, []);
  useEffect(() => {
    if (!input.current) return;
    input.current.style.height = "auto";
    input.current.style.height = `${Math.min(input.current.scrollHeight, 200)}px`;
  }, [value]);
  return (
    <div>
      <form
        ref={form}
        onSubmit={(event) => {
          event.preventDefault();
          if (canSend && !disabled && !noScope && !streaming && (value.trim() || hasPhoto)) onSend();
        }}
        onPaste={(event) => {
          const files = Array.from(event.clipboardData.files);
          if (files.length && onPhotoFiles) {
            event.preventDefault();
            if (!disabled && !streaming) onPhotoFiles(files);
          }
        }}
        onDragOver={(event) => { if (event.dataTransfer.types.includes("Files")) event.preventDefault(); }}
        onDrop={(event) => {
          if (!event.dataTransfer.files.length) return;
          event.preventDefault();
          if (!disabled && !streaming) onPhotoFiles?.(Array.from(event.dataTransfer.files));
        }}
        className="flex items-end gap-2 rounded-xl border border-line-strong bg-panel p-2 pl-4 focus-within:border-data/60 focus-within:shadow-glow-data"
      >
        {onAttach && <button type="button" disabled={disabled || streaming} onClick={onAttach} aria-label="Attach a photo" title="Attach one photo" className="flex size-9 shrink-0 items-center justify-center rounded-lg text-ink-3 hover:bg-fill disabled:opacity-40"><Paperclip className="size-4" /></button>}
        <textarea
          ref={input}
          autoFocus
          rows={1}
          aria-label="Message"
          aria-describedby={noScope ? "chat-scope-hint" : undefined}
          value={value}
          onChange={(event) => onChange(event.target.value)}
          disabled={disabled || noScope}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
              event.preventDefault();
              if (canSend && !disabled && !noScope && !streaming && (value.trim() || hasPhoto)) onSend();
            }
          }}
          placeholder="Ask anything…"
          className="max-h-[200px] min-h-9 min-w-0 flex-1 resize-none bg-transparent py-1.5 text-[15px] text-ink outline-none placeholder:text-ink-3 disabled:opacity-50"
        />
        {streaming ? (
          <button
            type="button"
            onClick={onStop}
            aria-label="Stop answering"
            title="Stop answering"
            className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-ink text-white"
          >
            <Square className="size-3.5 fill-current" />
          </button>
        ) : (
          <button
            type="submit"
            disabled={!canSend || disabled || noScope || (!value.trim() && !hasPhoto)}
            aria-label="Send message"
            className="flex size-9 shrink-0 items-center justify-center rounded-lg bg-ink text-white disabled:bg-fill-strong disabled:text-ink-3"
          >
            <ArrowUp className="size-4" />
          </button>
        )}
      </form>
      {noScope && (
        <p id="chat-scope-hint" className="mt-2 text-center text-[13px] text-ink-3">
          Choose at least one vault in “Search in” to send a message.
        </p>
      )}
    </div>
  );
}
