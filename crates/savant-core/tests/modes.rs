#![allow(clippy::unwrap_used)]
mod common;

use common::{app, new_drive, p, write};
use savant_core::modes::{self, Mode, Totals};
use savant_core::tally::{self, TallyOptions};
use savant_core::tools::{self, FindOptions, GrepOptions, Kind};
use savant_core::{Access, Error, manage};

fn missing<T: std::fmt::Debug>(result: savant_core::Result<T>) {
    assert!(matches!(result, Err(Error::NotFound(_))), "{result:?}");
}

#[test]
fn excluded_files_do_not_exist_for_any_ai_read_tool_but_the_owner_can_read_them() {
    let (_dir, drive) = new_drive();
    let path = p("/personal/local/private.txt");
    write(drive.root(), "personal/local/private.txt", b"secret needle");
    let ai = app(&drive, "ai", &["/personal"], &[]);
    modes::set_mode(&drive, &path, Mode::Excluded).unwrap();
    assert!(tools::ls(&drive, &ai, &p("/personal/local")).unwrap().is_empty());
    assert!(
        tools::find(&drive, &ai, &FindOptions { kind: Some(Kind::File), ..Default::default() })
            .unwrap()
            .entries
            .is_empty()
    );
    assert!(tools::grep(&drive, &ai, &GrepOptions::new("needle")).unwrap().matches.is_empty());
    assert_eq!(tally::tally(&drive, &ai, &TallyOptions::default()).unwrap().files_counted, 0);
    for alias in [path.clone(), p("/PERSONAL/LOCAL/PRIVATE.TXT")] {
        missing(tools::ls(&drive, &ai, &alias));
        missing(tools::cat(&drive, &ai, &alias, 1, 0));
        missing(tools::stat(&drive, &ai, &alias));
        missing(tools::get_original(&drive, &ai, &alias));
        missing(tools::find(&drive, &ai, &FindOptions { path: alias.clone(), ..Default::default() }));
        missing(tools::grep(&drive, &ai, &GrepOptions { path: alias.clone(), ..GrepOptions::new("needle") }));
        missing(tally::tally(&drive, &ai, &TallyOptions { path: alias, ..Default::default() }));
    }
    assert_eq!(tools::ls(&drive, &Access::Owner, &p("/personal/local")).unwrap().len(), 1);
    assert_eq!(
        tools::find(&drive, &Access::Owner, &FindOptions { kind: Some(Kind::File), ..Default::default() })
            .unwrap()
            .entries
            .len(),
        1
    );
    assert_eq!(tools::grep(&drive, &Access::Owner, &GrepOptions::new("needle")).unwrap().matches.len(), 1);
    assert_eq!(tally::tally(&drive, &Access::Owner, &TallyOptions::default()).unwrap().files_counted, 1);
    assert!(tools::cat(&drive, &Access::Owner, &path, 1, 0).is_ok());
    assert!(tools::stat(&drive, &Access::Owner, &path).is_ok());
    assert!(tools::get_original(&drive, &Access::Owner, &path).is_ok());
}

#[test]
fn archives_are_searched_only_when_requested_by_ai_and_always_by_the_owner() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "personal/local/old.txt", b"needle");
    let path = p("/personal/local/old.txt");
    modes::set_mode(&drive, &path, Mode::Archive).unwrap();
    let ai = app(&drive, "ai", &["/personal"], &[]);
    for (reader, include, expected) in [(&ai, false, 0), (&ai, true, 1), (&Access::Owner, false, 1)] {
        let find = FindOptions { include_archive: include, kind: Some(Kind::File), ..Default::default() };
        assert_eq!(tools::find(&drive, reader, &find).unwrap().entries.len(), expected);
        let grep = GrepOptions { include_archive: include, ..GrepOptions::new("needle") };
        assert_eq!(tools::grep(&drive, reader, &grep).unwrap().matches.len(), expected);
        let count = TallyOptions { include_archive: include, ..Default::default() };
        assert_eq!(tally::tally(&drive, reader, &count).unwrap().files_counted, expected);
    }
    assert!(tools::cat(&drive, &ai, &path, 1, 0).is_ok());
    assert!(tools::stat(&drive, &ai, &path).is_ok());
    assert!(tools::get_original(&drive, &ai, &path).is_ok());
    assert_eq!(tools::ls(&drive, &ai, &p("/personal/local")).unwrap().len(), 1);
    modes::set_mode(&drive, &path, Mode::Excluded).unwrap();
    assert!(
        tools::grep(&drive, &ai, &GrepOptions { include_archive: true, ..GrepOptions::new("needle") })
            .unwrap()
            .matches
            .is_empty()
    );
}

#[test]
fn the_nearest_folder_setting_covers_new_files_and_clearing_returns_to_the_parent() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "personal/local/old/private.txt", b"needle");
    let folder = p("/personal/local");
    let child = p("/personal/local/old");
    modes::set_mode(&drive, &folder, Mode::Archive).unwrap();
    modes::set_mode(&drive, &child, Mode::Excluded).unwrap();
    write(drive.root(), "personal/local/old/new.txt", b"needle");
    assert_eq!(modes::mode_of(&drive, &p("/PERSONAL/LOCAL/OLD/new.txt")).unwrap(), Mode::Excluded);
    let ai = app(&drive, "ai", &["/personal"], &[]);
    missing(tools::ls(&drive, &ai, &child));
    assert!(
        tools::grep(&drive, &ai, &GrepOptions { include_archive: true, ..GrepOptions::new("needle") })
            .unwrap()
            .matches
            .is_empty()
    );
    modes::set_mode(&drive, &child, Mode::Active).unwrap();
    assert_eq!(modes::mode_of(&drive, &p("/personal/local/old/new.txt")).unwrap(), Mode::Archive);
    modes::set_mode(&drive, &folder, Mode::Active).unwrap();
    assert_eq!(modes::mode_of(&drive, &p("/personal/local/old/new.txt")).unwrap(), Mode::Active);
    assert_eq!(std::fs::read_to_string(drive.internal_dir().join("modes.json")).unwrap(), "[]");
}

#[test]
fn renames_and_moves_carry_nested_and_inherited_modes() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "personal/local/old/private.txt", b"needle");
    write(drive.root(), "personal/local/old/other.txt", b"other");
    std::fs::create_dir_all(drive.os_path(&p("/work/local"))).unwrap();
    modes::set_mode(&drive, &p("/personal/local"), Mode::Archive).unwrap();
    modes::set_mode(&drive, &p("/personal/local/old/private.txt"), Mode::Excluded).unwrap();
    let renamed = manage::rename(&drive, &p("/personal/local/old"), "renamed").unwrap();
    let moved = manage::move_into(&drive, &renamed, &p("/work/local")).unwrap();
    assert_eq!(modes::mode_of(&drive, &moved.join("private.txt").unwrap()).unwrap(), Mode::Excluded);
    assert_eq!(modes::mode_of(&drive, &moved.join("other.txt").unwrap()).unwrap(), Mode::Archive);
    let settings = std::fs::read_to_string(drive.internal_dir().join("modes.json")).unwrap();
    assert!(!settings.contains("/personal/local/old"));
    assert!(!settings.contains("/personal/local/renamed"));
}

#[test]
fn totals_count_original_bytes_once_per_mode_at_every_scope() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "personal/local/a.txt", b"123");
    write(drive.root(), "personal/local/old/b.txt", b"12345");
    write(drive.root(), "work/local/c.txt", b"1234567");
    write(drive.root(), ".savant/text/private.txt", b"not counted");
    modes::set_mode(&drive, &p("/personal/local/old"), Mode::Archive).unwrap();
    modes::set_mode(&drive, &p("/work"), Mode::Excluded).unwrap();
    assert_eq!(modes::totals(&drive, &p("/")).unwrap(), Totals { active: 3, archive: 5, excluded: 7 });
    for scope in ["/personal", "/personal/local"] {
        assert_eq!(modes::totals(&drive, &p(scope)).unwrap(), Totals { active: 3, archive: 5, excluded: 0 });
    }
    assert_eq!(modes::totals(&drive, &p("/work/local/c.txt")).unwrap(), Totals { excluded: 7, ..Default::default() });
}

#[test]
fn changed_settings_take_effect_without_recreating_access_and_invalid_settings_fail_closed() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "personal/local/café.txt", b"needle");
    let path = p("/personal/local/café.txt");
    let ai = app(&drive, "ai", &["/personal"], &[]);
    assert!(tools::cat(&drive, &ai, &path, 1, 0).is_ok());
    modes::set_mode(&drive, &p("/PERSONAL/LOCAL/cafe\u{301}.txt"), Mode::Excluded).unwrap();
    missing(tools::cat(&drive, &ai, &path, 1, 0));
    modes::set_mode(&drive, &path, Mode::Active).unwrap();
    assert!(tools::cat(&drive, &ai, &path, 1, 0).is_ok());
    std::fs::write(drive.internal_dir().join("modes.json"), b"broken settings").unwrap();
    missing(tools::cat(&drive, &ai, &path, 1, 0));
    assert!(tools::cat(&drive, &Access::Owner, &path, 1, 0).is_ok());
}

#[cfg(unix)]
#[test]
fn mode_changes_and_totals_never_follow_links() {
    let (dir, drive) = new_drive();
    write(dir.path(), "outside/secret.txt", b"secret");
    std::os::unix::fs::symlink(dir.path().join("outside"), drive.os_path(&p("/personal/link"))).unwrap();
    missing(modes::set_mode(&drive, &p("/personal/link/secret.txt"), Mode::Archive));
    assert_eq!(modes::totals(&drive, &p("/")).unwrap(), Totals::default());
}

#[test]
fn live_sources_obey_exclusion_and_archive_search_options_too() {
    use savant_core::live::{self, LiveDoc, LiveEntry, LiveHit, LiveQuery, LiveSource, Mount, MountProvider};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct Source(AtomicUsize, String);
    impl LiveSource for Source {
        fn name(&self) -> String {
            self.1.clone()
        }
        fn list(&self, rel: &[String]) -> savant_core::Result<Vec<LiveEntry>> {
            if rel.is_empty() {
                Ok(vec![LiveEntry::file("mail.txt", Some(6), None)])
            } else {
                Err(Error::NotAFolder(rel.join("/")))
            }
        }
        fn read(&self, _: &[String]) -> savant_core::Result<LiveDoc> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(LiveDoc { text: "needle".into(), ..Default::default() })
        }
        fn search(&self, _: &LiveQuery) -> savant_core::Result<Vec<LiveHit>> {
            Ok(vec![LiveHit { rel: vec!["mail.txt".into()], text: None }])
        }
    }
    struct Provider(Arc<Source>);
    impl MountProvider for Provider {
        fn mounts(&self, _: &savant_core::Drive) -> Vec<Mount> {
            vec![Mount { at: p("/personal/gmail/account"), source: self.0.clone() }]
        }
    }
    let (_dir, drive) = new_drive();
    let source = Arc::new(Source(AtomicUsize::new(0), drive.root().display().to_string()));
    live::install(drive.root(), Arc::new(Provider(source.clone())));
    let ai = app(&drive, "ai", &["/personal"], &[]);
    let path = p("/personal/gmail/account/mail.txt");
    modes::set_mode(&drive, &p("/personal/gmail/account"), Mode::Archive).unwrap();
    assert!(tools::grep(&drive, &ai, &GrepOptions::new("needle")).unwrap().matches.is_empty());
    assert!(
        tools::grep(&drive, &ai, &GrepOptions { path: path.clone(), ..GrepOptions::new("needle") })
            .unwrap()
            .matches
            .is_empty()
    );
    let include = GrepOptions { include_archive: true, ..GrepOptions::new("needle") };
    assert_eq!(tools::grep(&drive, &ai, &include).unwrap().matches.len(), 1);
    modes::set_mode(&drive, &p("/personal/gmail/account"), Mode::Excluded).unwrap();
    let before = source.0.load(Ordering::SeqCst);
    missing(tools::cat(&drive, &ai, &path, 1, 0));
    missing(tools::stat(&drive, &ai, &path));
    missing(tools::get_original(&drive, &ai, &path));
    missing(tools::ls(&drive, &ai, &p("/personal/gmail/account")));
    missing(tally::tally(&drive, &ai, &TallyOptions { path: path.clone(), ..Default::default() }));
    assert!(tally::tally(&drive, &ai, &TallyOptions::default()).unwrap().not_counted.is_empty());
    assert!(tools::grep(&drive, &ai, &include).unwrap().matches.is_empty());
    assert_eq!(source.0.load(Ordering::SeqCst), before);
}

#[test]
fn a_nearer_archive_setting_can_override_an_excluded_folder_without_overriding_permissions() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "personal/local/private.txt", b"needle");
    write(drive.root(), "personal/local/shared.txt", b"needle");
    modes::set_mode(&drive, &p("/personal/local"), Mode::Excluded).unwrap();
    modes::set_mode(&drive, &p("/personal/local/shared.txt"), Mode::Archive).unwrap();
    let ai = app(&drive, "ai", &["/personal"], &[]);
    let opts = GrepOptions { include_archive: true, ..GrepOptions::new("needle") };
    let found = tools::grep(&drive, &ai, &opts).unwrap();
    assert_eq!(found.matches.len(), 1);
    assert_eq!(found.matches[0].path, p("/personal/local/shared.txt"));
    let denied = app(&drive, "denied", &["/personal"], &["/personal/local/shared.txt"]);
    assert!(tools::grep(&drive, &denied, &opts).unwrap().matches.is_empty());
}

#[test]
fn concurrent_mode_changes_keep_both_selections() {
    let (_dir, drive) = new_drive();
    write(drive.root(), "personal/local/a.txt", b"a");
    write(drive.root(), "personal/local/b.txt", b"b");
    std::thread::scope(|scope| {
        for path in ["/personal/local/a.txt", "/personal/local/b.txt"] {
            let drive = &drive;
            scope.spawn(move || modes::set_mode(drive, &p(path), Mode::Excluded).unwrap());
        }
    });
    assert_eq!(modes::totals(&drive, &p("/")).unwrap().excluded, 2);
}
