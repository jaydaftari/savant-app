//! The persona: the one vault every drive starts with, holding who the owner is rather than their
//! data. Every other vault is one the owner makes.
//!
//! ```text
//! /persona/about-me.md          facts the owner writes; Ask sends them with every question
//! /persona/memory/              dated notes of what happened and was decided, which AI apps
//!                               with Read & write add (add_note never changes about-me.md)
//! ```

use std::fs;

use crate::config::{Config, VaultDef};
use crate::{Access, Drive, Error, Result, VPath, tools};

pub const ID: &str = "persona";
pub const NAME: &str = "Persona";
pub const ABOUT_ME: &str = "about-me.md";
pub const MEMORY: &str = "memory";
/// The most of about-me.md sent with a question: about 2,000 tokens.
const MAX_CHARS: usize = 8_000;

const TEMPLATE: &str = "# About me

<!-- Facts about you that Savant's Ask, and any AI app you allow, reads with every question.
Keep it short: one fact per line. Date facts that change (\"since Oct 2026\", \"until Jun 2026\"),
and move a fact to Before when it stops being true. Only you write this file.
Memories (what happened, what you decided) go in the memory folder next to it. -->

## Now

## Before

## Other names
<!-- Other names people or files use for the same thing, e.g. \"Acme = Acme Labs Ltd (acme.com)\". -->

## Preferences
";

pub fn vault() -> VaultDef {
    VaultDef {
        id: ID.into(),
        name: NAME.into(),
        isolated: false,
        icon: None,
        description: "Who you are: about-me.md and your memories".into(),
    }
}

/// A new drive's settings: the persona and nothing else.
pub fn first_config() -> Config {
    Config { vaults: vec![vault()], ..Config::default() }
}

/// Gives the drive its persona if it has none (drives made before it), with about-me.md and the
/// memory folder. An about-me.md kept in Personal before moves here when the persona has none.
pub fn ensure(drive: &Drive) -> Result<()> {
    let mut config = drive.config()?;
    if config.vault(ID).is_none() {
        config.vaults.insert(0, vault());
        drive.save_config(&config)?;
    }
    let top = drive.os_path(&VPath::root().join(ID)?);
    fs::create_dir_all(top.join(MEMORY))?;
    let about = top.join(ABOUT_ME);
    if !about.exists() {
        let before = drive.os_path(&VPath::root().join("personal")?.join(ABOUT_ME)?);
        if fs::symlink_metadata(&before).is_ok_and(|m| m.is_file()) {
            fs::rename(&before, &about)?;
        } else {
            fs::write(&about, TEMPLATE)?;
        }
    }
    Ok(())
}

pub fn about_me_path() -> VPath {
    VPath::parse(&format!("/{ID}/{ABOUT_ME}")).expect("a valid path")
}

/// What Ask adds to a question: the facts in about-me.md (without its guidance), or nothing.
pub fn for_question(drive: &Drive, access: &Access) -> String {
    let path = about_me_path();
    if !access.can_read_in(drive, &path) {
        return String::new();
    }
    // Through cat, like any read: access, links and hidden folders are checked there.
    let Ok(file) = tools::cat(drive, access, &path, 1, 0) else { return String::new() };
    let facts = facts(&file.lines.join("\n"));
    if !facts.lines().any(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')) {
        return String::new();
    }
    let cut = facts.chars().count() > MAX_CHARS || file.truncated;
    let text: String = facts.chars().take(MAX_CHARS).collect();
    let cut = if cut { "\n[…the rest of the file is left out: it's longer than fits]" } else { "" };
    format!("\n\n[What the user wrote about themselves, in {path}]\n{}{cut}", text.trim_end())
}

/// The persona always stays: it's where Savant keeps who the owner is.
pub fn check_removable(id: &str) -> Result<()> {
    if id == ID {
        return Err(Error::Config(format!("{NAME} always stays: it's who you are, for Ask and your AI apps")));
    }
    Ok(())
}

/// about-me.md's text without its guidance comments or runs of blank lines.
fn facts(text: &str) -> String {
    let mut rest = text;
    let mut kept = String::new();
    while let Some(open) = rest.find("<!--") {
        kept.push_str(&rest[..open]);
        rest = rest[open..].find("-->").map_or("", |close| &rest[open + close + 3..]);
        // A comment on lines of its own leaves no blank line behind.
        if kept.is_empty() || kept.ends_with('\n') {
            rest = rest.strip_prefix('\n').unwrap_or(rest);
        }
    }
    kept.push_str(rest);
    let mut out = String::new();
    let mut blank = false;
    for line in kept.lines().map(str::trim_end) {
        if line.trim().is_empty() {
            blank = !out.is_empty();
            continue;
        }
        if blank {
            out.push('\n');
            blank = false;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drive_gets_its_persona_once_and_personal_about_me_moves_into_it() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        let old = drive.os_path(&VPath::parse("/personal/about-me.md").expect("path"));
        fs::write(&old, "# About me\n\n## Now\n- I run Savant\n").expect("write");
        ensure(&drive).expect("persona");
        ensure(&drive).expect("again");
        let config = drive.config().expect("config");
        assert_eq!(config.vaults.iter().filter(|v| v.id == ID).count(), 1);
        assert!(!old.exists(), "moved, not copied");
        assert!(drive.os_path(&VPath::parse("/persona/memory").expect("path")).is_dir());
        let note = for_question(&drive, &Access::Owner);
        assert!(note.contains("[What the user wrote about themselves, in /persona/about-me.md]\n# About me"));
        assert!(note.contains("- I run Savant"));
        assert!(drive.delete_vault(ID).is_err(), "always stays");
    }

    #[test]
    fn an_empty_template_adds_nothing_and_apps_without_access_get_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        ensure(&drive).expect("persona");
        assert_eq!(for_question(&drive, &Access::Owner), "");
        fs::write(drive.os_path(&about_me_path()), "# About me\n<!-- note -->\n## Now\n- Founder\n").expect("write");
        let outside = Access::Client {
            id: "app".into(),
            name: "App".into(),
            allow: vec![VPath::parse("/personal").expect("path")],
            deny: Vec::new(),
        };
        assert_eq!(for_question(&drive, &outside), "");
        assert_eq!(
            for_question(&drive, &Access::Owner),
            "\n\n[What the user wrote about themselves, in /persona/about-me.md]\n# About me\n## Now\n- Founder"
        );
    }

    #[test]
    fn a_new_drive_starts_with_only_the_persona() {
        let dir = tempfile::tempdir().expect("dir");
        let drive = Drive::create(&dir.path().join("Savant")).expect("drive");
        let ids: Vec<_> = drive.config().expect("config").vaults.into_iter().map(|v| v.id).collect();
        assert_eq!(ids, [ID]);
        assert!(drive.os_path(&about_me_path()).is_file());
    }
}
