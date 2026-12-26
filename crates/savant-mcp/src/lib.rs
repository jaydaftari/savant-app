//! Savant's MCP server. An AI app (Claude Desktop, Cursor…) connects over stdio as one named
//! client and gets the drive's shell-style tools, limited to the folders that client may see.
//! Permissions are re-read on every call, so revoking access takes effect immediately, and every
//! call is written to the activity log.

use std::collections::BTreeMap;
use std::path::PathBuf;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, MetaObject, ServerCapabilities, ServerConfig};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, schemars, tool, tool_handler, tool_router};
use savant_core::activity::{self, Event};
use savant_core::recall::{self, RecallOptions};
use savant_core::tally::{self, GroupBy, TallyOptions, Unit};
use savant_core::tools::{self, FileFilter, FindOptions, GrepOptions, GrepOutput, Kind, Sort};
use savant_core::{Access, Drive, Error, VPath, format};
use serde::Deserialize;

pub mod files;
pub mod http;
mod picture;
pub mod web;

const INSTRUCTIONS: &str = "\
Savant is the user's private drive: every account they connected, as one folder tree.

Layout: /<vault>/<service>/<account>/… — vaults are areas of life, such as personal (others like work or startup exist only if the owner added them).
- Emails: one folder per email (…/gmail/<address>/<year>/<month>/<day> <subject> – <sender>/) holding
  message.md — headers (from, to, cc, date, subject, labels, attachments) then the body — plus attachments.
- Chats: one .md file per conversation (…/chatgpt|claude/<account>/<year>/<month>/<day> <title>.md).
- Files: originals as they were. PDFs, Word, Excel and PowerPoint (new and 97–2003), Pages, Numbers,
  Keynote, OpenDocument, RTF, ebooks, Outlook messages, web archives and the files inside zips can be
  searched and read as text. To look at a photo or screenshot, use get_original: the picture comes with it. To find
  photos by what's in them (\"the beach photo\"), use find with like (when photo search is on), then
  look at the best ones with get_original.
- Albums (.album) are saved lists of files. Use ls on an album to get the real file paths you may read.
- Some accounts are read live from the service instead of kept in the drive (often older Gmail,
  Google Drive, Notion, Slack, linked folders): they look like any folder, but grep searches them
  through the service's own search, so use plain words there, or plain alternatives like
  flight|airfare (other regex patterns only search what's in the drive), and expect them to be a
  little slower. `ls` of a live Notion or Slack folder only shows what searches found.

To answer a question: start with recall for ranked, dated passages, with the person's own words
first. Put the other ways people write it in the same query (flight|airfare|boarding pass|itinerary):
other wordings, singular and plural, brand names, other languages. Then use grep, find and cat to check exact wording, read around a passage, or look for more.
Use tally for counts. Recall scans files kept in the drive and says which live accounts were left out;
use grep to search those accounts.
Always cite the paths you used so the user can open the originals (get_original gives the file itself).

Questions about how many, who most, when, or how much (counts, top people, busiest times, money
spent): use tally. It reads every file and gives exact counts grouped by a header (from, to, labels, people…), by chat sender, by
month/weekday/hour, or by what a pattern captures, and can add up amounts. Don't estimate counts
from grep's lines: grep shows at most a page of them. For exact totals or every matching file, use
grep with output \"files\" or \"count\".

grep can also: require more words in the same file (all_of), keep only files whose headers match
(where, e.g. {\"from\": \"<name or address>\"}), limit dates (after/before), show newest first (sort), and show lines
around each match (context). Dates (after/before) pick entries line by line, also inside the monthly
history files. Chats and histories are lists under day headings (\"## Friday 1 May\"),
one entry per line: \"- 09:14 · **Name**: message\" or \"- 21:02 · **Song** — Artist · Album\".

You see only the folders the user has allowed for this app; anything else does not exist for you.
Call get_permissions to see what you can access.

When the user asks you to save, remember or transfer something (a note, a summary of this
conversation, or the conversation itself), add_note saves it as a new file in their drive (if they've
given this app read & write access to a vault), where any AI app they allow can find it later. Put it in
a folder that fits what it's about (folder, e.g. \"/mcp-data/preferences\"); get_permissions says where
you may add. To save a file of any kind (a PDF, Word or Excel file, slides, picture, audio, video, zip,
code: one you made or one the user attached), use add_file and save the real file, never its text as a
note. You can't change or delete anything. When the user asks about something they saved or
discussed in another AI app, search for it (find with sort \"newest\", or grep).

The persona vault (/persona), if you may read it, is who the user is: about-me.md holds facts they
wrote about themselves (what they do now and before, other names things go by, preferences): read it
first when the question is about them. memory/ holds dated memories AI apps saved. When the user tells
you something about themselves worth remembering (an event, a decision, a preference) and you may
write to the persona, save it with add_note in folder \"/persona/memory\": one short dated note each.
Never edit about-me.md: only the user writes it.";

#[derive(Clone)]
pub struct SavantServer {
    drive: Drive,
    client: String,
    /// What this server may read, when that is fixed for its whole run instead of looked up for
    /// `client` on each call: an answer in Savant itself, limited to the vaults chosen for it.
    /// Such a server only reads.
    scope: Option<Access>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LsArgs {
    /// Folder to list, e.g. "/" or "/startup/gmail". Defaults to the top of the drive.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FindArgs {
    /// Also search archived items. Excluded items are never available.
    #[serde(default)]
    pub include_archive: bool,
    /// Folder to search under. Defaults to the whole drive.
    #[serde(default)]
    pub path: Option<String>,
    /// Glob on the file or folder name, case-insensitive: "*.pdf", "*invoice*", "message.md".
    #[serde(default)]
    pub name: Option<String>,
    /// Only items modified on or after this day (YYYY-MM-DD). Emails and chats carry the date they were sent.
    #[serde(default)]
    pub after: Option<String>,
    /// Only items modified on or before this day (YYYY-MM-DD).
    #[serde(default)]
    pub before: Option<String>,
    /// "file" or "folder".
    #[serde(default)]
    pub kind: Option<String>,
    /// Only files whose headers contain this text, ignoring case, e.g. {"from": "<name or address>"}.
    #[serde(default, rename = "where")]
    pub where_: Option<BTreeMap<String, String>>,
    /// "newest" or "oldest" first, across every folder (default: by folder and name). "newest"
    /// also gives the latest email of a Gmail account that's read live, by Gmail's own dates.
    #[serde(default)]
    pub sort: Option<String>,
    /// Maximum results (default 200; 10 with `like`).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Photos that look like this, best first: "a dog on a beach", "whiteboard with a diagram". Works
    /// when photo search is on; look at what it finds with get_original. Each photo found shows when
    /// and where it was taken and with what, when it says so; after and before go by when it was taken.
    #[serde(default)]
    pub like: Option<String>,
    /// With like: only photos taken near this place, as "latitude,longitude" in degrees. Photos that
    /// don't say where they were taken are left out.
    #[serde(default)]
    pub near: Option<String>,
    /// With near: how far from it, in km (default 25).
    #[serde(default)]
    pub within_km: Option<f64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CatArgs {
    /// File to read. For PDFs and Office documents this returns the extracted text.
    pub path: String,
    /// First line to return, starting at 1.
    #[serde(default)]
    pub offset: Option<usize>,
    /// Number of lines to return (default 400).
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RecallArgs {
    /// A question in plain words; quoted text is a phrase, and | separates alternatives.
    pub query: String,
    /// Folder or file to search. Defaults to everything allowed.
    pub path: Option<String>,
    /// YYYY-MM-DD; dated on or after.
    pub after: Option<String>,
    /// YYYY-MM-DD; dated on or before.
    pub before: Option<String>,
    /// Most tokens of passage headers and text (default 8000).
    pub max_tokens: Option<usize>,
    /// Most passages returned (default 100).
    pub limit: Option<usize>,
    /// Also search archived items. Excluded items are never available.
    #[serde(default)]
    pub include_archive: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GrepArgs {
    /// Also search archived items. Excluded items are never available.
    #[serde(default)]
    pub include_archive: bool,
    /// Text to look for. Case-insensitive unless it contains a capital letter. For several wordings
    /// at once, set regex and list them: "flight|airfare|itinerary".
    pub pattern: String,
    /// Folder or file to search. Defaults to everything you can see.
    #[serde(default)]
    pub path: Option<String>,
    /// Treat the pattern as a regular expression (e.g. "^from: " to match only email sender lines).
    #[serde(default)]
    pub regex: Option<bool>,
    /// Force case-sensitive (true) or case-insensitive (false) matching.
    #[serde(default)]
    pub case_sensitive: Option<bool>,
    /// Only search files whose name matches this glob, e.g. "message.md" for email bodies or "*.pdf".
    #[serde(default)]
    pub glob: Option<String>,
    /// Words that must also appear somewhere in the same file (every one of them).
    #[serde(default)]
    pub all_of: Option<Vec<String>>,
    /// Only files whose headers contain this text, ignoring case, e.g. {"from": "<name or address>"}.
    #[serde(default, rename = "where")]
    pub where_: Option<BTreeMap<String, String>>,
    /// Only files dated on or after this day (YYYY-MM-DD).
    #[serde(default)]
    pub after: Option<String>,
    /// Only files dated on or before this day (YYYY-MM-DD).
    #[serde(default)]
    pub before: Option<String>,
    /// "lines" (default): the matching lines. "files": each matching file once with its number of matching
    /// lines, and exact totals. "count": only the exact totals.
    #[serde(default)]
    pub output: Option<String>,
    /// "newest" or "oldest" first (default: by folder and name).
    #[serde(default)]
    pub sort: Option<String>,
    /// Lines to show before and after each match (0–5), e.g. to see the reply in a chat.
    #[serde(default)]
    pub context: Option<usize>,
    /// Maximum matching lines (default 100), or files listed with output "files".
    #[serde(default)]
    pub max_results: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TallyArgs {
    /// Also search archived items. Excluded items are never available.
    #[serde(default)]
    pub include_archive: bool,
    /// Folder (or one file) to count in, e.g. "/personal/gmail". Defaults to everything you can see.
    #[serde(default)]
    pub path: Option<String>,
    /// What to group by: a header ("from", "to", "cc", "labels", "people", "participants", "author", "tags"…),
    /// "sender" (who wrote each chat message), "year", "month", "day", "weekday", "hour", "folder" (each
    /// folder or file directly inside path: each service, account or chat), "match" (what the pattern's
    /// first group captures, e.g. the artist of each play), or "entry" (each entry on its own with its day;
    /// with sum, biggest first: the largest payments, the longest runs). Leave it out for a plain total.
    #[serde(default)]
    pub by: Option<String>,
    /// "files" (each email, chat or document once) or "lines" (each entry of a chat or history — a
    /// message, a play, a visit — or with a pattern each matching line). Default: files, but lines for
    /// "sender" and "match".
    #[serde(default)]
    pub count: Option<String>,
    /// Only count files (or lines) containing this text. With by "match", a regex whose first group is what
    /// to group by, e.g. "\*\* — ([^·(]+)" for the artist of each play.
    #[serde(default)]
    pub pattern: Option<String>,
    /// Treat the pattern as a regular expression.
    #[serde(default)]
    pub regex: Option<bool>,
    /// Only files whose name matches this glob, e.g. "message.md" for emails.
    #[serde(default)]
    pub glob: Option<String>,
    /// Only files whose headers contain this text, ignoring case, e.g. {"from": "<name or address>"}.
    #[serde(default, rename = "where")]
    pub where_: Option<BTreeMap<String, String>>,
    /// Only files dated on or after this day (YYYY-MM-DD).
    #[serde(default)]
    pub after: Option<String>,
    /// Only files dated on or before this day (YYYY-MM-DD).
    #[serde(default)]
    pub before: Option<String>,
    /// Add up amounts instead of only counting: a regex whose first group is the number, e.g.
    /// "Total:? \$([0-9.,]+)". In files mode the last match in each file counts (receipts give the total last); in lines mode, each line's.
    #[serde(default)]
    pub sum: Option<String>,
    /// Most groups to show (default 25). Grouped by date, the most recent ones are shown.
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct NoteArgs {
    /// A short title, e.g. "Trip ideas". It names the file.
    pub title: String,
    /// What to keep, in Markdown: the note, a summary, or the conversation written out (who said what,
    /// in order). Include what someone reading it later in another AI app would need.
    pub text: String,
    /// The folder to put it in, e.g. "/mcp-data/preferences": inside a vault you may add to (see
    /// get_permissions). Pick one that fits what it's about; leave it out for a dated folder.
    #[serde(default)]
    pub folder: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FileArgs {
    /// The file's name with its extension, e.g. "Resume.pdf", "budget.csv".
    pub name: String,
    /// The whole content of a text file (Markdown, CSV, LaTeX, HTML, JSON, code…), as it is.
    #[serde(default)]
    pub text: Option<String>,
    /// The content of any file, base64-encoded: a PDF, picture, Office file, zip… (up to 256 MB).
    #[serde(default)]
    pub base64: Option<String>,
    /// A file the user attached in this chat (ChatGPT fills this in).
    #[serde(default)]
    #[schemars(with = "AttachedFile")]
    pub file: Option<AttachedFile>,
    /// The folder to put it in, e.g. "/mcp-data/resumes": inside a vault you may add to (see
    /// get_permissions). Leave it out for a dated folder.
    #[serde(default)]
    pub folder: Option<String>,
}

/// A file attached in ChatGPT, as ChatGPT hands it to an app: a short-lived link to download it.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttachedFile {
    pub download_url: String,
    pub file_id: String,
    #[serde(default)]
    #[schemars(with = "String")]
    pub mime_type: Option<String>,
    #[serde(default)]
    #[schemars(with = "String")]
    pub file_name: Option<String>,
}

/// Tells ChatGPT that add_file's `file` takes a file from the chat.
fn file_params() -> MetaObject {
    let mut meta = serde_json::Map::new();
    meta.insert("openai/fileParams".into(), serde_json::json!(["file"]));
    MetaObject(meta)
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PathArgs {
    /// A file or folder path, e.g. "/startup/drive/Legal/Investor_Agreement.pdf".
    pub path: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FindPersonArgs {
    /// A photo encoded as standard base64. Give image, path, or name.
    pub image: Option<String>,
    /// A photo in the drive.
    pub path: Option<String>,
    /// Zero-based face index, when the photo has several people.
    pub face: Option<usize>,
    /// A person the owner has named.
    pub name: Option<String>,
    /// What should be in the photos ("in a convocation gown"): those come first.
    pub like: Option<String>,
    /// At most this many photos (what the user asked for); possible matches are then left out.
    pub limit: Option<usize>,
    #[serde(default)]
    pub include_archive: bool,
}

#[tool_router]
impl SavantServer {
    pub fn new(drive: Drive, client: impl Into<String>) -> Self {
        Self { drive, client: client.into(), scope: None }
    }

    /// A server that reads exactly what `access` allows and changes nothing.
    pub fn scoped(drive: Drive, access: Access) -> Self {
        let client = match &access {
            Access::Client { id, .. } => id.clone(),
            Access::Owner => "owner".to_owned(),
        };
        Self { drive, client, scope: Some(access) }
    }

    #[tool(
        description = "List a folder of the user's drive, like `ls`. Folders end with '/'; files show size and date.",
        annotations(title = "List folder", read_only_hint = true)
    )]
    async fn ls(&self, Parameters(args): Parameters<LsArgs>) -> Result<CallToolResult, ErrorData> {
        let path = args.path.unwrap_or_default();
        self.run("ls", format!("ls {}", show(&path)), move |drive, access| {
            let vp = VPath::parse(&path)?;
            let entries = tools::ls(drive, access, &vp)?;
            Ok((format::entries(&vp, &entries), Vec::new()))
        })
        .await
    }

    #[tool(
        description = "Find files or folders by name and/or date, like `find`. Use it to narrow down before grep or cat. \
                       With `like`, finds photos by what's in them.",
        annotations(title = "Find files", read_only_hint = true)
    )]
    async fn find(&self, Parameters(args): Parameters<FindArgs>) -> Result<CallToolResult, ErrorData> {
        let detail = format!(
            "find {}{}",
            show(args.path.as_deref().unwrap_or("/")),
            args.name.as_deref().map(|n| format!(" -name {n:?}")).unwrap_or_default()
        );
        self.run("find", detail, move |drive, access| {
            let kind = match args.kind.as_deref() {
                None | Some("") => None,
                Some("file") => Some(Kind::File),
                Some("folder" | "dir" | "directory") => Some(Kind::Folder),
                Some(other) => {
                    return Err(Error::Pattern(format!("kind is \"file\" or \"folder\", not {other:?}")));
                }
            };
            let opts = FindOptions {
                include_archive: args.include_archive,
                path: VPath::parse(args.path.as_deref().unwrap_or("/"))?,
                name: args.name,
                after: args.after.as_deref().map(tools::parse_day).transpose()?,
                before: args.before.as_deref().map(tools::parse_day).transpose()?,
                kind,
                headers: args.where_.unwrap_or_default().into_iter().collect(),
                sort: Sort::parse(args.sort.as_deref().unwrap_or_default())?,
                limit: args.limit.unwrap_or(if args.like.is_some() { 10 } else { 200 }),
            };
            match args.like.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
                Some(like) => {
                    let near = args
                        .near
                        .as_deref()
                        .filter(|n| !n.trim().is_empty())
                        .map(|n| savant_core::photo_info::Near::parse(n, args.within_km))
                        .transpose()
                        .map_err(Error::Pattern)?;
                    let result = savant_core::photos::find_like(drive, access, &opts, like, near)?;
                    let shown = result.entries.iter().map(|e| e.path.to_string()).collect();
                    Ok((format!("Photos most like {like:?}, best first:\n{}", format::find(&result)), shown))
                }
                None => Ok((format::find(&tools::find(drive, access, &opts)?), Vec::new())),
            }
        })
        .await
    }

    #[tool(
        description = "Read a file's text with line numbers, like `cat`. Long files come in windows: pass offset to read on.",
        annotations(title = "Read file", read_only_hint = true)
    )]
    async fn cat(&self, Parameters(args): Parameters<CatArgs>) -> Result<CallToolResult, ErrorData> {
        self.run("cat", format!("cat {}", show(&args.path)), move |drive, access| {
            let vp = VPath::parse(&args.path)?;
            let result = tools::cat(drive, access, &vp, args.offset.unwrap_or(1), args.limit.unwrap_or(0))?;
            let mut text = format::cat(&result, true);
            if result.source == tools::TextSource::Extracted {
                text.insert_str(0, "(text extracted from the original file)\n");
            } else if result.source == tools::TextSource::Live {
                text.insert_str(0, "(read live from the service just now)\n");
            }
            Ok((text, vec![vp.to_string()]))
        })
        .await
    }

    #[tool(
        description = "Recall the messages and passages that best match a question, ranked and dated, with the person's own words preferred. Scans files kept in the drive; lists live accounts not searched. Use grep, find and cat to check exact wording or read more.",
        annotations(title = "Recall passages", read_only_hint = true)
    )]
    async fn recall(&self, Parameters(args): Parameters<RecallArgs>) -> Result<CallToolResult, ErrorData> {
        let detail = format!("recall {:?} in {}", args.query, show(args.path.as_deref().unwrap_or("/")));
        self.run("recall", detail, move |drive, access| {
            let dates = filter(None, args.after, args.before)?;
            let opts = RecallOptions {
                query: args.query,
                path: VPath::parse(args.path.as_deref().unwrap_or("/"))?,
                after: dates.after,
                before: dates.before,
                max_tokens: args.max_tokens.unwrap_or(recall::DEFAULT_MAX_TOKENS),
                limit: args.limit.unwrap_or(recall::DEFAULT_LIMIT),
                include_archive: args.include_archive,
            };
            let result = recall::recall(drive, access, &opts)?;
            let shown = result.passages.iter().map(|p| p.path.to_string()).collect();
            Ok((recall::format(&result), shown))
        })
        .await
    }

    #[tool(
        description = "Search the text of every file you can see, like ripgrep. Matches plain text by default \
                       (set regex for patterns). Returns matching lines grouped by file, or (output \"files\" or \
                       \"count\") every matching file and exact totals. Can require more words in the same file, \
                       filter by headers and dates, sort newest first, and show lines around each match. \
                       For a topic, search its wordings together: regex \"flight|airfare|boarding pass\".",
        annotations(title = "Search text", read_only_hint = true)
    )]
    async fn grep(&self, Parameters(args): Parameters<GrepArgs>) -> Result<CallToolResult, ErrorData> {
        let detail = format!("grep {:?} in {}", args.pattern, show(args.path.as_deref().unwrap_or("/")));
        self.run("grep", detail, move |drive, access| {
            let mut opts = GrepOptions::new(args.pattern);
            opts.path = VPath::parse(args.path.as_deref().unwrap_or("/"))?;
            opts.include_archive = args.include_archive;
            opts.regex = args.regex.unwrap_or(false);
            opts.case_sensitive = args.case_sensitive;
            opts.glob = args.glob;
            opts.all_of = args.all_of.unwrap_or_default();
            opts.filter = filter(args.where_, args.after, args.before)?;
            opts.output = GrepOutput::parse(args.output.as_deref().unwrap_or_default())?;
            opts.sort = Sort::parse(args.sort.as_deref().unwrap_or_default())?;
            opts.context = args.context.unwrap_or(0);
            if let Some(max) = args.max_results {
                opts.max_matches = max.clamp(1, 1000);
            }
            let result = tools::grep(drive, access, &opts)?;
            let shared = result.files().into_iter().map(ToString::to_string).collect();
            Ok((format::grep(&result), shared))
        })
        .await
    }

    #[tool(
        description = "Count, like `sort | uniq -c`: how many emails, chat messages, plays or visits there are, \
                       grouped by a header (from, to, labels…), chat sender, date (year, month, day, weekday, hour), \
                       folder, or what a pattern captures, with exact totals over every file kept in the drive. \
                       Can add up amounts (sum). Use it for \"who most\", \"how many\", \"when\" and \"how much\" \
                       questions instead of counting grep lines.",
        annotations(title = "Count and group", read_only_hint = true)
    )]
    async fn tally(&self, Parameters(args): Parameters<TallyArgs>) -> Result<CallToolResult, ErrorData> {
        let detail = format!(
            "tally {}{}",
            show(args.path.as_deref().unwrap_or("/")),
            args.by.as_deref().map(|b| format!(" by {b}")).unwrap_or_default()
        );
        self.run("tally", detail, move |drive, access| {
            let opts = TallyOptions {
                include_archive: args.include_archive,
                path: VPath::parse(args.path.as_deref().unwrap_or("/"))?,
                glob: args.glob,
                pattern: args.pattern,
                regex: args.regex.unwrap_or(false),
                case_sensitive: None,
                filter: filter(args.where_, args.after, args.before)?,
                by: args.by.as_deref().filter(|b| !b.trim().is_empty()).map(GroupBy::parse).transpose()?,
                unit: args.count.as_deref().filter(|c| !c.trim().is_empty()).map(Unit::parse).transpose()?,
                sum: args.sum,
                limit: args.limit.unwrap_or(25),
            };
            let result = tally::tally(drive, access, &opts)?;
            let shown = result.groups.iter().filter_map(|g| g.example.as_ref()).map(ToString::to_string).collect();
            Ok((format::tally(&result), shown))
        })
        .await
    }

    #[tool(
        description = "Details of a file or folder: size, dates, type, and for emails and chats their headers \
                       (from, to, date, subject, labels).",
        annotations(title = "File details", read_only_hint = true)
    )]
    async fn stat(&self, Parameters(args): Parameters<PathArgs>) -> Result<CallToolResult, ErrorData> {
        self.run("stat", format!("stat {}", show(&args.path)), move |drive, access| {
            let vp = VPath::parse(&args.path)?;
            let stat = tools::stat(drive, access, &vp)?;
            Ok((format::stat(&stat), Vec::new()))
        })
        .await
    }

    #[tool(
        description = "The original file itself, unchanged: where it is on the user's computer and a file:// link \
                       they can open. For a photo, screenshot or other picture (JPEG, PNG, GIF, WebP, BMP, TIFF) \
                       the picture itself comes too, so you can look at it. Use it when the user wants the actual \
                       document, or to see a picture.",
        annotations(title = "Get original file", read_only_hint = true)
    )]
    async fn get_original(&self, Parameters(args): Parameters<PathArgs>) -> Result<CallToolResult, ErrorData> {
        self.run_blocks("get_original", format!("get_original {}", show(&args.path)), move |drive, access| {
            let vp = VPath::parse(&args.path)?;
            let original = tools::get_original(drive, access, &vp)?;
            let mut text = format::original(&original);
            let mut blocks = Vec::new();
            match picture::picture(&original.local_path) {
                Ok(Some(picture)) => blocks.push(ContentBlock::image(BASE64.encode(&picture.data), picture.mime)),
                Ok(None) => {}
                Err(why) => text.push_str(&format!("  (the picture can't be shown: {why})\n")),
            }
            blocks.insert(0, ContentBlock::text(text));
            Ok((blocks, vec![vp.to_string()]))
        })
        .await
    }

    #[tool(
        description = "Save something into the user's Savant drive, where any AI app they allow can find it later: \
                       a note, a summary of this conversation, or this conversation written out in full. Use it when \
                       the user asks you to save, keep, remember or transfer something to Savant. It's added as a new \
                       Markdown file, in a folder you pick (see get_permissions for where you may add); nothing \
                       can be changed or deleted. For a file (a PDF, Word document, picture, spreadsheet or \
                       anything else) use add_file instead, so the real file is kept. Works only if the user gave \
                       this app read & write access.",
        annotations(
            title = "Add a note",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn add_note(&self, Parameters(args): Parameters<NoteArgs>) -> Result<CallToolResult, ErrorData> {
        let client = self.client.clone();
        self.run("add_note", format!("add_note {:?}", args.title), move |drive, _| {
            let path = savant_core::notes::add_note(drive, &client, &args.title, &args.text, args.folder.as_deref())?;
            Ok((format!("Saved the note as {path}"), vec![path.to_string()]))
        })
        .await
    }

    #[tool(
        description = "Save a file of any type into the user's Savant drive, in a folder you pick: PDF, Word, Excel, \
                       PowerPoint, pictures, audio, video, zip, code, anything, whether you made it or the user \
                       attached it. Use it whenever the user asks you to save, keep or transfer a file to Savant, and \
                       save the real file: never put a document's text in a note instead. Give its name with the \
                       extension, then its content one way: text (a text file), base64 (any kind of file, e.g. from \
                       `base64 -i resume.pdf` in your code sandbox) or file (attached in the chat). For a big file in \
                       a code sandbox you can also give only the name: you get a one-time link and a curl command to \
                       upload it. It's added as a new file; nothing can be changed or deleted. Works only if the user \
                       gave this app read & write access.",
        annotations(
            title = "Add a file",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        ),
        meta = file_params()
    )]
    async fn add_file(
        &self,
        Parameters(args): Parameters<FileArgs>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let base = ctx.extensions.get::<::http::request::Parts>().and_then(|parts| files::base_url(&parts.headers));
        self.add_file_from(args, base).await
    }

    #[tool(
        description = "Which folders of the user's drive this app is allowed to see.",
        annotations(title = "My permissions", read_only_hint = true)
    )]
    async fn get_permissions(&self) -> Result<CallToolResult, ErrorData> {
        let client = self.client.clone();
        self.run("get_permissions", "get_permissions", move |drive, access| {
            let mut text = access.describe();
            if let Ok(places) = savant_core::notes::places(drive, &client) {
                let list: Vec<String> = places.iter().map(|p| format!("  {p}")).collect();
                text.push_str(&format!(
                    "\nIt can add notes and files of any type (never change or delete) in:\n{}",
                    list.join("\n")
                ));
            }
            Ok((text, Vec::new()))
        })
        .await
    }
}

#[tool_handler]
impl ServerHandler for SavantServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("savant", env!("CARGO_PKG_VERSION")).with_title("Savant").with_description(
                    "The user's private drive: every connected account as one searchable folder tree.",
                ),
            )
            .with_instructions(INSTRUCTIONS)
    }
}

impl SavantServer {
    /// add_file, for a caller reached at `base` (`https://<address>`, to make upload links with;
    /// `None` on stdio, where there's nowhere to upload to).
    pub(crate) async fn add_file_from(
        &self,
        args: FileArgs,
        base: Option<String>,
    ) -> Result<CallToolResult, ErrorData> {
        let fail = |text: String| Ok(CallToolResult::error(vec![ContentBlock::text(text)]));
        let name = args.name.clone();
        let given = [args.text.is_some(), args.base64.is_some(), args.file.is_some()].iter().filter(|&&g| g).count();
        if given > 1 {
            return fail("Give the content one way only: text, base64 or file.".to_owned());
        }
        let bytes = if let Some(text) = args.text {
            text.into_bytes()
        } else if let Some(encoded) = args.base64 {
            match files::decode_base64(&encoded) {
                Ok(bytes) => bytes,
                Err(e) => return fail(e),
            }
        } else if let Some(file) = args.file {
            match files::download(&file.download_url).await {
                Ok(bytes) => bytes,
                Err(e) => return fail(e),
            }
        } else {
            // Nothing in the call: a link to upload it to, once the app may add files at all. Reached
            // over stdio (Claude Desktop), the link goes to the web address, if web access is open.
            let Some(base) = base.or_else(|| files::web_address(&self.drive)) else {
                return fail(
                    "Upload links need Savant's web access, which is off: send the content with text or base64 \
                     instead, or ask the user to turn on \"Claude & ChatGPT on the web\" in Savant's Settings."
                        .to_owned(),
                );
            };
            let client = self.client.clone();
            let folder = args.folder.clone();
            return self
                .run("add_file", format!("add_file {name:?} (upload link)"), move |drive, _| {
                    savant_core::notes::places(drive, &client)?;
                    let link = files::upload_link(drive, &base, &client, &name, folder.as_deref())?;
                    let host = base.split("://").nth(1).unwrap_or(&base).to_owned();
                    Ok((
                        format!(
                            "Upload the file to this one-time link (it works for {} minutes), from where the file is, \
                             e.g. in your code sandbox:\n\n  curl -sS -T \"<path to the file>\" \"{link}\"\n\n\
                             Savant answers with where it saved the file. If the upload can't connect, the user needs \
                             to allow {host} for code execution (in Claude: Settings → Capabilities → Code execution, \
                             additional allowed domains), or you can send small files with base64 instead.",
                            files::UPLOAD_LINK_LIFE.as_secs() / 60
                        ),
                        Vec::new(),
                    ))
                })
                .await;
        };
        let client = self.client.clone();
        let size = bytes.len();
        let folder = args.folder;
        self.run("add_file", format!("add_file {name:?} ({})", format::bytes(size as u64)), move |drive, _| {
            let path = savant_core::notes::add_file(drive, &client, &name, &bytes, folder.as_deref())?;
            Ok((format!("Saved the file as {path} ({})", format::bytes(size as u64)), vec![path.to_string()]))
        })
        .await
    }

    #[tool(
        description = "Find photos of a person from a photo or a saved name. Put what should be in the photos in `like` (\"in a convocation gown\") and the number wanted in `limit`. If several faces are shown, choose a face index. Borderline results need the user's confirmation.",
        annotations(title = "Find person", read_only_hint = true)
    )]
    async fn find_person(&self, Parameters(args): Parameters<FindPersonArgs>) -> Result<CallToolResult, ErrorData> {
        self.run("find_person", "Looked for a person in photos", move |drive, access| {
            let mut result = savant_core::faces::tool(
                drive,
                access,
                args.image.as_deref(),
                args.path.as_deref(),
                args.face,
                args.name.as_deref(),
                args.include_archive,
            )?;
            let note = savant_core::faces::narrow(drive, &mut result, args.like.as_deref(), args.limit)?;
            let mut paths: Vec<_> = result.matches.iter().map(|m| m.path.to_string()).collect();
            if let Some(path) = args.path.filter(|p| !p.trim().is_empty()) {
                paths.push(path);
            }
            let mut out = serde_json::to_value(&result).map_err(|e| Error::Config(e.to_string()))?;
            if let Some(note) = note {
                out["note"] = note.into();
            }
            Ok((out.to_string(), paths))
        })
        .await
    }

    /// Runs a tool off the async runtime with this client's current permissions, logs the call,
    /// and turns failures into readable tool errors (so the model can recover) rather than
    /// protocol errors.
    async fn run<F>(&self, tool: &'static str, detail: impl Into<String>, f: F) -> Result<CallToolResult, ErrorData>
    where
        F: FnOnce(&Drive, &Access) -> savant_core::Result<(String, Vec<String>)> + Send + 'static,
    {
        self.run_blocks(tool, detail, move |drive, access| {
            f(drive, access).map(|(text, paths)| (vec![ContentBlock::text(text)], paths))
        })
        .await
    }

    /// [`Self::run`] for a tool that answers with more than text (a picture).
    async fn run_blocks<F>(
        &self,
        tool: &'static str,
        detail: impl Into<String>,
        f: F,
    ) -> Result<CallToolResult, ErrorData>
    where
        F: FnOnce(&Drive, &Access) -> savant_core::Result<(Vec<ContentBlock>, Vec<String>)> + Send + 'static,
    {
        let drive = self.drive.clone();
        let client = self.client.clone();
        let scope = self.scope.clone();
        let detail = detail.into();
        if scope.is_some() && matches!(tool, "add_note" | "add_file") {
            return Ok(CallToolResult::error(vec![ContentBlock::text(
                "This answer can read the drive but not add to it.",
            )]));
        }
        let outcome = tokio::task::spawn_blocking(move || {
            let mut event = Event::new(&client, tool, detail);
            let access = match scope {
                Some(access) => Ok(access),
                None => drive.config().and_then(|config| Access::for_client(&config, &client)),
            };
            let result = access.and_then(|access| f(&drive, &access));
            match &result {
                Ok((_, paths)) => event.paths = paths.clone(),
                Err(e) => event.error = Some(e.to_string()),
            }
            if let Err(e) = activity::record(&drive, event) {
                tracing::warn!("could not write the activity log: {e}");
            }
            // How live sources are doing, for the app to show.
            let _ = savant_core::live::save_timings(&drive);
            result
        })
        .await
        .map_err(|e| ErrorData::internal_error(format!("tool crashed: {e}"), None))?;

        Ok(match outcome {
            Ok((blocks, _)) => CallToolResult::success(blocks),
            Err(Error::UnknownClient(_)) => CallToolResult::error(vec![ContentBlock::text(
                "This app no longer has access to the user's Savant drive.",
            )]),
            Err(e) => CallToolResult::error(vec![ContentBlock::text(e.to_string())]),
        })
    }
}

/// Header and date filters as an AI app passes them.
fn filter(
    headers: Option<BTreeMap<String, String>>,
    after: Option<String>,
    before: Option<String>,
) -> savant_core::Result<FileFilter> {
    let day = |d: Option<String>| d.filter(|d| !d.trim().is_empty()).as_deref().map(tools::parse_day).transpose();
    Ok(FileFilter {
        headers: headers.unwrap_or_default().into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect(),
        after: day(after)?,
        before: day(before)?,
    })
}

fn show(path: &str) -> String {
    if path.is_empty() { "/".to_owned() } else { path.to_owned() }
}

/// Serves `client` over stdin/stdout until the AI app disconnects.
pub async fn serve_stdio(drive_root: PathBuf, client: String) -> anyhow::Result<()> {
    serve_io(drive_root, client, tokio::io::stdin(), tokio::io::stdout()).await
}

/// Serves an answer in Savant itself over stdin/stdout: read-only, and only what `access` allows.
pub async fn serve_stdio_scoped(drive_root: PathBuf, access: Access) -> anyhow::Result<()> {
    let drive = Drive::open(&drive_root)?;
    let service = SavantServer::scoped(drive, access).serve((tokio::io::stdin(), tokio::io::stdout())).await?;
    service.waiting().await?;
    Ok(())
}

/// The stdio protocol on a pair of byte streams. Kept separate so tests exercise the real
/// newline-delimited MCP exchange without a network port or the system keychain.
pub async fn serve_io<R, W>(drive_root: PathBuf, client: String, input: R, output: W) -> anyhow::Result<()>
where
    R: tokio::io::AsyncRead + Send + Unpin + 'static,
    W: tokio::io::AsyncWrite + Send + Unpin + 'static,
{
    let drive = Drive::open(&drive_root)?;
    let config = drive.config()?;
    if config.client(&client).is_none() {
        anyhow::bail!("unknown AI app {client:?} — add it first with `savant client add {client} --allow <folder>`");
    }
    let service = SavantServer::new(drive, client).serve((input, output)).await?;
    service.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod storage_mode_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use savant_core::modes::{self, Mode};
    use serde_json::json;

    fn fixture() -> (tempfile::TempDir, Drive, String) {
        let dir = tempfile::tempdir().unwrap();
        let drive = Drive::init(&dir.path().join("Savant")).unwrap();
        let path = VPath::parse("/personal/local/private.txt").unwrap();
        std::fs::create_dir_all(drive.os_path(&path).parent().unwrap()).unwrap();
        std::fs::write(drive.os_path(&path), "private needle").unwrap();
        let key = http::new_key();
        let mut config = drive.config().unwrap();
        config.clients.push(savant_core::ClientDef {
            id: "ai".into(),
            name: "AI".into(),
            allow: vec!["/personal".into()],
            key_sha256: Some(http::fingerprint(&key)),
            ..Default::default()
        });
        drive.save_config(&config).unwrap();
        (dir, drive, key)
    }

    #[tokio::test]
    async fn recall_is_listed_and_logs_only_the_passages_shown_with_current_permissions() {
        assert!(SavantServer::tool_router().list_all().iter().any(|t| t.name == "recall"));
        let (_dir, drive, _) = fixture();
        let server = SavantServer::new(drive.clone(), "ai");
        let args = || Parameters(serde_json::from_value(json!({"query": "needle"})).unwrap());
        let result = server.recall(args()).await.unwrap();
        assert!(serde_json::to_string(&result).unwrap().contains("private needle"));
        let events = activity::recent(&drive, Some("ai"), 10).unwrap();
        assert_eq!(events[0].tool, "recall");
        assert_eq!(events[0].paths, ["/personal/local/private.txt"]);
        let mut config = drive.config().unwrap();
        config.client_mut("ai").unwrap().allow.clear();
        drive.save_config(&config).unwrap();
        let result = server.recall(args()).await.unwrap();
        assert_eq!(result.is_error, Some(true));
        assert!(!serde_json::to_string(&result).unwrap().contains("private.txt"));
    }

    #[tokio::test]
    async fn mcp_archive_arguments_default_to_false_and_exclusion_applies_on_the_next_call() {
        let (_dir, drive, _) = fixture();
        let server = SavantServer::new(drive.clone(), "ai");
        let path = VPath::parse("/personal/local/private.txt").unwrap();
        modes::set_mode(&drive, &path, Mode::Archive).unwrap();
        for include in [false, true] {
            let args = if include {
                json!({"pattern": "needle", "include_archive": true})
            } else {
                json!({"pattern": "needle"})
            };
            let found = server.grep(Parameters(serde_json::from_value(args).unwrap())).await.unwrap();
            assert_eq!(serde_json::to_string(&found).unwrap().contains("private needle"), include);
            let args = json!({"query": "needle", "include_archive": include});
            let found = server.recall(Parameters(serde_json::from_value(args).unwrap())).await.unwrap();
            assert_eq!(serde_json::to_string(&found).unwrap().contains("private needle"), include);
            let args = json!({"kind": "file", "include_archive": include});
            let found = server.find(Parameters(serde_json::from_value(args).unwrap())).await.unwrap();
            assert_eq!(serde_json::to_string(&found).unwrap().contains("private.txt"), include);
            let args = json!({"include_archive": include});
            let counted = server.tally(Parameters(serde_json::from_value(args).unwrap())).await.unwrap();
            assert!(serde_json::to_string(&counted).unwrap().contains(if include {
                "1 file counted"
            } else {
                "0 files counted"
            }));
        }
        modes::set_mode(&drive, &path, Mode::Excluded).unwrap();
        let found =
            server.cat(Parameters(CatArgs { path: path.to_string(), offset: None, limit: None })).await.unwrap();
        assert_eq!(found.is_error, Some(true));
    }

    #[tokio::test]
    async fn the_http_api_hides_excluded_items_for_every_read_tool() {
        let (_dir, drive, key) = fixture();
        let path = VPath::parse("/personal/local/private.txt").unwrap();
        modes::set_mode(&drive, &path, Mode::Excluded).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(http::serve_on(listener, drive));
        let client = reqwest::Client::new();
        for tool in ["ls", "find", "grep", "recall", "cat", "stat", "tally", "get_original"] {
            let reply: serde_json::Value = client
                .post(format!("http://{address}/api/{tool}"))
                .bearer_auth(&key)
                .json(
                    &json!({"path": path.to_string(), "pattern": "needle", "query": "needle", "include_archive": true}),
                )
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(reply["ok"], false, "{tool}: {reply}");
            assert!(reply["error"].as_str().unwrap().contains("not found"), "{tool}: {reply}");
        }
        server.abort();
    }
}
