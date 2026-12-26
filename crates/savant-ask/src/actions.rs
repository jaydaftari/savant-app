//! What Ask can do besides reading, like Claude Code: save a file, make a folder, rename, move,
//! copy, move to the Trash. Every one waits for the person to allow it ([`Approvals`]): the model
//! reads emails and documents that anyone could have written, so nothing it decides to change happens
//! without a yes. They're offered only when the caller passes an `Approvals` (the app's chat does;
//! the command line doesn't), only inside the vaults chosen for the question, and every one goes to
//! the activity log. Nothing sends or fetches anything.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use savant_core::{Access, Drive, VPath, activity, manage, tools};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::Event;

/// The tools that change the drive.
pub const ACTIONS: &[&str] = &["save_file", "make_folder", "rename", "move", "copy", "trash"];

pub fn is_action(name: &str) -> bool {
    ACTIONS.contains(&name)
}

/// Actions waiting for the person's answer, by request id. The app keeps one and answers through
/// [`Approvals::decide`] when the person clicks Allow or Don't allow.
#[derive(Clone, Default)]
pub struct Approvals {
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
}

impl std::fmt::Debug for Approvals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Approvals")
    }
}

impl Approvals {
    /// Answers the request `id`; false if nothing was waiting for it.
    pub fn decide(&self, id: &str, allow: bool) -> bool {
        let sender = self.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
        sender.is_some_and(|s| s.send(allow).is_ok())
    }

    fn wait_for(&self, id: &str) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).insert(id.to_owned(), tx);
        rx
    }

    fn forget(&self, id: &str) {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).remove(id);
    }
}

/// The action tools, for the tool list (Claude's shape: name, description, input_schema).
pub(crate) fn definitions() -> Vec<Value> {
    let paths = json!({ "type": "array", "items": { "type": "string" }, "description": "Files or folders, e.g. [\"/personal/notes/a.md\"]." });
    vec![
        json!({
            "name": "save_file",
            "description": "Save a new text file (Markdown, CSV, a draft…) in the drive, after the user allows it. Never replaces a file: a taken name gets a number.",
            "input_schema": { "type": "object", "properties": {
                "folder": { "type": "string", "description": "Folder to save in, e.g. \"/personal/Notes\"." },
                "name": { "type": "string", "description": "File name with its extension, e.g. \"Trip plan.md\"." },
                "text": { "type": "string", "description": "The whole content." }
            }, "required": ["folder", "name", "text"] }
        }),
        json!({
            "name": "make_folder",
            "description": "Make a new folder, after the user allows it.",
            "input_schema": { "type": "object", "properties": {
                "parent": { "type": "string", "description": "Folder to make it in, e.g. \"/personal\"." },
                "name": { "type": "string" }
            }, "required": ["parent", "name"] }
        }),
        json!({
            "name": "rename",
            "description": "Rename a file or folder, after the user allows it.",
            "input_schema": { "type": "object", "properties": {
                "path": { "type": "string" }, "name": { "type": "string", "description": "The new name, with the extension for a file." }
            }, "required": ["path", "name"] }
        }),
        json!({
            "name": "move",
            "description": "Move files or folders into another folder, after the user allows it.",
            "input_schema": { "type": "object", "properties": { "paths": paths, "to": { "type": "string" } }, "required": ["paths", "to"] }
        }),
        json!({
            "name": "copy",
            "description": "Copy files or folders into another folder, after the user allows it.",
            "input_schema": { "type": "object", "properties": { "paths": paths, "to": { "type": "string" } }, "required": ["paths", "to"] }
        }),
        json!({
            "name": "trash",
            "description": "Move files or folders to the Mac's Trash (they can be put back from there), after the user allows it.",
            "input_schema": { "type": "object", "properties": { "paths": paths }, "required": ["paths"] }
        }),
    ]
}

fn text(input: &Value, key: &str) -> String {
    input.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn list(input: &Value) -> Vec<String> {
    input
        .get("paths")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().map(str::to_owned))
        .collect()
}

fn name_of(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

fn items(paths: &[String]) -> String {
    match paths {
        [one] => format!("“{}”", name_of(one)),
        many => format!("{} items", many.len()),
    }
}

/// What an action does, in plain words ("Save “Trip plan.md” in Notes").
pub(crate) fn describe(name: &str, input: &Value) -> String {
    match name {
        "save_file" => format!("Save “{}” in {}", text(input, "name"), text(input, "folder")),
        "make_folder" => format!("Make the folder “{}” in {}", text(input, "name"), text(input, "parent")),
        "rename" => format!("Rename “{}” to “{}”", name_of(&text(input, "path")), text(input, "name")),
        "move" => format!("Move {} to {}", items(&list(input)), text(input, "to")),
        "copy" => format!("Copy {} to {}", items(&list(input)), text(input, "to")),
        "trash" => format!("Move {} to the Trash", items(&list(input))),
        other => other.to_owned(),
    }
}

/// More about an action, for the person deciding: the start of a file, or every path.
fn detail(name: &str, input: &Value) -> String {
    match name {
        "save_file" => {
            let content = text(input, "text");
            let preview: String = content.chars().take(400).collect();
            if content.chars().count() > 400 { format!("{preview}…") } else { preview }
        }
        "rename" => text(input, "path"),
        "move" | "copy" | "trash" => list(input).join("\n"),
        _ => String::new(),
    }
}

/// Asks the person, then (if they allow it) does the action. Returns what to tell the model, and
/// whether it failed or was refused.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_step(
    drive: &Drive,
    access: &Access,
    id: &str,
    name: &str,
    input: &Value,
    on_event: &(dyn Fn(Event<'_>) + Send + Sync),
    approvals: Option<&Approvals>,
    stop: &AtomicBool,
    cited: &mut Vec<String>,
) -> (String, bool) {
    let label = describe(name, input);
    let Some(approvals) = approvals else {
        return ("Changing files isn't available here: tell the user what you'd change instead.".into(), true);
    };
    let mut answer = approvals.wait_for(id);
    on_event(Event::Approval { id, label: &label, detail: &detail(name, input) });
    let allowed = loop {
        if stop.load(Ordering::Relaxed) {
            approvals.forget(id);
            break false;
        }
        match tokio::time::timeout(Duration::from_millis(250), &mut answer).await {
            Ok(decision) => break decision.unwrap_or(false),
            Err(_) => continue,
        }
    };
    if !allowed {
        let mut event = activity::Event::new(crate::CLIENT_ID, name, label.clone());
        event.error = Some("not allowed by the person".into());
        let _ = activity::record(drive, event);
        return ("The user didn't allow this, so nothing changed. Don't try another way to do it; say what you would have done.".into(), true);
    }
    on_event(Event::Step { id, name, label: &label, path: None });
    let (drive, access, tool, args) = (drive.clone(), access.clone(), name.to_owned(), input.clone());
    let outcome = tokio::task::spawn_blocking(move || act(&drive, &access, &tool, &args))
        .await
        .unwrap_or_else(|e| Err(savant_core::Error::Import(format!("the action crashed: {e}"))));
    match outcome {
        Ok((text, paths)) => {
            cited.extend(paths);
            (text, false)
        }
        Err(e) => (e.to_string(), true),
    }
}

/// A path the question may touch: inside its vaults, and not excluded from AI (storage modes).
fn allowed(drive: &Drive, access: &Access, raw: &str) -> savant_core::Result<VPath> {
    let path = VPath::parse(raw)?;
    if access.can_read_in(drive, &path) { Ok(path) } else { Err(savant_core::Error::NotFound(raw.to_owned())) }
}

/// Does the action (already allowed), logged under Ask.
fn act(drive: &Drive, access: &Access, name: &str, input: &Value) -> savant_core::Result<(String, Vec<String>)> {
    let mut event = activity::Event::new(crate::CLIENT_ID, name, describe(name, input));
    let result = (|| -> savant_core::Result<(String, Vec<String>)> {
        match name {
            "save_file" => {
                let folder = allowed(drive, access, &text(input, "folder"))?;
                let path = manage::create_file(drive, &folder, &text(input, "name"), text(input, "text").as_bytes())?;
                Ok((format!("Saved as {path}"), vec![path.to_string()]))
            }
            "make_folder" => {
                let parent = allowed(drive, access, &text(input, "parent"))?;
                let path = manage::new_folder(drive, &parent, &text(input, "name"))?;
                Ok((format!("Made {path}"), vec![path.to_string()]))
            }
            "rename" => {
                let path = allowed(drive, access, &text(input, "path"))?;
                tools::stat(drive, access, &path)?;
                let to = manage::rename(drive, &path, &text(input, "name"))?;
                Ok((format!("Renamed to {to}"), vec![to.to_string()]))
            }
            "move" | "copy" => {
                let to = allowed(drive, access, &text(input, "to"))?;
                let mut done = Vec::new();
                for raw in list(input) {
                    let path = allowed(drive, access, &raw)?;
                    tools::stat(drive, access, &path)?;
                    let landed = if name == "move" {
                        manage::move_into(drive, &path, &to)?
                    } else {
                        manage::copy_into(drive, &path, &to)?
                    };
                    done.push(landed.to_string());
                }
                let verb = if name == "move" { "Moved" } else { "Copied" };
                Ok((format!("{verb}:\n{}", done.join("\n")), done))
            }
            "trash" => {
                let mut done = Vec::new();
                for raw in list(input) {
                    let path = allowed(drive, access, &raw)?;
                    tools::stat(drive, access, &path)?;
                    manage::trash(drive, &path)?;
                    done.push(path.to_string());
                }
                Ok((format!("Moved to the Trash:\n{}", done.join("\n")), Vec::new()))
            }
            other => Err(savant_core::Error::Import(format!("there's no action called {other}"))),
        }
    })();
    match &result {
        Ok((_, paths)) => event.paths = paths.clone(),
        Err(e) => event.error = Some(e.to_string()),
    }
    let _ = activity::record(drive, event);
    result
}
