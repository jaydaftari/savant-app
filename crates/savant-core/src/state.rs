//! What each import has already brought in, so running it again only adds what's new.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::drive::write_atomic;
use crate::{Drive, Error, Result, naming};

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SourceState {
    #[serde(default)]
    pub items: BTreeMap<String, ItemState>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ItemState {
    /// Drive path the item was filed under.
    pub path: String,
    /// Changes when the item changes upstream (e.g. a chat's last-updated time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl SourceState {
    /// The saved state, plus anything recorded in the journal since (after a crash).
    pub fn load(drive: &Drive, key: &str) -> Result<Self> {
        let mut state: Self = match fs::read_to_string(state_file(drive, key)) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| Error::Import(format!("sync state for {key}: {e}")))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e.into()),
        };
        if let Ok(journal) = fs::read_to_string(journal_file(drive, key)) {
            for line in journal.lines() {
                if let Ok((id, item)) = serde_json::from_str::<(String, ItemState)>(line) {
                    state.items.insert(id, item);
                }
            }
        }
        Ok(state)
    }

    /// Records one item right away (appended to the journal), so it's never filed twice even if
    /// the import stops before `save`.
    pub fn record(&mut self, drive: &Drive, key: &str, id: String, item: ItemState) -> Result<()> {
        drive.ensure_open()?;
        let mut line = serde_json::to_string(&(&id, &item)).map_err(|e| Error::Import(e.to_string()))?;
        line.push('\n');
        fs::create_dir_all(drive.state_dir())?;
        fs::OpenOptions::new().create(true).append(true).open(journal_file(drive, key))?.write_all(line.as_bytes())?;
        self.items.insert(id, item);
        Ok(())
    }

    /// Writes the whole state and clears the journal.
    pub fn save(&self, drive: &Drive, key: &str) -> Result<()> {
        drive.ensure_open()?;
        let json = serde_json::to_vec_pretty(self).map_err(|e| Error::Import(e.to_string()))?;
        write_atomic(&state_file(drive, key), &json)?;
        match fs::remove_file(journal_file(drive, key)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

fn state_file(drive: &Drive, key: &str) -> PathBuf {
    drive.state_dir().join(format!("{}.json", naming::sanitize(key, 150)))
}

fn journal_file(drive: &Drive, key: &str) -> PathBuf {
    drive.state_dir().join(format!("{}.journal", naming::sanitize(key, 150)))
}
