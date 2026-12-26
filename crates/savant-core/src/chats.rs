//! Ask's conversations, kept in the drive so they're there next time (and locked with it when the
//! drive is encrypted): one JSON file each, `.savant/chats/<id>.json`, out of sight of AI apps.
//!
//! A conversation is a tree, not a list. Every message names the one it answers (`parent`), so
//! asking for another answer, or editing a question and asking again, adds a sibling instead of
//! replacing anything, and the person can flip between versions. `current` is the newest message
//! of the version on screen; [`Chat::branch`] walks from it back to the start, which is what's
//! shown and what goes to the model.
//!
//! An answer is kept as its parts in order: the tools the model ran (with what they returned) and
//! its text, so a follow-up can build on what was already found instead of searching again.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Drive, Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

/// A piece of a message: text, or a tool the model ran and what it returned.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Part {
    Text {
        text: String,
    },
    Tool {
        /// The model's id for the call, kept so the call and its result pair up when replayed.
        id: String,
        name: String,
        args: Value,
        output: String,
        #[serde(default)]
        error: bool,
        /// What it did, in plain words ("Searched for “invoice”").
        #[serde(default)]
        label: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    /// The message this one follows; `None` for the first question.
    #[serde(default)]
    pub parent: Option<String>,
    pub role: Role,
    #[serde(default)]
    pub parts: Vec<Part>,
    /// When it was written (RFC 3339).
    pub at: String,
    /// A question: the vaults it may read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope: Vec<String>,
    /// An answer: who wrote it and with what.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// An answer: the files it relied on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// An answer stopped part-way (by the person, or cut short), or why there's no answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    /// An answer: how long it took, in milliseconds, from when it was asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub took_ms: Option<u64>,
    /// An answer: the tokens the AI service counted for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<Tokens>,
}

/// Tokens an answer used, as the AI service counted them: sent to it and written by it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
}

impl Message {
    pub fn new(role: Role, parent: Option<String>, parts: Vec<Part>) -> Self {
        Message {
            id: new_id(),
            parent,
            role,
            parts,
            at: now(),
            scope: Vec::new(),
            model: None,
            model_name: None,
            provider: None,
            sources: Vec::new(),
            note: None,
            failed: false,
            took_ms: None,
            tokens: None,
        }
    }

    /// Its text parts, joined.
    pub fn text(&self) -> String {
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Text { text } => Some(text.as_str()),
                Part::Tool { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chat {
    pub id: String,
    pub title: String,
    pub created: String,
    pub updated: String,
    /// The newest message of the version on screen.
    #[serde(default)]
    pub current: Option<String>,
    #[serde(default)]
    pub messages: Vec<Message>,
}

/// A conversation in the list: enough to show and sort it.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub id: String,
    pub title: String,
    pub updated: String,
}

impl Chat {
    pub fn new(title: &str) -> Self {
        let at = now();
        Chat {
            id: new_id(),
            title: title.to_owned(),
            created: at.clone(),
            updated: at,
            current: None,
            messages: Vec::new(),
        }
    }

    pub fn get(&self, id: &str) -> Option<&Message> {
        self.messages.iter().find(|m| m.id == id)
    }

    /// Adds a message and makes it the newest of the version on screen.
    pub fn push(&mut self, message: Message) -> String {
        let id = message.id.clone();
        self.messages.push(message);
        self.current = Some(id.clone());
        self.updated = now();
        id
    }

    /// The messages from the start down to `leaf`, in order.
    pub fn branch(&self, leaf: &str) -> Vec<&Message> {
        let mut out = Vec::new();
        let mut at = self.get(leaf);
        while let Some(message) = at {
            // A loop in a damaged file can't hang this.
            if out.len() > self.messages.len() {
                break;
            }
            out.push(message);
            at = message.parent.as_deref().and_then(|p| self.get(p));
        }
        out.reverse();
        out
    }

    /// The version on screen.
    pub fn current_branch(&self) -> Vec<&Message> {
        self.current.as_deref().map(|leaf| self.branch(leaf)).unwrap_or_default()
    }

    /// Messages that follow the same message as `id` (its versions), oldest first, `id` included.
    pub fn siblings(&self, id: &str) -> Vec<&Message> {
        let parent = self.get(id).map(|m| m.parent.clone());
        match parent {
            Some(parent) => self.messages.iter().filter(|m| m.parent == parent).collect(),
            None => Vec::new(),
        }
    }

    /// Shows the version `id` belongs to: from `id` down its newest replies to the end.
    pub fn show(&mut self, id: &str) -> Result<()> {
        if self.get(id).is_none() {
            return Err(Error::NotFound(format!("message {id}")));
        }
        let mut leaf = id.to_owned();
        for _ in 0..=self.messages.len() {
            match self.messages.iter().rev().find(|m| m.parent.as_deref() == Some(leaf.as_str())) {
                Some(child) => leaf = child.id.clone(),
                None => break,
            }
        }
        self.current = Some(leaf);
        Ok(())
    }
}

fn now() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

/// A new id: when (so they sort by time) and a counter, in letters and digits only.
pub fn new_id() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{nanos:x}{:04x}", COUNTER.fetch_add(1, Ordering::Relaxed) & 0xffff)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn dir(drive: &Drive) -> PathBuf {
    drive.internal_dir().join("chats")
}

fn file(drive: &Drive, id: &str) -> Result<PathBuf> {
    if !valid_id(id) {
        return Err(Error::NotFound(format!("conversation {id}")));
    }
    Ok(dir(drive).join(format!("{id}.json")))
}

/// Every conversation, the most recently used first.
pub fn list(drive: &Drive) -> Result<Vec<Summary>> {
    drive.ensure_open()?;
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir(drive)) else { return Ok(out) };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(chat) = fs::read(&path)
            .map_err(Error::from)
            .and_then(|d| serde_json::from_slice::<Chat>(&d).map_err(|e| Error::Import(e.to_string())))
        else {
            continue;
        };
        out.push(Summary { id: chat.id, title: chat.title, updated: chat.updated });
    }
    out.sort_by(|a, b| b.updated.cmp(&a.updated));
    Ok(out)
}

pub fn load(drive: &Drive, id: &str) -> Result<Chat> {
    drive.ensure_open()?;
    let data = fs::read(file(drive, id)?).map_err(|_| Error::NotFound(format!("conversation {id}")))?;
    serde_json::from_slice(&data).map_err(|e| Error::Import(format!("that conversation couldn't be read: {e}")))
}

/// Saves a conversation (all of it, at once: a crash mid-way leaves the last good copy).
pub fn save(drive: &Drive, chat: &Chat) -> Result<()> {
    drive.ensure_open()?;
    let path = file(drive, &chat.id)?;
    fs::create_dir_all(dir(drive))?;
    let partial = path.with_extension("json.partial");
    fs::write(&partial, serde_json::to_vec(chat).map_err(|e| Error::Import(e.to_string()))?)?;
    fs::rename(&partial, &path)?;
    Ok(())
}

pub fn delete(drive: &Drive, id: &str) -> Result<()> {
    drive.ensure_open()?;
    match fs::remove_file(file(drive, id)?) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn text(t: &str) -> Vec<Part> {
        vec![Part::Text { text: t.into() }]
    }

    #[test]
    fn versions_branch_and_the_shown_one_is_what_counts() {
        let mut chat = Chat::new("Trip");
        let q = chat.push(Message::new(Role::User, None, text("Where did I stay in Lisbon?")));
        let a1 = chat.push(Message::new(Role::Assistant, Some(q.clone()), text("Hotel A")));
        let q2 = chat.push(Message::new(Role::User, Some(a1.clone()), text("And the dates?")));
        // Another answer to the first question: a sibling, and now the version on screen.
        let a2 = chat.push(Message::new(Role::Assistant, Some(q.clone()), text("Hotel B")));
        assert_eq!(
            chat.current_branch().iter().map(|m| m.text()).collect::<Vec<_>>(),
            ["Where did I stay in Lisbon?", "Hotel B"]
        );
        assert_eq!(chat.siblings(&a2).len(), 2);
        // Back to the first version: down to its newest reply.
        chat.show(&a1).unwrap();
        assert_eq!(chat.current.as_deref(), Some(q2.as_str()));
        assert_eq!(chat.current_branch().len(), 3);
        assert!(chat.show("nope").is_err());
    }

    #[test]
    fn conversations_are_kept_listed_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let drive = Drive::init(&dir.path().join("Savant")).unwrap();
        let mut chat = Chat::new("Invoices");
        chat.push(Message::new(Role::User, None, text("Latest invoice?")));
        save(&drive, &chat).unwrap();
        assert_eq!(list(&drive).unwrap().iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Invoices"]);
        assert_eq!(load(&drive, &chat.id).unwrap().messages.len(), 1);
        assert!(load(&drive, "../config").is_err(), "an id never names another file");
        delete(&drive, &chat.id).unwrap();
        assert!(list(&drive).unwrap().is_empty());
    }
}
