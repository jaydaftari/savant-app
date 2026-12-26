/** T14's boundary with T13. Commands/argument names follow the task brief.
 * Response shapes and argument names mirror T13's Rust People handlers.
 * No image or face data is persisted in browser storage or sent to an AI model.
 */
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { readPickedImage, api } from "./api";

export type FaceId = string;
export interface Face { id: FaceId; face: number; bbox: [number, number, number, number] }
export interface FaceStatus { on: boolean; indexed_count: number; model_ready: boolean }
export interface FaceProgress { completed?: number; total?: number; phase: "download" | "index" | "done" | "stopped" | "error"; bytes?: number; error?: string }
export function faceProgressText(progress: FaceProgress): string {
  if (progress.phase === "error") return progress.error || "Face search could not finish.";
  if (progress.phase === "stopped") return "Face indexing stopped.";
  if (progress.phase === "done") return "Face indexing finished.";
  if (progress.phase === "download") return "Downloading face models…";
  return `Indexing photos · ${(progress.completed ?? 0).toLocaleString()}${progress.total ? ` of ${progress.total.toLocaleString()}` : ""}`;
}
export interface Person { name: string; face_ids: FaceId[] }
export interface PersonMatch { path: string; face_id: FaceId; score: number; classification: "match" | "borderline" }
export interface PersonResult { faces?: Face[]; matches: PersonMatch[] }
export interface PhotoAttachment { name: string; image: string; url: string }
export type Confirmations = Record<string, boolean>;

export const peopleApi = {
  status: () => invoke<FaceStatus>("face_status"),
  setOn: (on: boolean) => invoke<void>("set_face_search", { on }),
  deleteAll: () => invoke<void>("delete_face_data"),
  detect: (image: string) => invoke<Face[]>("detect_faces", { image }),
  find: (image: string, face?: number) => invoke<PersonResult>("find_person", { image, face }),
  findNamed: (name: string) => invoke<PersonResult>("find_person_named", { name }),
  name: (name: string, faceIds: FaceId[]) => invoke<void>("name_person", { name, faceIds }),
  rename: (oldName: string, newName: string) => invoke<void>("rename_person", { old: oldName, new: newName }),
  forget: (name: string) => invoke<void>("forget_person", { name }),
  list: () => invoke<Person[]>("list_people"),
  progress: (handler: (progress: FaceProgress) => void) => listen<FaceProgress>("faces-progress", (event) => handler(event.payload)),
  // T12's Rust commands. Missing preview support falls back to the original.
  preview: (path: string) => invoke<number[] | null>("photo_preview", { path }),
  download: (path: string) => invoke<void>("prepare_original", { path }),
};

/** A face index is its position in detect_faces, never its database id. */
export function faceChoice(faces: Face[], selected?: number): number | undefined {
  if (selected !== undefined) return Number.isInteger(selected) && selected >= 0 && selected < faces.length ? selected : undefined;
  return faces.length === 1 ? 0 : undefined;
}
export function acceptedMatches(matches: PersonMatch[], decisions: Confirmations): PersonMatch[] {
  return matches.filter((match) => match.classification === "match" || decisions[match.path] === true);
}
export function referenceFaces(chosen: FaceId | undefined, matches: PersonMatch[], decisions: Confirmations): FaceId[] {
  // T13 names indexed faces only: an uploaded face cannot be a reference until
  // its photo is indexed. Only explicitly confirmed matches become new references.
  // An automatic match
  // may be useful in a result grid without being a reliable new reference face.
  return [...new Set([...(chosen !== undefined && matches.some((match) => match.face_id === chosen) ? [chosen] : []), ...matches.filter((match) => decisions[match.path] === true).map((match) => match.face_id)])];
}

/** Tool output is untrusted. Never treat model text or URLs as photo sources. */
export function parsePersonResult(output: string): PersonResult | null {
  try {
    const value: unknown = JSON.parse(output);
    if (!value || typeof value !== "object" || !("matches" in value) || !Array.isArray(value.matches)) return null;
    const matches: PersonMatch[] = [];
    const seen = new Set<string>();
    for (const match of value.matches) {
      if (!match || typeof match !== "object" || typeof match.path !== "string" || !match.path.startsWith("/") ||
        match.path.includes("\\") || match.path.includes(":") || match.path.split("/").slice(1).some((part: string) => !part || part.startsWith(".")) ||
        typeof match.face_id !== "string" ||
        typeof match.score !== "number" || !Number.isFinite(match.score) || !["match", "borderline"].includes(match.classification)) return null;
      if (!seen.has(match.path)) { matches.push(match); seen.add(match.path); }
    }
    return { matches };
  } catch { return null; }
}

/** The owner command has no scope argument. Filter before fetching any previews.
 * Rust still validates every path and enforces Access; this only narrows the UI.
 */
export async function scopedMatches(matches: PersonMatch[], vaults: string[], includeArchive: boolean): Promise<PersonMatch[]> {
  const scoped = matches.filter((match) => vaults.includes(match.path.split("/")[1]));
  const modes: Record<string, string> = await api.modesOf([...new Set(scoped.map((match) => match.path))]);
  return scoped.filter((match) => modes[match.path] === "active" || (includeArchive && modes[match.path] === "archive"));
}

export function base64(bytes: Uint8Array): string {
  let text = "";
  for (let offset = 0; offset < bytes.length; offset += 8192) text += String.fromCharCode(...bytes.subarray(offset, offset + 8192));
  return btoa(text);
}
export const PHOTO_LIMIT = 20 * 1024 * 1024;
export function photoFromBytes(name: string, bytes: Uint8Array): PhotoAttachment {
  if (!bytes.length || bytes.length > PHOTO_LIMIT) throw new Error("Choose a photo smaller than 20 MB.");
  // Only inert raster formats; SVG/HTML cannot become an attachment preview.
  const mime = bytes[0] === 0xff && bytes[1] === 0xd8 ? "image/jpeg"
    : bytes[0] === 0x89 && bytes[1] === 0x50 && bytes[2] === 0x4e && bytes[3] === 0x47 ? "image/png"
    : String.fromCharCode(...bytes.subarray(0, 4)) === "RIFF" && String.fromCharCode(...bytes.subarray(8, 12)) === "WEBP" ? "image/webp" : null;
  if (!mime) throw new Error("Choose a JPEG, PNG or WebP photo.");
  const image = base64(bytes);
  return { name, image, url: `data:${mime};base64,${image}` };
}

/** The native picker stays in Rust: a photo inside the drive is read like any drive file; one from
 * elsewhere through read_picked_image, which only reads the exact file the person just picked. */
export async function pickPhoto(root: string): Promise<PhotoAttachment | null> {
  const path = await api.pickExport("photo", ["jpg", "jpeg", "png", "webp"]);
  if (!path) return null;
  const normalized = path.replaceAll("\\", "/");
  const prefix = root.replaceAll("\\", "/").replace(/\/$/, "") + "/";
  if (normalized.startsWith(prefix)) return photoAt(path, root);
  const { image, mime } = await readPickedImage(path);
  return { name: normalized.split("/").at(-1) ?? "photo", image, url: `data:${mime};base64,${image}` };
}
export async function photoAt(path: string, root: string): Promise<PhotoAttachment> {
  const normalized = path.replaceAll("\\", "/");
  const prefix = root.replaceAll("\\", "/").replace(/\/$/, "") + "/";
  if (!normalized.startsWith(prefix)) throw new Error("Choose a photo inside your Savant drive. Attaching a file from another folder needs the photo reader in the next app update.");
  const virtual = "/" + normalized.slice(prefix.length);
  return photoFromBytes(normalized.split("/").at(-1)!, new Uint8Array(await api.previewBytes(virtual)));
}
