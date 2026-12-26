/**
 * The app's only way to reach the drive: typed calls into the Rust side (savant-core). Shapes
 * mirror the Rust structs serialized by the commands in src-tauri/src/main.rs.
 */
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Kind = "folder" | "file";

/** What a change to files did: where things are now, and what couldn't be done. */
export interface AccountUser {
  id: string;
  email: string;
  name: string;
}

/** A Savant account; `available` is false in builds without the account service's address. */
export interface AccountStatus {
  available: boolean;
  user: AccountUser | null;
}

export interface Changed {
  paths: string[];
  errors: string[];
}

export interface Entry {
  path: string;
  name: string;
  kind: Kind;
  size?: number;
  modified?: string;
  searchable?: boolean;
  /** Read from the service it comes from, not a copy on disk. */
  live?: boolean;
}

export interface LinkInfo {
  /** Where it shows up in the drive. */
  path: string;
  kind: "folder" | "browser";
  /** The folder, or the browser's name. */
  target: string;
}

export interface ServiceUsage {
  service: string;
  accounts: number;
  files: number;
  bytes: number;
}

export interface VaultUsage {
  id: string;
  name: string;
  isolated: boolean;
  files: number;
  bytes: number;
  services: ServiceUsage[];
}

export interface DriveStatus {
  root: string;
  exists: boolean;
  /** Why an encrypted drive is closed: locked by you, or this Mac lacks the key. */
  locked: "you" | "no-key" | null;
  vaults: VaultUsage[];
  total_bytes: number;
  total_files: number;
}

export interface CatResult {
  path: string;
  /** "live": read from the service just now (the account is read live, not copied). */
  source: "original" | "extracted" | "live";
  start_line: number;
  total_lines: number;
  lines: string[];
  truncated: boolean;
}

export interface Stat {
  path: string;
  kind: Kind;
  size?: number;
  modified?: string;
  vault?: string;
  service?: string;
  account?: string;
  file_type?: string;
  text?: "original" | "extracted" | "live";
  headers?: Record<string, unknown>;
  items?: number;
  /** Read live: where to open it in the service. */
  link?: string;
}

export interface GrepMatch {
  path: string;
  line: number;
  text: string;
}

export interface SearchHit {
  path: string;
  terms_found: string[];
  lines: GrepMatch[];
}

export interface SearchResult {
  terms: string[];
  /** What each word matches by (its stem), for highlighting. */
  stems: string[];
  hits: SearchHit[];
  files_searched: number;
}

export interface VaultDetails {
  id: string;
  name: string;
  icon?: import("@/lib/types").VaultIconId;
  description?: string;
  isolated?: boolean;
}

/** What an AI app may do with a vault. */
export type VaultAccess = "none" | "read" | "write";

export interface AiApp {
  id: string;
  name: string;
  allow: string[];
  /** Folders hidden from it even inside what it may see (set with the savant command). */
  deny: string[];
  /** Vaults it may also add notes and files to (each also in `allow`). */
  write: string[];
  /** A notes folder set from the command line, if any. */
  notes: string | null;
  last_used: string | null;
}

export interface ActivityEvent {
  at: string;
  client: string;
  tool: string;
  detail: string;
  paths: string[];
  error?: string;
}

export interface Setup {
  json: string;
}

export type ConnectorCategory =
  | "ai"
  | "email"
  | "messages"
  | "social"
  | "media"
  | "notes"
  | "google"
  | "files"
  | "browsing"
  | "money"
  | "health"
  | "shopping";

/** A source Savant can bring in (from savant-core's catalog), and the accounts already imported. */
export interface Connector {
  id: string;
  name: string;
  category: ConnectorCategory;
  service: string;
  brings: string;
  steps: string[];
  url: string | null;
  accepts: string[];
  live: string | null;
  default_vault: string;
  unit: [string, string];
  /** [vault, account] pairs already in the drive. */
  accounts: [string, string][];
}

export interface ImportOutcome {
  summary: string;
  report: { added: number; updated: number; unchanged: number; texts_extracted: number; warnings: string[] };
}

export interface Answer {
  text: string;
  sources: string[];
  model: string;
  model_name: string;
  /** What paid for it: an Anthropic key, the person's ChatGPT or Claude plan, or another service. */
  provider: "anthropic" | "chatgpt" | "compatible" | "claudecode";
  steps: string[];
  note?: string;
}

/** A feature toggle (savant-core's features::ALL) and its value now. */
export interface FeatureSetting {
  name: string;
  default: string;
  /** Empty: any text. */
  choices: string[];
  about: string;
  value: string;
  source: "default" | "settings" | "environment";
}

/** Web access: AI apps on the web reaching this Savant through a tunnel. */
export interface WebStatus {
  /** The web_access feature: "ngrok", "relay" or "off". */
  mode: string;
  enabled: boolean;
  online: boolean;
  url: string | null;
  error: string | null;
  has_token: boolean;
}

/** A desktop AI app Savant can connect by itself (Claude Desktop, ChatGPT). */
export interface DesktopLink {
  app_name: string;
  installed: boolean;
  connected: boolean;
  config_path: string;
  download_url: string;
}

/** Claude Code on this computer. Savant never holds its sign-in. */
export interface ClaudeCodeStatus {
  installed: boolean;
  version: string | null;
  signed_in: boolean;
  email: string | null;
  /** The Claude plan ("pro", "max"…), when it's signed in with one. */
  plan: string | null;
  /** How it's signed in, as Claude Code says it ("claude.ai" for a Claude plan). */
  method: string | null;
}

export interface AiStatus {
  /** Who answers. "claudecode" is your Claude plan, through your own Claude Code. */
  provider: "anthropic" | "chatgpt" | "compatible" | "claudecode";
  /** The catalog id of the model answered through Claude Code, when one was chosen. */
  claude_code_model: string | null;
  has_key: boolean;
  /** The Claude model. */
  model: string;
  models: [string, string][];
  chatgpt: { signed_in: boolean; email: string | null; plan: boolean };
  chatgpt_model: string | null;
  chatgpt_model_name: string | null;
  /** The catalog id of the model on an OpenAI-compatible service, when that's who answers. */
  compatible_model: string | null;
  manage_usage_url: string;
}

/** Whether answers can be written: with the API key, or with the ChatGPT plan. */
export function canAnswer(ai: AiStatus | null): boolean {
  if (!ai) return false;
  return ai.provider === "chatgpt" ? ai.chatgpt.plan : ai.has_key;
}

export interface Connection {
  provider: string;
  account: string;
  vault: string;
  services: string[];
  since?: string;
  last_sync?: string;
  /** Services read live from the account instead of copied. */
  live?: string[];
  /** With Gmail read live: the days of recent mail still copied. */
  recent_days?: number;
}

export interface GoogleStatus {
  configured: boolean;
  spotify_configured: boolean;
  spotify_redirect_uri: string;
  slack_configured: boolean;
  slack_redirect_uri: string;
  slack_scopes: string[];
  /** Whether this copy of Savant has a Telegram app to sign in with (built in, or your own). */
  telegram_configured: boolean;
  /** The linkedin feature toggle: archive and live messages, the archive only, or no LinkedIn. */
  linkedin: "live" | "archive" | "off";
  connections: Connection[];
}

/** What WhatsApp for Mac on this computer has to bring in (nothing is signed in to). */
export interface WhatsappStatus {
  /** Whether this computer can have WhatsApp read at all: only a Mac, for now. */
  supported: boolean;
  installed: boolean;
  /** What it has, once it's been opened and linked to a phone. */
  found: { chats: number; messages: number; newest?: string } | null;
  /** Why its chats couldn't be read. */
  problem: string | null;
}

/** Where a Telegram sign-in is after a step: signed in, or the two-step password is next. */
export interface TelegramStep {
  password: boolean;
  hint: string | null;
}

/** "google:alex@gmail.com" — how a live connection is named for syncing and disconnecting. */
export function connectionKey(c: Connection): string {
  return `${c.provider}:${c.account}`;
}

export interface SyncProgress {
  account: string;
  service: string;
  phase: string;
  done: number;
  total: number;
}

export interface StorageStatus {
  location: "mac" | "cloud";
  provider: "stand-in";
  drive_id: string | null;
  last_synced: string | null;
  recovery_available: boolean;
}
export interface CloudSettings {
  provider: "stand-in" | "s3";
  endpoint: string;
  region: string;
  bucket: string;
  addressing: "path" | "virtual-host";
  drive_id?: string | null;
}
export interface CloudChoice {
  settings: CloudSettings;
  credentials?: { access_key: string; secret: string };
  test_only?: boolean;
}
export interface BucketStorageStatus extends Omit<StorageStatus, "provider"> {
  provider: "stand-in" | "s3";
  settings: CloudSettings;
}

export interface StorageProgress {
  files_done: number;
  files_total: number;
  bytes_done: number;
  bytes_total: number;
}

export type StorageMode = "active" | "archive" | "excluded";
export interface StorageModes {
  active: number;
  archive: number;
  excluded: number;
  modes: Record<string, StorageMode>;
}

export type ActivityFilter = "all" | "ai" | "you";
export interface FeedEvent extends ActivityEvent { actor: "ai" | "you" }
export interface ActivityPage {
  events: FeedEvent[];
  before: string | null;
  summary: { client: string; requests: number; files_shared: number }[];
  apps: { id: string; name: string; connected: boolean }[];
}

export interface OriginalsStatus {
  settings: { optimize: boolean; limit_bytes: number };
  pins: string[];
  local_bytes: number;
  evicted_bytes: number;
  freeable_bytes: number;
}
export interface OriginalProgress { path: string; progress: StorageProgress }

export const api = {
  createAlbum: (folder: string, name: string, paths: string[]) => invoke<string>("create_album", { folder, name, paths }),
  albumAdd: (path: string, paths: string[]) => invoke<void>("album_add", { path, paths }),
  albumRemove: (path: string, paths: string[]) => invoke<void>("album_remove", { path, paths }),
  albumDownload: (path: string) => invoke<void>("album_download", { path }),
  albumProgress: (handler: (event: OriginalProgress) => void): Promise<UnlistenFn> => listen<OriginalProgress>("album-progress", (e) => handler(e.payload)),
  originalsStatus: () => invoke<OriginalsStatus>("originals_status"),
  optimizeOriginals: (optimize: boolean, limitBytes: number) => invoke<void>("optimize_originals", { optimize, limitBytes }),
  keepOnMac: (path: string, keep: boolean) => invoke<void>("keep_on_mac", { path, keep }),
  prepareOriginal: (path: string) => invoke<void>("prepare_original", { path }),
  photoPreview: (path: string) => invoke<number[] | null>("photo_preview", { path }).then((bytes) => bytes ? `data:image/jpeg;base64,${btoa(String.fromCharCode(...bytes))}` : null),
  activityFeed: (filter: ActivityFilter, before: string | null, limit: number) => invoke<ActivityPage>("activity", { filter, before, limit }),
  setMode: (paths: string[], mode: StorageMode) => invoke<Changed>("set_mode", { paths, mode }),
  /** Each item's mode in `scope`; with `totals`, also the sizes below it (reads every file: Storage page only). */
  storageModes: (scope = "/", totals = false) => invoke<StorageModes>("storage_modes", { scope, totals }),
  /** The modes of these exact paths, in one request. */
  modesOf: (paths: string[]) => invoke<Record<string, StorageMode>>("modes_of", { paths }),
  bucketStorageStatus: () => invoke<BucketStorageStatus>("storage_status"),
  chooseCloud: (choice: CloudChoice) => invoke<void>("move_to_cloud", { choice }),
  testBucket: (choice: CloudChoice) => invoke<void>("move_to_cloud", { choice: { ...choice, test_only: true } }),
  addDevice: (deviceName: string) => invoke<{ code: string; expires: number }>("add_device", { deviceName }),
  setupCloud: (choice: CloudChoice, code: string, recovery: boolean, deviceName: string, welcome: boolean) => invoke<string | null>("setup_cloud", { choice, code, recovery, deviceName, welcome }),
  restoreBucket: (recoveryKey: string, choice: CloudChoice) => invoke<string | null>("restore_cloud", { recoveryKey, choice }),
  storageStatus: () => invoke<StorageStatus>("storage_status"),
  moveToCloud: () => invoke<void>("move_to_cloud"),
  moveToMac: (deleteCloud = false) => invoke<void>("move_to_mac", { deleteCloud }),
  syncCloudNow: () => invoke<void>("sync_cloud_now"),
  storageRecoveryKey: () => invoke<string>("storage_recovery_key"),
  exportDrive: (passphrase: string) => invoke<string | null>("export_drive", { passphrase }),
  importDrive: (passphrase: string) => invoke<string | null>("import_drive", { passphrase }),
  restoreCloud: (recoveryKey: string) => invoke<string | null>("restore_cloud", { recoveryKey }),
  driveStatus: () => invoke<DriveStatus>("drive_status"),
  createDrive: () => invoke<void>("create_drive"),
  fileAccess: (path: string) => invoke<{ id: string; name: string; readable: boolean; reason: string }[]>("file_access", { path }),
  previewBytes: (path: string) => invoke<ArrayBuffer>("preview_bytes", { path }),
  list: (path: string) => invoke<Entry[]>("list", { path }),
  readText: (path: string, offset?: number, limit?: number) => invoke<CatResult>("read_text", { path, offset, limit }),
  details: (path: string) => invoke<Stat>("details", { path }),
  search: (query: string, vaults?: string[], includeArchive = false) => invoke<SearchResult>("search_drive", { query, vaults, includeArchive }),
  openOriginal: (path: string) => invoke<void>("open_original", { path }),
  /** What's read live (not copied), and how fast each source has been. */
  /** Folders and browsers read where they are. */
  links: () => invoke<LinkInfo[]>("links"),
  /** What of an account is read live instead of copied ([] copies everything). */
  setLive: (account: string, live: string[], recentDays: number | null, removeCopy: boolean) =>
    invoke<void>("set_live", { account, live, recentDays, removeCopy }),
  setSlackClient: (clientId: string, clientSecret: string | null) => invoke<void>("set_slack_client", { clientId, clientSecret }),
  connectNotion: (vault: string) => invoke<string>("connect_notion", { vault }),
  connectSlack: (vault: string) => invoke<string>("connect_slack", { vault }),
  /** Browsers here whose history can be read in place: [id, name]. */
  installedBrowsers: () => invoke<[string, string][]>("installed_browsers"),
  /** Reads a folder (chosen with pickFolder) where it is; returns where it shows up. */
  linkFolder: (source: string, vault: string) => invoke<string>("link_folder", { source, vault }),
  linkBrowser: (browser: string, vault: string) => invoke<string>("link_browser", { browser, vault }),
  unlink: (path: string) => invoke<void>("unlink", { path }),
  reveal: (path: string) => invoke<void>("reveal", { path }),
  renameItem: (path: string, name: string) => invoke<string>("rename_item", { path, name }),
  moveItems: (paths: string[], to: string) => invoke<Changed>("move_items", { paths, to }),
  copyItems: (paths: string[], to: string) => invoke<Changed>("copy_items", { paths, to }),
  trashItems: (paths: string[]) => invoke<Changed>("trash_items", { paths }),
  newFolder: (parent: string) => invoke<string>("new_folder", { parent }),
  addFromComputer: (files: string[], to: string) => invoke<Changed>("add_from_computer", { files, to }),
  copyToClipboard: (paths: string[]) => invoke<void>("copy_to_clipboard", { paths }),
  pasteFiles: (to: string, cut: string[]) => invoke<Changed>("paste_files", { to, cut }),
  vaultDetails: () => invoke<VaultDetails[]>("vault_details"),
  updateVault: (vault: VaultDetails) => invoke<void>("update_vault", { ...vault, icon: vault.icon ?? "folder", description: vault.description ?? "", isolated: vault.isolated ?? false }),
  createVault: (name: string, icon: string, description: string, isolated: boolean) => invoke<string>("create_vault", { name, icon, description, isolated }),
  apps: () => invoke<AiApp[]>("list_apps"),
  addApp: (name: string) => invoke<string>("add_app", { name }),
  setVaultAccess: (app: string, vault: string, access: VaultAccess) => invoke<void>("set_vault_access", { app, vault, access }),
  revokeApp: (app: string) => invoke<void>("revoke_app", { app }),
  removeApp: (app: string) => invoke<void>("remove_app", { app }),
  activity: (app: string | null, limit: number) => invoke<ActivityEvent[]>("app_activity", { app, limit }),
  appSetup: (app: string) => invoke<Setup>("app_setup", { app }),
  desktopLink: (app: string) => invoke<DesktopLink | null>("desktop_link", { app }),
  connectDesktop: (app: string) => invoke<DesktopLink>("connect_desktop", { app }),
  disconnectDesktop: (app: string) => invoke<DesktopLink>("disconnect_desktop", { app }),
  listFeatures: () => invoke<FeatureSetting[]>("list_features"),
  setFeature: (name: string, value: string) => invoke<FeatureSetting[]>("set_feature", { name, value }),
  speechStatus: () => invoke<{ allowed: boolean; can_ask: boolean; undecided: boolean; waiting: boolean }>("speech_status"),
  openSpeechSettings: () => invoke<void>("open_speech_settings"),
  askSpeech: () => invoke<boolean>("ask_speech"),
  webStatus: () => invoke<WebStatus>("web_status"),
  setWebAccess: (on: boolean) => invoke<WebStatus>("set_web_access", { on }),
  setNgrokToken: (token: string) => invoke<WebStatus>("set_ngrok_token", { token }),
  webLink: (app: string) => invoke<string | null>("web_link", { app }),
  resetWebLink: (app: string) => invoke<string | null>("reset_web_link", { app }),
  copyText: (text: string) => invoke<void>("copy_text", { text }),
  pickFolder: () => invoke<string | null>("pick_folder"),
  pickExport: (name: string, extensions: string[]) => invoke<string | null>("pick_export", { name, extensions }),
  connectors: () => invoke<Connector[]>("connectors"),
  importData: (connector: string, source: string, vault: string, account: string | null) =>
    invoke<ImportOutcome>("import_data", { connector, source, vault, account }),
  openLink: (url: string) => invoke<void>("open_link", { url }),
  aiStatus: () => invoke<AiStatus>("ai_status"),
  setAiKey: (key: string) => invoke<void>("set_ai_key", { key }),
  forgetAiKey: () => invoke<void>("forget_ai_key"),
  setAiModel: (model: string) => invoke<void>("set_ai_model", { model }),
  /** `history`: the conversation so far, oldest first, so follow-ups build on it. */
  askAi: (question: string, vaults: string[], history: { question: string; answer: string }[]) =>
    invoke<Answer>("ask_ai", { question, vaults, history }),
  chatgptSignIn: (allowPlan = false) =>
    invoke<{ signed_in: boolean; email: string | null; plan: boolean }>("chatgpt_sign_in", { allowPlan }),
  chatgptSignOut: () => invoke<void>("chatgpt_sign_out"),
  /** Claude Code on this computer: installed or not, and who is signed in to it. */
  claudeCodeStatus: () => invoke<ClaudeCodeStatus>("claude_code_status"),
  /** Opens Claude Code's own sign-in in Terminal (or where to get Claude Code, without it). */
  claudeCodeSignIn: () => invoke<void>("claude_code_sign_in"),
  chatgptModels: () => invoke<[string, string][]>("chatgpt_models"),
  accountStatus: () => invoke<AccountStatus>("account_status"),
  accountSignUp: (name: string, email: string, password: string) => invoke<AccountUser>("account_sign_up", { name, email, password }),
  accountSignIn: (email: string, password: string) => invoke<AccountUser>("account_sign_in", { email, password }),
  accountSignOut: () => invoke<void>("account_sign_out"),
  setAiProvider: (provider: "anthropic" | "chatgpt") => invoke<void>("set_ai_provider", { provider }),
  setChatgptModel: (model: string, name: string) => invoke<void>("set_chatgpt_model", { model, name }),
  googleStatus: () => invoke<GoogleStatus>("google_status"),
  setGoogleClient: (clientId: string, clientSecret: string) => invoke<void>("set_google_client", { clientId, clientSecret }),
  connectGoogle: (vault: string, services: string[], since: string | null) =>
    invoke<string>("connect_google", { vault, services, since }),
  setSpotifyClient: (clientId: string) => invoke<void>("set_spotify_client", { clientId }),
  connectSpotify: (vault: string) => invoke<string>("connect_spotify", { vault }),
  connectGithub: (vault: string, token: string) => invoke<string>("connect_github", { vault, token }),
  setTelegramApp: (apiId: number, apiHash: string) => invoke<void>("set_telegram_app", { apiId, apiHash }),
  telegramSendCode: (phone: string) => invoke<void>("telegram_send_code", { phone }),
  telegramCode: (code: string) => invoke<TelegramStep>("telegram_code", { code }),
  telegramPassword: (password: string) => invoke<TelegramStep>("telegram_password", { password }),
  telegramCancel: () => invoke<void>("telegram_cancel"),
  /** Calls off a sign-in that's waiting on the browser (Google, Spotify, Notion, Slack). */
  cancelSignIn: () => invoke<void>("cancel_sign_in"),
  connectTelegram: (vault: string, services: string[]) => invoke<string>("connect_telegram", { vault, services }),
  /** What WhatsApp for Mac on this computer has to bring in. */
  whatsappStatus: () => invoke<WhatsappStatus>("whatsapp_status"),
  /** Remembers WhatsApp on this Mac and runs the first sync. `services`: "chats", "groups", "background". */
  connectWhatsapp: (vault: string, services: string[]) => invoke<string>("connect_whatsapp", { vault, services }),
  /** Opens Savant's LinkedIn window, to sign in to LinkedIn there. */
  linkedinOpen: () => invoke<void>("linkedin_open"),
  /** Who's signed in in the LinkedIn window, once someone is. */
  linkedinSignedIn: () => invoke<{ name: string; public_id: string | null } | null>("linkedin_signed_in"),
  /** Remembers the signed-in LinkedIn account; returns its connection key. */
  connectLinkedin: (vault: string, live: boolean) => invoke<string>("connect_linkedin", { vault, live }),
  /** Shows LinkedIn's download page in the window, to ask for a new archive or sign in again. */
  linkedinShowArchive: () => invoke<void>("linkedin_show_archive"),
  linkedinClose: () => invoke<void>("linkedin_close"),
  syncNow: (account: string | null) => invoke<string[]>("sync_now", { account }),
  connectGoogleSelection: (vault: string, services: string[], since: string | null, fullCopy: boolean) => invoke<string>("connect_google", { vault, services, since, fullCopy }),
  importDataDetails: (connector: string, source: string, vault: string, account: string | null) => invoke<ImportOutcome & { report: ImportOutcome["report"] & { bytes_written: number } }>("import_data", { connector, source, vault, account }),
  /** `problem` is the line the last sync ended with, when it didn't finish. */
  connectionDetails: () => invoke<{ key: string; paused: boolean; files: number; bytes: number; folders: string[]; problem: string | null }[]>("connection_details"),
  pauseConnection: (account: string, paused: boolean) => invoke<void>("pause_connection", { account, paused }),
  moveConnection: (account: string, vault: string) => invoke<void>("move_connection", { account, vault }),
  disconnectConnection: (account: string, deleteData: boolean) => invoke<void>("disconnect_connection", { account, deleteData }),
  connectSpotifySelection: (vault: string, services: string[]) => invoke<string>("connect_spotify", { vault, services }),
  connectGithubSelection: (vault: string, token: string, services: string[]) => invoke<string>("connect_github", { vault, token, services }),
  disconnectAccount: (account: string) => invoke<void>("disconnect_account", { account }),
  /** Adds a vault; returns its id (its folder's name). */
  addVault: (name: string) => invoke<string>("add_vault", { name }),
  /** Deletes a vault and everything in it, disconnecting the accounts that sync into it. */
  deleteVault: (id: string) => invoke<void>("delete_vault", { id }),
  encryptionStatus: () => invoke<{ state: "plain" | "locked" | "unlocked"; supported: boolean }>("encryption_status"),
  encryptDrive: () => invoke<{ recovery_key: string; backup: string }>("encrypt_drive"),
  unlockDrive: (recoveryKey?: string) => invoke<void>("unlock_drive", { recoveryKey: recoveryKey ?? null }),
  lockDrive: () => invoke<void>("lock_drive"),
};

/** Live events from the Rust side (steps while Claude answers, sync progress). */
export const events = {
  originalProgress: (handler: (progress: OriginalProgress) => void): Promise<UnlistenFn> => listen<OriginalProgress>("original-progress", (e) => handler(e.payload)),
  storageProgress: (handler: (progress: StorageProgress) => void): Promise<UnlistenFn> => listen<StorageProgress>("storage-progress", (e) => handler(e.payload)),
  askStep: (handler: (step: string) => void): Promise<UnlistenFn> => listen<string>("ask-step", (e) => handler(e.payload)),
  syncProgress: (handler: (p: SyncProgress) => void): Promise<UnlistenFn> =>
    listen<SyncProgress>("sync-progress", (e) => handler(e.payload)),
  syncDone: (handler: (summary: string) => void): Promise<UnlistenFn> => listen<string>("sync-done", (e) => handler(e.payload)),
  /** Photo search finished getting ready (or couldn't), after it was switched on. */
  photosDone: (handler: (done: { ok: boolean; message: string }) => void): Promise<UnlistenFn> =>
    listen<{ ok: boolean; message: string }>("photos-done", (e) => handler(e.payload)),
};

export function modelName(id: string): string {
  const names: Record<string, string> = {
    "claude-fable-5-2": "Claude Fable 5.2",
    "claude-opus-5-5": "Claude Opus 5.5",
    "claude-sonnet-5-5": "Claude Sonnet 5.5",
    "claude-haiku-5-5": "Claude Haiku 5.5",
    "claude-haiku-4-5": "Claude Haiku 4.5",
  };
  return names[id] ?? id;
}

/** Error text from a failed command (commands reject with a plain string). */
export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : "Something went wrong.";
}

// People
export interface DetectedFace {
  id: string;
  face: number;
  /** Left, top, width, height in upright image pixels. */
  bbox: [number, number, number, number];
  quality: number;
}
export interface PersonMatch {
  path: string;
  face_id: string;
  score: number;
  classification: "match" | "borderline";
}
export interface PersonSearch { faces: DetectedFace[]; matches: PersonMatch[] }
export interface Person { name: string; face_ids: string[] }
export interface FaceStatus { on: boolean; indexed_count: number; model_ready: boolean }
export interface FacesProgress {
  phase: "download" | "index" | "done" | "stopped" | "error";
  completed?: number;
  total?: number;
  bytes?: number;
  error?: string;
}
export const faceStatus = () => invoke<FaceStatus>("face_status");
export const setFaceSearch = (on: boolean) => invoke<void>("set_face_search", { on });
export const deleteFaceData = () => invoke<void>("delete_face_data");
export const detectFaces = (image: string) => invoke<DetectedFace[]>("detect_faces", { image });
export const findPerson = (image: string, face?: number) => invoke<PersonSearch>("find_person", { image, face });
export const findPersonNamed = (name: string) => invoke<PersonSearch>("find_person_named", { name });
/** Use ids from detected faces or face_id from confirmed matches. */
export const namePerson = (name: string, faceIds: string[]) => invoke<void>("name_person", { name, faceIds });
export const renamePerson = (old: string, newName: string) => invoke<void>("rename_person", { old, new: newName });
export const forgetPerson = (name: string) => invoke<void>("forget_person", { name });
export const listPeople = () => invoke<Person[]>("list_people");
export const onFacesProgress = (receive: (progress: FacesProgress) => void): Promise<UnlistenFn> =>
  listen<FacesProgress>("faces-progress", event => receive(event.payload));

/** Read only a path returned by the existing system file picker. No folder grants are accepted. */
export async function readPickedImage(path: string): Promise<{ image: string; mime: string }> {
  const result = await invoke<{ bytes: number[]; mime: string }>("read_picked_image", { path });
  let binary = "";
  for (let offset = 0; offset < result.bytes.length; offset += 8192) {
    binary += String.fromCharCode(...result.bytes.slice(offset, offset + 8192));
  }
  return { image: btoa(binary), mime: result.mime };
}
export interface ChatPhotoSearchReply {
  /** Null until a face has been chosen for a new conversation. */
  chatId: string | null;
  userId: string | null;
  replyId: string | null;
  result: PersonSearch;
}
/** Runs the local search and records its tool result; reload chatId after a completed search. */
export const chatFindPerson = (args: {
  chatId?: string; parentId?: string; image?: string; name?: string; face?: number;
  vaults: string[]; includeArchive?: boolean;
}) => invoke<ChatPhotoSearchReply>("chat_find_person", args);

export interface ReadingStatus {
  settings: { whole_mac: boolean; exclusions: string[] };
  folders: { link: { kind: "folder" | "browser"; vault: string; name: string; path: string; browser?: string }; bytes: number; files: number; last_scan: string | null }[];
  progress: { running: boolean; done: number; total: number; photos: number; photos_total: number; photos_done: number; model: { done: number; total: number } | null; errors: string[] };
  photos_searchable: number;
}
export const readingApi = {
  createDrive: (wholeMac: boolean, photos = false) => invoke<void>("create_drive", { wholeMac, photos }),
  status: () => invoke<ReadingStatus>("reading_status"),
  mode: (enabled: boolean, photos = false) => invoke<void>("reading_mode", { enabled, photos }),
  exclusions: (exclusions: string[]) => invoke<void>("reading_exclusions", { exclusions }),
  scan: () => invoke<void>("reading_scan"),
};
