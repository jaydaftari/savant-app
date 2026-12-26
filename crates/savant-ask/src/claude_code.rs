//! Answers with the person's own Claude plan, through Claude Code.
//!
//! Anthropic doesn't let other apps sign people in to Claude or send requests with a Claude plan's
//! credentials. What it does allow is running Claude Code itself, unmodified, signed in by the
//! person with their own account. So Savant never sees that sign-in: for each answer it starts the
//! person's installed `claude` once (`claude -p`), with Claude Code's own tools switched off, and
//! gives it this drive's read-only tools through Savant's MCP server, limited to the vaults chosen
//! for the question. What comes back is read as it's written and becomes the answer.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use savant_core::chats::Part;
use savant_core::{Access, Drive, VPath};
use serde::Serialize;
use serde_json::{Value, json};

use crate::conversation::{Event, Reply, Turn};
use crate::{AskOptions, Error, Result};

/// What an answer written this way says paid for it.
pub const PROVIDER: &str = "claudecode";
/// The model Claude Code picks for the person's plan when none is named.
pub const PLAN_DEFAULT: &str = "default";
/// The models offered, as Claude Code names them: each is always the newest of its line.
pub const MODELS: &[(&str, &str)] = &[
    (PLAN_DEFAULT, "Claude (your plan's default)"),
    ("fable", "Claude Fable"),
    ("opus", "Claude Opus"),
    ("sonnet", "Claude Sonnet"),
    ("haiku", "Claude Haiku"),
];
/// Where Claude Code is downloaded.
pub const INSTALL_URL: &str = "https://claude.com/claude-code";

/// The name Savant's tools go by inside Claude Code.
const SERVER: &str = "savant";
/// The drive tools Claude Code may call: the ones Ask reads with. Nothing that writes.
const TOOLS: &[&str] = &["find_person", "recall", "grep", "tally", "find", "cat", "ls", "stat"];
/// Savant's other tools, which an answer must not use.
const WITHHELD: &[&str] = &["add_note", "add_file", "get_original", "get_permissions"];
/// The longest one answer may take before it is given up on.
const TIME_LIMIT: Duration = Duration::from_secs(600);
/// How much of an earlier tool result goes back with a follow-up question.
const EARLIER_RESULT_CHARS: usize = 6_000;
/// How much of what Claude Code prints about a failure is kept.
const ERROR_CHARS: usize = 600;

/// How Claude Code reaches this drive's tools: the program to start and what to start it with
/// (Savant itself, as `mcp --drive <root> --ask <vault>…`).
#[derive(Debug, Clone)]
pub struct DriveTools {
    pub command: PathBuf,
    pub args: Vec<String>,
}

/// Everything an answer through Claude Code needs.
#[derive(Debug, Clone)]
pub(crate) struct Setup {
    pub binary: PathBuf,
    pub tools: DriveTools,
}

/// What the app shows about Claude Code on this computer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Status {
    pub installed: bool,
    pub version: Option<String>,
    pub signed_in: bool,
    pub email: Option<String>,
    /// The Claude plan ("pro", "max"…), when it's signed in with one.
    pub plan: Option<String>,
    /// How it's signed in, as Claude Code says it ("claude.ai" for a Claude plan).
    pub method: Option<String>,
}

impl Status {
    pub fn ready(&self) -> bool {
        self.installed && self.signed_in
    }
}

/// Where Claude Code is installed. An app started from the Dock doesn't get the shell's PATH, so
/// this also looks where Claude Code's installers put it.
pub fn find() -> Option<PathBuf> {
    let name = if cfg!(windows) { "claude.exe" } else { "claude" };
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let mut places: Vec<PathBuf> =
        std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(home) = &home {
        for folder in [".local/bin", ".claude/local", ".claude/bin", ".npm-global/bin", ".bun/bin", ".volta/bin"] {
            places.push(home.join(folder));
        }
    }
    places.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    places.into_iter().map(|folder| folder.join(name)).find(|path| path.is_file())
}

/// Claude Code on this computer: installed or not, and who is signed in. Starts `claude` twice, so
/// call it off the async threads.
pub fn status() -> Status {
    let Some(binary) = find() else { return Status::default() };
    let run = |args: &[&str]| command(&binary).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok();
    let version = run(&["--version"])
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|version| !version.is_empty());
    let auth =
        run(&["auth", "status"]).map(|out| String::from_utf8_lossy(&out.stdout).into_owned()).unwrap_or_default();
    status_from(version, &auth)
}

/// Reads what `claude auth status` prints (JSON) into a [`Status`] for an installed Claude Code.
fn status_from(version: Option<String>, auth: &str) -> Status {
    let auth: Value = serde_json::from_str(auth.trim()).unwrap_or(Value::Null);
    let text = |key: &str| auth.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    Status {
        installed: true,
        version,
        signed_in: auth.get("loggedIn").and_then(Value::as_bool).unwrap_or(false),
        email: text("email"),
        plan: text("subscriptionType"),
        method: text("authMethod"),
    }
}

/// `claude`, started as its own program: not as part of a Claude Code session Savant may itself
/// have been started from. How it signs in is left exactly as the person set it up.
fn command(binary: &Path) -> Command {
    let mut command = Command::new(binary);
    for nested in ["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_SSE_PORT"] {
        command.env_remove(nested);
    }
    // A group of its own, so it can be ended together with the programs it starts (Savant's tools).
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    command
}

/// Ends `claude` and everything it started. Ending only `claude` would leave its helpers holding
/// its output open, and the answer waiting on them.
fn end(child: &Mutex<Child>) {
    let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
    #[cfg(unix)]
    let _ = Command::new("/bin/kill")
        .args(["-KILL", &format!("-{}", child.id())])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
}

/// What `claude` is started with for one answer. The question goes in on stdin.
fn arguments(setup: &Setup, model: &str) -> Vec<String> {
    let servers = json!({ "mcpServers": { SERVER: { "command": setup.tools.command, "args": setup.tools.args } } });
    let named =
        |tools: &[&str]| tools.iter().map(|tool| format!("mcp__{SERVER}__{tool}")).collect::<Vec<_>>().join(",");
    let system = format!(
        "{}\n\nHere the drive's tools are named mcp__{SERVER}__<tool> (mcp__{SERVER}__recall, mcp__{SERVER}__grep…). \
         They are the only tools you have.",
        crate::SYSTEM
    );
    let mut args: Vec<String> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        // None of Claude Code's own tools (no shell, no file edits, no web): only the drive's.
        "--tools",
        "",
        "--strict-mcp-config",
        "--mcp-config",
        &servers.to_string(),
        "--allowedTools",
        &named(TOOLS),
        "--disallowedTools",
        &named(WITHHELD),
        // Nobody is there to answer a permission prompt: anything not allowed above is refused.
        "--permission-prompts",
        "none",
        // The person's own Claude Code settings, hooks, memory and commands stay out of Savant's answers.
        "--setting-sources",
        "",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--effort",
        "medium",
        "--system-prompt",
        &system,
    ]
    .map(str::to_owned)
    .to_vec();
    if model != PLAN_DEFAULT && !model.is_empty() {
        args.extend(["--model".to_owned(), model.to_owned()]);
    }
    args
}

/// The conversation as one message: Claude Code is started fresh for each answer, so earlier
/// turns go along as text, with what the tools found then.
fn prompt(turns: &[Turn]) -> String {
    let Some((Turn::User(question), earlier)) = turns.split_last() else { return String::new() };
    if earlier.is_empty() {
        return question.clone();
    }
    let mut out = String::from("The conversation so far, oldest first:\n\n<conversation>\n");
    for turn in earlier {
        match turn {
            Turn::User(text) => out.push_str(&format!("<user>\n{text}\n</user>\n")),
            Turn::Assistant(parts) => {
                out.push_str("<assistant>\n");
                for part in parts {
                    match part {
                        Part::Text { text } => out.push_str(text),
                        Part::Tool { name, args, output, .. } => {
                            let cut: String = output.chars().take(EARLIER_RESULT_CHARS).collect();
                            let more = if cut.len() < output.len() { "\n[…]" } else { "" };
                            out.push_str(&format!("\n<tool name=\"{name}\" input='{args}'>\n{cut}{more}\n</tool>\n"));
                        }
                    }
                }
                out.push_str("\n</assistant>\n");
            }
        }
    }
    out.push_str("</conversation>\n\nThe user's new message, which you answer now:\n\n");
    out.push_str(question);
    out
}

/// One answer being read from Claude Code, line by line.
#[derive(Default)]
struct Reading {
    /// Text and tool calls so far, in order (text is added when a tool call follows it).
    parts: Vec<Part>,
    /// The text since the last tool call: the answer itself, once it ends.
    text: String,
    model: Option<String>,
    /// Claude Code's closing line.
    result: Option<Value>,
    /// Savant's tools didn't start inside Claude Code.
    no_tools: bool,
}

impl Reading {
    /// Takes one line of `--output-format stream-json`. Lines it doesn't know are skipped: Claude
    /// Code adds new kinds over time.
    fn line(&mut self, line: &str, drive: &Drive, access: &Access, on_event: &(dyn Fn(Event<'_>) + Send + Sync)) {
        let Ok(event) = serde_json::from_str::<Value>(line) else { return };
        let kind = |value: &Value| value.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
        match kind(&event).as_str() {
            "system" if event.get("subtype").and_then(Value::as_str) == Some("init") => {
                self.model = event.get("model").and_then(Value::as_str).map(str::to_owned);
                let servers = event.get("mcp_servers").and_then(Value::as_array).cloned().unwrap_or_default();
                let ours = servers.iter().find(|s| s.get("name").and_then(Value::as_str) == Some(SERVER));
                self.no_tools = ours.and_then(|s| s.get("status")).and_then(Value::as_str) == Some("failed");
            }
            "stream_event" => {
                let delta = event.pointer("/event/delta").cloned().unwrap_or(Value::Null);
                if kind(&delta) == "text_delta"
                    && let Some(text) = delta.get("text").and_then(Value::as_str)
                {
                    on_event(Event::Delta(text));
                }
            }
            "assistant" => {
                if let Some(model) = event.pointer("/message/model").and_then(Value::as_str) {
                    self.model = Some(model.to_owned());
                }
                let blocks = event.pointer("/message/content").and_then(Value::as_array).cloned().unwrap_or_default();
                for block in blocks {
                    match kind(&block).as_str() {
                        "text" => self.text.push_str(block.get("text").and_then(Value::as_str).unwrap_or_default()),
                        "tool_use" => self.tool(&block, drive, access, on_event),
                        _ => {}
                    }
                }
            }
            "user" => {
                let blocks = event.pointer("/message/content").and_then(Value::as_array).cloned().unwrap_or_default();
                for block in blocks.iter().filter(|b| kind(b) == "tool_result") {
                    let id = block.get("tool_use_id").and_then(Value::as_str).unwrap_or_default();
                    let failed = block.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                    let found = result_text(block.get("content").unwrap_or(&Value::Null));
                    for part in &mut self.parts {
                        if let Part::Tool { id: call, output, error, .. } = part
                            && call == id
                        {
                            *output = found.clone();
                            *error = failed;
                        }
                    }
                }
            }
            "result" => self.result = Some(event),
            _ => {}
        }
    }

    fn tool(&mut self, block: &Value, drive: &Drive, access: &Access, on_event: &(dyn Fn(Event<'_>) + Send + Sync)) {
        let id = block.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        // A call is announced once, however often Claude Code repeats its message.
        if id.is_empty() || self.parts.iter().any(|p| matches!(p, Part::Tool { id: seen, .. } if *seen == id)) {
            return;
        }
        let full = block.get("name").and_then(Value::as_str).unwrap_or_default();
        let name = full.strip_prefix(&format!("mcp__{SERVER}__")).unwrap_or(full).to_owned();
        let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
        let label = crate::describe(&name, &input);
        let path = input
            .get("path")
            .and_then(Value::as_str)
            .and_then(|path| VPath::parse(path).ok())
            .filter(|path| access.can_see_in(drive, path))
            .map(|path| path.to_string());
        on_event(Event::Step { id: &id, name: &name, label: &label, path: path.as_deref() });
        if !self.text.is_empty() {
            self.parts.push(Part::Text { text: std::mem::take(&mut self.text) });
        }
        self.parts.push(Part::Tool { id, name, args: input, output: String::new(), error: false, label });
    }
}

/// A tool result's text: a string, or a list of blocks of which the text ones count.
fn result_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            blocks.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

/// Why Claude Code didn't answer, in words that say what to do.
fn failure(said: &str) -> Error {
    let lower = said.to_lowercase();
    if ["/login", "not logged in", "invalid api key", "oauth token", "authentication_error", "unauthorized"]
        .iter()
        .any(|sign| lower.contains(sign))
    {
        return Error::ClaudeCodeSignIn;
    }
    let said: String = said.trim().chars().take(ERROR_CHARS).collect();
    Error::ClaudeCode(if said.is_empty() { "it stopped without an answer".into() } else { said })
}

/// How one run of `claude` ended.
enum Ended {
    Finished,
    Stopped,
    TookTooLong,
}

pub(crate) async fn reply(
    setup: &Setup,
    drive: &Drive,
    turns: &[Turn],
    opts: &AskOptions,
    on_event: &(dyn Fn(Event<'_>) + Send + Sync),
    stop: &AtomicBool,
) -> Result<Reply> {
    let access = crate::scoped_access(drive, &opts.vaults)?;
    let question = prompt(turns);
    let run = || answer(setup, drive, &access, &opts.model, &question, on_event, stop);
    // Reading the program's output blocks: step aside so other work on these threads goes on.
    let multi = tokio::runtime::Handle::current().runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread;
    let (reading, ended, said) = if multi { tokio::task::block_in_place(run) } else { run() }?;

    let model = reading.model.clone().unwrap_or_else(|| opts.model.clone());
    let model_name = crate::model_name(&model).to_owned();
    if let Some(usage) = reading.result.as_ref().and_then(|r| r.get("usage")) {
        let count = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        crate::add_usage(
            count("input_tokens") + count("cache_creation_input_tokens") + count("cache_read_input_tokens"),
            count("output_tokens"),
        );
    }
    let Reading { mut parts, text, result, no_tools, .. } = reading;
    match ended {
        Ended::Stopped => {
            if !text.is_empty() {
                parts.push(Part::Text { text });
            }
            return Ok(crate::stopped_reply(parts, model, PROVIDER));
        }
        Ended::TookTooLong => return Err(Error::ClaudeCode("it took too long to answer".into())),
        Ended::Finished => {}
    }
    let Some(result) = result else { return Err(failure(&said)) };
    if result.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
        return Err(failure(result.get("result").and_then(Value::as_str).unwrap_or(&said)));
    }
    if no_tools {
        return Err(Error::ClaudeCode("Savant's drive tools didn't start in it — please try again".into()));
    }
    // What Claude Code calls the answer is the text after its last tool call.
    let last =
        if text.trim().is_empty() { result.get("result").and_then(Value::as_str).unwrap_or_default() } else { &text };
    let note = match result.get("subtype").and_then(Value::as_str) {
        Some("success") | None => None,
        Some(_) => Some("Claude stopped searching before finishing.".to_owned()),
    };
    crate::finish(drive, &access, parts, last, &[], model_name, model, PROVIDER, note)
}

/// Starts `claude`, gives it the question, and reads until it ends, the person presses Stop, or it
/// has taken too long. Returns what was read, how it ended, and what it printed about a failure.
fn answer(
    setup: &Setup,
    drive: &Drive,
    access: &Access,
    model: &str,
    question: &str,
    on_event: &(dyn Fn(Event<'_>) + Send + Sync),
    stop: &AtomicBool,
) -> Result<(Reading, Ended, String)> {
    // An empty folder of its own: no project there for Claude Code to read instructions from.
    let folder = std::env::temp_dir().join("savant-claude-code");
    std::fs::create_dir_all(&folder).map_err(|e| Error::ClaudeCode(format!("couldn't start it: {e}")))?;
    let mut child = command(&setup.binary)
        .args(arguments(setup, model))
        .current_dir(&folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::NoClaudeCode,
            _ => Error::ClaudeCode(format!("couldn't start it: {e}")),
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        // A program that ended at once has nowhere to take the question: its own message says why.
        let _ = stdin.write_all(question.as_bytes());
    }
    let (Some(stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        return Err(Error::ClaudeCode("couldn't read from it".into()));
    };

    let child = Mutex::new(child);
    let done = AtomicBool::new(false);
    let ended = Mutex::new(Ended::Finished);
    let started = Instant::now();
    let mut reading = Reading::default();
    let said = std::thread::scope(|scope| {
        let errors = scope.spawn(|| {
            let mut said = String::new();
            let _ = stderr.read_to_string(&mut said);
            said
        });
        // Watches for Stop and for the time limit while the lines are read below.
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                let why = if stop.load(Ordering::Relaxed) {
                    Some(Ended::Stopped)
                } else if started.elapsed() > TIME_LIMIT {
                    Some(Ended::TookTooLong)
                } else {
                    None
                };
                if let Some(why) = why {
                    *ended.lock().unwrap_or_else(PoisonError::into_inner) = why;
                    end(&child);
                    return;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        });
        for line in BufReader::new(stdout).lines().map_while(std::result::Result::ok) {
            reading.line(&line, drive, access, on_event);
            if reading.no_tools {
                end(&child);
            }
        }
        done.store(true, Ordering::Relaxed);
        errors.join().unwrap_or_default()
    });
    let _ = child.lock().unwrap_or_else(PoisonError::into_inner).wait();
    let ended = ended.into_inner().unwrap_or_else(PoisonError::into_inner);
    Ok((reading, ended, said))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn setup() -> Setup {
        Setup {
            binary: "/usr/local/bin/claude".into(),
            tools: DriveTools {
                command: "/Applications/Savant.app/Contents/MacOS/Savant".into(),
                args: vec![
                    "mcp".into(),
                    "--drive".into(),
                    "/Users/me/Savant".into(),
                    "--ask".into(),
                    "personal".into(),
                ],
            },
        }
    }

    #[test]
    fn claude_code_gets_only_the_drives_reading_tools() {
        let args = arguments(&setup(), "opus");
        let after = |flag: &str| args[args.iter().position(|a| a == flag).unwrap() + 1].clone();
        assert_eq!(after("--tools"), "", "none of Claude Code's own tools");
        assert_eq!(after("--permission-prompts"), "none");
        assert_eq!(after("--setting-sources"), "");
        assert_eq!(after("--model"), "opus");
        assert!(
            args.contains(&"--strict-mcp-config".to_owned()) && args.contains(&"--no-session-persistence".to_owned())
        );
        let allowed = after("--allowedTools");
        assert_eq!(allowed.split(',').count(), TOOLS.len());
        assert!(allowed.contains("mcp__savant__recall") && allowed.contains("mcp__savant__find_person"));
        // Nothing that changes the drive is allowed, and what Savant's server also offers is withheld.
        for writing in ["add_note", "add_file", "save_file", "trash", "rename", "move"] {
            assert!(!allowed.contains(writing), "{writing}");
        }
        assert!(after("--disallowedTools").contains("mcp__savant__add_note"));
        let servers: Value = serde_json::from_str(&after("--mcp-config")).unwrap();
        assert_eq!(servers["mcpServers"]["savant"]["args"][3], "--ask");
        assert!(after("--system-prompt").starts_with(crate::SYSTEM));
        // The plan's own default model: Claude Code chooses, so none is named.
        assert!(!arguments(&setup(), PLAN_DEFAULT).contains(&"--model".to_owned()));
    }

    #[test]
    fn a_follow_up_carries_the_conversation_and_what_was_found() {
        assert_eq!(prompt(&[Turn::User("When is my flight?".into())]), "When is my flight?");
        let turns = [
            Turn::User("When is my flight?".into()),
            Turn::Assistant(vec![
                Part::Tool {
                    id: "t1".into(),
                    name: "recall".into(),
                    args: json!({ "query": "flight" }),
                    output: "x".repeat(EARLIER_RESULT_CHARS + 50),
                    error: false,
                    label: "Recalled “flight”".into(),
                },
                Part::Text { text: "It leaves on 3 May.".into() },
            ]),
            Turn::User("Put that in an email.".into()),
        ];
        let text = prompt(&turns);
        assert!(text.contains("<user>\nWhen is my flight?\n</user>"));
        assert!(text.contains("<tool name=\"recall\" input='{\"query\":\"flight\"}'>") && text.contains("[…]"));
        assert!(text.contains("It leaves on 3 May.") && text.ends_with("Put that in an email."));
        assert!(!text.contains(&"x".repeat(EARLIER_RESULT_CHARS + 1)), "an earlier result is cut");
    }

    #[test]
    fn sign_in_is_read_from_what_claude_code_reports() {
        let signed = status_from(
            Some("2.1.325 (Claude Code)".into()),
            r#"{"loggedIn":true,"authMethod":"claude.ai","email":"me@example.com","subscriptionType":"max"}"#,
        );
        assert!(signed.ready());
        assert_eq!((signed.email.as_deref(), signed.plan.as_deref()), (Some("me@example.com"), Some("max")));
        let out = status_from(None, r#"{"loggedIn":false,"authMethod":"none"}"#);
        assert!(out.installed && !out.signed_in && !out.ready());
        // Nothing readable is taken as not signed in, never as signed in.
        assert!(!status_from(None, "Not logged in").signed_in);
        assert!(!Status::default().ready());
    }

    #[test]
    fn failures_say_what_to_do() {
        assert!(matches!(failure("Invalid API key · Please run /login"), Error::ClaudeCodeSignIn));
        assert!(matches!(failure("Not logged in"), Error::ClaudeCodeSignIn));
        let limit = failure("You've hit your limit · resets 3pm");
        assert_eq!(limit.to_string(), "Claude Code said: You've hit your limit · resets 3pm");
        assert_eq!(failure("  ").to_string(), "Claude Code said: it stopped without an answer");
        assert_eq!(
            result_text(
                &json!([{ "type": "text", "text": "a" }, { "type": "image" }, { "type": "text", "text": "b" }])
            ),
            "a\nb"
        );
        assert_eq!(result_text(&json!("plain")), "plain");
    }
}
