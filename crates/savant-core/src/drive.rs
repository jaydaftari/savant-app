//! The drive: a folder on disk holding the vaults, plus Savant's hidden `.savant` folder with
//! settings, extracted text, sync state and the activity log.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::config::VaultDef;
use crate::{Config, Error, Link, LinkKind, Result, VPath};

pub const INTERNAL_DIR: &str = ".savant";

#[derive(Debug, Clone)]
pub struct Drive {
    root: PathBuf,
}

impl Drive {
    /// Creates the drive (or completes a partial one) and a folder for each configured vault.
    pub fn init(root: &Path) -> Result<Self> {
        let root = real_root(root)?;
        if encrypted_image(&root).exists() && !root.join(INTERNAL_DIR).join("config.toml").is_file() {
            return Err(Error::Config(
                "an encrypted Savant drive is here — unlock it instead of creating a new one".into(),
            ));
        }
        fs::create_dir_all(root.join(INTERNAL_DIR))?;
        let drive = Self { root };
        if !drive.config_path().is_file() {
            drive.save_config(&Config::default())?;
        }
        for vault in &drive.config()?.vaults {
            fs::create_dir_all(drive.root.join(&vault.id))?;
        }
        Ok(drive)
    }

    /// A new person's drive: it starts with only the persona (see [`crate::persona`]); they make
    /// every other vault. An existing drive is opened as it is, with a persona added if it has none.
    pub fn create(root: &Path) -> Result<Self> {
        let at = real_root(root)?;
        // A locked encrypted drive is left to init, which says to unlock it.
        if !at.join(INTERNAL_DIR).join("config.toml").is_file() && !encrypted_image(&at).exists() {
            fs::create_dir_all(at.join(INTERNAL_DIR))?;
            Self { root: at }.save_config(&crate::persona::first_config())?;
        }
        let drive = Self::init(root)?;
        crate::persona::ensure(&drive)?;
        Ok(drive)
    }

    pub fn open(root: &Path) -> Result<Self> {
        let root = real_root(root)?;
        let drive = Self { root };
        if !drive.config_path().is_file() {
            return Err(Error::NotADrive(drive.root));
        }
        Ok(drive)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Read fresh on every call, so permission changes apply to the very next request.
    pub fn config(&self) -> Result<Config> {
        Config::parse(&fs::read_to_string(self.config_path())?)
    }

    pub fn save_config(&self, config: &Config) -> Result<()> {
        config.validate()?;
        write_atomic(&self.config_path(), config.to_toml()?.as_bytes())
    }

    /// Adds a vault (see [`Config::add_vault`]) and makes its folder.
    pub fn add_vault(&self, name: &str) -> Result<VaultDef> {
        self.ensure_open()?;
        let mut config = self.config()?;
        let vault = config.add_vault(name)?;
        fs::create_dir_all(self.root.join(&vault.id))?;
        self.save_config(&config)?;
        Ok(vault)
    }

    /// Deletes a vault: everything in it, the text read from its files, and every AI app's access
    /// to it (see [`Config::remove_vault`]). Its folder goes first, so a deletion that fails part
    /// way leaves the vault listed and it can be tried again.
    pub fn delete_vault(&self, id: &str) -> Result<VaultDef> {
        self.ensure_open()?;
        crate::persona::check_removable(id)?;
        let mut config = self.config()?;
        let vault = config.remove_vault(id)?;
        let top = VPath::root().join(&vault.id)?;
        for folder in [self.os_path(&top), self.internal_dir().join("text").join(&vault.id)] {
            match fs::remove_dir_all(&folder) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        self.save_config(&config)?;
        Ok(vault)
    }

    /// Links a folder or browser on this computer into the drive, read where it is (see
    /// [`crate::links`]). The folder must be there, outside the drive and not holding it; the
    /// browser must be installed (or its profile folder given). Returns the link as saved.
    pub fn add_link(&self, link: Link) -> Result<Link> {
        self.ensure_open()?;
        let mut config = self.config()?;
        let link = crate::links::checked(self, &config, link)?;
        config.links.push(link.clone());
        self.save_config(&config)?;
        Ok(link)
    }

    /// Unlinks a folder or browser. Nothing on this computer is touched.
    pub fn remove_link(&self, vault: &str, name: &str, kind: LinkKind) -> Result<()> {
        self.ensure_open()?;
        let mut config = self.config()?;
        let at = crate::links::position(&config, vault, name, kind)?;
        config.links.remove(at);
        self.save_config(&config)
    }

    pub fn os_path(&self, path: &VPath) -> PathBuf {
        path.to_os(&self.root)
    }

    pub fn vpath_of(&self, os_path: &Path) -> Option<VPath> {
        VPath::from_os(&self.root, os_path)
    }

    /// Where the extracted text of a non-text original (PDF, Word…) is kept.
    pub fn text_path(&self, path: &VPath) -> PathBuf {
        let mut text = self.internal_dir().join("text");
        text.extend(path.parts());
        let mut name = text.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        name.push(".txt");
        text.set_file_name(name);
        text
    }

    pub fn internal_dir(&self) -> PathBuf {
        self.root.join(INTERNAL_DIR)
    }

    /// Whether the drive is still there: an encrypted drive that was locked leaves an empty folder.
    pub fn is_open(&self) -> bool {
        self.config_path().is_file()
    }

    /// Checked before writing, so nothing lands on the disk underneath a locked or unplugged drive.
    pub fn ensure_open(&self) -> Result<()> {
        if self.is_open() { Ok(()) } else { Err(Error::Closed) }
    }

    pub fn state_dir(&self) -> PathBuf {
        self.internal_dir().join("state")
    }

    fn config_path(&self) -> PathBuf {
        self.internal_dir().join("config.toml")
    }
}

/// The drive's folder as an absolute path. If the folder itself is a link (e.g. `~/Savant` pointing
/// to an external disk), it's followed here, once — inside the drive, links are never followed.
pub fn real_root(root: &Path) -> Result<PathBuf> {
    let mut clean = PathBuf::new();
    for part in std::path::absolute(root)?.components() {
        match part {
            std::path::Component::ParentDir => {
                clean.pop();
            }
            std::path::Component::CurDir => {}
            other => clean.push(other),
        }
    }
    let root = clean;
    if fs::symlink_metadata(&root).is_ok_and(|m| m.file_type().is_symlink()) {
        return Ok(fs::canonicalize(&root)?);
    }
    Ok(root)
}

/// Where an encrypted drive's disk image sits: next to the drive, `~/Savant.sparsebundle`.
pub fn encrypted_image(root: &Path) -> PathBuf {
    let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Savant".into());
    root.with_file_name(format!("{name}.sparsebundle"))
}

/// Writes via a temporary file and a rename, so readers never see a half-written file.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // A temporary file of its own next to it, so two writers at once never share (or tear) one.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (tmp, mut file) = loop {
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(format!(".{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let tmp = PathBuf::from(tmp);
        match fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    };
    let written = file.write_all(bytes).and_then(|()| file.flush());
    drop(file);
    if let Err(e) = written.and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writers_at_once_each_write_a_whole_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("state.json");
        let text = |i: usize| format!("writer {i} ").repeat(1000);
        let writers: Vec<_> = (0..8)
            .map(|i| {
                let file = file.clone();
                std::thread::spawn(move || (0..50).all(|_| write_atomic(&file, text(i).as_bytes()).is_ok()))
            })
            .collect();
        assert!(writers.into_iter().all(|w| w.join().is_ok_and(|ok| ok)), "every write worked");
        let written = fs::read_to_string(&file).expect("read");
        assert!((0..8).any(|i| written == text(i)), "one writer's text, whole");
        assert_eq!(fs::read_dir(dir.path()).expect("list").count(), 1, "no temporary file left behind");
    }

    #[test]
    fn init_creates_the_vault_folders_and_settings() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        assert!(dir.path().join("personal").is_dir());
        assert!(!dir.path().join("work").exists() && !dir.path().join("startup").exists());
        assert_eq!(drive.config().expect("config").vaults.len(), 1, "one vault to start with");
        Drive::init(dir.path()).expect("init again is harmless");
    }

    #[test]
    fn vaults_can_be_added_and_deleted_and_a_deleted_ones_name_is_never_reused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        let work = drive.add_vault("  Side   projects ").expect("add");
        assert_eq!((work.id.as_str(), work.name.as_str()), ("side-projects", "Side projects"));
        assert!(dir.path().join("side-projects").is_dir());
        assert!(drive.add_vault("side PROJECTS").is_err(), "names are unique");
        assert!(drive.add_vault("").is_err() && drive.add_vault(&"x".repeat(41)).is_err());
        assert_eq!(drive.add_vault("Família").expect("add").id, "família");
        assert_eq!(drive.add_vault("仕事").expect("add").id, "仕事");
        assert_eq!(drive.add_vault("!!!").expect("add").id, "vault");

        // An AI app that could see it loses that, and what was in it goes.
        let mut config = drive.config().expect("config");
        config.clients.push(crate::config::ClientDef {
            id: "claude".into(),
            name: "Claude".into(),
            allow: vec!["/personal".into(), "/side-projects".into(), "/side-projects/notes".into()],
            deny: vec!["/side-projects/private".into()],
            ..Default::default()
        });
        drive.save_config(&config).expect("save");
        std::fs::write(dir.path().join("side-projects/plan.md"), "plan").expect("write");
        let text = dir.path().join(".savant/text/side-projects/plan.pdf.txt");
        std::fs::create_dir_all(text.parent().expect("parent")).expect("dir");
        std::fs::write(&text, "plan").expect("text");
        drive.delete_vault("side-projects").expect("delete");
        assert!(!dir.path().join("side-projects").exists() && !text.exists());
        let config = drive.config().expect("config");
        assert!(config.vault("side-projects").is_none());
        let claude = config.client("claude").expect("claude");
        assert_eq!((claude.allow.clone(), claude.deny.clone()), (vec!["/personal".to_owned()], Vec::<String>::new()));

        // A new vault of the same name gets a new folder, so nothing saved for the old one joins it.
        assert_eq!(drive.add_vault("Side projects").expect("add").id, "side-projects-2");
        assert_eq!(config.default_vault("work"), Some("personal"));
    }

    #[test]
    fn the_last_vault_and_one_with_a_connection_stay() {
        let dir = tempfile::tempdir().expect("tempdir");
        let drive = Drive::init(dir.path()).expect("init");
        assert!(drive.delete_vault("personal").is_err(), "one vault always stays");
        assert!(matches!(drive.delete_vault("nope"), Err(Error::UnknownVault(_))));
        drive.add_vault("Work").expect("add");
        let mut config = drive.config().expect("config");
        config.connections.push(crate::config::Connection {
            provider: "github".into(),
            account: "alexm".into(),
            vault: "work".into(),
            services: vec!["repos".into()],
            since: None,
            last_sync: None,
            live: Vec::new(),
            recent_days: None,
        });
        drive.save_config(&config).expect("save");
        let refused = drive.delete_vault("work").expect_err("connected");
        assert!(refused.to_string().contains("disconnect"), "{refused}");
        assert!(dir.path().join("work").is_dir());
        drive.delete_vault("personal").expect("another vault is left");
        assert_eq!(drive.config().expect("config").default_vault("personal"), Some("work"));
    }

    #[cfg(unix)]
    #[test]
    fn a_drive_folder_that_is_a_link_works() {
        let dir = tempfile::tempdir().expect("tempdir");
        Drive::init(&dir.path().join("real")).expect("init");
        std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("Savant")).expect("link");
        let drive = Drive::open(&dir.path().join("Savant")).expect("open");
        let names: Vec<_> = crate::tools::ls(&drive, &crate::Access::Owner, &VPath::root())
            .expect("ls")
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["personal"]);
    }

    #[test]
    fn a_new_drive_is_never_created_over_an_encrypted_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("Savant.sparsebundle")).expect("image");
        assert!(Drive::init(&dir.path().join("Savant")).is_err());
    }

    #[test]
    fn dot_dot_in_the_drive_path_is_resolved() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = real_root(&dir.path().join("x/../Savant")).expect("root");
        assert_eq!(a, real_root(&dir.path().join("Savant")).expect("root"));
    }

    #[test]
    fn opening_a_plain_folder_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(matches!(Drive::open(dir.path()), Err(Error::NotADrive(_))));
    }

    #[test]
    fn extracted_text_lives_in_the_hidden_folder() {
        let drive = Drive { root: PathBuf::from("/d") };
        let path = VPath::parse("/startup/drive/Legal/Investor_Agreement.pdf").expect("path");
        assert_eq!(
            drive.text_path(&path),
            PathBuf::from("/d/.savant/text/startup/drive/Legal/Investor_Agreement.pdf.txt")
        );
    }
}
