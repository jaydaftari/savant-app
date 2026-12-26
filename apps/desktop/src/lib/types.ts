/**
 * Savant — shared domain types.
 *
 * This file is the contract between the data layer, the retrieval engine, the demo store
 * and every UI surface (landing page, desktop app, iOS + Android apps). Change it only
 * deliberately; every module codes against it.
 */

/* ============================================================================
 * Vaults
 * ========================================================================== */

/** 'personal' | 'work' | 'startup' for the seed vaults; generated ids for user-created vaults. */
export type VaultId = string;

export type VaultIconId = "persona" | "user" | "briefcase" | "rocket" | "house" | "heart" | "graduation" | "plane" | "folder";

export interface Vault {
  id: VaultId;
  name: string;
  description: string;
  /** Hex accent; seed vaults use the --color-vault-* tokens. */
  accent: string;
  icon: VaultIconId;
  createdAt: string;
  /**
   * Vault boundary. An isolated vault is never searched by default — the person must include it
   * for a question explicitly. Work is isolated in the seed data so work and personal don't mix.
   */
  isolated: boolean;
}

/* ============================================================================
 * Providers, services, connectors
 * ========================================================================== */

export type ProviderId =
  | "google"
  | "microsoft"
  | "slack"
  | "notion"
  | "github"
  | "openai"
  | "anthropic"
  | "spotify"
  | "reddit"
  | "dropbox"
  | "meta"
  | "browser"
  | "device"
  | "salesforce";

export type ServiceId =
  | "gmail"
  | "gdrive"
  | "gcal"
  | "youtube"
  | "gemini"
  | "outlook"
  | "onedrive"
  | "teams"
  | "slack"
  | "notion"
  | "github"
  | "chatgpt"
  | "claude"
  | "spotify"
  | "reddit"
  | "dropbox"
  | "facebook"
  | "instagram"
  | "browser"
  | "uploads"
  | "salesforce";

/**
 * How data actually arrives. Be honest in the UI: many platforms don't offer full API access.
 *  - api: official API with OAuth, read-only scopes
 *  - export: the person imports the platform's own data export (ChatGPT, Claude, Meta, Gemini via Takeout)
 *  - extension: browser extension (browser history)
 *  - upload: files the person drops in
 */
export type ConnectionMethod = "api" | "export" | "extension" | "upload";

export interface ServiceDef {
  id: ServiceId;
  name: string;
  provider: ProviderId;
  method: ConnectionMethod;
  /** Short, honest note on how data arrives. e.g. "Read-only access through the Gmail API". */
  methodNote: string;
  /** What the source contributes. e.g. "Email and attachments". */
  contents: string;
  /** Plural noun for items. e.g. "emails", "files", "messages", "conversations". */
  itemNoun: string;
}

export interface ProviderDef {
  id: ProviderId;
  name: string;
  services: ServiceId[];
  /** Noun for one connected identity: "account", "workspace", "organization". */
  accountNoun: string;
  multiAccount: boolean;
  /** One line for the connector card. */
  blurb: string;
  /** Placeholder for the identity field, e.g. "you@gmail.com". */
  identityHint: string;
  /** Explains that each identity signs in separately (no magic single OAuth for everything). */
  signInNote: string;
}

/** A card on the "Connect your digital life" page. */
export interface ConnectorCard {
  id: string;
  name: string;
  provider: ProviderId;
  /** Services pre-checked when the flow is opened from this card. */
  preselect: ServiceId[];
  method: ConnectionMethod;
  /** Featured cards are shown in the main grid; the rest sit behind "More". */
  featured: boolean;
}

/* ============================================================================
 * Accounts (many per provider)
 * ========================================================================== */

export type AccountStatus = "connected" | "syncing" | "paused" | "error";

export interface AccountSource {
  service: ServiceId;
  enabled: boolean;
  /** Total bytes retained for this source (all modes). */
  bytes: number;
  /** Portion of `bytes` in Archive mode. */
  archivedBytes: number;
  /** Portion of `bytes` excluded from AI. */
  excludedBytes: number;
  /** Count of underlying items at the source (emails, files, messages…). */
  items: number;
  lastSyncedAt: string;
}

export interface Account {
  id: string;
  provider: ProviderId;
  /** The identity: "alex.morgan@gmail.com", "Fieldstone" (Slack workspace), "@alexmorgan" (GitHub). */
  label: string;
  /** Context line: "Google Workspace", "Slack workspace · 214 members", "Personal account". */
  sublabel?: string;
  vaultId: VaultId;
  status: AccountStatus;
  connectedAt: string;
  sources: AccountSource[];
}

/* ============================================================================
 * People
 * ========================================================================== */

export type PersonId = string;

export interface Person {
  id: PersonId;
  name: string;
  email: string;
  /** Other addresses / handles the person uses (Slack handle, GitHub username…). */
  aliases?: string[];
  role: string;
  org?: string;
  /** How Alex knows them. e.g. "Mentor — fundraising advice". */
  relation: string;
  /** Avatar hue 0–360. */
  hue: number;
}

/** A participant reference inside bodies: a known person, the demo user, an AI assistant, or a raw address. */
export type PartyRef = PersonId | "me" | "assistant" | `${string}@${string}`;

/* ============================================================================
 * Virtual file system
 * ========================================================================== */

export type FileType =
  | "pdf"
  | "doc"
  | "sheet"
  | "slides"
  | "email"
  | "thread"
  | "chat"
  | "note"
  | "event"
  | "code"
  | "image"
  | "video"
  | "audio"
  | "archive"
  | "text";

/**
 * Storage modes.
 *  - active: searched every day, available instantly
 *  - archive: stored cheaply, only searched when the person asks for archive
 *  - excluded: stored, but no AI (including Savant's own agent) may read it
 * Deleted is not a mode — deleted items are removed from the store entirely.
 */
export type StorageMode = "active" | "archive" | "excluded";

/** Permission labels — what an AI app may be allowed to see. */
export type LabelId =
  | "work"
  | "startup"
  | "projects"
  | "code"
  | "career"
  | "education"
  | "personal"
  | "messages"
  | "financial"
  | "health"
  | "travel"
  | "calendar"
  | "food"
  | "entertainment";

export interface LabelDef {
  id: LabelId;
  name: string;
  description: string;
  /** Sensitive labels are off by default for every new AI app. */
  sensitive: boolean;
}

export interface DocSection {
  heading?: string;
  paragraphs: string[];
}

export interface Message {
  from: PartyRef;
  /** ISO timestamp. */
  at: string;
  text: string;
}

export type FileBody =
  | { kind: "document"; sections: DocSection[] }
  | {
      kind: "email";
      from: PartyRef;
      to: PartyRef[];
      cc?: PartyRef[];
      subject: string;
      sentAt: string;
      paragraphs: string[];
      /** File ids of attachments (they are also files in the drive). */
      attachments?: string[];
    }
  | { kind: "messages"; channel: string; messages: Message[] }
  | { kind: "chat"; assistant: "ChatGPT" | "Claude" | "Gemini"; messages: Message[] }
  | { kind: "event"; start: string; end: string; location?: string; attendees: PartyRef[]; notes: string[] }
  | { kind: "code"; repo: string; path: string; language: string; lines: string[] }
  | { kind: "media"; creator: string; duration?: string; description: string }
  | { kind: "sheet"; columns: string[]; rows: string[][] }
  | { kind: "image"; alt: string; caption?: string; palette: string[] }
  | { kind: "binary"; note: string };

export interface FileNode {
  kind: "file";
  id: string;
  /** Name as stored at the source. Emails use their subject; chats their title. */
  name: string;
  type: FileType;
  vaultId: VaultId;
  parentId: string;
  accountId: string;
  service: ServiceId;
  bytes: number;
  createdAt: string;
  modifiedAt: string;
  mode: StorageMode;
  labels: LabelId[];
  people: PersonId[];
  author?: PartyRef;
  /** One or two lines shown in lists and search results. */
  excerpt: string;
  body: FileBody;
  pages?: number;
  starred?: boolean;
  /** Where the original lives at the source, e.g. "Gmail · Inbox", "Slack · #fundraising". */
  origin: string;
  /** True for files the person dropped in during the demo; the original blob lives in IndexedDB. */
  uploaded?: boolean;
  mime?: string;
}

export interface FolderNode {
  kind: "folder";
  id: string;
  name: string;
  vaultId: VaultId;
  /** null for a vault's root folder. */
  parentId: string | null;
  /** Set on service folders ("Gmail") and account folders. */
  service?: ServiceId;
  /** Set on account folders ("alex.morgan@gmail.com"). */
  accountId?: string;
  /** Created by a connector — cannot be renamed or deleted directly. */
  system: boolean;
}

export type DriveNode = FileNode | FolderNode;

/* ============================================================================
 * AI models (for the in-app agent)
 * ========================================================================== */

export type ModelId = "qwen" | "llama" | "mistral" | "gemma" | "claude" | "gpt" | "gemini";
export type ModelFamily = "open" | "premium";
/** Illustrative usage tiers — no exact pricing in the demo. */
export type UsageTier = "included" | "low" | "premium";

export interface ModelDef {
  id: ModelId;
  name: string;
  maker: string;
  family: ModelFamily;
  tier: UsageTier;
  /** Where inference runs. e.g. "Serverless GPU, on demand" or "Anthropic API". */
  runtime: string;
  /** One short phrase. */
  strengths: string;
  speed: "fast" | "balanced" | "thorough";
  /** Open models only: simulated cold-start time when no warm instance exists. */
  coldStartMs?: number;
}

/* ============================================================================
 * External AI apps, permissions, MCP tools
 * ========================================================================== */

export type ClientId = string;

export type McpToolId =
  | "search_memory"
  | "read_file"
  | "read_section"
  | "get_original"
  | "list_files"
  | "save_memory"
  | "delete"
  | "search_people"
  | "get_permissions";

export interface McpToolDef {
  id: McpToolId;
  /** e.g. "search_memory(query, filters?)" */
  signature: string;
  /** Plain-language description for non-technical readers. */
  description: string;
  risk: "read" | "write" | "destructive";
}

export interface AIClient {
  id: ClientId;
  name: string;
  maker: string;
  kind: "assistant" | "coding" | "agent" | "internal";
  description: string;
  /** false after the person revokes access. */
  connected: boolean;
  connectedAt: string;
  lastUsedAt: string;
  /**
   * A file is shared with this app only if EVERY label on the file is allowed here.
   * Excluded files are never shared, whatever the labels say.
   */
  permissions: Record<LabelId, boolean>;
  /** Tools this app may call. Write and destructive tools are opt-in. */
  tools: McpToolId[];
}

/* ============================================================================
 * Activity log
 * ========================================================================== */

export type ActivityKind =
  | "ai_access"
  | "ai_denied"
  | "connect"
  | "disconnect"
  | "permission"
  | "storage"
  | "delete"
  | "ask"
  | "upload"
  | "vault";

export interface ActivityEvent {
  id: string;
  at: string;
  kind: ActivityKind;
  /** ClientId for AI apps, or "you" / "savant". */
  actor: ClientId | "you" | "savant";
  title: string;
  detail?: string;
  tool?: McpToolId;
  fileIds?: string[];
  shared?: number;
  withheld?: number;
}

/* ============================================================================
 * Retrieval engine
 * ========================================================================== */

/** Progressive retrieval, in order. Exact question → exact search; fuzzy memory → semantic search. */
export type StageId = "path" | "metadata" | "exact" | "fulltext" | "semantic" | "rerank" | "read" | "answer";

export interface RetrievalStage {
  id: StageId;
  /** "File path & name", "Metadata", "Exact text", "Full-text search", "Meaning (semantic)", "Rerank", "Read originals", "Answer". */
  label: string;
  /** hit: found candidates · miss: ran, found nothing · skipped: not needed · done: completed (rerank/read/answer). */
  status: "hit" | "miss" | "skipped" | "done";
  /** Plain-language detail, e.g. 'Matched “Employment_Agreement.pdf”' or 'Skipped — exact match found'. */
  detail: string;
  /** Running candidate count after this stage. */
  candidates: number;
  /** Simulated latency used by the UI to pace the animation. */
  ms: number;
  terms?: string[];
}

/** Shows why a fuzzy memory matched: "raising money" ≈ "seed investors" (via fundraising, capital raise). */
export interface SemanticBridge {
  query: string;
  matched: string;
  via: string[];
}

export interface RankedSource {
  fileId: string;
  /** 0..1 */
  score: number;
  matchedBy: StageId[];
  /** Best supporting sentence from the original. */
  snippet: string;
  /** Plain reason, e.g. "From Sarah Chen · mentions seed investors". */
  reason: string;
}

export type AnswerBlock =
  /** `cites` are 1-based indexes into AgentResult.sources. */
  | { kind: "text"; text: string; cites?: number[] }
  | { kind: "bullets"; items: { text: string; cites?: number[] }[] }
  /** Return the actual original file(s), not generated text about them. */
  | { kind: "original"; text: string; fileIds: string[] }
  /** Where something lives in the drive. */
  | { kind: "location"; text: string; fileId: string; path: string }
  /** Matches exist in a vault outside the current scope (vault boundary). */
  | { kind: "scope"; text: string; vaultId: VaultId; count: number }
  | { kind: "empty"; text: string; suggestions: string[] };

export type Intent = "answer" | "original" | "list" | "locate" | "none";

export interface AgentResult {
  query: string;
  intent: Intent;
  stages: RetrievalStage[];
  servicesSearched: ServiceId[];
  vaultsSearched: VaultId[];
  /** Items in scope at the source level (sum of AccountSource.items), e.g. 41,203. */
  totalItems: number;
  /** Bytes in scope (sum of AccountSource.bytes). */
  totalBytes: number;
  /** Candidates considered before reranking. */
  candidates: number;
  /** Final ranked sources (at most 6). */
  sources: RankedSource[];
  answer: AnswerBlock[];
  /** File ids returned as originals when intent === "original". */
  originals: string[];
  bridges: SemanticBridge[];
  /** Tokens of context sent to the model. */
  contextTokens: number;
  hidden: {
    /** Matches that are archived and not included (person can opt in). */
    archived: number;
    /** Matches excluded from AI — never shown, only counted. */
    excluded: number;
    /** Matches in vaults outside the current scope. */
    outOfScope: { vaultId: VaultId; count: number }[];
  };
  modelId: ModelId;
}

export interface RetrievalRequest {
  query: string;
  modelId: ModelId;
  /** Vaults to search. */
  scope: VaultId[];
  includeArchive: boolean;
  files: FileNode[];
  folders: FolderNode[];
  accounts: Account[];
  people: Person[];
  vaults: Vault[];
  /** When set, simulate an external AI app: only files whose labels are all allowed are visible. */
  client?: AIClient;
}

/** Steps of an inference run, shown under the answer (serverless flow for open models). */
export interface InferenceStep {
  id: "capacity" | "coldstart" | "warm" | "retrieve" | "send" | "infer" | "return" | "discard";
  label: string;
  detail: string;
  ms: number;
}

/** What an external AI app gets back from search_memory(). */
export interface ClientSearchResult {
  clientId: ClientId;
  query: string;
  shared: { fileId: string; snippet: string }[];
  withheld: { fileId: string; reason: string; label?: LabelId }[];
}

/* ============================================================================
 * Ask (agent conversation)
 * ========================================================================== */

export interface AskTurn {
  id: string;
  query: string;
  at: string;
  modelId: ModelId;
  scope: VaultId[];
  includeArchive: boolean;
  /** null while the run is in progress. */
  result: AgentResult | null;
}

export interface AskThread {
  id: string;
  title: string;
  createdAt: string;
  turns: AskTurn[];
}

/* ============================================================================
 * Settings
 * ========================================================================== */

export type StorageProviderId = "aws" | "gcp" | "azure" | "device";

export interface DemoSettings {
  /** Where the vault lives — storage the person controls. */
  storageProvider: StorageProviderId;
  region: string;
  /** Bucket / container name in the person's own cloud. */
  bucket: string;
  /** passkey: key held by the person's devices · customer-kms: enterprise key in the customer's KMS. */
  keyMode: "passkey" | "customer-kms";
  /** Off by default: summaries cost processing, latency and money; originals stay authoritative. */
  autoSummaries: boolean;
  /** Default answer model. */
  defaultModel: ModelId;
}

export interface DemoUser {
  name: string;
  email: string;
  initials: string;
}

/* ============================================================================
 * Deletion
 * ========================================================================== */

/** What a delete removed — shown so the person sees derived data goes too. */
export interface DeletionReceipt {
  id: string;
  at: string;
  fileIds: string[];
  names: string[];
  bytes: number;
  removed: {
    originals: number;
    extractedText: number;
    embeddings: number;
    indexRefs: number;
    derived: number;
  };
  /** Snapshot for Undo (kept only in memory for a few seconds in the UI). */
  snapshot: FileNode[];
}

/* ============================================================================
 * Uploads
 * ========================================================================== */

export interface UploadInput {
  name: string;
  bytes: number;
  mime: string;
  /** Extracted text for text-like files (txt, md, csv, json) — makes them searchable in Ask. */
  text?: string;
}
