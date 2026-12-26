//! Who is looking: you (everything) or an AI app (only its allowed folders).
//!
//! A folder an app may not read doesn't exist for it: it never appears in `ls`, `find` or `grep`,
//! and naming it directly gives "not found", the same as a folder that really doesn't exist.

use crate::{
    Config, Drive, Error, Result, VPath,
    modes::{self, Mode},
};

#[derive(Debug, Clone)]
pub enum Access {
    Owner,
    Client { id: String, name: String, allow: Vec<VPath>, deny: Vec<VPath> },
}

impl Access {
    pub fn for_client(config: &Config, id: &str) -> Result<Self> {
        let client = config.client(id).ok_or_else(|| Error::UnknownClient(id.to_owned()))?;
        let parse_all = |paths: &[String]| paths.iter().map(|p| VPath::parse(p)).collect::<Result<Vec<_>>>();
        Ok(Self::Client {
            id: client.id.clone(),
            name: client.name.clone(),
            allow: parse_all(&client.allow)?,
            deny: parse_all(&client.deny)?,
        })
    }

    /// May the contents of `path` be read and searched?
    pub fn can_read(&self, path: &VPath) -> bool {
        match self {
            Self::Owner => true,
            // Allow must match exactly (modulo Unicode spelling) so it can't grant more than meant;
            // deny also ignores case so it can never be dodged.
            Self::Client { allow, deny, .. } => {
                allow.iter().any(|a| path.starts_with_nfc(a)) && !deny.iter().any(|d| path.starts_with_folded(d))
            }
        }
    }

    /// Does `path` show up when browsing? True when it is readable, or is a folder on the way to
    /// something readable (so an app allowed `/work/slack` can still open `/` and `/work`).
    pub fn can_see(&self, path: &VPath) -> bool {
        match self {
            Self::Owner => true,
            Self::Client { allow, deny, .. } => {
                let denied = deny.iter().any(|d| path.starts_with_folded(d));
                !denied && allow.iter().any(|a| path.starts_with_nfc(a) || a.starts_with_nfc(path))
            }
        }
    }

    /// Drive-aware checks used at every tool read boundary. Fail closed on broken settings.
    pub fn can_read_in(&self, drive: &Drive, path: &VPath) -> bool {
        self.can_read(path) && self.mode_visible(drive, path)
    }

    pub fn can_see_in(&self, drive: &Drive, path: &VPath) -> bool {
        self.can_see(path) && self.mode_visible(drive, path)
    }

    fn mode_visible(&self, drive: &Drive, path: &VPath) -> bool {
        matches!(self, Self::Owner) || modes::mode_of(drive, path).is_ok_and(|m| m != Mode::Excluded)
    }

    /// Archive is optional for AI searches; the owner always sees every mode.
    pub fn can_search_in(&self, drive: &Drive, path: &VPath, include_archive: bool) -> bool {
        self.can_read_in(drive, path)
            && (matches!(self, Self::Owner)
                || include_archive
                || modes::mode_of(drive, path).is_ok_and(|m| m == Mode::Active))
    }

    /// Whether a live search could return an allowed item, including nearer mode settings.
    pub(crate) fn can_search_below(&self, drive: &Drive, path: &VPath, include_archive: bool) -> bool {
        if !self.can_see(path) {
            return false;
        }
        matches!(self, Self::Owner)
            || modes::mode_of(drive, path).is_ok_and(|m| m == Mode::Active || (m == Mode::Archive && include_archive))
            || modes::settings_below(drive, path)
                .is_ok_and(|settings| settings.iter().any(|at| self.can_search_in(drive, at, include_archive)))
    }

    pub fn client_id(&self) -> Option<&str> {
        match self {
            Self::Owner => None,
            Self::Client { id, .. } => Some(id),
        }
    }

    /// How this caller appears in the activity log.
    pub fn label(&self) -> &str {
        match self {
            Self::Owner => "you",
            Self::Client { id, .. } => id,
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            Self::Owner => "You",
            Self::Client { name, .. } => name,
        }
    }

    /// Plain-language summary of what this caller can see.
    pub fn describe(&self) -> String {
        match self {
            Self::Owner => "You can see the whole drive.".to_owned(),
            Self::Client { name, allow, deny, .. } => {
                let list = |paths: &[VPath]| paths.iter().map(|p| format!("  {p}")).collect::<Vec<_>>().join("\n");
                let mut out = if allow.is_empty() {
                    format!("{name} can't see anything in this drive yet.")
                } else {
                    format!("{name} can see:\n{}", list(allow))
                };
                if !deny.is_empty() {
                    out.push_str(&format!("\nexcept:\n{}", list(deny)));
                }
                out
            }
        }
    }
}

/// Owner-only inspection helpers. These are deliberately not exposed as AI tools: withheld
/// paths belong to the owner, and must never be included in a response to an AI app.
#[derive(Debug, serde::Serialize)]
pub struct AppSummary {
    pub visible_files: u64,
    pub hidden_files: u64,
    pub notes: Option<String>,
    pub revoked: bool,
}

pub fn app_summary(drive: &Drive, app: &str) -> Result<AppSummary> {
    let config = drive.config()?;
    let access = Access::for_client(&config, app)?;
    let client = config.client(app).ok_or_else(|| Error::UnknownClient(app.into()))?;
    let mut visible_files = 0;
    let mut hidden_files = 0;
    for (path, _, meta) in crate::tools::walk(drive, &Access::Owner, &VPath::root()) {
        if meta.is_file() {
            if access.can_read_in(drive, &path) {
                visible_files += 1;
            } else {
                hidden_files += 1;
            }
        }
    }
    Ok(AppSummary { visible_files, hidden_files, notes: client.notes.clone(), revoked: client.revoked_allow.is_some() })
}

/// Per-file permissions for the owner's preview. Never expose this through MCP or Ask tools.
#[derive(Debug, serde::Serialize)]
pub struct FileAccess {
    pub id: String,
    pub name: String,
    pub readable: bool,
    pub reason: &'static str,
}

pub fn file_access(drive: &Drive, path: &VPath) -> Result<Vec<FileAccess>> {
    // Resolve spelling and reject missing paths and links using the same boundary as reads.
    let stat = crate::tools::stat(drive, &Access::Owner, path)?;
    let config = drive.config()?;
    let mode = modes::mode_of(drive, &stat.path)?;
    config
        .clients
        .iter()
        .map(|client| {
            let access = Access::for_client(&config, &client.id)?;
            let (readable, reason) = if !access.can_read(&stat.path) {
                (false, "Outside its permissions")
            } else {
                match mode {
                    Mode::Excluded => (false, "Excluded from AI"),
                    Mode::Archive => (true, "Archived: only when asked"),
                    Mode::Active => (true, "Within its permissions"),
                }
            };
            Ok(FileAccess { id: client.id.clone(), name: client.name.clone(), readable, reason })
        })
        .collect()
}

#[derive(Debug, serde::Serialize)]
pub struct WithheldFile {
    pub path: VPath,
    pub reason: &'static str,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct TestDrive {
    pub shared: Vec<crate::tools::GrepMatch>,
    pub withheld: Vec<WithheldFile>,
    pub truncated: bool,
}

/// Preview the real app search, then separately search as the owner to explain withheld files.
/// Only the owner receives this comparison; nothing is sent to an AI model.
pub fn test_drive(drive: &Drive, app: &str, query: &str) -> Result<TestDrive> {
    use crate::{activity, tools};
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 500 {
        return Err(Error::Config("enter search words of up to 500 characters".into()));
    }
    let access = Access::for_client(&drive.config()?, app)?;
    let options = tools::GrepOptions { max_matches: 300, max_per_file: 3, ..tools::GrepOptions::new(query) };
    let mut result = TestDrive::default();
    match tools::grep(drive, &access, &options) {
        Ok(shared) => {
            result.shared = shared.matches;
            result.truncated = shared.truncated;
        }
        // An app with no visible root has no results, exactly as with the real tool.
        Err(Error::NotFound(_)) => {}
        Err(error) => return Err(error),
    }
    let owner = tools::grep(
        drive,
        &Access::Owner,
        &tools::GrepOptions { output: tools::GrepOutput::Files, max_matches: 100, ..tools::GrepOptions::new(query) },
    )?;
    result.truncated |= owner.truncated;
    for hit in owner.files {
        let reason = if !access.can_read(&hit.path) {
            Some("Outside its permissions")
        } else {
            match modes::mode_of(drive, &hit.path)? {
                Mode::Excluded => Some("Excluded from AI"),
                Mode::Archive => Some("Archived"),
                Mode::Active => None,
            }
        };
        if let Some(reason) = reason {
            result.withheld.push(WithheldFile { path: hit.path, reason });
        }
    }
    let mut event = activity::Event::new("you", "test_drive", format!("Tested {app}'s access for “{query}”"));
    event.paths = result.shared.iter().map(|hit| hit.path.to_string()).collect();
    activity::record(drive, event)?;
    Ok(result)
}

pub fn revoke_app(config: &mut Config, app: &str) -> Result<()> {
    let client = config.client_mut(app).ok_or_else(|| Error::UnknownClient(app.into()))?;
    if client.revoked_allow.is_none() {
        client.revoked_allow = Some(std::mem::take(&mut client.allow));
        client.revoked_deny = client.deny.clone();
        client.revoked_notes = client.notes.take();
        client.revoked_write = std::mem::take(&mut client.write);
    }
    client.allow.clear();
    client.write.clear();
    client.notes = None;
    Ok(())
}

/// Giving an app access again after a revoke starts from what's given now: the rules saved when
/// it was revoked are dropped.
pub fn forget_revoked(client: &mut crate::ClientDef) {
    client.revoked_allow = None;
    client.revoked_deny.clear();
    client.revoked_notes = None;
    client.revoked_write.clear();
}

pub fn restore_app(config: &mut Config, app: &str) -> Result<()> {
    // Validate a copy before changing anything; stale folders from deleted vaults stay removed.
    let mut restored = config.clone();
    let retired = config.retired_vaults.iter().map(|v| VPath::root().join(v)).collect::<Result<Vec<_>>>()?;
    let client = restored.client_mut(app).ok_or_else(|| Error::UnknownClient(app.into()))?;
    if let Some(allow) = client.revoked_allow.take() {
        let exists = |s: &String| VPath::parse(s).is_ok_and(|p| !retired.iter().any(|v| p.starts_with_folded(v)));
        client.allow = allow.into_iter().filter(exists).collect();
        client.deny = std::mem::take(&mut client.revoked_deny).into_iter().filter(exists).collect();
        client.notes = client.revoked_notes.take().filter(exists);
        client.write = std::mem::take(&mut client.revoked_write).into_iter().filter(exists).collect();
    }
    restored.validate()?;
    *config = restored;
    Ok(())
}

/// Same notes setting as the CLI: grant reading of the destination as well as adding files.
/// Turning it off leaves those files and their read permissions alone.
pub fn set_app_notes(drive: &Drive, config: &mut Config, app: &str, folder: Option<&str>) -> Result<()> {
    let mut next = config.clone();
    let folder = folder.map(VPath::parse).transpose()?;
    if let Some(path) = &folder {
        if path.is_root() || path.vault().is_none_or(|v| config.vault(v).is_none()) {
            return Err(Error::Config("choose a vault, or a folder inside one, like /personal/notes".into()));
        }
        if crate::live::mount_of(drive, path).is_some() {
            return Err(Error::Config("choose a folder stored in this drive".into()));
        }
        // Check each existing ancestor without following links; future folders are allowed.
        let mut at = VPath::root();
        for part in path.parts() {
            at = at.join(part)?;
            match std::fs::symlink_metadata(drive.os_path(&at)) {
                Ok(meta) if !meta.is_dir() => {
                    return Err(Error::Config("choose a plain folder, not a file or link".into()));
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => return Err(e.into()),
            }
        }
    }
    let readable = folder.as_ref().is_some_and(|p| Access::for_client(config, app).is_ok_and(|a| a.can_read(p)));
    let client = next.client_mut(app).ok_or_else(|| Error::UnknownClient(app.into()))?;
    if client.revoked_allow.is_some() {
        return Err(Error::Config("restore this app's access first".into()));
    }
    client.notes = folder.as_ref().map(ToString::to_string);
    if let Some(folder) = folder.filter(|_| !readable) {
        let folder = folder.to_string();
        client.allow.push(folder.clone());
        client.deny.retain(|d| d != &folder);
    }
    next.validate()?;
    *config = next;
    Ok(())
}

/// Validate the whole form before the existing vault writer creates anything.
pub fn create_vault(drive: &Drive, name: &str, icon: &str, description: &str, isolated: bool) -> Result<String> {
    let mut preview = drive.config()?;
    let candidate = preview.add_vault(name)?;
    update_vault(&mut preview, &candidate.id, name, icon, description, isolated)?;
    let vault = drive.add_vault(name)?;
    // Read again rather than overwriting settings from before the folder was created.
    let mut config = drive.config()?;
    update_vault(&mut config, &vault.id, name, icon, description, isolated)?;
    drive.save_config(&config)?;
    Ok(vault.id)
}

/// Edits only the vault's presentation and search setting; its folder and id stay the same.
pub fn update_vault(
    config: &mut Config,
    id: &str,
    name: &str,
    icon: &str,
    description: &str,
    isolated: bool,
) -> Result<()> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
        return Err(Error::Config("a vault needs a name of up to 40 characters".into()));
    }
    if config.vaults.iter().any(|v| v.id != id && crate::vpath::fold(&v.name) == crate::vpath::fold(&name)) {
        return Err(Error::Config(format!("there's already a vault called {name}")));
    }
    if !["folder", "house", "heart", "graduation", "plane", "rocket", "briefcase", "user"].contains(&icon) {
        return Err(Error::Config("choose one of the eight vault icons".into()));
    }
    let description = description.trim();
    if description.chars().count() > 80 || description.chars().any(char::is_control) {
        return Err(Error::Config("a vault description is one line of up to 80 characters".into()));
    }
    VPath::root().join(id)?;
    let vault = config.vaults.iter_mut().find(|v| v.id == id).ok_or_else(|| Error::UnknownVault(id.into()))?;
    vault.name = name;
    vault.icon = Some(icon.into());
    vault.description = description.into();
    vault.isolated = isolated;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_access_explains_permissions_modes_and_revocation() {
        let dir = tempfile::tempdir().expect("temporary folder");
        let drive = Drive::init(dir.path()).expect("drive");
        let path = p("/personal/example.txt");
        std::fs::write(drive.os_path(&path), "example").expect("file");
        let mut config = drive.config().expect("config");
        for (id, allow, deny) in [
            ("allowed", vec!["/personal"], vec![]),
            ("denied", vec!["/personal"], vec!["/personal/example.txt"]),
            ("outside", vec![], vec![]),
        ] {
            config.clients.push(crate::ClientDef {
                id: id.into(),
                name: id.into(),
                allow: allow.into_iter().map(String::from).collect(),
                deny: deny.into_iter().map(String::from).collect(),
                ..Default::default()
            });
        }
        drive.save_config(&config).expect("save");
        for (mode, readable, reason) in [
            (Mode::Active, true, "Within its permissions"),
            (Mode::Archive, true, "Archived: only when asked"),
            (Mode::Excluded, false, "Excluded from AI"),
        ] {
            modes::set_mode(&drive, &p("/personal"), mode).expect("mode");
            let result = file_access(&drive, &path).expect("access");
            assert_eq!(result.len(), 3);
            assert_eq!((result[0].readable, result[0].reason), (readable, reason));
            for app in &result[1..] {
                assert!(!app.readable);
                assert_eq!(app.reason, "Outside its permissions");
            }
        }
        // A nearer setting wins, and permission changes are read afresh.
        modes::set_mode(&drive, &path, Mode::Archive).expect("archive exception");
        assert!(file_access(&drive, &path).expect("access")[0].readable);
        revoke_app(&mut config, "allowed").expect("revoke");
        drive.save_config(&config).expect("save");
        assert!(!file_access(&drive, &path).expect("access")[0].readable);
        assert!(matches!(file_access(&drive, &p("/personal/missing.txt")), Err(Error::NotFound(_))));
    }

    #[cfg(unix)]
    #[test]
    fn file_access_does_not_follow_links() {
        let dir = tempfile::tempdir().expect("temporary folder");
        let drive = Drive::init(dir.path()).expect("drive");
        let path = p("/personal/link");
        std::os::unix::fs::symlink(drive.root(), drive.os_path(&path)).expect("link");
        assert!(matches!(file_access(&drive, &path), Err(Error::NotFound(_))));
    }

    fn client(allow: &[&str], deny: &[&str]) -> Access {
        let parse = |v: &[&str]| v.iter().map(|p| VPath::parse(p).expect("path")).collect();
        Access::Client {
            id: "claude-desktop".into(),
            name: "Claude Desktop".into(),
            allow: parse(allow),
            deny: parse(deny),
        }
    }

    fn p(s: &str) -> VPath {
        VPath::parse(s).expect("path")
    }

    #[test]
    fn an_app_reads_only_inside_its_allowed_folders() {
        let claude = client(&["/startup"], &[]);
        assert!(claude.can_read(&p("/startup/gmail/alex@savant.ai")));
        assert!(!claude.can_read(&p("/personal/gmail")));
        assert!(!claude.can_read(&VPath::root()));
    }

    #[test]
    fn folders_on_the_way_to_an_allowed_folder_are_visible_but_not_readable() {
        let claude = client(&["/work/slack"], &[]);
        assert!(claude.can_see(&VPath::root()));
        assert!(claude.can_see(&p("/work")));
        assert!(!claude.can_read(&p("/work")));
        assert!(!claude.can_see(&p("/work/gmail")));
    }

    #[test]
    fn deny_always_wins_over_allow() {
        let claude = client(&["/work"], &["/work/gmail"]);
        assert!(claude.can_read(&p("/work/slack/general.md")));
        assert!(!claude.can_read(&p("/work/gmail/alex@fieldstone.io")));
        assert!(!claude.can_see(&p("/work/gmail")));

        let blocked = client(&["/work/slack"], &["/work"]);
        assert!(!blocked.can_see(&p("/work")));
        assert!(!blocked.can_read(&p("/work/slack")));
    }

    #[test]
    fn deny_cannot_be_dodged_by_case_or_unicode_spelling() {
        let app = client(&["/work"], &["/work/gmail", "/work/caf\u{e9}"]);
        assert!(!app.can_read(&p("/work/GMAIL/acct/msg.md")));
        assert!(!app.can_see(&p("/work/Gmail")));
        assert!(!app.can_read(&p("/work/cafe\u{301}/menu.txt")));
        assert!(!app.can_read(&p("/work/CAF\u{c9}/menu.txt")));
        assert!(app.can_read(&p("/work/slack/general.md")));
    }

    #[test]
    fn allow_does_not_stretch_to_other_case() {
        let app = client(&["/work/slack"], &[]);
        assert!(!app.can_read(&p("/work/SLACK/general.md")));
    }

    #[test]
    fn a_new_app_with_no_folders_sees_nothing() {
        let app = client(&[], &[]);
        assert!(!app.can_see(&VPath::root()));
        assert!(app.describe().contains("can't see anything"));
    }

    #[test]
    fn you_see_everything() {
        assert!(Access::Owner.can_read(&p("/work/gmail")));
        assert!(Access::Owner.can_see(&VPath::root()));
    }
}
