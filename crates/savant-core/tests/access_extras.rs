#![allow(clippy::unwrap_used)]
mod common;

use common::{app, new_drive, p, write};
use savant_core::{
    Access, Config, access, activity,
    modes::{self, Mode},
    notes, tools,
};

#[test]
fn the_preview_gives_only_the_same_lines_as_the_apps_search_and_explains_withheld_files() {
    let (_dir, drive) = new_drive();
    for file in [
        "personal/allowed.txt",
        "personal/denied/private.txt",
        "personal/excluded.txt",
        "personal/archive.txt",
        "work/outside.txt",
        ".savant/secret.txt",
        "personal/.hidden.txt",
    ] {
        write(drive.root(), file, b"fundraising plans\n");
    }
    let reader = app(&drive, "claude", &["/personal"], &["/personal/denied"]);
    modes::set_mode(&drive, &p("/personal/excluded.txt"), Mode::Excluded).unwrap();
    modes::set_mode(&drive, &p("/personal/archive.txt"), Mode::Archive).unwrap();
    let result = access::test_drive(&drive, "claude", "fundraising").unwrap();
    let actual = tools::grep(&drive, &reader, &tools::GrepOptions::new("fundraising")).unwrap();
    assert_eq!(serde_json::to_value(&result.shared).unwrap(), serde_json::to_value(actual.matches).unwrap());
    let withheld: Vec<_> = result.withheld.iter().map(|f| (f.path.to_string(), f.reason)).collect();
    assert_eq!(
        withheld,
        vec![
            ("/personal/archive.txt".into(), "Archived"),
            ("/personal/denied/private.txt".into(), "Outside its permissions"),
            ("/personal/excluded.txt".into(), "Excluded from AI"),
            ("/work/outside.txt".into(), "Outside its permissions"),
        ]
    );
    let summary = access::app_summary(&drive, "claude").unwrap();
    assert_eq!((summary.visible_files, summary.hidden_files), (2, 3)); // Archive is readable on request.
    // Your own changes (the storage modes above) are logged too; the test drive is one more entry.
    let events = activity::recent(&drive, None, 10).unwrap();
    let preview: Vec<_> = events.iter().filter(|e| e.tool == "test_drive").collect();
    assert_eq!(preview.len(), 1);
    assert_eq!(preview[0].client, "you");
    assert_eq!(preview[0].paths, ["/personal/allowed.txt"]);
    assert!(activity::recent(&drive, Some("claude"), 10).unwrap().is_empty());
}

#[test]
fn an_app_with_no_access_gets_no_preview_lines_but_the_owner_can_see_why() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "personal/a.txt", b"contract");
    app(&drive, "empty", &[], &[]);
    let result = access::test_drive(&drive, "empty", "contract").unwrap();
    assert!(result.shared.is_empty());
    assert_eq!(result.withheld.len(), 1);
    assert!(access::test_drive(&drive, "missing", "contract").is_err());
    assert!(access::test_drive(&drive, "empty", " ").is_err());
    assert!(access::test_drive(&drive, "empty", &"x".repeat(501)).is_err());
}

#[test]
fn nearer_archive_settings_inside_an_excluded_folder_match_the_real_reader() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "personal/private/allowed.txt", b"contract");
    write(drive.root(), "personal/private/hidden.txt", b"contract");
    app(&drive, "ai", &["/personal"], &[]);
    modes::set_mode(&drive, &p("/personal/private"), Mode::Excluded).unwrap();
    modes::set_mode(&drive, &p("/personal/private/allowed.txt"), Mode::Archive).unwrap();
    let result = access::test_drive(&drive, "ai", "contract").unwrap();
    assert!(result.shared.is_empty());
    assert_eq!(result.withheld[0].path, p("/personal/private/allowed.txt"));
    assert_eq!(result.withheld[0].reason, "Archived");
    assert_eq!(result.withheld[1].reason, "Excluded from AI");
    assert_eq!(access::app_summary(&drive, "ai").unwrap().visible_files, 1);
}

#[test]
fn previews_bound_their_output_and_say_when_more_files_match() {
    let (_dir, drive) = new_drive();
    app(&drive, "ai", &["/personal"], &[]);
    for i in 0..101 {
        write(drive.root(), &format!("personal/{i}.txt"), b"contract\ncontract\ncontract\ncontract");
    }
    let result = access::test_drive(&drive, "ai", "contract").unwrap();
    assert_eq!(result.shared.len(), 300);
    assert!(result.truncated);
}

#[test]
fn revoking_twice_and_restoring_returns_the_exact_rules_and_notes_after_reopening() {
    let (_dir, drive) = new_drive();
    app(&drive, "ai", &["/personal", "/work/local"], &["/PERSONAL/private"]);
    let mut config = drive.config().unwrap();
    config.client_mut("ai").unwrap().notes = Some("/personal/notes/ai".into());
    let original = config.client("ai").unwrap().clone();
    access::revoke_app(&mut config, "ai").unwrap();
    access::revoke_app(&mut config, "ai").unwrap();
    drive.save_config(&config).unwrap();
    assert!(notes::places(&drive, "ai").is_err());
    assert!(!Access::for_client(&config, "ai").unwrap().can_read(&p("/personal/a.txt")));
    assert!(access::app_summary(&drive, "ai").unwrap().revoked);
    let mut config = drive.config().unwrap();
    access::restore_app(&mut config, "ai").unwrap();
    assert_eq!(*config.client("ai").unwrap(), original);
    access::restore_app(&mut config, "ai").unwrap();
    assert_eq!(*config.client("ai").unwrap(), original);
}

#[test]
fn restoring_does_not_bring_back_access_or_notes_in_a_deleted_vault() {
    let (_dir, drive) = new_drive();
    app(&drive, "ai", &["/personal", "/work"], &["/work/private"]);
    let mut config = drive.config().unwrap();
    config.client_mut("ai").unwrap().notes = Some("/work/notes".into());
    access::revoke_app(&mut config, "ai").unwrap();
    config.remove_vault("work").unwrap();
    access::restore_app(&mut config, "ai").unwrap();
    let client = config.client("ai").unwrap();
    assert_eq!(client.allow, ["/personal"]);
    assert!(client.deny.is_empty());
    assert!(client.notes.is_none());
}

#[test]
fn the_notes_switch_sets_the_folder_and_grants_reading_without_changing_other_rules() {
    let (_dir, drive) = new_drive();
    app(&drive, "ai", &["/work"], &["/personal/private"]);
    let mut config = drive.config().unwrap();
    access::set_app_notes(&drive, &mut config, "ai", Some("/personal/notes/ai")).unwrap();
    access::set_app_notes(&drive, &mut config, "ai", Some("/personal/notes/ai")).unwrap();
    drive.save_config(&config).unwrap();
    assert_eq!(notes::places(&drive, "ai").unwrap(), [p("/personal/notes/ai")]);
    assert_eq!(config.client("ai").unwrap().allow, ["/work", "/personal/notes/ai"]);
    assert_eq!(config.client("ai").unwrap().deny, ["/personal/private"]);
    let saved = notes::add_note(&drive, "ai", "Hello", "Original", None).unwrap();
    access::set_app_notes(&drive, &mut config, "ai", None).unwrap();
    drive.save_config(&config).unwrap();
    assert!(drive.os_path(&saved).is_file());
    assert!(notes::places(&drive, "ai").is_err());
    assert!(Access::for_client(&config, "ai").unwrap().can_read(&saved));
}

#[test]
fn invalid_notes_destinations_and_revoked_apps_leave_the_config_unchanged() {
    let (_dir, drive) = new_drive();
    app(&drive, "ai", &[], &[]);
    write(drive.root(), "personal/file.txt", b"original");
    let mut config = drive.config().unwrap();
    // (A whole vault, like /personal, is a place too: the app picks folders inside it.)
    for path in ["/", "/missing/notes", "/personal/../notes", "/personal/.savant", "/personal/file.txt/notes"] {
        let before = config.clone();
        assert!(access::set_app_notes(&drive, &mut config, "ai", Some(path)).is_err(), "{path}");
        assert_eq!(config, before);
    }
    access::revoke_app(&mut config, "ai").unwrap();
    let before = config.clone();
    assert!(access::set_app_notes(&drive, &mut config, "ai", Some("/personal/notes")).is_err());
    assert_eq!(config, before);
}

#[test]
fn old_configs_load_without_vault_details_or_saved_permissions() {
    let config = Config::parse("version = 1\n[[vault]]\nid = 'personal'\nname = 'Personal'\n[[client]]\nid = 'ai'\nname = 'AI'\nallow = ['/personal']\n").unwrap();
    let vault = config.vault("personal").unwrap();
    assert!(vault.icon.is_none());
    assert_eq!(vault.description, "");
    assert!(!vault.isolated);
    assert!(config.client("ai").unwrap().revoked_allow.is_none());
    assert_eq!(Config::parse(&config.to_toml().unwrap()).unwrap(), config);
}

#[test]
fn vault_details_round_trip_without_moving_the_folder_or_changing_permissions() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "work/file.txt", b"original");
    app(&drive, "ai", &["/work"], &[]);
    let mut config = drive.config().unwrap();
    access::update_vault(&mut config, "work", "  Side   projects ", "rocket", "Plans and ideas", true).unwrap();
    drive.save_config(&config).unwrap();
    let loaded = drive.config().unwrap();
    let vault = loaded.vault("work").unwrap();
    assert_eq!(vault.name, "Side projects");
    assert_eq!(vault.icon.as_deref(), Some("rocket"));
    assert_eq!(vault.description, "Plans and ideas");
    assert!(vault.isolated);
    assert_eq!(loaded.client("ai").unwrap().allow, ["/work"]);
    assert_eq!(std::fs::read(drive.os_path(&p("/work/file.txt"))).unwrap(), b"original");
    for (name, icon, description) in
        [("Personal", "folder", ""), ("", "folder", ""), ("Work", "bad", ""), ("Work", "folder", "two\nlines")]
    {
        let before = config.clone();
        assert!(access::update_vault(&mut config, "work", name, icon, description, false).is_err());
        assert_eq!(config, before);
    }
}

#[cfg(unix)]
#[test]
fn previews_and_notes_never_follow_links_or_count_their_targets() {
    let (dir, drive) = new_drive();
    let target = dir.path().join("outside");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("secret.txt"), "contract").unwrap();
    std::os::unix::fs::symlink(&target, drive.os_path(&p("/personal/link"))).unwrap();
    app(&drive, "ai", &["/personal"], &[]);
    let result = access::test_drive(&drive, "ai", "contract").unwrap();
    assert!(result.shared.is_empty() && result.withheld.is_empty());
    assert_eq!(access::app_summary(&drive, "ai").unwrap().visible_files, 0);
    let mut config = drive.config().unwrap();
    assert!(access::set_app_notes(&drive, &mut config, "ai", Some("/personal/link/notes")).is_err());
}

#[test]
fn the_preview_includes_connected_sources_and_their_local_copies_using_the_real_permissions() {
    use savant_core::live::{self, LiveDoc, LiveEntry, LiveHit, LiveQuery, LiveSource, Mount, MountProvider};
    use std::sync::Arc;

    struct Source;
    impl LiveSource for Source {
        fn name(&self) -> String {
            "preview fixture".into()
        }
        fn cacheable(&self) -> bool {
            false
        }
        fn list(&self, _: &[String]) -> savant_core::Result<Vec<LiveEntry>> {
            Ok(vec![LiveEntry::file("remote.txt", None, None), LiveEntry::file("hidden.txt", None, None)])
        }
        fn read(&self, _: &[String]) -> savant_core::Result<LiveDoc> {
            Ok(LiveDoc { text: "contract".into(), ..Default::default() })
        }
        fn search(&self, _: &LiveQuery) -> savant_core::Result<Vec<LiveHit>> {
            Ok(["remote.txt", "hidden.txt"]
                .into_iter()
                .map(|name| LiveHit { rel: vec![name.into()], text: None })
                .collect())
        }
    }
    struct Provider;
    impl MountProvider for Provider {
        fn mounts(&self, _: &savant_core::Drive) -> Vec<Mount> {
            vec![Mount { at: p("/personal/notion/account"), source: Arc::new(Source) }]
        }
    }
    let (_dir, drive) = new_drive();
    live::install(drive.root(), Arc::new(Provider));
    write(drive.root(), "personal/notion/account/local.txt", b"contract");
    let reader = app(&drive, "ai", &["/personal"], &["/personal/notion/account/hidden.txt"]);
    let result = access::test_drive(&drive, "ai", "contract").unwrap();
    let real = tools::grep(&drive, &reader, &tools::GrepOptions::new("contract")).unwrap();
    assert_eq!(serde_json::to_value(&result.shared).unwrap(), serde_json::to_value(real.matches).unwrap());
    assert_eq!(result.shared.len(), 2);
    assert_eq!(result.withheld.len(), 1);
    assert_eq!(result.withheld[0].path, p("/personal/notion/account/hidden.txt"));
    assert_eq!(result.withheld[0].reason, "Outside its permissions");
    let mut config = drive.config().unwrap();
    assert!(access::set_app_notes(&drive, &mut config, "ai", Some("/personal/notion/account/notes")).is_err());
}

#[test]
fn creating_a_vault_saves_all_details_and_invalid_forms_create_nothing() {
    let (_dir, drive) = new_drive();
    let before = drive.config().unwrap();
    assert!(access::create_vault(&drive, "Family", "unknown", "", false).is_err());
    assert_eq!(drive.config().unwrap(), before);
    assert!(!drive.os_path(&p("/family")).exists());
    let id = access::create_vault(&drive, "Family", "house", "Our shared plans", true).unwrap();
    let config = drive.config().unwrap();
    let vault = config.vault(&id).unwrap();
    assert_eq!(vault.icon.as_deref(), Some("house"));
    assert_eq!(vault.description, "Our shared plans");
    assert!(vault.isolated);
    assert!(drive.os_path(&p(&format!("/{id}"))).is_dir());
}
