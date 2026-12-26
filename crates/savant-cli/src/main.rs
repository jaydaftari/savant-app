//! `savant` — set up your drive, bring data in, search it the way an AI app would, decide which AI
//! apps see what, and run the MCP server those apps connect to.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::{Args, Parser, Subcommand};
use savant_core::ingest::folder::import_folder;
use savant_core::recall::{self, RecallOptions};
use savant_core::tally::{self, GroupBy, TallyOptions, Unit};
use savant_core::tools::{self, FileFilter, FindOptions, GrepOptions, GrepOutput, Kind, Sort};
use savant_core::{Access, ClientDef, Drive, VPath, activity, config, format};

#[derive(Parser)]
#[command(name = "savant", version, about = "Your private AI drive: one memory, any AI.")]
struct Cli {
    /// Where your drive lives.
    #[arg(long, global = true, env = "SAVANT_DRIVE", value_name = "DIR")]
    drive: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create your drive (default ~/Savant). It starts with your Persona (who you are); add vaults for your data with `savant vault add`.
    Init,
    /// Accounts and folders read live (not copied): where they show up, and how fast each has been.
    Live(JsonFlag),
    /// Choose what of a connected account is read live instead of copied, e.g.
    /// `savant mode alex@gmail.com --live gmail,drive`, or `--copy-all` to keep a full copy.
    Mode {
        /// The account, or provider:account.
        account: String,
        /// Services to read live (gmail, drive), comma-separated.
        #[arg(long, value_delimiter = ',', conflicts_with = "copy_all")]
        live: Vec<String>,
        /// Copy everything into the drive again (works offline, uses disk).
        #[arg(long)]
        copy_all: bool,
        /// With Gmail live: the days of recent mail still copied (default 90).
        #[arg(long)]
        recent_days: Option<u32>,
        /// Delete the copies of what's now read live right away, where Google still has it (mail
        /// deleted in Gmail and files deleted in Drive stay: the copy is the only one left).
        #[arg(long)]
        remove_copy: bool,
    },
    /// Read a folder or a browser's history where it is, without copying it into the drive.
    #[command(subcommand)]
    Link(LinkCommand),
    /// Your vaults: list them, add one (Work, Startup…) or delete one.
    #[command(subcommand)]
    Vault(VaultCommand),
    /// What's in your drive, vault by vault.
    Status(JsonFlag),
    /// Bring data into your drive: `savant import <connector> <export>`. `savant connectors` lists them.
    Import(ImportArgs),
    /// Everything Savant can bring in, and how to get each export.
    Connectors {
        /// Show how to export from this one, e.g. `savant connectors spotify`.
        connector: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List a folder.
    Ls {
        #[arg(default_value = "/")]
        path: String,
        #[command(flatten)]
        view: View,
    },
    /// Find files or folders by name or date.
    Find {
        #[arg(default_value = "/")]
        path: String,
        /// Glob on the name, e.g. "*.pdf".
        #[arg(long)]
        name: Option<String>,
        /// Modified on or after (YYYY-MM-DD).
        #[arg(long)]
        after: Option<chrono::NaiveDate>,
        /// Modified on or before (YYYY-MM-DD).
        #[arg(long)]
        before: Option<chrono::NaiveDate>,
        /// Only files (f) or folders (d).
        #[arg(long = "type", value_parser = ["f", "d"])]
        kind: Option<String>,
        /// Only files whose header contains some text, e.g. --where from=sarah (repeat for more).
        #[arg(long = "where", value_name = "HEADER=TEXT")]
        headers: Vec<String>,
        /// Order by date: newest or oldest first.
        #[arg(long)]
        sort: Option<String>,
        /// Photos most like these words, best first, e.g. --like "a dog on the beach" (needs the
        /// photo_search feature on).
        #[arg(long, value_name = "WORDS")]
        like: Option<String>,
        /// At most this many (200, or 10 with --like).
        #[arg(long)]
        limit: Option<usize>,
        #[command(flatten)]
        view: View,
    },
    /// Show a file's text (extracted text for PDFs and Office documents).
    Cat {
        path: String,
        /// First line to show, starting at 1.
        #[arg(long, default_value_t = 1)]
        offset: usize,
        /// How many lines (0 = up to 400).
        #[arg(long, default_value_t = 0)]
        limit: usize,
        /// Show line numbers.
        #[arg(short = 'n', long)]
        numbers: bool,
        #[command(flatten)]
        view: View,
    },
    /// Recall the messages and passages that best match a question.
    Recall {
        query: String,
        #[arg(default_value = "/")]
        path: String,
        /// Dated on or after (YYYY-MM-DD).
        #[arg(long)]
        after: Option<chrono::NaiveDate>,
        /// Dated on or before (YYYY-MM-DD).
        #[arg(long)]
        before: Option<chrono::NaiveDate>,
        #[arg(long, default_value_t = recall::DEFAULT_MAX_TOKENS)]
        max_tokens: usize,
        #[arg(long, default_value_t = recall::DEFAULT_LIMIT)]
        limit: usize,
        /// Also search archived items for an AI app.
        #[arg(long)]
        include_archive: bool,
        #[command(flatten)]
        view: View,
    },
    /// Search the text of everything, like ripgrep.
    Grep {
        pattern: String,
        #[arg(default_value = "/")]
        path: String,
        /// Treat the pattern as a regular expression.
        #[arg(short = 'e', long)]
        regex: bool,
        /// Match case exactly (default: smart case).
        #[arg(short = 's', long)]
        case_sensitive: bool,
        /// Ignore case.
        #[arg(short = 'i', long, conflicts_with = "case_sensitive")]
        ignore_case: bool,
        /// Only files whose name matches this glob.
        #[arg(short = 'g', long)]
        glob: Option<String>,
        /// Words that must also be in the same file (repeat for more).
        #[arg(long = "all-of", value_name = "WORDS")]
        all_of: Vec<String>,
        /// Only files whose header contains some text, e.g. --where from=sarah (repeat for more).
        #[arg(long = "where", value_name = "HEADER=TEXT")]
        headers: Vec<String>,
        /// Dated on or after (YYYY-MM-DD).
        #[arg(long)]
        after: Option<chrono::NaiveDate>,
        /// Dated on or before (YYYY-MM-DD).
        #[arg(long)]
        before: Option<chrono::NaiveDate>,
        /// Each matching file once, with exact totals (like rg -c).
        #[arg(short = 'l', long, conflicts_with = "count")]
        files: bool,
        /// Only the exact totals.
        #[arg(short = 'c', long)]
        count: bool,
        /// Order by date: newest or oldest first.
        #[arg(long)]
        sort: Option<String>,
        /// Lines to show around each match (0–5).
        #[arg(short = 'C', long, default_value_t = 0)]
        context: usize,
        #[arg(long, default_value_t = 100)]
        max: usize,
        #[command(flatten)]
        view: View,
    },
    /// Count and group, like `sort | uniq -c`: emails by sender, messages by who sent them, plays by
    /// month… with exact totals, optionally adding up amounts.
    Tally {
        #[arg(default_value = "/")]
        path: String,
        /// A header (from, to, labels, people…), or sender, year, month, day, weekday, hour, folder, match.
        #[arg(long)]
        by: Option<String>,
        /// Count files (default) or lines (each message, play or visit; or each matching line).
        #[arg(long = "count", value_name = "files|lines")]
        unit: Option<String>,
        /// Only files (or lines) with this text; with --by match, a regex whose first group is the group.
        #[arg(long)]
        pattern: Option<String>,
        /// Treat the pattern as a regular expression.
        #[arg(short = 'e', long)]
        regex: bool,
        /// Only files whose name matches this glob, e.g. message.md for emails.
        #[arg(short = 'g', long)]
        glob: Option<String>,
        /// Only files whose header contains some text, e.g. --where from=sarah (repeat for more).
        #[arg(long = "where", value_name = "HEADER=TEXT")]
        headers: Vec<String>,
        /// Dated on or after (YYYY-MM-DD).
        #[arg(long)]
        after: Option<chrono::NaiveDate>,
        /// Dated on or before (YYYY-MM-DD).
        #[arg(long)]
        before: Option<chrono::NaiveDate>,
        /// Add up amounts: a regex whose first group is the number, e.g. 'Total:? \$([0-9.,]+)'.
        #[arg(long)]
        sum: Option<String>,
        #[arg(long, default_value_t = 25)]
        limit: usize,
        #[command(flatten)]
        view: View,
    },
    /// Ask a question in plain words; files matching more of it come first.
    Search {
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[command(flatten)]
        view: View,
    },
    /// Details of a file or folder, including email and chat headers.
    Stat {
        path: String,
        #[command(flatten)]
        view: View,
    },
    /// Manage which AI apps can use your drive and what each can see.
    #[command(subcommand)]
    Client(ClientCommand),
    /// What AI apps have asked for, newest last.
    Activity {
        /// Only this app.
        #[arg(long)]
        client: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Encrypt the drive with a key only you hold (macOS). Shows a recovery key once.
    Encrypt,
    /// Close the encrypted drive: nothing in it can be read until it's unlocked.
    Lock,
    /// Open the encrypted drive (with the key in your keychain, or a recovery key).
    Unlock {
        #[arg(long)]
        recovery_key: Option<String>,
    },
    /// Ask Claude a question; it reads only the vaults you choose and answers with sources.
    Ask {
        question: String,
        /// Vaults Claude may read (repeatable). Default: every vault that isn't isolated.
        #[arg(long)]
        vault: Vec<String>,
        /// Model for this answer (default: the one set with `savant ai model`).
        #[arg(long)]
        model: Option<String>,
    },
    /// Answers in Savant: your Anthropic API key and which Claude model to use.
    #[command(subcommand)]
    Ai(AiCommand),
    /// Set up Google sign-in for live sync (a "Desktop app" OAuth client from Google Cloud).
    #[command(subcommand)]
    Google(GoogleCommand),
    /// Set up Spotify sign-in for live sync (the Client ID of your own Spotify app).
    #[command(subcommand)]
    Spotify(SpotifyCommand),
    /// Set up Slack sign-in (your own Slack app: Slack only lets internal or Marketplace apps use its MCP server).
    #[command(subcommand)]
    Slack(SlackCommand),
    /// Set up Telegram sign-in (your own Telegram app's api_id and api_hash, when this copy wasn't built with one).
    #[command(subcommand)]
    Telegram(TelegramCommand),
    /// Sign in to an account so it syncs on its own: Google, Spotify, GitHub or Telegram. WhatsApp
    /// needs no sign-in: it's read from WhatsApp for Mac on this computer.
    #[command(subcommand)]
    Connect(ConnectCommand),
    /// Bring connected accounts up to date (all of them, or one).
    Sync {
        /// The account, e.g. alex@gmail.com, or provider:account when the same name is connected
        /// to more than one (spotify:alex).
        account: Option<String>,
        /// On a first sync, stop after this many emails, or messages of each Telegram chat (to try
        /// it out).
        #[arg(long)]
        max_messages: Option<usize>,
    },
    /// Accounts that sync on their own.
    Connections(JsonFlag),
    /// Stop syncing an account and forget its sign-in (its files stay).
    Disconnect {
        /// The account, or provider:account (e.g. github:octocat) when the name is connected to
        /// more than one.
        account: String,
    },
    /// Run the MCP server for one AI app (it talks over stdin/stdout).
    Mcp {
        /// The app's id from `savant client list`.
        #[arg(long)]
        client: String,
    },
    /// Feature toggles: list them, or switch one (`savant features set web_access relay`).
    Features {
        #[command(subcommand)]
        cmd: Option<FeatureCommand>,
    },
    /// Serve your drive over HTTP for AI apps that can't start a program on this computer (an
    /// assistant on a server, ChatGPT or Claude connectors): MCP at /mcp, plain JSON at /api. Only
    /// apps with a key (`savant client key`) get in, each seeing only what it's allowed.
    Serve {
        /// Port on this computer (127.0.0.1) to listen on.
        #[arg(long, default_value_t = 43822)]
        port: u16,
    },
    /// Print the settings to paste into an AI app so it can use your drive.
    McpConfig {
        #[arg(long)]
        client: String,
        /// json (Claude Desktop, Cursor) or toml (ChatGPT desktop and Codex: ~/.codex/config.toml).
        #[arg(long, value_parser = ["json", "toml"], default_value = "json")]
        format: String,
    },
}

#[derive(Subcommand)]
enum AiCommand {
    /// Continue with ChatGPT: sign in so answers use your ChatGPT plan (Plus or Pro), no API key.
    Chatgpt,
    /// Sign out of ChatGPT on this computer.
    SignOut,
    /// Save your Anthropic API key in the system keychain (reads it from stdin).
    Key,
    /// Remove the saved API key.
    ForgetKey,
    /// Who answers: `chatgpt` (your ChatGPT plan) or `claude` (your Anthropic API key).
    Use { provider: String },
    /// Choose the model: a Claude model (claude-fable-5-2, claude-opus-5-5, claude-sonnet-5-5, claude-haiku-5-5) or one from `savant ai models`.
    Model { model: String },
    /// The models you can choose.
    Models,
    /// Show what's set.
    Status,
}

#[derive(Subcommand)]
enum GoogleCommand {
    /// Save the OAuth client this copy of Savant signs in with.
    Setup {
        #[arg(long)]
        client_id: String,
        #[arg(long)]
        client_secret: String,
    },
}

#[derive(Subcommand)]
enum SpotifyCommand {
    /// Save the Client ID of your Spotify app (developer.spotify.com → Dashboard → Create app).
    Setup {
        #[arg(long)]
        client_id: String,
    },
}

#[derive(Subcommand)]
enum SlackCommand {
    /// Save your Slack app's Client ID (api.slack.com/apps → Create app → Basic Information).
    Setup {
        #[arg(long)]
        client_id: String,
        /// Its Client Secret, unless the app has PKCE turned on (OAuth & Permissions).
        #[arg(long, env = "SAVANT_SLACK_CLIENT_SECRET", hide_env_values = true)]
        client_secret: Option<String>,
    },
}

#[derive(Subcommand)]
enum TelegramCommand {
    /// Save your Telegram app's api_id and api_hash (my.telegram.org → API development tools).
    Setup {
        #[arg(long)]
        api_id: i32,
        #[arg(long, env = "SAVANT_TELEGRAM_API_HASH", hide_env_values = true)]
        api_hash: String,
    },
}

#[derive(Subcommand)]
enum VaultCommand {
    /// The vaults in your drive.
    List,
    /// Add a vault, e.g. `savant vault add Work`.
    Add {
        /// What to call it. Its folder is named after it ("Side projects" → side-projects).
        name: String,
    },
    /// Delete a vault and everything in it. Accounts syncing into it are disconnected.
    Delete {
        /// The vault's folder name, as `savant vault list` shows it.
        id: String,
        /// Don't ask first.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum LinkCommand {
    /// A folder on this computer, e.g. `savant link folder ~/Documents`. It shows up as
    /// /<vault>/local/<name> and is searched where it is: nothing is copied.
    Folder {
        path: PathBuf,
        /// Vault to show it in (default: Personal, or your first vault).
        #[arg(long)]
        vault: Option<String>,
        /// The name it shows up under (default: the folder's own).
        #[arg(long)]
        name: Option<String>,
    },
    /// A browser's history and bookmarks: chrome, arc, brave, edge or safari.
    Browser {
        browser: String,
        #[arg(long)]
        vault: Option<String>,
        /// The name it shows up under (default: "this computer").
        #[arg(long)]
        name: Option<String>,
        /// Another profile folder than the browser's usual one.
        #[arg(long)]
        profile: Option<PathBuf>,
    },
    /// What's linked.
    List,
    /// Stop reading a link (it's never deleted from your computer), e.g. `savant link remove /personal/local/Documents`.
    Remove { path: String },
}

#[derive(Subcommand)]
enum ConnectCommand {
    /// Sign in to a Google account in your browser (read-only), then sync it.
    Google {
        /// Vault to file it in (default: Personal, or your first vault).
        #[arg(long)]
        vault: Option<String>,
        /// What to bring in, comma-separated: gmail, drive, calendar, contacts, youtube
        /// (default: gmail,drive).
        #[arg(long, value_delimiter = ',', conflicts_with_all = ["gmail_only", "drive_only"])]
        services: Vec<String>,
        /// Only Gmail.
        #[arg(long, conflicts_with = "drive_only")]
        gmail_only: bool,
        /// Only Google Drive.
        #[arg(long)]
        drive_only: bool,
        /// Only email from this day on (YYYY-MM-DD).
        #[arg(long)]
        since: Option<chrono::NaiveDate>,
        /// Sign in now and sync later.
        #[arg(long)]
        no_sync: bool,
    },
    /// Sign in to Spotify in your browser (read-only), then sync it.
    Spotify {
        /// Vault to file it in (default: Personal, or your first vault).
        #[arg(long)]
        vault: Option<String>,
        /// What to bring in, comma-separated: listening, library, playlists, top (default: all).
        #[arg(long, value_delimiter = ',')]
        services: Vec<String>,
        /// The folder name to file it under (default: the folder of a Spotify export already in
        /// the vault, else your Spotify name), so live plays join the export's history.
        #[arg(long)]
        account: Option<String>,
        /// Sign in now and sync later.
        #[arg(long)]
        no_sync: bool,
    },
    /// Sign in to Telegram with your phone number: Telegram sends a code to your Telegram app,
    /// then asks for your two-step verification password if you have one. Then sync it.
    Telegram {
        /// Vault to file it in (default: Personal, or your first vault).
        #[arg(long)]
        vault: Option<String>,
        /// Your phone number with its country code, e.g. +15550100100 (asked for when left out).
        #[arg(long)]
        phone: Option<String>,
        /// What to bring in, comma-separated: chats, groups, channels (default: chats,groups).
        #[arg(long, value_delimiter = ',')]
        services: Vec<String>,
        /// The folder name to file it under (default: your Telegram username, as an export of it
        /// is filed, so live chats join the export's).
        #[arg(long)]
        account: Option<String>,
        /// Sign in now and sync later.
        #[arg(long)]
        no_sync: bool,
    },
    /// Bring in the chats WhatsApp for Mac has on this computer, and keep them up to date with
    /// each sync. There's no sign-in: they're read where WhatsApp keeps them. Older history comes
    /// from an export of the chat (`savant import whatsapp`), filed in the same folders.
    Whatsapp {
        /// Vault to file it in (default: Personal, or your first vault).
        #[arg(long)]
        vault: Option<String>,
        /// What to bring in, comma-separated: chats, groups (default: both).
        #[arg(long, value_delimiter = ',')]
        services: Vec<String>,
        /// Connect now and sync later.
        #[arg(long)]
        no_sync: bool,
    },
    /// Connect GitHub with a personal access token (read from stdin unless --token is given).
    /// Sign in to Notion in your browser. Notion is read live through its own MCP server and
    /// search: nothing is copied, and nothing needs setting up first.
    Notion {
        /// Vault to show it in (default: Personal, or your first vault).
        #[arg(long)]
        vault: Option<String>,
    },
    /// Sign in to Slack in your browser (after `savant slack setup`). Slack is read live through
    /// its own MCP server: its terms don't let other apps copy messages.
    Slack {
        #[arg(long)]
        vault: Option<String>,
    },
    Github {
        /// Vault to file it in (default: Work if you have one, else your first vault).
        #[arg(long)]
        vault: Option<String>,
        /// The token. Leave it out to paste it instead (safer: it stays out of your shell history).
        #[arg(long, env = "SAVANT_GITHUB_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// What to bring in, comma-separated: repos, starred, issues, gists, code (code is searched
        /// live, never copied; default: all).
        #[arg(long, value_delimiter = ',')]
        services: Vec<String>,
        /// Connect now and sync later.
        #[arg(long)]
        no_sync: bool,
    },
}

#[derive(Args)]
struct ImportArgs {
    /// Which connector: youtube, spotify, chatgpt, gmail, whatsapp, folder… (see `savant connectors`).
    connector: String,
    /// The export: the .zip, the folder it unzipped to, or a file from it. For `folder`, the folder to copy.
    source: PathBuf,
    /// Vault to file it in (see `savant vault list`; default: the connector's usual one if you
    /// have it, e.g. Work for Slack, else your first vault).
    #[arg(long)]
    vault: Option<String>,
    /// The account it came from, e.g. alex@gmail.com (default: the one in the export, or "me").
    #[arg(long)]
    account: Option<String>,
    /// For `folder`: the folder in your drive to copy into, e.g. /personal/local/Documents.
    #[arg(long)]
    to: Option<String>,
}

#[derive(Subcommand)]
enum ClientCommand {
    /// AI apps and what each can see.
    List(JsonFlag),
    /// Add an AI app. It sees nothing until you allow folders.
    Add {
        /// Short id, e.g. claude-desktop.
        id: String,
        /// Display name, e.g. "Claude Desktop".
        #[arg(long)]
        name: Option<String>,
        /// Folders it may see (repeatable), e.g. --allow /startup.
        #[arg(long)]
        allow: Vec<String>,
        /// Folders it may never see, even inside allowed ones.
        #[arg(long)]
        deny: Vec<String>,
    },
    /// Let an app see more folders.
    Allow { id: String, paths: Vec<String> },
    /// Hide folders from an app, even inside allowed ones.
    Deny { id: String, paths: Vec<String> },
    /// Take away everything an app can see (it stays listed).
    Revoke { id: String },
    /// Let an app add notes to your drive, in one folder only (default /personal/notes/<id>). It can
    /// never change or delete anything.
    Notes {
        id: String,
        folder: Option<String>,
        /// Stop it adding notes (the ones it added stay).
        #[arg(long, conflicts_with = "folder")]
        off: bool,
    },
    /// Make a key so an app can reach `savant serve` over the network. It's shown once, and a new
    /// key replaces the old one.
    Key {
        id: String,
        /// Remove the key: the app can no longer connect over the network.
        #[arg(long)]
        remove: bool,
    },
    /// Remove an app completely.
    Remove { id: String },
}

#[derive(Subcommand)]
enum FeatureCommand {
    /// Every feature, its value now, and its choices.
    List(JsonFlag),
    /// Set a feature, e.g. `savant features set web_access relay`.
    Set { name: String, value: String },
    /// Put a feature back to its default.
    Reset { name: String },
}

#[derive(Args)]
struct JsonFlag {
    /// Output JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
struct View {
    /// See only what this AI app would see.
    #[arg(long = "as", value_name = "CLIENT")]
    as_client: Option<String>,
    /// Output JSON.
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    savant_core::standins::set_fetcher(fetch_cloud_original);
    savant_core::standins::set_trimmer(trim_cloud_originals);
    // Accounts read live (Gmail, Drive, Notion, Slack, linked folders…) show up in the drive.
    savant_core::live::install_global(std::sync::Arc::new(savant_sync::live::LiveProvider::new(std::sync::Arc::new(
        savant_sync::secrets::Keychain,
    ))));
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("savant: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    let root = match cli.drive {
        Some(dir) => dir,
        None => dirs::home_dir().context("can't find your home folder; pass --drive")?.join("Savant"),
    };
    if let Command::Connectors { connector, json } = &cli.command {
        return connectors(connector.as_deref(), *json);
    }
    if let Command::Init = cli.command {
        let drive = Drive::create(&root)?;
        println!("Your Savant drive is ready at {}", drive.root().display());
        println!("Vaults: {}", drive.config()?.vaults.iter().map(|v| v.name.as_str()).collect::<Vec<_>>().join(", "));
        println!("Write who you are in {}/persona/about-me.md.", drive.root().display());
        println!(
            "\nNext: make a vault for your data and bring something in, e.g.\n  savant vault add Personal\n  savant import folder ~/Documents --to /personal/local/Documents"
        );
        return Ok(());
    }
    let keychain = savant_sync::secrets::Keychain;
    match &cli.command {
        Command::Lock => {
            savant_lock::lock(&root)?;
            println!(
                "Locked. Nothing in your drive can be read — and nothing reopens it — until you run `savant unlock`."
            );
            return Ok(());
        }
        Command::Unlock { recovery_key } => {
            match recovery_key {
                Some(key) => savant_lock::unlock_with_recovery_key(&root, key, &keychain)?,
                None => savant_lock::unlock(&root, &keychain)?,
            }
            println!("Unlocked.");
            return Ok(());
        }
        _ => {}
    }
    // An encrypted drive opens with the key in the keychain (also when an AI app starts `savant mcp`).
    savant_lock::ensure_unlocked(&root, &keychain)?;
    let drive = Drive::open(&root)?;

    let outcome = match cli.command {
        Command::Lock | Command::Unlock { .. } => unreachable!("handled above"),
        Command::Encrypt => {
            println!(
                "Encrypting your drive. Its files are copied into an encrypted disk image; the old copy is kept until you delete it…"
            );
            let done = savant_lock::encrypt(drive.root(), &keychain, "1t")?;
            println!("\nDone. Your drive is encrypted with a key kept in your keychain.");
            println!(
                "\nRecovery key (write it down — it's the only way to open the drive on another Mac):\n\n  {}\n",
                done.recovery_key
            );
            println!(
                "Your unencrypted copy is at {} — delete it once you've checked everything is there.",
                done.backup.display()
            );
            Ok(())
        }
        Command::Init => unreachable!("handled above"),
        Command::Status(flag) => status(&drive, flag.json),
        Command::Vault(command) => vault(&drive, command),
        Command::Live(flag) => live_status(&drive, flag.json),
        Command::Link(command) => link(&drive, command),
        Command::Mode { account, live, copy_all, recent_days, remove_copy } => {
            let live = if copy_all { Vec::new() } else { live.iter().map(|s| s.trim().to_lowercase()).collect() };
            let syncer = savant_sync::Syncer::new(&drive, &keychain);
            let c = syncer.set_live(&account, live, recent_days, remove_copy)?;
            if c.live.is_empty() {
                println!("{} is copied in full again: the next sync brings in what's missing.", c.account);
            } else {
                let recent = c
                    .recent_days
                    .filter(|_| c.is_live("gmail"))
                    .map(|d| format!(" (the last {d} days of email stay copied)"))
                    .unwrap_or_default();
                println!("{}: {} read live{recent}.", c.account, c.live.join(" and "));
            }
            Ok(())
        }
        Command::Import(args) => import(&drive, args),
        Command::Connectors { .. } => unreachable!("handled above"),
        Command::Ls { path, view } => {
            let access = view_access(&drive, &view)?;
            let vp = VPath::parse(&path)?;
            let entries = tools::ls(&drive, &access, &vp)?;
            output(view.json, &entries, || format::entries(&vp, &entries))
        }
        Command::Find { path, name, after, before, kind, headers, sort, like, limit, view } => {
            let access = view_access(&drive, &view)?;
            let opts = FindOptions {
                include_archive: false,
                path: VPath::parse(&path)?,
                name,
                after,
                before,
                kind: kind.map(|k| if k == "d" { Kind::Folder } else { Kind::File }),
                headers: tools::parse_header_filters(headers.iter().map(String::as_str))?,
                sort: Sort::parse(sort.as_deref().unwrap_or_default())?,
                limit: limit.unwrap_or(if like.is_some() { 0 } else { 200 }),
            };
            match like {
                Some(words) => {
                    let result = savant_core::photos::find_like(&drive, &access, &opts, &words, None)?;
                    output(view.json, &result, || {
                        format!("Photos most like {words:?}, best first:\n{}", format::find(&result))
                    })
                }
                None => {
                    let result = tools::find(&drive, &access, &opts)?;
                    output(view.json, &result, || format::find(&result))
                }
            }
        }
        Command::Cat { path, offset, limit, numbers, view } => {
            let access = view_access(&drive, &view)?;
            let result = tools::cat(&drive, &access, &VPath::parse(&path)?, offset, limit)?;
            output(view.json, &result, || format::cat(&result, numbers))
        }
        Command::Recall { query, path, after, before, max_tokens, limit, include_archive, view } => {
            let access = view_access(&drive, &view)?;
            let opts =
                RecallOptions { query, path: VPath::parse(&path)?, after, before, max_tokens, limit, include_archive };
            let result = recall::recall(&drive, &access, &opts)?;
            output(view.json, &result, || recall::format(&result))
        }
        Command::Grep {
            pattern,
            path,
            regex,
            case_sensitive,
            ignore_case,
            glob,
            all_of,
            headers,
            after,
            before,
            files,
            count,
            sort,
            context,
            max,
            view,
        } => {
            let access = view_access(&drive, &view)?;
            let mut opts = GrepOptions::new(pattern);
            opts.path = VPath::parse(&path)?;
            opts.regex = regex;
            opts.case_sensitive = if case_sensitive {
                Some(true)
            } else if ignore_case {
                Some(false)
            } else {
                None
            };
            opts.glob = glob;
            opts.all_of = all_of;
            opts.filter =
                FileFilter { headers: tools::parse_header_filters(headers.iter().map(String::as_str))?, after, before };
            opts.output = if files {
                GrepOutput::Files
            } else if count {
                GrepOutput::Count
            } else {
                GrepOutput::Lines
            };
            opts.sort = Sort::parse(sort.as_deref().unwrap_or_default())?;
            opts.context = context;
            opts.max_matches = max;
            let result = tools::grep(&drive, &access, &opts)?;
            output(view.json, &result, || format::grep(&result))
        }
        Command::Tally { path, by, unit, pattern, regex, glob, headers, after, before, sum, limit, view } => {
            let access = view_access(&drive, &view)?;
            let opts = TallyOptions {
                include_archive: false,
                path: VPath::parse(&path)?,
                glob,
                pattern,
                regex,
                case_sensitive: None,
                filter: FileFilter {
                    headers: tools::parse_header_filters(headers.iter().map(String::as_str))?,
                    after,
                    before,
                },
                by: by.as_deref().map(GroupBy::parse).transpose()?,
                unit: unit.as_deref().map(Unit::parse).transpose()?,
                sum,
                limit,
            };
            let result = tally::tally(&drive, &access, &opts)?;
            output(view.json, &result, || format::tally(&result))
        }
        Command::Search { query, limit, view } => {
            let access = view_access(&drive, &view)?;
            let result = savant_core::search::search(&drive, &access, &query, limit)?;
            output(view.json, &result, || {
                if result.hits.is_empty() {
                    return format!("Nothing found for {:?} (searched {} files).", result.terms, result.files_searched);
                }
                let mut out = format!("Searched for: {}\n", result.terms.join(", "));
                for hit in &result.hits {
                    out.push_str(&format!(
                        "\n{}  ({}/{} words)\n",
                        hit.path,
                        hit.terms_found.len(),
                        result.terms.len()
                    ));
                    for line in &hit.lines {
                        out.push_str(&format!("  {}: {}\n", line.line, line.text));
                    }
                }
                out
            })
        }
        Command::Stat { path, view } => {
            let access = view_access(&drive, &view)?;
            let stat = tools::stat(&drive, &access, &VPath::parse(&path)?)?;
            output(view.json, &stat, || format::stat(&stat))
        }
        Command::Client(cmd) => client(&drive, cmd),
        Command::Activity { client, limit, json } => {
            let events = activity::recent(&drive, client.as_deref(), limit)?;
            output(json.json, &events, || {
                if events.is_empty() {
                    return "No AI app has used your drive yet.".to_owned();
                }
                events
                    .iter()
                    .map(|e| {
                        let when = e.at.get(..16).unwrap_or(&e.at).replace('T', " ");
                        let outcome = match (&e.error, e.paths.as_slice()) {
                            (Some(err), _) => format!("✕ {err}"),
                            (None, []) => String::new(),
                            (None, [one]) if e.detail.contains(one.as_str()) => "✓".to_owned(),
                            (None, [one]) => format!("→ {one}"),
                            (None, many) => format!("→ {} files", many.len()),
                        };
                        format!("{when}  {:<16} {}  {outcome}", e.client, e.detail)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        }
        Command::Ask { question, vault, model } => {
            let config = drive.config()?;
            let vaults = if vault.is_empty() {
                config.vaults.iter().filter(|v| !v.isolated).map(|v| v.id.clone()).collect()
            } else {
                vault
            };
            let settings =
                config.ai.clone().unwrap_or_else(|| savant_core::AiSettings::claude(savant_ask::DEFAULT_MODEL));
            let runtime = tokio::runtime::Runtime::new()?;
            let chose_model = model.is_some();
            let (asker, opts) = runtime.block_on(asker(&settings, model, vaults))?;
            let step = |step: &str| eprintln!("  {step}");
            let mut answer = runtime.block_on(asker.ask(&drive, &question, &opts, &step));
            // A model the ChatGPT plan no longer offers: switch to one it does, keep that, and ask again.
            if let Err(savant_ask::Error::Api(message)) = &answer
                && settings.provider == savant_core::AiProvider::Chatgpt
                && !chose_model
                && savant_sync::chatgpt::model_unavailable(message)
            {
                let chatgpt = savant_sync::chatgpt::ChatGpt::new(&savant_sync::secrets::Keychain);
                let models = runtime.block_on(chatgpt.models())?;
                if let Some((id, name)) = savant_sync::chatgpt::replacement_model(&opts.model, &models) {
                    eprintln!("  ChatGPT no longer offers {}; using {name} from now on.", opts.model);
                    let mut config = drive.config()?;
                    let mut kept = settings.clone();
                    kept.chatgpt_model = Some(id.clone());
                    kept.chatgpt_model_name = Some(name.clone());
                    config.ai = Some(kept);
                    drive.save_config(&config)?;
                    let token = runtime.block_on(chatgpt.access_token_for(std::time::Duration::from_secs(20 * 60)))?;
                    let opts = savant_ask::AskOptions { model: id, model_name: Some(name), ..opts };
                    answer = runtime.block_on(
                        savant_ask::Asker::chatgpt(token, chatgpt.responses_url()).ask(&drive, &question, &opts, &step),
                    );
                }
            }
            let answer = answer?;
            println!("\n{}\n", answer.text);
            if !answer.sources.is_empty() {
                println!("Sources:");
                for s in &answer.sources {
                    println!("  {s}");
                }
            }
            if let Some(note) = &answer.note {
                println!("({note})");
            }
            let plan = if answer.provider == "chatgpt" { " · using your ChatGPT plan" } else { "" };
            eprintln!("Answered by {}{plan}", answer.model_name);
            Ok(())
        }
        Command::Ai(cmd) => {
            use savant_sync::secrets::SecretStore;
            let keychain = savant_sync::secrets::Keychain;
            let mut config = drive.config()?;
            let mut settings =
                config.ai.clone().unwrap_or_else(|| savant_core::AiSettings::claude(savant_ask::DEFAULT_MODEL));
            let chatgpt = savant_sync::chatgpt::ChatGpt::new(&keychain);
            let runtime = tokio::runtime::Runtime::new()?;
            match cmd {
                AiCommand::Chatgpt => {
                    // Signed in before without allowing the plan: ask for that permission again.
                    let before = savant_sync::chatgpt::status(&keychain)?;
                    let allow_plan = before.signed_in && !before.plan;
                    let status = runtime.block_on(chatgpt.sign_in("Savant", allow_plan, |url| {
                        println!("Opening ChatGPT sign-in in your browser. If it doesn't open, visit:\n{url}\n");
                        open_in_browser(url).map_err(|e| e.to_string())
                    }))?;
                    let who = status.email.unwrap_or_else(|| "your ChatGPT account".into());
                    if !status.plan {
                        bail!(
                            "signed in as {who}, but its ChatGPT plan can't be used here (it needs Plus or Pro and your OK)"
                        );
                    }
                    settings.provider = savant_core::AiProvider::Chatgpt;
                    if settings.chatgpt_model.is_none()
                        && let Some((id, name)) = runtime.block_on(chatgpt.models())?.into_iter().next()
                    {
                        settings.chatgpt_model = Some(id);
                        settings.chatgpt_model_name = Some(name);
                    }
                    config.ai = Some(settings.clone());
                    drive.save_config(&config)?;
                    println!(
                        "Signed in as {who}. Answers now use your ChatGPT plan ({}).\nManage usage in ChatGPT: {}",
                        settings.chatgpt_model_name.as_deref().unwrap_or("default model"),
                        savant_sync::chatgpt::MANAGE_USAGE_URL
                    );
                }
                AiCommand::SignOut => {
                    if !runtime.block_on(chatgpt.sign_out())? {
                        eprintln!("(OpenAI couldn't be reached to end the sign-in; it's forgotten on this computer.)");
                    }
                    if settings.provider == savant_core::AiProvider::Chatgpt {
                        settings.provider = savant_core::AiProvider::Anthropic;
                        config.ai = Some(settings);
                        drive.save_config(&config)?;
                    }
                    println!(
                        "Signed out of ChatGPT on this computer. To disconnect Savant for good, use ChatGPT → Settings → Security and login → Sign in with."
                    );
                }
                AiCommand::Key => {
                    eprint!("Paste your Anthropic API key and press Enter: ");
                    let mut key = String::new();
                    std::io::stdin().read_line(&mut key)?;
                    let key = key.trim();
                    if key.is_empty() {
                        bail!("no key entered");
                    }
                    keychain.set(ANTHROPIC_KEY, key)?;
                    println!("Saved in your keychain.");
                }
                AiCommand::ForgetKey => {
                    keychain.delete(ANTHROPIC_KEY)?;
                    println!("Removed.");
                }
                AiCommand::Use { provider } => {
                    settings.provider = match provider.to_ascii_lowercase().as_str() {
                        "chatgpt" | "openai" => {
                            if !savant_sync::chatgpt::status(&keychain)?.plan {
                                bail!("sign in first: savant ai chatgpt");
                            }
                            savant_core::AiProvider::Chatgpt
                        }
                        "claude" | "anthropic" => savant_core::AiProvider::Anthropic,
                        other => bail!("choose chatgpt or claude, not {other:?}"),
                    };
                    config.ai = Some(settings.clone());
                    drive.save_config(&config)?;
                    println!(
                        "Answers will come from {}.",
                        if settings.provider.is_anthropic() { "Claude" } else { "ChatGPT" }
                    );
                }
                AiCommand::Model { model } => {
                    if savant_ask::MODELS.iter().any(|(m, _)| *m == model) {
                        settings.model = model.clone();
                        println!("Claude answers will come from {}.", savant_ask::model_name(&model));
                    } else {
                        let models = runtime.block_on(chatgpt.models()).unwrap_or_default();
                        let Some((id, name)) = models.into_iter().find(|(id, _)| *id == model) else {
                            bail!(
                                "choose one of {} or a ChatGPT model from `savant ai models`",
                                savant_ask::MODELS.iter().map(|(m, _)| *m).collect::<Vec<_>>().join(", ")
                            );
                        };
                        println!("ChatGPT answers will come from {name}.");
                        settings.chatgpt_model = Some(id);
                        settings.chatgpt_model_name = Some(name);
                    }
                    config.ai = Some(settings);
                    drive.save_config(&config)?;
                }
                AiCommand::Models => {
                    println!("Claude (your Anthropic API key):");
                    for (id, name) in savant_ask::MODELS {
                        println!("  {id:<22} {name}");
                    }
                    match runtime.block_on(chatgpt.models()) {
                        Ok(models) => {
                            println!("ChatGPT (your ChatGPT plan):");
                            for (id, name) in models {
                                println!("  {id:<22} {name}");
                            }
                        }
                        Err(e) => println!("ChatGPT: {e}"),
                    }
                }
                AiCommand::Status => {
                    let signed = savant_sync::chatgpt::status(&keychain)?;
                    let using_chatgpt = settings.provider == savant_core::AiProvider::Chatgpt;
                    println!(
                        "Answers: {}",
                        if using_chatgpt { "ChatGPT, with your ChatGPT plan" } else { "Claude, with your API key" }
                    );
                    println!("Claude model: {}", savant_ask::model_name(&settings.model));
                    println!("API key: {}", if anthropic_key()?.is_some() { "set" } else { "not set (savant ai key)" });
                    match (signed.signed_in, signed.email) {
                        (true, email) => println!(
                            "ChatGPT: signed in as {}{} · model {}",
                            email.unwrap_or_else(|| "your account".into()),
                            if signed.plan { "" } else { " (plan use not allowed)" },
                            settings.chatgpt_model_name.as_deref().unwrap_or("not chosen")
                        ),
                        (false, _) => println!("ChatGPT: not signed in (savant ai chatgpt)"),
                    }
                }
            }
            Ok(())
        }
        Command::Google(GoogleCommand::Setup { client_id, client_secret }) => {
            let mut config = drive.config()?;
            config.google = Some(savant_core::GoogleApp {
                client_id: client_id.trim().to_owned(),
                client_secret: client_secret.trim().to_owned(),
            });
            drive.save_config(&config)?;
            println!("Google sign-in is set up. Next:\n  savant connect google --vault personal");
            Ok(())
        }
        Command::Spotify(SpotifyCommand::Setup { client_id }) => {
            let client_id = client_id.trim().to_owned();
            if client_id.is_empty() || !client_id.chars().all(|c| c.is_ascii_alphanumeric()) {
                bail!("that doesn't look like a Spotify Client ID (32 letters and digits from your app's settings)");
            }
            let mut config = drive.config()?;
            config.spotify = Some(savant_core::SpotifyApp { client_id });
            drive.save_config(&config)?;
            println!(
                "Spotify sign-in is set up. In your Spotify app's settings, add this Redirect URI:\n  {}\nNext:\n  savant connect spotify",
                savant_sync::spotify_redirect_uri(savant_sync::SPOTIFY_PORT)
            );
            Ok(())
        }
        Command::Slack(SlackCommand::Setup { client_id, client_secret }) => {
            let mut config = drive.config()?;
            config.slack = Some(savant_core::config::SlackApp {
                client_id: client_id.trim().to_owned(),
                client_secret: client_secret.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
            });
            drive.save_config(&config)?;
            println!(
                "Slack sign-in is set up. In your Slack app (OAuth & Permissions), add this Redirect URL:\n  {}\nand these User Token Scopes:\n  {}\nNext:\n  savant connect slack",
                savant_sync::slack_redirect_uri(savant_sync::SLACK_PORT),
                savant_sync::live::mcp::SLACK_SCOPES.join(", ")
            );
            Ok(())
        }
        Command::Telegram(TelegramCommand::Setup { api_id, api_hash }) => {
            let app = savant_core::TelegramApp { api_id, api_hash: api_hash.trim().to_lowercase() };
            app.validate()?;
            let mut config = drive.config()?;
            config.telegram = Some(app);
            drive.save_config(&config)?;
            println!("Telegram sign-in is set up. Next:\n  savant connect telegram");
            Ok(())
        }
        Command::Connect(ConnectCommand::Telegram { vault, phone, services, account, no_sync }) => {
            let vault = vault_or(&drive, vault, "personal")?;
            let phone = match phone {
                Some(phone) => phone,
                None => ask("Your phone number, with its country code (e.g. +1 555 010 0100): ", false)?,
            };
            let runtime = tokio::runtime::Runtime::new()?;
            let keychain = savant_sync::secrets::Keychain;
            let syncer = savant_sync::Syncer::new(&drive, &keychain);
            let connection = runtime.block_on(async {
                let mut sign_in = syncer.telegram_sign_in(&phone).await?;
                let mut step = loop {
                    let code =
                        ask("Telegram sent a code to your Telegram app (or by text message). Enter it: ", false)?;
                    match sign_in.code(&code).await {
                        Ok(step) => break step,
                        Err(e @ savant_sync::Error::SignInAt(..)) if e.to_string().contains("isn't right") => {
                            eprintln!("{e}");
                        }
                        Err(e) => return Err(e.into()),
                    }
                };
                while let savant_sync::telegram::Step::Password { hint } = &step {
                    let hint = hint.as_deref().map(|h| format!(" (hint: {h})")).unwrap_or_default();
                    let password = ask(&format!("Your two-step verification password{hint}: "), true)?;
                    step = match sign_in.password(&password).await {
                        Ok(step) => step,
                        Err(e @ savant_sync::Error::SignInAt(..)) if e.to_string().contains("isn't right") => {
                            eprintln!("{e}");
                            step
                        }
                        Err(e) => return Err(e.into()),
                    };
                }
                anyhow::Ok(syncer.connect_telegram(&vault, &services, account.as_deref(), sign_in)?)
            })?;
            println!(
                "Connected Telegram {} → /{}/telegram/{} ({}). The session is in your keychain; end it any time in Telegram under Settings → Devices.",
                connection.account,
                connection.vault,
                connection.account,
                connection.services.join(" + ")
            );
            if no_sync {
                return Ok(());
            }
            runtime.block_on(sync(&drive, Some(connection.key()), None))
        }
        Command::Connect(ConnectCommand::Whatsapp { vault, services, no_sync }) => {
            let vault = vault_or(&drive, vault, "personal")?;
            let keychain = savant_sync::secrets::Keychain;
            let connection = savant_sync::Syncer::new(&drive, &keychain).connect_whatsapp(&vault, &services)?;
            println!(
                "Connected WhatsApp on this Mac → /{}/whatsapp/{} ({}). It has what WhatsApp for Mac has: open WhatsApp now and then so new messages reach it.",
                connection.vault,
                connection.account,
                connection.services.join(" + ")
            );
            if no_sync {
                return Ok(());
            }
            tokio::runtime::Runtime::new()?.block_on(sync(&drive, Some(connection.key()), None))
        }
        Command::Connect(ConnectCommand::Notion { vault }) => {
            let vault = vault_or(&drive, vault, "personal")?;
            let runtime = tokio::runtime::Runtime::new()?;
            let syncer = savant_sync::Syncer::new(&drive, &keychain);
            let connection = runtime.block_on(syncer.connect_notion(&vault, |url| {
                println!("Opening Notion sign-in in your browser. If it doesn't open, visit:\n{url}\n");
                open_in_browser(url)
            }))?;
            println!(
                "Connected Notion {} → /{}/notion/{} — searched live, nothing copied.",
                connection.account, connection.vault, connection.account
            );
            Ok(())
        }
        Command::Connect(ConnectCommand::Slack { vault }) => {
            let vault = vault_or(&drive, vault, "personal")?;
            let runtime = tokio::runtime::Runtime::new()?;
            let syncer = savant_sync::Syncer::new(&drive, &keychain);
            let connection = runtime.block_on(syncer.connect_slack(&vault, |url| {
                println!("Opening Slack sign-in in your browser. If it doesn't open, visit:\n{url}\n");
                open_in_browser(url)
            }))?;
            println!(
                "Connected Slack {} → /{}/slack/{} — searched live, nothing copied.",
                connection.account, connection.vault, connection.account
            );
            Ok(())
        }
        Command::Connect(ConnectCommand::Spotify { vault, services, account, no_sync }) => {
            let vault = vault_or(&drive, vault, "personal")?;
            let runtime = tokio::runtime::Runtime::new()?;
            let keychain = savant_sync::secrets::Keychain;
            let syncer = savant_sync::Syncer::new(&drive, &keychain);
            let connection =
                runtime.block_on(syncer.connect_spotify(&vault, &services, account.as_deref(), |url| {
                    println!("Opening Spotify sign-in in your browser. If it doesn't open, visit:\n{url}\n");
                    open_in_browser(url)
                }))?;
            println!(
                "Connected Spotify {} → /{}/spotify/{} ({}).",
                connection.account,
                connection.vault,
                connection.account,
                connection.services.join(" + ")
            );
            if no_sync {
                return Ok(());
            }
            runtime.block_on(sync(&drive, Some(connection.key()), None))
        }
        Command::Connect(ConnectCommand::Github { vault, token, services, no_sync }) => {
            let token = match token {
                Some(token) => token,
                None => ask(
                    "Paste your GitHub personal access token and press Enter (or set SAVANT_GITHUB_TOKEN instead): ",
                    true,
                )?,
            };
            if token.trim().is_empty() {
                bail!("no token entered");
            }
            let vault = vault_or(&drive, vault, "work")?;
            let runtime = tokio::runtime::Runtime::new()?;
            let keychain = savant_sync::secrets::Keychain;
            let syncer = savant_sync::Syncer::new(&drive, &keychain);
            let connection = runtime.block_on(syncer.connect_github(&vault, &token, &services))?;
            println!(
                "Connected GitHub {} → /{}/github/{} ({}). The token is in your keychain.",
                connection.account,
                connection.vault,
                connection.account,
                connection.services.join(" + ")
            );
            if no_sync {
                return Ok(());
            }
            runtime.block_on(sync(&drive, Some(connection.key()), None))
        }
        Command::Connect(ConnectCommand::Google { vault, services, gmail_only, drive_only, since, no_sync }) => {
            let services: Vec<String> = match (gmail_only, drive_only) {
                (true, _) => vec!["gmail".into()],
                (_, true) => vec!["drive".into()],
                _ if !services.is_empty() => services.iter().map(|s| s.trim().to_lowercase()).collect(),
                _ => vec!["gmail".into(), "drive".into()],
            };
            let vault = vault_or(&drive, vault, "personal")?;
            let runtime = tokio::runtime::Runtime::new()?;
            let keychain = savant_sync::secrets::Keychain;
            let syncer = savant_sync::Syncer::new(&drive, &keychain);
            let connection = runtime.block_on(syncer.connect_google(&vault, &services, since, |url| {
                println!("Opening Google sign-in in your browser. If it doesn't open, visit:\n{url}\n");
                open_in_browser(url)
            }))?;
            println!("Connected {} → {} ({}).", connection.account, connection.vault, connection.services.join(" + "));
            if no_sync {
                return Ok(());
            }
            runtime.block_on(sync(&drive, Some(connection.key()), None))
        }
        Command::Sync { account, max_messages } => {
            tokio::runtime::Runtime::new()?.block_on(sync(&drive, account, max_messages))
        }
        Command::Connections(flag) => {
            let config = drive.config()?;
            output(flag.json, &config.connections, || {
                if config.connections.is_empty() {
                    return "No accounts sync on their own yet. Connect one with:\n  savant connect google --vault personal\n  savant connect spotify\n  savant connect github\n  savant connect telegram\n  savant connect whatsapp".to_owned();
                }
                config
                    .connections
                    .iter()
                    .map(|c| {
                        let last = c.last_sync.as_deref().map_or("never synced".to_owned(), |t| {
                            format!("last synced {}", t.get(..16).unwrap_or(t).replace('T', " "))
                        });
                        format!("{}  →  {}  ({})  {last}", c.key(), c.vault, c.services.join(" + "))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        }
        Command::Disconnect { account } => {
            let keychain = savant_sync::secrets::Keychain;
            savant_sync::Syncer::new(&drive, &keychain).disconnect(&account)?;
            println!("{account} won't sync anymore. Its files stay in your drive.");
            Ok(())
        }
        Command::Mcp { client } => {
            let runtime = tokio::runtime::Runtime::new()?;
            runtime.block_on(savant_mcp::serve_stdio(drive.root().to_path_buf(), client))
        }
        Command::McpConfig { client, format } => mcp_config(&drive, &client, &format),
        Command::Serve { port } => serve(&drive, port),
        Command::Features { cmd } => features(&drive, cmd.unwrap_or(FeatureCommand::List(JsonFlag { json: false }))),
    };
    // How live sources did this time, for `savant live` and the app.
    let _ = savant_core::live::save_timings(&drive);
    outcome
}

fn view_access(drive: &Drive, view: &View) -> anyhow::Result<Access> {
    Ok(match &view.as_client {
        Some(id) => Access::for_client(&drive.config()?, id)?,
        None => Access::Owner,
    })
}

fn output<T: serde::Serialize>(json: bool, value: &T, text: impl FnOnce() -> String) -> anyhow::Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(value)?);
    } else {
        let text = text();
        println!("{}", text.trim_end());
    }
    Ok(())
}

fn status(drive: &Drive, json: bool) -> anyhow::Result<()> {
    let usage = tools::usage(drive, &Access::Owner)?;
    output(json, &usage, || {
        let protection = match savant_lock::state(drive.root()) {
            savant_lock::State::Plain => "protected by your computer's disk encryption",
            _ => "encrypted with your own key",
        };
        let mut out = format!("Drive: {} — {protection}\n", drive.root().display());
        let total: u64 = usage.iter().map(|v| v.bytes).sum();
        out.push_str(&format!("Total: {}\n", format::bytes(total)));
        for vault in &usage {
            out.push_str(&format!(
                "\n{}{} — {} · {} file{}\n",
                vault.name,
                if vault.isolated { " (isolated)" } else { "" },
                format::bytes(vault.bytes),
                vault.files,
                if vault.files == 1 { "" } else { "s" }
            ));
            for s in &vault.services {
                let accounts = match s.accounts {
                    0 | 1 => String::new(),
                    n => format!(" · {n} accounts"),
                };
                out.push_str(&format!("  {:<12} {:>9}{accounts}\n", s.service, format::bytes(s.bytes)));
            }
        }
        out
    })
}

fn link(drive: &Drive, command: LinkCommand) -> anyhow::Result<()> {
    use savant_core::{Link, LinkKind};
    match command {
        LinkCommand::Folder { path, vault, name } => {
            let vault = vault_or(drive, vault, "personal")?;
            let wanted =
                name.unwrap_or_else(|| path.file_name().and_then(|n| n.to_str()).unwrap_or("Folder").to_owned());
            let name = savant_core::links::free_name(drive, &vault, "local", &wanted);
            let link = drive.add_link(Link {
                kind: LinkKind::Folder,
                vault,
                name,
                path: path.to_string_lossy().into_owned(),
                browser: None,
            })?;
            println!("{} is now at {} — searched where it is, nothing copied.", link.path, link.mount_path()?);
        }
        LinkCommand::Browser { browser, vault, name, profile } => {
            let vault = vault_or(drive, vault, "personal")?;
            let browser = browser.to_lowercase();
            let name =
                savant_core::links::free_name(drive, &vault, &browser, name.as_deref().unwrap_or("this computer"));
            let link = drive.add_link(Link {
                kind: LinkKind::Browser,
                vault,
                name,
                path: profile.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
                browser: Some(browser),
            })?;
            println!(
                "{}'s history and bookmarks are now at {} — read where they are.",
                savant_core::links::browser_name(link.browser.as_deref().unwrap_or_default()),
                link.mount_path()?
            );
        }
        LinkCommand::List => {
            let config = drive.config()?;
            if config.links.is_empty() {
                println!("Nothing linked. Try `savant link folder ~/Documents` or `savant link browser chrome`.");
            }
            for link in &config.links {
                let target = match link.kind {
                    LinkKind::Folder => link.path.clone(),
                    LinkKind::Browser => {
                        let id = link.browser.as_deref().unwrap_or_default();
                        format!("{} history and bookmarks", savant_core::links::browser_name(id))
                    }
                };
                println!("{:<44} {target}", link.mount_path()?.to_string());
            }
        }
        LinkCommand::Remove { path } => {
            let at = VPath::parse(&path)?;
            let [vault, service, name] = at.parts() else {
                bail!("give the link's place in the drive, as `savant link list` shows it");
            };
            let kind = if service == "local" { LinkKind::Folder } else { LinkKind::Browser };
            let name = if kind == LinkKind::Browser { format!("{service}/{name}") } else { name.clone() };
            drive.remove_link(vault, &name, kind)?;
            println!("{at} isn't read any more. Nothing on your computer was touched.");
        }
    }
    Ok(())
}

/// Where live sources show up, and how fast each has been (in this run and the app's, `savant mcp`'s).
fn live_status(drive: &Drive, json: bool) -> anyhow::Result<()> {
    let mounts: Vec<(String, String)> =
        savant_core::live::mounts(drive).iter().map(|m| (m.at.to_string(), m.source.name())).collect();
    let timings = savant_core::live::saved_timings(drive);
    let advice = savant_core::live::advice(&timings);
    if json {
        let out = serde_json::json!({ "mounts": mounts.iter().map(|(at, source)| serde_json::json!({ "path": at, "source": source })).collect::<Vec<_>>(), "timings": timings, "advice": advice });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    if mounts.is_empty() {
        println!("Nothing is read live. Everything you've connected is copied into the drive.");
        return Ok(());
    }
    println!("Read live (nothing of these is kept in the drive):");
    for (at, source) in &mounts {
        println!("  {at:<48} {source}");
    }
    if advice.is_empty() {
        println!("\nNo timings yet: they appear once something has searched or read these.");
    } else {
        println!("\nHow fast (a search plus reading what it found):");
        for a in &advice {
            let hint = if a.keep_a_copy { "  — slow: keeping a copy would make answers faster" } else { "" };
            println!("  {:<40} {:>6} ms over {} calls{hint}", a.source, a.round_ms, a.calls);
        }
    }
    Ok(())
}

/// The vault given, else `preferred` if the drive has it, else its first.
fn vault_or(drive: &Drive, given: Option<String>, preferred: &str) -> anyhow::Result<String> {
    match given {
        Some(vault) => Ok(vault),
        None => Ok(drive.config()?.default_vault(preferred).context("your drive has no vaults")?.to_owned()),
    }
}

fn vault(drive: &Drive, command: VaultCommand) -> anyhow::Result<()> {
    match command {
        VaultCommand::List => {
            for vault in tools::usage(drive, &Access::Owner)? {
                println!(
                    "{:<20} {}{} — {} · {} file{}",
                    vault.id,
                    vault.name,
                    if vault.isolated { " (isolated)" } else { "" },
                    format::bytes(vault.bytes),
                    vault.files,
                    if vault.files == 1 { "" } else { "s" }
                );
            }
            Ok(())
        }
        VaultCommand::Add { name } => {
            let vault = drive.add_vault(&name)?;
            println!("Added {} at {}.", vault.name, drive.root().join(&vault.id).display());
            Ok(())
        }
        VaultCommand::Delete { id, yes } => {
            let config = drive.config()?;
            let Some(vault) = config.vault(&id).cloned() else {
                bail!("there's no vault {id:?} — `savant vault list` shows them");
            };
            savant_core::persona::check_removable(&vault.id)?;
            if config.vaults.len() == 1 {
                bail!("{} is your only vault, and a drive keeps at least one", vault.name);
            }
            let usage = tools::usage(drive, &Access::Owner)?;
            let (files, bytes) = usage.iter().find(|u| u.id == id).map_or((0, 0), |u| (u.files, u.bytes));
            let connected: Vec<&savant_core::Connection> =
                config.connections.iter().filter(|c| c.vault == id).collect();
            if !yes {
                eprintln!(
                    "This deletes {} and everything in it: {} file{} ({}). It can't be undone.",
                    vault.name,
                    files,
                    if files == 1 { "" } else { "s" },
                    format::bytes(bytes)
                );
                for c in &connected {
                    eprintln!("  {} ({}) syncs into it and will be disconnected.", c.account, c.provider);
                }
                eprint!("Type the vault's folder name ({id}) to delete it: ");
                let mut typed = String::new();
                std::io::stdin().read_line(&mut typed)?;
                if typed.trim() != id {
                    bail!("not deleted");
                }
            }
            let keychain = savant_sync::secrets::Keychain;
            let syncer = savant_sync::Syncer::new(drive, &keychain);
            for c in connected {
                syncer.disconnect(&c.key())?;
            }
            drive.delete_vault(&id)?;
            println!("Deleted {}.", vault.name);
            Ok(())
        }
    }
}

fn import(drive: &Drive, args: ImportArgs) -> anyhow::Result<()> {
    let Some(connector) = savant_core::connectors::find(&args.connector) else {
        bail!("there's no connector called {:?} — `savant connectors` lists them", args.connector);
    };
    if connector.id == "folder" {
        let Some(to) = args.to else { bail!("say where in your drive it goes, e.g. --to /personal/local/Documents") };
        let dest = VPath::parse(&to)?;
        println!("Copying {} into {dest}…", args.source.display());
        println!("{}", import_folder(drive, &args.source, &dest)?.summary("file", "files"));
        return Ok(());
    }
    let vault = vault_or(drive, args.vault, connector.default_vault)?;
    println!("Reading {}…", args.source.display());
    let report = savant_core::connectors::import(drive, connector.id, &args.source, &vault, args.account.as_deref())?;
    println!("{}", report.summary(connector.unit.0, connector.unit.1));
    Ok(())
}

/// Who answers, from the settings: Claude with the API key, or ChatGPT with the person's plan.
async fn asker(
    settings: &savant_core::AiSettings,
    model: Option<String>,
    vaults: Vec<String>,
) -> anyhow::Result<(savant_ask::Asker, savant_ask::AskOptions)> {
    // `--model claude-…` asks Claude, whoever answers by default.
    let wants_claude = model.as_deref().is_some_and(|m| savant_ask::MODELS.iter().any(|(id, _)| *id == m));
    if settings.provider == savant_core::AiProvider::Chatgpt && !wants_claude {
        let keychain = savant_sync::secrets::Keychain;
        let chatgpt = savant_sync::chatgpt::ChatGpt::new(&keychain);
        // Still good when a long answer ends.
        let token = chatgpt.access_token_for(std::time::Duration::from_secs(20 * 60)).await?;
        let (model, model_name) = match (model, settings.chatgpt_model.clone()) {
            (Some(m), _) => (m.clone(), Some(m)),
            (None, Some(m)) => (m, settings.chatgpt_model_name.clone()),
            (None, None) => {
                let (id, name) =
                    chatgpt.models().await?.into_iter().next().context("no ChatGPT models are available")?;
                (id, Some(name))
            }
        };
        let opts = savant_ask::AskOptions { model, model_name, vaults, ..Default::default() };
        return Ok((savant_ask::Asker::chatgpt(token, chatgpt.responses_url()), opts));
    }
    let key = anthropic_key()?.context(
        "no Anthropic API key — set one with `savant ai key`, or use your ChatGPT plan with `savant ai chatgpt`",
    )?;
    let opts = savant_ask::AskOptions {
        model: model.unwrap_or_else(|| savant_ask::current_model(&settings.model).to_owned()),
        vaults,
        ..Default::default()
    };
    Ok((savant_ask::Asker::new(key), opts))
}

fn connectors(id: Option<&str>, json: bool) -> anyhow::Result<()> {
    let all = savant_core::connectors::all();
    let chosen: Vec<_> = match id {
        Some(id) => {
            vec![savant_core::connectors::find(id).with_context(|| format!("there's no connector called {id:?}"))?]
        }
        None => all,
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&chosen)?);
        return Ok(());
    }
    for c in &chosen {
        let live = c.live.map(|p| format!("  (also syncs live: savant connect {p})")).unwrap_or_default();
        println!("{:<14} {} — {}{live}", c.id, c.name, c.brings);
        if id.is_some() {
            for (i, step) in c.steps.iter().enumerate() {
                println!("  {}. {step}", i + 1);
            }
            if let Some(url) = c.url {
                println!("  Start here: {url}");
            }
            println!("  Then: savant import {} <the export>", c.id);
        }
    }
    if id.is_none() {
        println!("\nHow to get one: savant connectors <name>. Then: savant import <name> <the export>.");
    }
    Ok(())
}

fn client(drive: &Drive, cmd: ClientCommand) -> anyhow::Result<()> {
    let mut config = drive.config()?;
    let check_paths = |paths: &[String]| -> anyhow::Result<Vec<String>> {
        paths
            .iter()
            .map(|p| {
                let vp = VPath::parse(p)?;
                if vp.is_root() {
                    eprintln!("note: \"/\" gives this app your whole drive");
                } else if !drive.os_path(&vp).exists() {
                    eprintln!("note: {vp} doesn't exist yet; the app will see it once it does");
                }
                Ok(vp.to_string())
            })
            .collect()
    };
    let find = |config: &savant_core::Config, id: &str| -> anyhow::Result<()> {
        if config.client(id).is_none() {
            bail!("no AI app called {id:?} (see `savant client list`)");
        }
        Ok(())
    };
    let changed = match cmd {
        ClientCommand::List(flag) => {
            return output(flag.json, &config.clients, || {
                if config.clients.is_empty() {
                    return "No AI apps yet. Add one with:\n  savant client add claude-desktop --name \"Claude Desktop\" --allow /startup".to_owned();
                }
                config
                    .clients
                    .iter()
                    .map(|c| {
                        let mut access = Access::for_client(&config, &c.id).map(|a| a.describe()).unwrap_or_default();
                        if let Some(notes) = &c.notes {
                            access.push_str(&format!("\nCan add notes in {notes}"));
                        }
                        if c.key_sha256.is_some() {
                            access.push_str("\nHas a key for `savant serve`");
                        }
                        format!("{} ({})\n{}", c.name, c.id, indent(&access))
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n")
            });
        }
        ClientCommand::Add { id, name, allow, deny } => {
            if !config::is_valid_client_id(&id) {
                bail!("use a short id like claude-desktop (a-z, 0-9, -, _)");
            }
            if config.client(&id).is_some() {
                bail!("{id:?} already exists; use `savant client allow {id} <folder>`");
            }
            config.clients.push(ClientDef {
                name: name.unwrap_or_else(|| id.clone()),
                id: id.clone(),
                allow: check_paths(&allow)?,
                deny: check_paths(&deny)?,
                ..Default::default()
            });
            id
        }
        ClientCommand::Allow { id, paths } => {
            find(&config, &id)?;
            let paths = check_paths(&paths)?;
            if let Some(c) = config.client_mut(&id) {
                savant_core::access::forget_revoked(c);
                for p in paths {
                    if !c.allow.contains(&p) {
                        c.allow.push(p.clone());
                    }
                    c.deny.retain(|d| d != &p);
                }
            }
            id
        }
        ClientCommand::Deny { id, paths } => {
            find(&config, &id)?;
            let paths = check_paths(&paths)?;
            if let Some(c) = config.client_mut(&id) {
                for p in paths {
                    let under = |w: &String| {
                        VPath::parse(w).is_ok_and(|w| w.starts_with(&VPath::parse(&p).unwrap_or_default()))
                    };
                    c.write.retain(|w| !under(w));
                    c.allow.retain(|a| a != &p);
                    if !c.deny.contains(&p) {
                        c.deny.push(p);
                    }
                }
            }
            id
        }
        ClientCommand::Revoke { id } => {
            find(&config, &id)?;
            savant_core::access::revoke_app(&mut config, &id)?;
            id
        }
        ClientCommand::Notes { id, folder, off } => {
            find(&config, &id)?;
            let name = config.client(&id).map(|c| c.name.clone()).unwrap_or_default();
            if off {
                if let Some(c) = config.client_mut(&id) {
                    c.notes = None;
                    c.write.clear();
                }
                drive.save_config(&config)?;
                println!("{name} can no longer add notes or files. The ones it added stay.");
                return Ok(());
            }
            let folder = VPath::parse(&folder.unwrap_or_else(|| format!("/personal/notes/{id}")))?;
            let readable = Access::for_client(&config, &id)?.can_read(&folder);
            if let Some(c) = config.client_mut(&id) {
                savant_core::access::forget_revoked(c);
                c.notes = Some(folder.to_string());
                // Its own notes are something it can read back.
                if !readable {
                    c.allow.push(folder.to_string());
                    c.deny.retain(|d| d != &folder.to_string());
                }
            }
            drive.save_config(&config)?;
            println!(
                "{name} can now add notes in {folder}, and read them back. It can't change or delete anything.\nTurn it off with `savant client notes {id} --off`."
            );
            return Ok(());
        }
        ClientCommand::Key { id, remove } => {
            find(&config, &id)?;
            let name = config.client(&id).map(|c| c.name.clone()).unwrap_or_default();
            let key = (!remove).then(savant_mcp::http::new_key);
            if let Some(c) = config.client_mut(&id) {
                c.key_sha256 = key.as_deref().map(savant_mcp::http::fingerprint);
            }
            drive.save_config(&config)?;
            match key {
                None => println!("{name} no longer has a key: it can't reach your drive over the network."),
                Some(key) => {
                    eprintln!("{name}'s key, shown only this once (keep it in a password manager):\n");
                    println!("{key}");
                    eprintln!(
                        "\nWith it, {name} reaches `savant serve` and sees only what it's allowed. Anyone holding it can too, \
                         so share it only through a secure channel. Make a new one (the old stops working) with \
                         `savant client key {id}`, or turn it off with `--remove`."
                    );
                }
            }
            return Ok(());
        }
        ClientCommand::Remove { id } => {
            find(&config, &id)?;
            config.clients.retain(|c| c.id != id);
            drive.save_config(&config)?;
            println!("Removed {id}. It can no longer use your drive.");
            return Ok(());
        }
    };
    drive.save_config(&config)?;
    println!("{}", Access::for_client(&config, &changed)?.describe());
    Ok(())
}

fn indent(text: &str) -> String {
    text.lines().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n")
}

async fn sync(drive: &Drive, account: Option<String>, max_messages: Option<usize>) -> anyhow::Result<()> {
    let keychain = savant_sync::secrets::Keychain;
    let syncer = savant_sync::Syncer::new(drive, &keychain);
    let last_line = std::sync::Mutex::new(String::new());
    let progress = |p: savant_sync::Progress| {
        let line = if p.total > 0 {
            format!("{}: {} {}/{}", p.account, p.phase, p.done, p.total)
        } else {
            format!("{}: {}", p.account, p.phase)
        };
        if let Ok(mut last) = last_line.lock()
            && *last != line
        {
            eprint!("\r\x1b[2K{line}");
            *last = line;
        }
    };
    let accounts: Vec<String> = match account {
        Some(a) => vec![a],
        // LinkedIn syncs in the app (it reads LinkedIn's own site in a window there).
        None => drive
            .config()?
            .connections
            .iter()
            .filter(|c| c.provider != "linkedin")
            .map(savant_core::Connection::key)
            .collect(),
    };
    if accounts.is_empty() {
        println!(
            "No accounts to sync here. Connect one with:\n  savant connect google --vault personal\n  savant connect spotify\n  savant connect github\n  savant connect telegram\n  savant connect whatsapp\n(LinkedIn connects and syncs in the Savant app.)"
        );
        return Ok(());
    }
    let mut failed = false;
    for account in accounts {
        let opts = savant_sync::SyncOptions { max_messages, ..Default::default() };
        match syncer.sync_account_with(&account, opts, &progress).await {
            Ok(report) => eprintln!("\r\x1b[2K{}", report.summary()),
            Err(e) => {
                eprintln!("\r\x1b[2K{account}: {e}");
                failed = true;
            }
        }
    }
    if failed {
        bail!("some accounts didn't sync");
    }
    Ok(())
}

const ANTHROPIC_KEY: &str = "anthropic:api-key";

/// The Anthropic API key: from ANTHROPIC_API_KEY, else the keychain.
fn anthropic_key() -> anyhow::Result<Option<String>> {
    use savant_sync::secrets::SecretStore;
    if let Ok(key) = std::env::var("ANTHROPIC_API_KEY")
        && !key.trim().is_empty()
    {
        return Ok(Some(key));
    }
    Ok(savant_sync::secrets::Keychain.get(ANTHROPIC_KEY)?)
}

/// Asks for one line on the terminal. A `secret` one isn't shown as it's typed or pasted (macOS
/// and Linux turn the terminal's echo off with the system's stty; elsewhere it shows).
fn ask(prompt: &str, secret: bool) -> anyhow::Result<String> {
    use std::io::IsTerminal;
    let hide = secret && cfg!(unix) && std::io::stdin().is_terminal();
    let echo = |arg: &str| {
        let _ = std::process::Command::new("stty").arg(arg).status();
    };
    eprint!("{}{prompt}", if hide { "(it won't show) " } else { "" });
    if hide {
        echo("-echo");
    }
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    if hide {
        echo("echo");
        eprintln!();
    }
    read?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

fn open_in_browser(url: &str) -> std::io::Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        std::process::Command::new("xdg-open")
    };
    command.arg(url).spawn().map(|_| ())
}

fn mcp_config(drive: &Drive, client: &str, format: &str) -> anyhow::Result<()> {
    let config = drive.config()?;
    let app = config.client(client).with_context(|| {
        format!("no AI app called {client:?}; add it with `savant client add {client} --allow <folder>`")
    })?;
    let exe = std::env::current_exe()?;
    if format == "toml" {
        let quote = |s: &str| serde_json::to_string(s).unwrap_or_default();
        println!(
            "[mcp_servers.savant]\ncommand = {}\nargs = [{}, {}, \"mcp\", \"--client\", {}]",
            quote(&exe.to_string_lossy()),
            quote("--drive"),
            quote(&drive.root().to_string_lossy()),
            quote(client),
        );
        eprintln!(
            "\nAdd the block above to ~/.codex/config.toml (the ChatGPT desktop app and Codex share it), then restart ChatGPT."
        );
        eprintln!("{}", indent(&Access::for_client(&config, client)?.describe()));
        return Ok(());
    }
    let snippet = serde_json::json!({
        "mcpServers": {
            "savant": {
                "command": exe,
                "args": ["--drive", drive.root(), "mcp", "--client", client],
            }
        }
    });
    println!("{}", serde_json::to_string_pretty(&snippet)?);
    eprintln!("\nAdd the \"savant\" entry above to {}'s MCP settings{}.", app.name, claude_desktop_hint());
    eprintln!("{}", indent(&Access::for_client(&config, client)?.describe()));
    Ok(())
}

fn features(drive: &Drive, cmd: FeatureCommand) -> anyhow::Result<()> {
    use savant_core::features::{self, Source};
    let mut config = drive.config()?;
    match cmd {
        FeatureCommand::List(flag) => {
            let all = features::list(&config);
            output(flag.json, &all, || {
                all.iter()
                    .map(|s| {
                        let from = match s.source {
                            Source::Default => "default",
                            Source::Settings => "set",
                            Source::Environment => "from the environment",
                        };
                        let choices = if s.feature.choices.is_empty() {
                            String::new()
                        } else {
                            format!(" — one of {}", s.feature.choices.join(", "))
                        };
                        let value = if s.value.is_empty() { "(none)".to_owned() } else { s.value.clone() };
                        format!("{} = {value}  ({from}{choices})\n  {}", s.feature.name, s.feature.about)
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n")
            })
        }
        FeatureCommand::Set { name, value } => {
            features::set(&mut config, &name, &value)?;
            drive.save_config(&config)?;
            let now = features::setting(&config, &name)?;
            println!("{} = {}", now.feature.name, now.value);
            forget_faces_if_off(drive, &now)?;
            if now.source == Source::Environment {
                println!("(SAVANT_FEATURE_{} is set, so that wins for now.)", now.feature.name.to_uppercase());
            }
            Ok(())
        }
        FeatureCommand::Reset { name } => {
            features::reset(&mut config, &name)?;
            drive.save_config(&config)?;
            let now = features::setting(&config, &name)?;
            println!("{} = {} (its default)", now.feature.name, now.value);
            forget_faces_if_off(drive, &now)
        }
    }
}

/// Face search off means its data is gone, however it was turned off (biometric data).
fn forget_faces_if_off(drive: &Drive, now: &savant_core::features::Setting) -> anyhow::Result<()> {
    if now.feature.name == "face_search" && now.value != "on" {
        savant_core::faces::delete_all(drive)?;
        println!("Face data deleted.");
    }
    Ok(())
}

/// `savant serve`: the drive over HTTP on this computer, until Ctrl+C.
fn serve(drive: &Drive, port: u16) -> anyhow::Result<()> {
    let config = drive.config()?;
    let with_keys: Vec<&str> =
        config.clients.iter().filter(|c| c.key_sha256.is_some()).map(|c| c.name.as_str()).collect();
    let base = format!("http://127.0.0.1:{port}");
    println!("Savant is serving your drive at {base} (this computer only).");
    println!("  MCP:  {base}/mcp");
    println!("  JSON: GET {base}/api lists the tools; POST {base}/api/<tool> calls one");
    if with_keys.is_empty() {
        println!("No app has a key yet, so nothing can get in. Make one with `savant client key <app>`.");
    } else {
        println!("Apps with a key: {}", with_keys.join(", "));
    }
    println!("To reach it from elsewhere, run a tunnel in another terminal, e.g. `ngrok http {port}`.");
    println!("Every call shows in `savant activity`. Press Ctrl+C to stop.");
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(savant_mcp::http::serve(drive.root().to_path_buf(), ([127, 0, 0, 1], port).into()))
}

fn claude_desktop_hint() -> String {
    let path: Option<PathBuf> = if cfg!(target_os = "macos") {
        dirs::home_dir().map(|h| h.join("Library/Application Support/Claude/claude_desktop_config.json"))
    } else if cfg!(windows) {
        dirs::config_dir().map(|c| c.join("Claude").join("claude_desktop_config.json"))
    } else {
        None
    };
    path.as_deref()
        .map(Path::display)
        .map(|p| format!(" (for Claude Desktop: {p}, then restart Claude)"))
        .unwrap_or_default()
}

/// Resolve cloud credentials at each request, shared by stdio, HTTP and local Open commands.
/// Keys stay in the system keychain; a local-only drive never consults it or a provider.
fn with_cloud_originals<T>(
    drive: &Drive,
    secrets: &dyn savant_sync::secrets::SecretStore,
    data_dir: impl FnOnce() -> Option<PathBuf>,
    use_store: impl FnOnce(&dyn savant_core::location::ObjectStore, &[u8; 32]) -> savant_core::Result<T>,
) -> savant_core::Result<Option<T>> {
    use savant_core::config::{StorageLocation, StorageProvider};
    use savant_core::location::{self, ObjectStore, StandIn};
    let fail = |message: &str| savant_core::Error::Config(message.into());
    let settings = drive.config()?.storage;
    if settings.location != StorageLocation::Cloud {
        return Ok(None);
    }
    let id = settings.drive_id.as_deref().ok_or_else(|| fail("This drive has no cloud copy."))?;
    let get = |name: &str| secrets.get(name).map_err(|e| savant_core::Error::Config(e.to_string()));
    let key = get(&format!("cloud:key:{id}"))?
        .ok_or_else(|| fail("This computer needs the cloud recovery key. Restore the cloud copy with that key."))?;
    let key = location::parse_recovery_key(&key)?;
    let store: Box<dyn ObjectStore> = match settings.provider {
        StorageProvider::StandIn => {
            let base = data_dir()
                .ok_or_else(|| fail("Could not find this computer's application folder."))?
                .join("Savant")
                .join("cloud-stand-in");
            Box::new(StandIn::new(&VPath::root().join(id)?.to_os(&base))?)
        }
        StorageProvider::S3 => {
            let credentials = get(&format!("cloud:s3:{id}"))?
                .ok_or_else(|| fail("Enter your bucket access key and secret in Settings."))?;
            let credentials =
                serde_json::from_str(&credentials).map_err(|_| fail("The saved bucket sign-in could not be read."))?;
            Box::new(savant_sync::s3::S3::new(&settings, credentials, id)?)
        }
    };
    use_store(store.as_ref(), &key).map(Some)
}
fn fetch_cloud_original(
    drive: &Drive,
    path: &VPath,
    progress: &dyn Fn(savant_core::location::Progress),
) -> savant_core::Result<()> {
    with_cloud_originals(drive, &savant_sync::secrets::Keychain, dirs::data_dir, |store, key| {
        savant_core::standins::fetch(drive, path, store, key, progress)
    })?;
    Ok(())
}
fn trim_cloud_originals(drive: &Drive, path: &VPath) -> savant_core::Result<()> {
    if !savant_core::standins::status(drive)?.settings.optimize {
        return Ok(());
    }
    with_cloud_originals(drive, &savant_sync::secrets::Keychain, dirs::data_dir, |store, key| {
        savant_core::standins::enforce(drive, store, key, Some(path))
    })?;
    Ok(())
}

#[cfg(test)]
mod cloud_original_tests {
    use super::*;
    use savant_core::{location, standins};
    use savant_sync::secrets::{MemoryStore, SecretStore};
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[test]
    fn recall_accepts_a_question_and_all_search_options() {
        let cli = Cli::try_parse_from([
            "savant",
            "recall",
            "quota|limit",
            "/personal",
            "--after",
            "2024-01-01",
            "--before",
            "2024-12-31",
            "--max-tokens",
            "1000",
            "--limit",
            "3",
            "--include-archive",
            "--as",
            "ai",
            "--json",
        ])
        .expect("arguments");
        let Command::Recall { query, path, after, before, max_tokens, limit, include_archive, view } = cli.command
        else {
            panic!("recall command")
        };
        assert_eq!((query.as_str(), path.as_str(), max_tokens, limit), ("quota|limit", "/personal", 1000, 3));
        assert_eq!(after, Some(tools::parse_day("2024-01-01").expect("day")));
        assert_eq!(before, Some(tools::parse_day("2024-12-31").expect("day")));
        assert!(include_archive && view.json);
        assert_eq!(view.as_client.as_deref(), Some("ai"));
        let cli = Cli::try_parse_from(["savant", "recall", "quota"]).expect("defaults");
        let Command::Recall { path, max_tokens, limit, include_archive, .. } = cli.command else {
            panic!("recall command")
        };
        assert_eq!((path.as_str(), max_tokens, limit, include_archive), ("/", 8000, 100, false));
    }

    fn fetch_from_test_keychain(
        drive: &Drive,
        path: &VPath,
        progress: &dyn Fn(location::Progress),
    ) -> savant_core::Result<()> {
        let secrets = MemoryStore::default();
        secrets
            .set("cloud:key:41414141414141414141414141414141", &location::recovery_key(&[41; 32]))
            .expect("test key");
        with_cloud_originals(
            drive,
            &secrets,
            || drive.root().parent().map(Path::to_path_buf),
            |store, key| standins::fetch(drive, path, store, key, progress),
        )?;
        Ok(())
    }

    #[tokio::test]
    async fn get_original_over_stdio_downloads_an_evicted_file_using_the_provider_and_keychain() {
        let temp = tempfile::tempdir().expect("temp");
        let drive = Drive::init(&temp.path().join("drive")).expect("drive");
        let path = VPath::parse("/personal/receipt.pdf").expect("path");
        let bytes = b"unchanged original document bytes";
        std::fs::write(drive.os_path(&path), bytes).expect("original");
        let mut config = drive.config().expect("config");
        config.storage.drive_id = Some("41414141414141414141414141414141".into());
        config.clients.push(ClientDef {
            id: "reader".into(),
            name: "Reader".into(),
            allow: vec!["/personal".into()],
            ..Default::default()
        });
        drive.save_config(&config).expect("save");
        let bucket =
            location::StandIn::new(&temp.path().join("Savant/cloud-stand-in/41414141414141414141414141414141"))
                .expect("bucket");
        location::move_to_cloud(&drive, &bucket, &[41; 32], &|_| {}).expect("cloud");
        standins::configure(&drive, standins::Settings { optimize: true, limit_bytes: 0 }).expect("settings");
        standins::enforce(&drive, &bucket, &[41; 32], None).expect("evict");
        standins::set_fetcher(fetch_from_test_keychain);
        let (client, server) = tokio::io::duplex(65536);
        let (input, output) = tokio::io::split(server);
        let root = drive.root().to_owned();
        let task = tokio::spawn(savant_mcp::serve_io(root, "reader".into(), input, output));
        let (read, mut write) = tokio::io::split(client);
        let mut lines = BufReader::new(read).lines();
        let initialize = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } } });
        write.write_all(format!("{initialize}\n").as_bytes()).await.expect("initialize");
        let init = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line())
            .await
            .expect("response deadline")
            .expect("read")
            .expect("response");
        let init: Value = serde_json::from_str(&init).expect("MCP JSON only");
        assert_eq!(init["result"]["serverInfo"]["name"], "savant");
        write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await
            .expect("initialized");
        let request = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "get_original", "arguments": { "path": path.to_string() } } });
        write.write_all(format!("{request}\n").as_bytes()).await.expect("call");
        let reply = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line())
            .await
            .expect("download deadline")
            .expect("read")
            .expect("response");
        let reply: Value = serde_json::from_str(&reply).expect("MCP JSON only");
        assert_eq!(reply["id"], 2);
        assert!(reply.get("error").is_none(), "{reply}");
        assert_ne!(reply["result"]["isError"], true, "{reply}");
        assert!(reply["result"]["content"][0]["text"].as_str().expect("text").contains("receipt.pdf"));
        assert_eq!(std::fs::read(drive.os_path(&path)).expect("restored"), bytes);
        assert!(!standins::is_evicted(&drive, &path).expect("local"));
        drop(write);
        drop(lines);
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("shutdown deadline")
            .expect("task")
            .expect("server");
    }

    #[test]
    fn this_mac_never_resolves_a_cloud_provider_or_reads_a_key() {
        let temp = tempfile::tempdir().expect("temp");
        let drive = Drive::init(temp.path()).expect("drive");
        let result = with_cloud_originals(
            &drive,
            &MemoryStore::default(),
            || panic!("no provider folder"),
            |_, _| -> savant_core::Result<()> { panic!("no bucket access") },
        )
        .expect("local");
        assert!(result.is_none());
    }
}
