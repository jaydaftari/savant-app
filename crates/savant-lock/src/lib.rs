//! Encrypting the drive with a key you control.
//!
//! On macOS the whole drive moves into an AES-256 encrypted disk image next to it
//! (`~/Savant.sparsebundle`) that is mounted at the same place (`~/Savant`) while unlocked. Every
//! tool keeps working unchanged — it's still ordinary files while unlocked, and Finder shows the same
//! folder — but nothing is readable while it's locked, or from a copy of the image (a backup, a
//! cloud sync). The key is random, kept in the system keychain, and shown once as a recovery key
//! so the drive can be unlocked on another Mac. On Windows, use BitLocker for now.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use savant_core::Drive;
use savant_sync::secrets::SecretStore;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("encrypting the drive is available on macOS; on Windows, turn on BitLocker instead")]
    Unsupported,
    #[error("the drive is already encrypted")]
    AlreadyEncrypted,
    #[error("the drive is locked and this computer doesn't have its key — unlock it with your recovery key")]
    NoKey,
    #[error("your drive is locked — unlock it in Savant or with `savant unlock`")]
    LockedByYou,
    #[error("that key doesn't unlock the drive")]
    WrongKey,
    #[error("something is still using your drive (an app with a file open?) — close it and try again")]
    InUse,
    #[error("{0}")]
    Failed(String),
    #[error(transparent)]
    Drive(#[from] savant_core::Error),
    #[error(transparent)]
    Sync(#[from] savant_sync::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Ordinary files, protected by the computer's disk encryption only.
    Plain,
    /// Encrypted and closed: nothing is readable.
    Locked,
    /// Encrypted and open at the usual place.
    Unlocked,
}

/// The encrypted image that holds the drive: `~/Savant` → `~/Savant.sparsebundle`.
pub fn image_path(root: &Path) -> PathBuf {
    savant_core::drive::encrypted_image(root)
}

/// The keychain entry holding a drive's key.
pub fn key_name(root: &Path) -> String {
    format!("drive-key:{}", root.display())
}

pub fn state(root: &Path) -> State {
    let root = &normalized(root);
    if !image_path(root).exists() {
        State::Plain
    } else if is_mount_point(root) {
        State::Unlocked
    } else if root.join(".savant").join("config.toml").is_file() {
        // A plain drive sits here (an encryption that didn't finish): use it as it is.
        State::Plain
    } else {
        State::Locked
    }
}

/// Opens an encrypted drive with the key from the keychain, if it's locked — unless you locked it
/// yourself, which only `unlock` undoes. Does nothing for a plain or open drive, so it's safe to
/// call before every use.
pub fn ensure_unlocked(root: &Path, secrets: &dyn SecretStore) -> Result<()> {
    let root = &normalized(root);
    if state(root) != State::Locked {
        return Ok(());
    }
    if lock_marker(root).exists() {
        return Err(Error::LockedByYou);
    }
    let key = secrets.get(&key_name(root))?.ok_or(Error::NoKey)?;
    attach(&image_path(root), root, &key)
}

/// Opens the drive you locked, with the key from the keychain.
pub fn unlock(root: &Path, secrets: &dyn SecretStore) -> Result<()> {
    let root = &normalized(root);
    let _ = fs::remove_file(lock_marker(root));
    ensure_unlocked(root, secrets)
}

/// Opens the drive with a recovery key (e.g. on another Mac) and remembers it in the keychain.
/// The key is checked against the drive first, so a mistyped key never replaces a good one.
pub fn unlock_with_recovery_key(root: &Path, recovery_key: &str, secrets: &dyn SecretStore) -> Result<()> {
    let root = &normalized(root);
    let key = normalize(recovery_key);
    if state(root) == State::Plain {
        return Err(Error::Failed("this drive isn't encrypted".into()));
    }
    if state(root) == State::Locked {
        // Still attached but mounted nowhere (an eject that didn't finish): hdiutil can't check a
        // key against an attached image, so let it go first.
        let_go(&image_path(root))?;
    }
    verify_key(&image_path(root), &key, state(root) == State::Unlocked)?;
    if state(root) == State::Locked {
        attach(&image_path(root), root, &key)?;
    }
    secrets.set(&key_name(root), &key)?;
    let _ = fs::remove_file(lock_marker(root));
    Ok(())
}

/// Closes the drive: until you unlock it, nothing in it can be read — and nothing reopens it on
/// its own (not the app, not an AI app starting up).
pub fn lock(root: &Path) -> Result<()> {
    let root = &normalized(root);
    match state(root) {
        State::Plain => Ok(()),
        // Already closed (e.g. after a restart): keep it closed until you unlock it.
        State::Locked => {
            fs::write(lock_marker(root), b"locked by you\n")?;
            // Mounted nowhere but maybe still attached (an eject that didn't finish), and an attached
            // image can be mounted again without the key: let it go too.
            if attached_device(&image_path(root)).is_some() {
                detach(&image_path(root), root)?;
            }
            Ok(())
        }
        State::Unlocked => {
            fs::write(lock_marker(root), b"locked by you\n")?;
            if let Err(e) = detach(&image_path(root), root) {
                let _ = fs::remove_file(lock_marker(root));
                return Err(e);
            }
            Ok(())
        }
    }
}

/// Ejects the open drive. macOS often holds a just-used disk for a moment (Spotlight, a file being
/// closed), so a busy disk is tried again for a few seconds before giving up — never forced, so
/// nothing being written is lost. It goes by the image's device rather than the folder: a try can
/// unmount the volume and still find the device busy, and the next try must still find it.
fn detach(image: &Path, mount_point: &Path) -> Result<()> {
    let device = attached_device(image);
    let target = device.as_deref().map_or(mount_point, Path::new);
    let mut attempt = 0;
    loop {
        attempt += 1;
        match run(Command::new("hdiutil").arg("detach").arg(target), None) {
            Ok(()) => return Ok(()),
            // Gone after all (the try that failed still finished the job).
            Err(_) if device.is_some() && attached_device(image).is_none() => return Ok(()),
            Err(Error::Failed(message)) if message.contains("Resource busy") => {
                if attempt >= 8 {
                    return Err(Error::InUse);
                }
                std::thread::sleep(std::time::Duration::from_millis(750));
            }
            Err(e) => return Err(e),
        }
    }
}

/// The device an image is attached as (`/dev/diskN`), if it is — also when its volume is no longer
/// mounted anywhere.
fn attached_device(image: &Path) -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let output = Command::new("hdiutil").arg("info").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let wanted = real(image);
    let mut blocks = vec![Vec::new()];
    for line in text.lines() {
        if line.starts_with("====") {
            blocks.push(Vec::new());
        } else if let Some(block) = blocks.last_mut() {
            block.push(line);
        }
    }
    blocks.into_iter().find_map(|block| {
        let path = block.iter().find_map(|l| l.strip_prefix("image-path")?.trim_start().strip_prefix(':'))?;
        if real(Path::new(path.trim())) != wanted {
            return None;
        }
        block.iter().find_map(|l| l.split('\t').next().filter(|d| d.starts_with("/dev/disk")).map(str::to_owned))
    })
}

/// Present while you've locked the drive yourself: `~/.Savant.locked`.
fn lock_marker(root: &Path) -> PathBuf {
    root.with_file_name(format!(".{}.locked", file_name(root)))
}

/// One spelling per drive (absolute, no trailing slash, links followed), so the keychain entry is
/// always found.
fn normalized(root: &Path) -> PathBuf {
    savant_core::drive::real_root(root).unwrap_or_else(|_| root.to_path_buf())
}

/// Checks a key opens the image, without mounting it. hdiutil checks the key before anything else,
/// so on an open image the right key gets "busy" and a wrong one still gets "Authentication error".
fn verify_key(image: &Path, key: &str, open: bool) -> Result<()> {
    match run(Command::new("hdiutil").arg("imageinfo").arg("-stdinpass").arg(image), Some(key)) {
        Err(Error::Failed(message)) if message.contains("Authentication error") => Err(Error::WrongKey),
        Err(Error::Failed(message)) if open && message.contains("Resource temporarily unavailable") => Ok(()),
        other => other,
    }
}

pub struct Encrypted {
    /// Shown once. Unlocks the drive on any Mac; keep it somewhere safe.
    pub recovery_key: String,
    /// The old, unencrypted drive, left in place until you've checked everything moved.
    pub backup: PathBuf,
}

/// Moves a plain drive into a new encrypted image. The plain drive is kept (renamed) as a backup,
/// so nothing is lost if anything goes wrong; delete it once you've checked the encrypted drive.
/// `capacity` is the image's maximum size (it only takes the space it uses), e.g. "1t".
pub fn encrypt(root: &Path, secrets: &dyn SecretStore, capacity: &str) -> Result<Encrypted> {
    if !cfg!(target_os = "macos") {
        return Err(Error::Unsupported);
    }
    let root = normalized(root);
    if state(&root) != State::Plain || image_path(&root).exists() {
        return Err(Error::AlreadyEncrypted);
    }
    Drive::open(&root)?;
    let image = image_path(&root);
    let staging = root.with_file_name(format!(".{}-encrypting", file_name(&root)));
    let key = new_key();
    // Keep the key first: if the keychain refuses, nothing has been touched yet.
    secrets.set(&key_name(&root), &key)?;

    // Build the encrypted copy alongside; the plain drive isn't touched until the copy checks out.
    let built = (|| -> Result<()> {
        let mut create = Command::new("hdiutil");
        create
            .args(["create", "-size", capacity, "-type", "SPARSEBUNDLE", "-fs", "APFS", "-volname"])
            .arg(file_name(&root))
            .args(["-encryption", "AES-256", "-stdinpass"])
            .arg(&image);
        run(&mut create, Some(&key))?;
        fs::create_dir_all(&staging)?;
        attach(&image, &staging, &key)?;
        let copied = run(Command::new("ditto").arg(&root).arg(&staging), None).and_then(|()| {
            let (before, after) = (tally(&root)?, tally(&staging)?);
            if before == after {
                Ok(())
            } else {
                Err(Error::Failed(format!(
                    "the encrypted copy doesn't match ({} files vs {}); nothing was changed",
                    after.0, before.0
                )))
            }
        });
        let detached = detach(&image, &staging);
        copied.and(detached)
    })();
    let _ = fs::remove_dir(&staging);
    if let Err(e) = built {
        let _ = fs::remove_dir_all(&image);
        let _ = secrets.delete(&key_name(&root));
        return Err(e);
    }

    let backup = free_path(&root.with_file_name(format!("{} (unencrypted copy)", file_name(&root))));
    fs::rename(&root, &backup)?;
    fs::create_dir_all(&root)?;
    if let Err(e) = attach(&image, &root, &key) {
        // Put the plain drive back so the person isn't left without it.
        let _ = fs::remove_dir(&root);
        let _ = fs::rename(&backup, &root);
        let _ = fs::remove_dir_all(&image);
        let _ = secrets.delete(&key_name(&root));
        return Err(e);
    }
    Drive::open(&root)?;
    Ok(Encrypted { recovery_key: key, backup })
}

fn attach(image: &Path, mount_point: &Path, key: &str) -> Result<()> {
    fs::create_dir_all(mount_point)?;
    // Still attached but mounted nowhere (an eject that didn't finish, a crash): let it go first, or
    // it can't be opened again.
    let_go(image)?;
    let mut attach = Command::new("hdiutil");
    attach.arg("attach").arg(image).args(["-stdinpass", "-nobrowse", "-owners", "on", "-mountpoint"]).arg(mount_point);
    match run(&mut attach, Some(key)) {
        Err(Error::Failed(message)) if message.contains("Authentication error") => Err(Error::WrongKey),
        other => other,
    }
}

/// Lets go of an image that's still attached (by its device, as it may be mounted nowhere).
fn let_go(image: &Path) -> Result<()> {
    match attached_device(image) {
        Some(device) => run(Command::new("hdiutil").arg("detach").arg(&device), None),
        None => Ok(()),
    }
}

/// Runs a command, optionally feeding `stdin`, and turns failure into a readable error.
fn run(command: &mut Command, stdin: Option<&str>) -> Result<()> {
    if !cfg!(target_os = "macos") {
        return Err(Error::Unsupported);
    }
    command
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(input.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if output.status.success() {
        return Ok(());
    }
    let program = command.get_program().to_string_lossy().into_owned();
    Err(Error::Failed(format!("{program}: {}", String::from_utf8_lossy(&output.stderr).trim())))
}

fn is_mount_point(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (Ok(here), Some(Ok(parent))) = (fs::metadata(path), path.parent().map(fs::metadata)) else {
            return false;
        };
        here.dev() != parent.dev()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

/// Files and bytes under a folder, to check a copy is complete.
fn tally(root: &Path) -> Result<(u64, u64)> {
    let mut files = 0;
    let mut bytes = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            // Volume housekeeping that only exists inside the image.
            if dir == root
                && matches!(name.to_str(), Some(".fseventsd" | ".Spotlight-V100" | ".Trashes" | ".TemporaryItems"))
            {
                continue;
            }
            let meta = fs::symlink_metadata(entry.path())?;
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                files += 1;
                bytes += meta.len();
            }
        }
    }
    Ok((files, bytes))
}

fn file_name(root: &Path) -> String {
    root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Savant".into())
}

fn free_path(wanted: &Path) -> PathBuf {
    if !wanted.exists() {
        return wanted.to_path_buf();
    }
    (2..)
        .map(|n| PathBuf::from(format!("{} {n}", wanted.display())))
        .find(|p| !p.exists())
        .unwrap_or_else(|| wanted.into())
}

/// A random key, written for people: 12 groups of 4 (192 bits).
fn new_key() -> String {
    let mut bytes = [0u8; 24];
    rand::fill(&mut bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
    hex.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("-")
}

/// Accepts a recovery key typed with spaces, lowercase or missing dashes.
fn normalize(key: &str) -> String {
    let clean: String = key.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_uppercase()).collect();
    clean.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_long_readable_and_forgiving() {
        let key = new_key();
        assert_eq!(key.len(), 12 * 4 + 11);
        assert_ne!(key, new_key());
        assert_eq!(normalize(&key.to_lowercase().replace('-', " ")), key);
    }

    #[test]
    fn the_image_sits_next_to_the_drive() {
        assert_eq!(image_path(Path::new("/Users/a/Savant")), PathBuf::from("/Users/a/Savant.sparsebundle"));
        assert_eq!(key_name(Path::new("/Users/a/Savant")), "drive-key:/Users/a/Savant");
    }

    #[test]
    fn a_folder_without_an_image_is_plain() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(state(dir.path()), State::Plain);
    }
}
