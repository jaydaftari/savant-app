/**
 * Changing files in the Drive page the way Finder does: a right-click menu, copy, cut and paste
 * (with Finder too, through the system clipboard), dragging items onto folders (hold Option to
 * copy), and dropping files from Finder to add them. Anything with `data-drop="<folder path>"`
 * takes drops: folder rows, breadcrumbs, vault tiles. Items Savant keeps for a service, and
 * accounts read live, aren't changed here.
 */
import { useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import type { Ctx } from "@/components/page";
import { api, errorText, type Changed, type Entry } from "@/lib/api";
import { cn } from "@/lib/cn";
import { parts, plural, serviceInfo } from "@/lib/display";

// ---------------------------------------------------------------------------------------------
// The clipboard: what was last copied or cut in Savant (the files themselves go on the system
// clipboard, so Finder can paste them too).

let copied: string[] = [];
let cut: string[] = [];
const listeners = new Set<() => void>();
const notify = () => listeners.forEach((l) => l());

export function useCutPaths(): string[] {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => void listeners.delete(l);
    },
    () => cut,
  );
}

export async function copyItems(ctx: Ctx, paths: string[], asCut: boolean) {
  if (!paths.length) return;
  try {
    await api.copyToClipboard(paths);
    copied = paths;
    cut = asCut ? paths : [];
    notify();
    ctx.toast(asCut ? `Cut ${label(paths)}: paste to move` : `Copied ${label(paths)}`);
  } catch (e) {
    ctx.error(errorText(e));
  }
}

/** Pastes what's on the clipboard into `folder`: moves what was cut, copies anything else (and adds files copied in Finder). `move` moves what was copied, like Cmd+Option+V in Finder. */
export async function pasteInto(ctx: Ctx, folder: string, move = false): Promise<string[]> {
  const moving = move ? copied : cut;
  const done = await report(ctx, api.pasteFiles(folder, moving), moving.length ? "Moved" : "Pasted");
  if (moving.length) {
    cut = [];
    notify();
  }
  return done;
}

// ---------------------------------------------------------------------------------------------
// Running a change

const label = (paths: string[]) => (paths.length === 1 ? `"${paths[0].split("/").pop()}"` : plural(paths.length, "item"));

/** Waits for a change, says how it went, refreshes the page, and returns where things are now. */
export async function report(ctx: Ctx, work: Promise<Changed>, verb: string): Promise<string[]> {
  try {
    const changed = await work;
    if (changed.paths.length) ctx.toast(`${verb} ${label(changed.paths)}`);
    if (changed.errors.length) ctx.error(changed.errors.join("\n"));
    ctx.refresh();
    return changed.paths;
  } catch (e) {
    ctx.error(errorText(e));
    return [];
  }
}

/** Whether the owner may rename, move or trash this item here (the server checks again). */
export function changeable(entry: Entry): boolean {
  if (entry.live) return false;
  const depth = parts(entry.path).length;
  if (depth < 2) return false;
  // The folder where Savant keeps a service ("/personal/gmail"): syncs write there.
  return !(depth === 2 && (entry.name === "notes" || serviceInfo(entry.name).named));
}

// ---------------------------------------------------------------------------------------------
// Drop targets

const TARGET_CLASSES = ["ring-2", "ring-data/60", "bg-data/10"];

/** The folder under a point on screen (CSS pixels) that takes drops, and its element. */
function dropTargetAt(x: number, y: number): { path: string; el: HTMLElement } | null {
  const el = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-drop]");
  const path = el?.dataset.drop;
  return el && path ? { path, el } : null;
}

function useHighlight() {
  const current = useRef<HTMLElement | null>(null);
  return (el: HTMLElement | null) => {
    if (current.current === el) return;
    current.current?.classList.remove(...TARGET_CLASSES);
    el?.classList.add(...TARGET_CLASSES);
    current.current = el;
  };
}

// ---------------------------------------------------------------------------------------------
// Dropping files from Finder

/**
 * Files dragged in from Finder: dropped on a folder (anything with data-drop) they go there,
 * anywhere else in the window into `folder`. `null` when this page takes no drops.
 */
export function useFinderDrop(ctx: Ctx, folder: string | null, onAdded: (paths: string[]) => void) {
  const [over, setOver] = useState(false);
  const highlight = useHighlight();
  const latest = useRef({ folder, onAdded, ctx });
  latest.current = { folder, onAdded, ctx };

  useEffect(() => {
    let stop: (() => void) | undefined;
    let gone = false;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        const { folder, onAdded, ctx } = latest.current;
        if (!folder) return;
        const payload = event.payload;
        if (payload.type === "leave") {
          setOver(false);
          highlight(null);
          return;
        }
        const ratio = window.devicePixelRatio || 1;
        const target = dropTargetAt(payload.position.x / ratio, payload.position.y / ratio);
        if (payload.type === "enter" || payload.type === "over") {
          setOver(true);
          highlight(target?.el ?? null);
          return;
        }
        setOver(false);
        highlight(null);
        const to = target?.path ?? folder;
        void report(ctx, api.addFromComputer(payload.paths, to), "Added").then(onAdded);
      })
      .then((unlisten) => (gone ? unlisten() : (stop = unlisten)));
    return () => {
      gone = true;
      stop?.();
    };
  }, []);

  return over && folder !== null;
}

// ---------------------------------------------------------------------------------------------
// Dragging items onto folders, inside Savant

interface DragState {
  paths: string[];
  x: number;
  y: number;
  copy: boolean;
}

/**
 * Press on an item and move: its selection follows the pointer, and letting go over a folder
 * moves it there (Option copies). Returns the handler for items and whether a drag just ended (so
 * the click that ends it doesn't also select).
 */
export function useItemDrag(ctx: Ctx, onMoved: (paths: string[]) => void) {
  const [drag, setDrag] = useState<DragState | null>(null);
  const start = useRef<{ x: number; y: number; paths: string[] } | null>(null);
  const justDropped = useRef(false);
  const highlight = useHighlight();

  useEffect(() => {
    const move = (e: PointerEvent) => {
      const s = start.current;
      if (!s) return;
      if (!drag && Math.hypot(e.clientX - s.x, e.clientY - s.y) < 5) return;
      const target = dropTargetAt(e.clientX, e.clientY);
      // Not onto itself or into something being dragged.
      const ok = target && !s.paths.some((p) => target.path === p || target.path.startsWith(`${p}/`));
      highlight(ok ? target.el : null);
      setDrag({ paths: s.paths, x: e.clientX, y: e.clientY, copy: e.altKey });
    };
    const up = (e: PointerEvent) => {
      const s = start.current;
      start.current = null;
      if (!s || !drag) return;
      highlight(null);
      setDrag(null);
      justDropped.current = true;
      setTimeout(() => (justDropped.current = false), 0);
      const target = dropTargetAt(e.clientX, e.clientY);
      if (!target || s.paths.some((p) => target.path === p || target.path.startsWith(`${p}/`))) return;
      // Already there: nothing to do.
      if (!e.altKey && s.paths.every((p) => p.slice(0, p.lastIndexOf("/")) === target.path)) return;
      const work = e.altKey ? api.copyItems(s.paths, target.path) : api.moveItems(s.paths, target.path);
      void report(ctx, work, e.altKey ? "Copied" : "Moved").then(onMoved);
    };
    const cancel = (e: KeyboardEvent) => {
      if (e.key === "Escape" && start.current) {
        start.current = null;
        highlight(null);
        setDrag(null);
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("keydown", cancel);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("keydown", cancel);
    };
  }, [drag]);

  return {
    drag,
    /** Starts watching for a drag of `paths` from a press at this point. */
    press: (e: React.PointerEvent, paths: string[]) => {
      if (e.button !== 0 || !paths.length) return;
      start.current = { x: e.clientX, y: e.clientY, paths };
    },
    justDropped: () => justDropped.current,
  };
}

/** The label that follows the pointer while dragging. */
export function DragGhost({ drag }: { drag: DragState | null }) {
  if (!drag) return null;
  return (
    <div
      className="pointer-events-none fixed z-50 rounded-lg border border-line bg-panel px-3 py-1.5 text-[13px] font-medium text-ink shadow-pop"
      style={{ left: drag.x + 14, top: drag.y + 10 }}
    >
      {drag.copy ? "Copy " : "Move "}
      {label(drag.paths)}
    </div>
  );
}

// ---------------------------------------------------------------------------------------------
// The right-click menu

export interface MenuItem {
  label: string;
  shortcut?: string;
  danger?: boolean;
  disabled?: boolean;
  run: () => void;
}

/** `null` draws a line between groups. */
export function ContextMenu({ x, y, items, onClose }: { x: number; y: number; items: (MenuItem | null)[]; onClose: () => void }) {
  const box = useRef<HTMLDivElement>(null);
  const [at, setAt] = useState({ x, y });
  useEffect(() => {
    // Kept inside the window.
    const rect = box.current?.getBoundingClientRect();
    if (rect) setAt({ x: Math.min(x, window.innerWidth - rect.width - 8), y: Math.min(y, window.innerHeight - rect.height - 8) });
    const away = (e: MouseEvent) => !box.current?.contains(e.target as Node) && onClose();
    const key = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    document.addEventListener("mousedown", away);
    document.addEventListener("keydown", key);
    window.addEventListener("blur", onClose);
    return () => {
      document.removeEventListener("mousedown", away);
      document.removeEventListener("keydown", key);
      window.removeEventListener("blur", onClose);
    };
  }, [x, y, onClose]);
  return (
    <div
      ref={box}
      role="menu"
      className="fixed z-50 min-w-[220px] rounded-xl border border-line bg-panel p-1.5 shadow-[0_12px_32px_-12px_rgb(15_23_42/0.3)]"
      style={{ left: at.x, top: at.y }}
      onContextMenu={(e) => e.preventDefault()}
    >
      {items.map((item, i) =>
        item === null ? (
          <div key={`line-${i}`} className="my-1 border-t border-line" />
        ) : (
          <button
            key={item.label}
            type="button"
            role="menuitem"
            disabled={item.disabled}
            onClick={() => {
              onClose();
              item.run();
            }}
            className={cn(
              "flex w-full items-center justify-between gap-6 rounded-lg px-3 py-1.5 text-left text-[13.5px] disabled:opacity-40",
              item.danger ? "text-deny hover:bg-deny/5" : "text-ink hover:bg-hover",
            )}
          >
            <span>{item.label}</span>
            {item.shortcut && <span className="text-[12px] text-ink-3">{item.shortcut}</span>}
          </button>
        ),
      )}
    </div>
  );
}

/** A thin frame over the page while files from Finder are dragged over it. */
export function DropFrame({ show, children }: { show: boolean; children: ReactNode }) {
  return (
    <div className="relative min-h-full">
      {children}
      {show && <div className="pointer-events-none absolute inset-2 rounded-xl border-2 border-dashed border-data/50 bg-data/5" />}
    </div>
  );
}
