#![allow(clippy::unwrap_used)]

//! Questions a shell answers with pipes — who emails me most, how many messages, when, how much —
//! answered by the tools themselves: `tally`, and grep's totals, filters and order.

mod common;

use common::{app, new_drive, p, write};
use savant_core::ingest::folder::import_folder;
use savant_core::ingest::mbox::import_gmail_mbox;
use savant_core::tally::{self, GroupBy, TallyOptions, Unit};
use savant_core::tools::{self, FileFilter, FindOptions, GrepOptions, GrepOutput, Sort};
use savant_core::{Access, Drive, Error};

struct Email<'a> {
    from: &'a str,
    to: &'a str,
    date: &'a str,
    subject: &'a str,
    body: &'a str,
}

fn mbox(emails: &[Email<'_>]) -> String {
    let mut out = String::new();
    for (i, e) in emails.iter().enumerate() {
        out.push_str(&format!(
            "From {i}@xxx Tue May 12 16:14:00 +0000 2026\r\nMessage-ID: <m{i}@test>\r\nFrom: {}\r\nTo: {}\r\nDate: {}\r\nSubject: {}\r\n\r\n{}\r\n\r\n",
            e.from, e.to, e.date, e.subject, e.body
        ));
    }
    out
}

const SARAH: &str = "Sarah Chen <sarah@northstar.vc>";
const BOB: &str = "Bob Lee <bob@fieldstone.io>";
const ALEX: &str = "Alex Morgan <alex@savant.ai>";
const UBER: &str = "Uber Receipts <noreply@uber.com>";

/// Alex's mailbox: Sarah writes three times (twice about hiring), Bob once, Alex writes to both,
/// and two Uber receipts.
fn mail_drive() -> (tempfile::TempDir, Drive) {
    let (dir, drive) = new_drive();
    let emails = [
        Email {
            from: SARAH,
            to: ALEX,
            date: "Tue, 10 Mar 2026 12:00:00 +0000",
            subject: "Hiring plan",
            body: "Let's talk about hiring an engineer.",
        },
        Email {
            from: "S. Chen <Sarah@Northstar.vc>",
            to: ALEX,
            date: "Wed, 15 Apr 2026 12:00:00 +0000",
            subject: "Re: Hiring plan",
            body: "Hiring: I know two great candidates.",
        },
        Email {
            from: SARAH,
            to: ALEX,
            date: "Tue, 12 May 2026 12:00:00 +0000",
            subject: "Seed timing",
            body: "Start talking to seed investors soon.",
        },
        Email {
            from: BOB,
            to: ALEX,
            date: "Thu, 14 May 2026 12:00:00 +0000",
            subject: "Hiring",
            body: "We're hiring too; want to share notes?",
        },
        Email {
            from: ALEX,
            to: "Sarah Chen <sarah@northstar.vc>, Bob Lee <bob@fieldstone.io>",
            date: "Fri, 15 May 2026 12:00:00 +0000",
            subject: "Intro",
            body: "Sarah, meet Bob.",
        },
        Email {
            from: UBER,
            to: ALEX,
            date: "Sat, 16 May 2026 12:00:00 +0000",
            subject: "Your trip",
            body: "Subtotal: $10.00\nTotal: $12.50\nThanks for riding.",
        },
        Email {
            from: UBER,
            to: ALEX,
            date: "Sun, 17 May 2026 12:00:00 +0000",
            subject: "Your trip",
            body: "Total: $30.25",
        },
    ];
    let path = dir.path().join("mail.mbox");
    std::fs::write(&path, mbox(&emails)).unwrap();
    import_gmail_mbox(&drive, &path, "startup", "alex@savant.ai").unwrap();
    (dir, drive)
}

/// A WhatsApp-style chat and a listening history, as Savant writes them.
fn chats_drive() -> (tempfile::TempDir, Drive) {
    let (dir, drive) = new_drive();
    let src = dir.path().join("src");
    write(
        &src,
        "Sarah Chen/2026.md",
        "---\nchat: \"Sarah Chen\"\nyear: 2026\npeople: [\"Sarah Chen\", \"Alex Morgan\"]\n---\n\n# Sarah Chen\n\n\
         ## Tuesday 12 May\n\n\
         - 09:14 · **Sarah Chen**: Did you see the term sheet?\n  It's on page 3.\n\
         - 09:20 · **Alex Morgan**: Yes, looks good\n\
         - 09:21 · **Sarah Chen**: Great, let's sign\n\n\
         ## Wednesday 13 May\n\n\
         - 18:02 · **Sarah Chen**: _image omitted_\n\
         - 18:05 · **Alex Morgan**: Signed the term sheet!\n"
            .as_bytes(),
    );
    write(
        &src,
        "listening/2026-05.md",
        "---\nmonth: \"2026-05\"\n---\n\n# Listening, May 2026\n\n\
         ## Friday 1 May\n\n\
         - 21:02 · **Holocene** — Bon Iver · Bon Iver (5:36)\n\
         - 21:08 · **Motion Sickness** — Phoebe Bridgers · Stranger in the Alps (3:50)\n\n\
         ## Saturday 2 May\n\n\
         - 08:30 · **Holocene** — Bon Iver · Bon Iver (5:36)\n"
            .as_bytes(),
    );
    import_folder(&drive, &src, &p("/personal/local")).unwrap();
    (dir, drive)
}

fn count(drive: &Drive, opts: TallyOptions) -> tally::TallyResult {
    tally::tally(drive, &Access::Owner, &opts).unwrap()
}

fn groups(result: &tally::TallyResult) -> Vec<(String, u64)> {
    result.groups.iter().map(|g| (g.key.clone(), g.count)).collect()
}

#[test]
fn tally_counts_emails_by_sender_with_the_most_first() {
    let (_dir, drive) = mail_drive();
    let opts = TallyOptions { path: p("/startup"), by: Some(GroupBy::Field("from".into())), ..Default::default() };
    let result = count(&drive, opts);
    assert_eq!(result.total, 7, "only the emails themselves: {:?}", groups(&result));
    // Both spellings of Sarah's address are one sender.
    assert_eq!(result.groups[0].count, 3);
    assert!(result.groups[0].key.contains("sarah@northstar.vc") || result.groups[0].key.contains("Sarah@Northstar.vc"));
    assert_eq!(result.groups[1].count, 2, "Uber: {:?}", groups(&result));
    assert_eq!(result.distinct, 4);
    // Each group points at a file to open.
    assert!(result.groups[0].example.as_ref().is_some_and(|e| e.to_string().ends_with("message.md")));
}

#[test]
fn every_recipient_of_an_email_is_counted() {
    let (_dir, drive) = mail_drive();
    let opts = TallyOptions {
        path: p("/startup"),
        by: Some(GroupBy::Field("to".into())),
        filter: FileFilter { headers: vec![("from".into(), "alex@".into())], ..Default::default() },
        ..Default::default()
    };
    let result = count(&drive, opts);
    assert_eq!(result.total, 1);
    let keys: Vec<String> = result.groups.iter().map(|g| g.key.clone()).collect();
    assert_eq!(keys.len(), 2, "{keys:?}");
    assert!(keys.iter().any(|k| k.contains("bob@fieldstone.io")) && keys.iter().any(|k| k.contains("sarah@")));
}

#[test]
fn a_pattern_counts_only_what_mentions_it() {
    let (_dir, drive) = mail_drive();
    let opts = TallyOptions {
        path: p("/startup"),
        by: Some(GroupBy::Field("from".into())),
        pattern: Some("hiring".into()),
        ..Default::default()
    };
    let result = count(&drive, opts);
    assert_eq!(result.total, 3);
    assert_eq!(result.groups[0].count, 2, "Sarah wrote about hiring twice: {:?}", groups(&result));
}

#[test]
fn months_come_in_date_order() {
    let (_dir, drive) = mail_drive();
    let opts = TallyOptions {
        path: p("/startup"),
        by: Some(GroupBy::Month),
        glob: Some("message.md".into()),
        ..Default::default()
    };
    let result = count(&drive, opts);
    assert!(result.chronological);
    assert_eq!(groups(&result), [("2026-03".into(), 1), ("2026-04".into(), 1), ("2026-05".into(), 5)]);
}

#[test]
fn only_the_most_recent_dates_show_when_there_are_too_many() {
    let (_dir, drive) = mail_drive();
    let opts = TallyOptions {
        path: p("/startup"),
        by: Some(GroupBy::Month),
        glob: Some("message.md".into()),
        limit: 1,
        ..Default::default()
    };
    let result = count(&drive, opts);
    assert_eq!(groups(&result), [("2026-05".into(), 5)]);
    assert_eq!(result.distinct, 3);
    assert_eq!(result.total, 7);
}

#[test]
fn amounts_add_up() {
    let (_dir, drive) = mail_drive();
    let opts = TallyOptions {
        path: p("/startup"),
        filter: FileFilter { headers: vec![("from".into(), "uber".into())], ..Default::default() },
        sum: Some(r"Total: \$([0-9.,]+)".into()),
        ..Default::default()
    };
    let result = count(&drive, opts);
    assert_eq!(result.total, 2);
    assert_eq!(result.sum, Some(42.75), "the total of each receipt, not its subtotal");
}

#[test]
fn chat_messages_are_counted_by_who_sent_them() {
    let (_dir, drive) = chats_drive();
    let opts = TallyOptions { path: p("/personal/local/Sarah Chen"), by: Some(GroupBy::Sender), ..Default::default() };
    let result = count(&drive, opts);
    assert_eq!(result.unit, Unit::Lines);
    assert_eq!(groups(&result), [("Sarah Chen".into(), 3), ("Alex Morgan".into(), 2)]);
}

#[test]
fn messages_about_something_are_counted_by_sender() {
    let (_dir, drive) = chats_drive();
    let opts = TallyOptions {
        path: p("/personal/local"),
        by: Some(GroupBy::Sender),
        pattern: Some("term sheet".into()),
        ..Default::default()
    };
    let result = count(&drive, opts);
    assert_eq!(groups(&result), [("Alex Morgan".into(), 1), ("Sarah Chen".into(), 1)]);
}

#[test]
fn chat_lines_are_dated_by_the_day_above_them() {
    let (_dir, drive) = chats_drive();
    let by_day = TallyOptions {
        path: p("/personal/local/Sarah Chen"),
        by: Some(GroupBy::Day),
        unit: Some(Unit::Lines),
        ..Default::default()
    };
    assert_eq!(groups(&count(&drive, by_day)), [("2026-05-12".into(), 3), ("2026-05-13".into(), 2)]);
    let by_hour = TallyOptions {
        path: p("/personal/local/Sarah Chen"),
        by: Some(GroupBy::Hour),
        unit: Some(Unit::Lines),
        ..Default::default()
    };
    let hours = count(&drive, by_hour);
    assert_eq!(hours.groups.iter().map(|g| g.count).collect::<Vec<_>>(), [3, 2]);
    assert!(hours.groups[0].key.starts_with("09:00"));
}

#[test]
fn a_pattern_can_say_what_to_group_by() {
    let (_dir, drive) = chats_drive();
    let opts = TallyOptions {
        path: p("/personal/local/listening"),
        by: Some(GroupBy::Match),
        pattern: Some(r"\*\* — ([^·(]+)".into()),
        regex: true,
        ..Default::default()
    };
    let result = count(&drive, opts);
    assert_eq!(groups(&result), [("Bon Iver".into(), 2), ("Phoebe Bridgers".into(), 1)]);
}

#[test]
fn grouping_by_folder_counts_what_is_in_each() {
    let (_dir, drive) = chats_drive();
    let opts = TallyOptions {
        path: p("/personal/local"),
        by: Some(GroupBy::Folder),
        unit: Some(Unit::Lines),
        ..Default::default()
    };
    let result = count(&drive, opts);
    assert_eq!(groups(&result), [("Sarah Chen".into(), 5), ("listening".into(), 3)]);
}

#[test]
fn an_app_only_counts_what_it_may_see() {
    let (_dir, drive) = mail_drive();
    let work_only = app(&drive, "cursor", &["/work"], &[]);
    let opts = TallyOptions { by: Some(GroupBy::Field("from".into())), ..Default::default() };
    let result = tally::tally(&drive, &work_only, &opts).unwrap();
    assert_eq!(result.total, 0);
    assert!(result.groups.is_empty());
    let hidden = TallyOptions { path: p("/startup"), ..Default::default() };
    assert!(matches!(tally::tally(&drive, &work_only, &hidden), Err(Error::NotFound(_))));
    // A header filter can't be used to learn about hidden emails either.
    let probe = TallyOptions {
        filter: FileFilter { headers: vec![("from".into(), "sarah".into())], ..Default::default() },
        ..Default::default()
    };
    assert_eq!(tally::tally(&drive, &work_only, &probe).unwrap().total, 0);
}

#[test]
fn grouping_by_match_without_a_pattern_says_what_is_missing() {
    let (_dir, drive) = chats_drive();
    let opts = TallyOptions { by: Some(GroupBy::Match), ..Default::default() };
    assert!(matches!(tally::tally(&drive, &Access::Owner, &opts), Err(Error::Pattern(_))));
}

#[test]
fn grep_can_list_every_matching_file_with_exact_totals() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("notes");
    for i in 0..30 {
        write(&src, &format!("note {i:02}.md"), b"seed one\nseed two\nother\nseed three\n");
    }
    import_folder(&drive, &src, &p("/work/local/notes")).unwrap();

    let mut opts = GrepOptions::new("seed");
    opts.max_matches = 5;
    let lines = tools::grep(&drive, &Access::Owner, &opts).unwrap();
    assert!(lines.truncated, "a page of lines is only a sample");

    opts.output = GrepOutput::Files;
    let files = tools::grep(&drive, &Access::Owner, &opts).unwrap();
    assert_eq!((files.files_matched, files.lines_matched, files.files.len()), (30, 90, 5));
    assert!(files.matches.is_empty());
    assert!(files.files.iter().all(|f| f.lines == 3));

    opts.output = GrepOutput::Count;
    let totals = tools::grep(&drive, &Access::Owner, &opts).unwrap();
    assert_eq!((totals.files_matched, totals.lines_matched), (30, 90));
    assert!(totals.files.is_empty() && totals.matches.is_empty());
    assert!(savant_core::format::grep(&totals).contains("90 matching lines in 30 files"));
}

#[test]
fn grep_all_of_needs_every_word_in_the_same_file() {
    let (_dir, drive) = mail_drive();
    let mut opts = GrepOptions::new("Sarah");
    opts.all_of = vec!["meet bob".into()];
    let result = tools::grep(&drive, &Access::Owner, &opts).unwrap();
    assert_eq!(result.files().len(), 1);
    assert!(result.files()[0].to_string().contains("Intro"));
}

#[test]
fn grep_where_keeps_only_emails_whose_headers_match() {
    let (_dir, drive) = mail_drive();
    let mut opts = GrepOptions::new("hiring");
    opts.filter = FileFilter { headers: vec![("from".into(), "sarah".into())], ..Default::default() };
    let result = tools::grep(&drive, &Access::Owner, &opts).unwrap();
    assert_eq!(result.files().len(), 2, "{:?}", result.files());
    assert!(result.files().iter().all(|f| f.to_string().contains("Hiring plan")));
}

#[test]
fn grep_dates_narrow_by_when_it_was_sent() {
    let (_dir, drive) = mail_drive();
    let mut opts = GrepOptions::new("hiring");
    opts.filter.after = Some(chrono::NaiveDate::from_ymd_opt(2026, 4, 1).unwrap());
    opts.filter.before = Some(chrono::NaiveDate::from_ymd_opt(2026, 4, 30).unwrap());
    let result = tools::grep(&drive, &Access::Owner, &opts).unwrap();
    assert_eq!(result.files().len(), 1);
    assert!(result.files()[0].to_string().contains("/2026/04/"));
}

#[test]
fn grep_shows_the_lines_around_a_match() {
    let (_dir, drive) = chats_drive();
    let mut opts = GrepOptions::new("looks good");
    opts.context = 1;
    let result = tools::grep(&drive, &Access::Owner, &opts).unwrap();
    let lines: Vec<(u64, bool)> = result.matches.iter().map(|m| (m.line, m.context)).collect();
    assert_eq!(lines.iter().filter(|(_, context)| !context).count(), 1);
    assert_eq!(lines.len(), 3, "the line before and after: {lines:?}");
    let text = savant_core::format::grep(&result);
    assert!(text.contains("- 09:20 · **Alex Morgan**: Yes, looks good"), "{text}");
    assert!(text.contains("-   It's on page 3."), "{text}");
}

#[test]
fn grep_and_find_can_put_the_newest_first() {
    let (_dir, drive) = mail_drive();
    let mut opts = GrepOptions::new("hiring");
    opts.sort = Sort::Newest;
    opts.max_matches = 1;
    let newest = tools::grep(&drive, &Access::Owner, &opts).unwrap();
    assert!(newest.files()[0].to_string().contains("/2026/05/14"), "{:?}", newest.files());
    opts.sort = Sort::Oldest;
    let oldest = tools::grep(&drive, &Access::Owner, &opts).unwrap();
    assert!(oldest.files()[0].to_string().contains("/2026/03/10"), "{:?}", oldest.files());

    let find = FindOptions {
        path: p("/startup"),
        name: Some("message.md".into()),
        sort: Sort::Newest,
        limit: 2,
        ..Default::default()
    };
    let found = tools::find(&drive, &Access::Owner, &find).unwrap();
    assert!(found.truncated);
    assert!(found.entries[0].path.to_string().contains("/2026/05/17"), "{:?}", found.entries[0].path);
    assert!(found.entries[1].path.to_string().contains("/2026/05/16"));
}

#[test]
fn find_where_keeps_only_files_whose_headers_match() {
    let (_dir, drive) = mail_drive();
    let opts = FindOptions { path: p("/startup"), headers: vec![("from".into(), "bob".into())], ..Default::default() };
    let found = tools::find(&drive, &Access::Owner, &opts).unwrap();
    assert_eq!(found.entries.len(), 1);
    assert!(found.entries[0].path.to_string().ends_with("message.md"));
}

#[test]
fn tally_text_reads_like_uniq_c() {
    let (_dir, drive) = mail_drive();
    let opts = TallyOptions { path: p("/startup"), by: Some(GroupBy::Field("from".into())), ..Default::default() };
    let text = savant_core::format::tally(&count(&drive, opts));
    assert!(text.starts_with("7 files counted in /startup"), "{text}");
    assert!(text.contains("by from: 4 different"), "{text}");
    assert!(text.contains("3  ") && text.contains("— e.g. /startup/gmail/"), "{text}");
}

/// A month's history, as Savant files payments: the file is dated by when it was written, not by
/// its entries.
fn history_drive() -> (tempfile::TempDir, Drive) {
    let (dir, drive) = new_drive();
    let src = dir.path().join("src");
    write(
        &src,
        "transactions/2026-05.md",
        "---\nservice: \"Venmo\"\nmonth: \"2026-05\"\n---\n\n# Venmo transactions — May 2026\n\n\
         ## Friday 1 May\n\n- 09:00 · **-12.50 USD** to **Sarah Chen** · Lunch · payment\n\n\
         ## Tuesday 12 May\n\n- 19:42 · **-30.00 USD** to **Bob Lee** · Tickets · payment\n\n\
         ## Monday 25 May\n\n- 08:15 · **+40.00 USD** from **Sarah Chen** · Rent share · payment\n"
            .as_bytes(),
    );
    import_folder(&drive, &src, &p("/personal/venmo/me")).unwrap();
    (dir, drive)
}

#[test]
fn dates_pick_entries_inside_a_months_history() {
    let (_dir, drive) = history_drive();
    let may = |after: Option<(u32, u32)>, before: Option<(u32, u32)>| FileFilter {
        after: after.and_then(|(m, d)| chrono::NaiveDate::from_ymd_opt(2026, m, d)),
        before: before.and_then(|(m, d)| chrono::NaiveDate::from_ymd_opt(2026, m, d)),
        ..Default::default()
    };
    let lines = |filter: FileFilter| -> Vec<String> {
        let mut opts = GrepOptions::new("USD");
        opts.filter = filter;
        tools::grep(&drive, &Access::Owner, &opts).unwrap().matches.into_iter().map(|m| m.text).collect()
    };
    // Before the 15th: the 1st and the 12th, though the file is dated later.
    let early = lines(may(None, Some((5, 15))));
    assert_eq!(early.len(), 2, "{early:?}");
    assert!(early.iter().all(|l| !l.contains("Rent share")));
    // After the 20th: only the 25th, not the whole month.
    let late = lines(may(Some((5, 20)), None));
    assert_eq!(late.len(), 1, "{late:?}");
    assert!(late[0].contains("Rent share"));

    // Counting and adding up agree.
    let opts = TallyOptions {
        path: p("/personal/venmo"),
        unit: Some(tally::Unit::Lines),
        filter: may(None, Some((5, 15))),
        sum: Some(r"\*\*([-+][0-9.]+) USD\*\*".into()),
        ..Default::default()
    };
    let spent = tally::tally(&drive, &Access::Owner, &opts).unwrap();
    assert_eq!((spent.total, spent.sum), (2, Some(-42.5)));
    // And find knows the month's file covers the first half of May.
    let found = tools::find(
        &drive,
        &Access::Owner,
        &FindOptions { path: p("/personal/venmo"), before: may(None, Some((5, 15))).before, ..Default::default() },
    )
    .unwrap();
    assert!(found.entries.iter().any(|e| e.path.to_string().ends_with("2026-05.md")), "{:?}", found.entries);
    // A month outside the dates is left out.
    let june = tools::find(
        &drive,
        &Access::Owner,
        &FindOptions {
            path: p("/personal/venmo"),
            after: chrono::NaiveDate::from_ymd_opt(2026, 6, 1),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!june.entries.iter().any(|e| e.path.to_string().ends_with("2026-05.md")));
}

#[test]
fn entries_can_be_ranked_by_an_amount() {
    let (_dir, drive) = history_drive();
    // "My biggest payments": only money out, by how much.
    let opts = TallyOptions {
        path: p("/personal/venmo"),
        by: Some(GroupBy::Entry),
        pattern: Some(r"\*\*-".into()),
        regex: true,
        sum: Some(r"\*\*-([0-9.]+) USD\*\*".into()),
        ..Default::default()
    };
    let ranked = tally::tally(&drive, &Access::Owner, &opts).unwrap();
    let order: Vec<(String, Option<f64>)> = ranked.groups.iter().map(|g| (g.key.clone(), g.sum)).collect();
    assert_eq!(order.len(), 2, "{order:?}");
    assert!(order[0].0.starts_with("2026-05-12 19:42") && order[0].0.contains("Tickets"), "{order:?}");
    assert_eq!(order[0].1, Some(30.0));
    assert!(order[1].0.contains("Lunch"), "{order:?}");
}
