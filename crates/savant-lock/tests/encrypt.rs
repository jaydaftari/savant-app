#![cfg(target_os = "macos")]
#![allow(clippy::unwrap_used)]

//! Real encrypted images (small ones) in a temporary folder. Always ejected at the end.

use std::path::{Path, PathBuf};

use savant_core::ingest::folder::import_folder;
use savant_core::tools::{self, GrepOptions};
use savant_core::{Access, Drive, VPath};
use savant_lock::{Error, State, encrypt, ensure_unlocked, key_name, lock, state, unlock_with_recovery_key};
use savant_sync::secrets::{MemoryStore, SecretStore};

/// Ejects the test image even if an assertion fails — by its device, so also when it's attached but
/// mounted nowhere.
struct Eject(PathBuf);

impl Drop for Eject {
    fn drop(&mut self) {
        let _ = std::process::Command::new("hdiutil").arg("detach").arg("-force").arg(&self.0).output();
        if let Some(device) = attached(&savant_lock::image_path(&self.0)) {
            let _ = std::process::Command::new("hdiutil").arg("detach").arg("-force").arg(device).output();
        }
    }
}

/// The device the image is attached as, if it is.
fn attached(image: &Path) -> Option<String> {
    let info = std::process::Command::new("hdiutil").arg("info").output().ok()?;
    let text = String::from_utf8_lossy(&info.stdout);
    let block = text.split("====").find(|b| b.contains(&format!(": {}\n", image.display())))?;
    block.lines().find_map(|l| l.split('\t').next().filter(|d| d.starts_with("/dev/disk")).map(str::to_owned))
}

fn unmount_only(root: &Path) {
    let out = std::process::Command::new("diskutil").arg("unmount").arg(root).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn drive_with_a_secret(dir: &Path) -> PathBuf {
    let root = dir.join("Savant");
    let drive = Drive::init(&root).unwrap();
    let src = dir.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("plan.md"), "The acquisition closes in March.\n").unwrap();
    import_folder(&drive, &src, &VPath::parse("/personal/local").unwrap()).unwrap();
    root
}

fn finds_the_secret(root: &Path) -> bool {
    Drive::open(root)
        .and_then(|d| tools::grep(&d, &Access::Owner, &GrepOptions::new("acquisition")))
        .is_ok_and(|r| r.files_matched == 1)
}

#[test]
fn a_drive_can_be_encrypted_locked_and_unlocked() {
    let dir = tempfile::tempdir().unwrap();
    let root = drive_with_a_secret(dir.path());
    let _eject = Eject(root.clone());
    let secrets = MemoryStore::default();

    let done = encrypt(&root, &secrets, "100m").unwrap();
    assert_eq!(state(&root), State::Unlocked);
    assert!(finds_the_secret(&root), "the drive works the same once encrypted");
    assert!(done.backup.join("personal/local/plan.md").is_file(), "the plain copy is kept until you delete it");
    assert_eq!(secrets.get(&key_name(&root)).unwrap().as_deref(), Some(done.recovery_key.as_str()));
    assert!(matches!(encrypt(&root, &secrets, "100m"), Err(Error::AlreadyEncrypted)));

    lock(&root).unwrap();
    assert_eq!(state(&root), State::Locked);
    assert!(!finds_the_secret(&root), "nothing is readable while locked");

    savant_lock::unlock(&root, &secrets).unwrap();
    assert!(finds_the_secret(&root));

    // Unmounted but still attached (an eject that didn't finish): locking lets it go entirely…
    let image = savant_lock::image_path(&root);
    unmount_only(&root);
    assert_eq!(state(&root), State::Locked);
    assert!(attached(&image).is_some());
    lock(&root).unwrap();
    assert!(attached(&image).is_none(), "an attached image could be mounted again without the key");
    savant_lock::unlock(&root, &secrets).unwrap();
    assert!(finds_the_secret(&root));
    // …and opening it from there works too.
    unmount_only(&root);
    ensure_unlocked(&root, &secrets).unwrap();
    assert!(finds_the_secret(&root));

    // A copy of the image on another Mac (no key there, not locked by anyone): the recovery key
    // opens it — a wrong one doesn't.
    lock(&root).unwrap();
    std::fs::remove_file(root.with_file_name(".Savant.locked")).unwrap();
    let other_mac = MemoryStore::default();
    assert!(matches!(ensure_unlocked(&root, &other_mac), Err(Error::NoKey)));
    assert!(matches!(unlock_with_recovery_key(&root, "AAAA-BBBB", &other_mac), Err(Error::WrongKey)));
    unlock_with_recovery_key(&root, &done.recovery_key.to_lowercase().replace('-', " "), &other_mac).unwrap();
    assert!(finds_the_secret(&root));
    assert!(other_mac.get(&key_name(&root)).unwrap().is_some());
}

#[test]
fn a_wrong_recovery_key_never_replaces_the_good_one_and_lock_stays_locked() {
    let dir = tempfile::tempdir().unwrap();
    let root = drive_with_a_secret(dir.path());
    let _eject = Eject(root.clone());
    let secrets = MemoryStore::default();
    let done = encrypt(&root, &secrets, "100m").unwrap();

    // Typed wrong while the drive is open: refused, and the stored key is untouched.
    assert!(matches!(unlock_with_recovery_key(&root, "0000-1111-2222", &secrets), Err(Error::WrongKey)));
    assert_eq!(secrets.get(&key_name(&root)).unwrap().as_deref(), Some(done.recovery_key.as_str()));
    // The right one, while open, is accepted (and remembered on a Mac that lost its key).
    let forgetful = MemoryStore::default();
    unlock_with_recovery_key(&root, &done.recovery_key, &forgetful).unwrap();
    assert_eq!(forgetful.get(&key_name(&root)).unwrap().as_deref(), Some(done.recovery_key.as_str()));
    assert!(finds_the_secret(&root));

    // Locked by you: nothing reopens it on its own, until you unlock.
    lock(&root).unwrap();
    assert!(matches!(ensure_unlocked(&root, &secrets), Err(Error::LockedByYou)));
    assert!(!finds_the_secret(&root));
    savant_lock::unlock(&root, &secrets).unwrap();
    assert!(finds_the_secret(&root));

    // The same drive written differently (trailing slash) finds the same key.
    lock(&root).unwrap();
    let with_slash = PathBuf::from(format!("{}/", root.display()));
    savant_lock::unlock(&with_slash, &secrets).unwrap();
    assert!(finds_the_secret(&root));

    // Closed some other way (a restart, an eject), then locked: it stays closed.
    std::process::Command::new("hdiutil").arg("detach").arg(&root).output().unwrap();
    assert_eq!(state(&root), State::Locked);
    lock(&root).unwrap();
    assert!(matches!(ensure_unlocked(&root, &secrets), Err(Error::LockedByYou)));

    // And a new, empty drive is never created over it.
    assert!(Drive::init(&root).is_err());
}

#[test]
fn a_recovery_key_opens_a_drive_left_attached_but_unmounted() {
    let dir = tempfile::tempdir().unwrap();
    let root = drive_with_a_secret(dir.path());
    let _eject = Eject(root.clone());
    let done = encrypt(&root, &MemoryStore::default(), "100m").unwrap();

    // An eject that didn't finish, on a Mac whose keychain doesn't have the key.
    unmount_only(&root);
    assert_eq!(state(&root), State::Locked);
    assert!(attached(&savant_lock::image_path(&root)).is_some());
    let no_key_here = MemoryStore::default();
    unlock_with_recovery_key(&root, &done.recovery_key, &no_key_here).unwrap();
    assert!(finds_the_secret(&root));
    assert_eq!(no_key_here.get(&key_name(&root)).unwrap().as_deref(), Some(done.recovery_key.as_str()));
}

struct RefusingKeychain;

impl SecretStore for RefusingKeychain {
    fn get(&self, _: &str) -> savant_sync::Result<Option<String>> {
        Ok(None)
    }
    fn set(&self, _: &str, _: &str) -> savant_sync::Result<()> {
        Err(savant_sync::Error::Keychain("user denied keychain access".into()))
    }
    fn delete(&self, _: &str) -> savant_sync::Result<()> {
        Ok(())
    }
}

#[test]
fn if_the_keychain_refuses_nothing_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = drive_with_a_secret(dir.path());
    let _eject = Eject(root.clone());
    assert!(encrypt(&root, &RefusingKeychain, "100m").is_err());
    assert_eq!(state(&root), State::Plain);
    assert!(!savant_lock::image_path(&root).exists());
    assert!(finds_the_secret(&root));
}
