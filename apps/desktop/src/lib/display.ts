/**
 * Turning drive paths into what people see: service names and icons, vault colors, email
 * subjects instead of folder names, dates, sizes.
 */
import type { FileType, ServiceId, VaultIconId } from "@/lib/types";

export interface ServiceInfo {
  label: string;
  /** Its brand mark, when the set has one; otherwise a named service is drawn as a lettered tile. */
  icon: ServiceId | null;
  /** A service Savant knows by name, as opposed to a folder of the person's own. */
  named: boolean;
}

const SERVICES: Record<string, Omit<ServiceInfo, "named">> = {
  gmail: { label: "Gmail", icon: "gmail" },
  drive: { label: "Google Drive", icon: "gdrive" },
  gdrive: { label: "Google Drive", icon: "gdrive" },
  calendar: { label: "Calendar", icon: "gcal" },
  contacts: { label: "Contacts", icon: null },
  youtube: { label: "YouTube", icon: "youtube" },
  chatgpt: { label: "ChatGPT", icon: "chatgpt" },
  claude: { label: "Claude", icon: "claude" },
  gemini: { label: "Gemini", icon: "gemini" },
  slack: { label: "Slack", icon: "slack" },
  notion: { label: "Notion", icon: "notion" },
  github: { label: "GitHub", icon: "github" },
  spotify: { label: "Spotify", icon: "spotify" },
  linkedin: { label: "LinkedIn", icon: null },
  telegram: { label: "Telegram", icon: null },
  whatsapp: { label: "WhatsApp", icon: null },
  reddit: { label: "Reddit", icon: "reddit" },
  facebook: { label: "Facebook", icon: "facebook" },
  instagram: { label: "Instagram", icon: "instagram" },
  dropbox: { label: "Dropbox", icon: "dropbox" },
  onedrive: { label: "OneDrive", icon: "onedrive" },
  outlook: { label: "Outlook", icon: "outlook" },
  local: { label: "On this Mac", icon: "uploads" },
  uploads: { label: "Uploads", icon: "uploads" },
};

export function serviceInfo(folder: string): ServiceInfo {
  const known = SERVICES[folder];
  return known ? { ...known, named: true } : { label: folder, icon: null, named: false };
}

/** A vault alone does not tell us which service was searched. */
export function serviceNameForPath(path: string | null | undefined): string | null {
  if (!path) return null;
  const folders = parts(path);
  if (folders.some((folder) => folder.startsWith(".") || /[\\:\x00-\x1f\x7f]/.test(folder))) return null;
  return folders[1] ? serviceInfo(folders[1]).label : null;
}

export interface VaultMeta {
  accent: string;
  icon: VaultIconId;
}

/** The vault every drive starts with: who the owner is (about-me.md and memories), never their data. */
export const PERSONA = "persona";

const VAULTS: Record<string, VaultMeta> = {
  persona: { accent: "#7c3aed", icon: "persona" },
  personal: { accent: "#0ea5e9", icon: "user" },
  work: { accent: "#0d9488", icon: "briefcase" },
  startup: { accent: "#ea580c", icon: "rocket" },
};

/** For vaults people add: an icon from the name where one fits… */
const ICON_WORDS: [RegExp, VaultIconId][] = [
  [/work|job|office|business|client|company/, "briefcase"],
  [/startup|launch|venture|project|build/, "rocket"],
  [/home|house|family|kids/, "house"],
  [/health|fitness|medical|wellness/, "heart"],
  [/school|study|uni|college|course|learn|research/, "graduation"],
  [/travel|trip|holiday|vacation/, "plane"],
];

/** …and a color of its own, the same every time. */
const ACCENTS = ["#8b5cf6", "#db2777", "#16a34a", "#ca8a04", "#4f46e5", "#0891b2", "#e11d48", "#65a30d"];

export function vaultMeta(id: string): VaultMeta {
  const known = VAULTS[id] ?? VAULTS[id.replace(/-\d+$/, "")];
  if (known) return known;
  let hash = 0;
  for (const c of id) hash = (hash * 31 + c.codePointAt(0)!) >>> 0;
  const icon = ICON_WORDS.find(([words]) => words.test(id))?.[1] ?? "folder";
  return { accent: ACCENTS[hash % ACCENTS.length]!, icon };
}

/** Where something goes when nothing is chosen: `preferred` (e.g. Work for Slack) if there's such a vault, else the first (never the persona). */
export function defaultVault(vaults: { id: string }[], preferred: string): string {
  const data = vaults.filter((v) => v.id !== PERSONA);
  return data.some((v) => v.id === preferred) ? preferred : (data[0]?.id ?? preferred);
}

export function parts(path: string): string[] {
  return path.split("/").filter(Boolean);
}

export function join(path: string, name: string): string {
  return path === "/" ? `/${name}` : `${path}/${name}`;
}

export function parent(path: string): string {
  const p = parts(path);
  return p.length <= 1 ? "/" : `/${p.slice(0, -1).join("/")}`;
}

/** Gmail stores each email as a folder: /<vault>/gmail/<account>/<yyyy>/<mm>/<dd subject – sender>. */
export function isEmailFolder(path: string): boolean {
  const p = parts(path);
  return p.length === 6 && p[1] === "gmail";
}

/** The file to show when someone opens an item: an email folder opens its message. */
export function previewTarget(path: string, kind: "folder" | "file"): string | null {
  if (kind === "file") return path;
  return isEmailFolder(path) ? join(path, "message.md") : null;
}

/** "12 Re Seed timing – Sarah Chen" → "Re Seed timing – Sarah Chen"; "16 Startup notes.md" → "Startup notes". */
export function title(path: string): string {
  const p = parts(path);
  let name = p[p.length - 1] ?? "Drive";
  if (name === "message.md" && p.length >= 2) name = p[p.length - 2]!;
  const dated = p.length >= 5 && /^\d{4}$/.test(p[3] ?? "") && /^\d{2}$/.test(p[4] ?? "");
  if (dated) name = name.replace(/^\d{2} /, "");
  if (p[1] === "chatgpt" || p[1] === "claude") name = name.replace(/\.md$/, "");
  return name;
}

/** The date an email or chat was filed under, from its path. */
export function pathDate(path: string): Date | null {
  const p = parts(path);
  if (p.length < 6 || !/^\d{4}$/.test(p[3]!) || !/^\d{2}$/.test(p[4]!)) return null;
  const day = /^(\d{2}) /.exec(p[5]!)?.[1];
  if (!day) return null;
  return new Date(Number(p[3]), Number(p[4]) - 1, Number(day));
}

const EXT_TYPES: Record<string, FileType> = {
  pdf: "pdf",
  doc: "doc",
  docx: "doc",
  pages: "doc",
  rtf: "doc",
  xls: "sheet",
  xlsx: "sheet",
  csv: "sheet",
  numbers: "sheet",
  ppt: "slides",
  pptx: "slides",
  key: "slides",
  eml: "email",
  ics: "event",
  md: "note",
  txt: "note",
  png: "image",
  jpg: "image",
  jpeg: "image",
  gif: "image",
  heic: "image",
  webp: "image",
  svg: "image",
  mp4: "video",
  mov: "video",
  mp3: "audio",
  m4a: "audio",
  wav: "audio",
  zip: "archive",
  rs: "code",
  ts: "code",
  tsx: "code",
  js: "code",
  py: "code",
  json: "code",
};

export function fileType(path: string, kind: "folder" | "file"): FileType | null {
  const p = parts(path);
  if (isEmailFolder(path) || (p[1] === "gmail" && p[p.length - 1] === "message.md")) return "email";
  if (kind === "folder") return null;
  if ((p[1] === "chatgpt" || p[1] === "claude") && path.endsWith(".md")) return "chat";
  const ext = path.split(".").pop()?.toLowerCase() ?? "";
  return EXT_TYPES[ext] ?? "text";
}

export function bytes(n: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = n;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) {
    value /= 1000;
    unit++;
  }
  if (unit === 0) return `${n} B`;
  return `${value >= 100 ? value.toFixed(0) : value.toFixed(1)} ${units[unit]}`;
}

export function shortDate(value: string | Date | null | undefined): string {
  if (!value) return "";
  const date = typeof value === "string" ? new Date(value) : value;
  if (Number.isNaN(date.getTime())) return "";
  const sameYear = date.getFullYear() === new Date().getFullYear();
  return date.toLocaleDateString(undefined, { month: "short", day: "numeric", ...(sameYear ? {} : { year: "numeric" }) });
}

export function longDate(value: string | Date | null | undefined): string {
  if (!value) return "";
  const date = typeof value === "string" ? new Date(value) : value;
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleDateString(undefined, { month: "long", day: "numeric", year: "numeric" });
}

export function timeAgo(iso: string): string {
  const seconds = (Date.now() - new Date(iso).getTime()) / 1000;
  if (seconds < 60) return "just now";
  if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)} h ago`;
  return shortDate(iso);
}

/** Icon id for an AI app: a known mark where one exists, else a monogram from its name. */
export function aiAppIcon(id: string): string {
  if (id.includes("claude")) return "claude";
  if (id.includes("chatgpt") || id.includes("openai")) return "chatgpt";
  if (id.includes("gemini")) return "gemini";
  return id;
}

export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n.toLocaleString()} ${n === 1 ? one : many}`;
}
