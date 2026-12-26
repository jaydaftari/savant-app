//! Connecting a desktop AI app to Savant with one click: Savant writes its own entry into the
//! app's MCP settings — Claude Desktop's `claude_desktop_config.json`, and the `config.toml` the
//! ChatGPT desktop app shares with Codex — keeping every other setting, backing the file up before
//! its first change, and never touching a file it can't read. An entry that already works (one
//! pointing at an existing Savant for this AI app) is left as it is.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{Value, json};

/// The desktop apps Savant can connect itself.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Desktop {
    Claude,
    ChatGpt,
}

#[derive(Serialize)]
pub struct DesktopLink {
    /// "Claude" or "ChatGPT".
    app_name: &'static str,
    /// Whether the app is on this computer (when that can be told).
    installed: bool,
    /// Whether its settings have a Savant entry for this AI app, pointing at a Savant that exists.
    connected: bool,
    config_path: String,
    download_url: &'static str,
}

/// The desktop app an AI app in Savant stands for, by its id.
fn desktop_for(client: &str) -> Option<Desktop> {
    match client {
        "claude-desktop" | "claude" => Some(Desktop::Claude),
        "chatgpt" | "chatgpt-desktop" | "codex" => Some(Desktop::ChatGpt),
        _ => None,
    }
}

fn config_path(desktop: Desktop) -> Option<PathBuf> {
    match desktop {
        Desktop::Claude if cfg!(target_os = "macos") => {
            dirs::home_dir().map(|h| h.join("Library/Application Support/Claude/claude_desktop_config.json"))
        }
        Desktop::Claude => dirs::config_dir().map(|c| c.join("Claude").join("claude_desktop_config.json")),
        Desktop::ChatGpt => match std::env::var_os("CODEX_HOME") {
            Some(home) => Some(PathBuf::from(home).join("config.toml")),
            None => dirs::home_dir().map(|h| h.join(".codex").join("config.toml")),
        },
    }
}

fn installed(desktop: Desktop, config: &Path) -> bool {
    let bundle = match desktop {
        Desktop::Claude => "Claude.app",
        Desktop::ChatGpt => "ChatGPT.app",
    };
    if cfg!(target_os = "macos") {
        let home = dirs::home_dir().map(|h| h.join("Applications").join(bundle));
        return Path::new("/Applications").join(bundle).exists() || home.is_some_and(|p| p.exists());
    }
    // Elsewhere: the app has made its settings folder.
    config.parent().is_some_and(Path::exists)
}

/// Where a desktop app stands, for the AI app `client`; `None` for AI apps Savant can't connect itself.
pub fn status(client: &str) -> Option<DesktopLink> {
    let desktop = desktop_for(client)?;
    let path = config_path(desktop)?;
    let connected = match desktop {
        Desktop::Claude => read_json(&path).ok().flatten().is_some_and(|v| json_entry_works(&v, client)),
        Desktop::ChatGpt => fs::read_to_string(&path).ok().is_some_and(|t| toml_entry_works(&t, client)),
    };
    Some(DesktopLink {
        app_name: if desktop == Desktop::Claude { "Claude" } else { "ChatGPT" },
        installed: installed(desktop, &path),
        connected,
        config_path: path.display().to_string(),
        download_url: if desktop == Desktop::Claude {
            "https://claude.ai/download"
        } else {
            "https://chatgpt.com/download"
        },
    })
}

/// Adds Savant to the desktop app's settings, running `exe mcp --drive <drive> --client <client>`.
pub fn connect(client: &str, exe: &Path, drive: &Path) -> Result<DesktopLink, String> {
    let desktop =
        desktop_for(client).ok_or("Savant can't connect this app by itself; copy the settings below instead.")?;
    let path = config_path(desktop).ok_or("Couldn't find where this app keeps its settings.")?;
    if status(client).is_some_and(|s| s.connected) {
        return status(client).ok_or_else(|| "Couldn't read the app's settings.".to_owned());
    }
    let args =
        ["mcp".to_owned(), "--drive".to_owned(), drive.display().to_string(), "--client".to_owned(), client.to_owned()];
    match desktop {
        Desktop::Claude => {
            let mut settings = read_json(&path)?.unwrap_or_else(|| json!({}));
            let Some(top) = settings.as_object_mut() else {
                return Err(unreadable(&path));
            };
            let servers = top.entry("mcpServers").or_insert_with(|| json!({}));
            let Some(servers) = servers.as_object_mut() else {
                return Err(unreadable(&path));
            };
            servers.insert("savant".into(), json!({ "command": exe, "args": args }));
            let text = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())? + "\n";
            write_with_backup(&path, &text)?;
        }
        Desktop::ChatGpt => {
            let current = match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(e) => return Err(e.to_string()),
            };
            if !current.is_empty() && current.parse::<toml::Table>().is_err() {
                return Err(unreadable(&path));
            }
            let quote = |s: &str| serde_json::to_string(s).unwrap_or_default();
            let mut text = without_savant(&current);
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&format!(
                "[mcp_servers.savant]\ncommand = {}\nargs = [{}]\n",
                quote(&exe.display().to_string()),
                args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(", ")
            ));
            text.parse::<toml::Table>().map_err(|e| format!("Couldn't add Savant to {}: {e}", path.display()))?;
            write_with_backup(&path, &text)?;
        }
    }
    status(client).ok_or_else(|| "Couldn't read the app's settings.".to_owned())
}

/// Takes Savant out of the desktop app's settings (everything else stays).
pub fn disconnect(client: &str) -> Result<DesktopLink, String> {
    let desktop = desktop_for(client).ok_or("Savant didn't connect this app.")?;
    let path = config_path(desktop).ok_or("Couldn't find where this app keeps its settings.")?;
    if path.exists() {
        match desktop {
            Desktop::Claude => {
                let mut settings = read_json(&path)?.unwrap_or_else(|| json!({}));
                if let Some(servers) = settings.get_mut("mcpServers").and_then(Value::as_object_mut) {
                    servers.remove("savant");
                }
                let text = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())? + "\n";
                write_with_backup(&path, &text)?;
            }
            Desktop::ChatGpt => {
                let current = fs::read_to_string(&path).map_err(|e| e.to_string())?;
                write_with_backup(&path, &without_savant(&current))?;
            }
        }
    }
    status(client).ok_or_else(|| "Couldn't read the app's settings.".to_owned())
}

fn unreadable(path: &Path) -> String {
    format!(
        "Savant didn't change {} because it couldn't read it. Fix or remove that file, then try again.",
        path.display()
    )
}

/// The settings, `None` if there's no file yet. An unreadable file is an error, never overwritten.
fn read_json(path: &Path) -> Result<Option<Value>, String> {
    match fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(None),
        Ok(text) => serde_json::from_str(&text).map(Some).map_err(|_| unreadable(path)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// Whether `args` run Savant for `client` and `command` exists.
fn runs_savant_for(command: Option<&str>, args: &[String], client: &str) -> bool {
    let for_client = args.windows(2).any(|w| w[0] == "--client" && w[1] == client);
    for_client && command.is_some_and(|c| Path::new(c).exists())
}

fn json_entry_works(settings: &Value, client: &str) -> bool {
    let Some(entry) = settings.pointer("/mcpServers/savant") else { return false };
    let args: Vec<String> = entry
        .get("args")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| a.as_str().map(str::to_owned))
        .collect();
    runs_savant_for(entry.get("command").and_then(Value::as_str), &args, client)
}

fn toml_entry_works(text: &str, client: &str) -> bool {
    let Ok(table) = text.parse::<toml::Table>() else { return false };
    let Some(entry) = table.get("mcp_servers").and_then(|s| s.get("savant")) else { return false };
    let args: Vec<String> = entry
        .get("args")
        .and_then(|a| a.as_array())
        .into_iter()
        .flatten()
        .filter_map(|a| a.as_str().map(str::to_owned))
        .collect();
    runs_savant_for(entry.get("command").and_then(|c| c.as_str()), &args, client)
}

/// The TOML without Savant's table (`[mcp_servers.savant]` and any of its sub-tables).
fn without_savant(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            let header = t.trim_start_matches('[').trim_end_matches(']').trim();
            skipping = header == "mcp_servers.savant" || header.starts_with("mcp_servers.savant.");
        }
        if !skipping {
            out.push(line);
        }
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    if out.is_empty() { String::new() } else { out.join("\n") + "\n" }
}

/// Writes `text` to `path`, keeping a copy of the file as it was before Savant first changed it.
fn write_with_backup(path: &Path, text: &str) -> Result<(), String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if path.exists() {
        let backup = path.with_file_name(format!("{name}.before-savant"));
        if !backup.exists() {
            fs::copy(path, &backup).map_err(|e| e.to_string())?;
        }
    } else if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let partial = path.with_file_name(format!("{name}.savant-partial"));
    fs::write(&partial, text).map_err(|e| e.to_string())?;
    fs::rename(&partial, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn savants_table_is_replaced_and_everything_else_kept() {
        let before = "# my settings\nmodel = \"o3\"\n\n[mcp_servers.node_repl]\ncommand = \"node\"\n\n[mcp_servers.savant]\ncommand = \"/old/savant\"\nargs = []\n\n[mcp_servers.savant.env]\nX = \"1\"\n\n[profiles.work]\nmodel = \"x\"\n";
        let after = without_savant(before);
        assert!(
            after.contains("# my settings")
                && after.contains("[mcp_servers.node_repl]")
                && after.contains("[profiles.work]")
        );
        assert!(!after.contains("savant"), "{after}");
        assert!(after.parse::<toml::Table>().is_ok());
    }

    #[test]
    fn an_entry_works_only_for_its_app_and_an_existing_savant() {
        let exe = std::env::current_exe().unwrap_or_default();
        let settings =
            json!({ "mcpServers": { "savant": { "command": exe, "args": ["mcp", "--client", "claude-desktop"] } } });
        assert!(json_entry_works(&settings, "claude-desktop"));
        assert!(!json_entry_works(&settings, "chatgpt"));
        let gone = json!({ "mcpServers": { "savant": { "command": "/no/such/savant", "args": ["--client", "claude-desktop"] } } });
        assert!(!json_entry_works(&gone, "claude-desktop"));
    }
}
