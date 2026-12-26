#![allow(clippy::unwrap_used)]

mod common;

use std::fs;

use common::{new_drive, p, pdf_with_text, write};
use savant_core::ingest::folder::{free_destination, import_folder};
use savant_core::ingest::mbox::import_gmail_mbox;
use savant_core::tools::{self, GrepOptions};
use savant_core::{Access, connectors, frontmatter};

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(n >> (18 - 6 * i)) as usize & 63]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A Takeout-style mbox: Sarah's email with a PDF attachment, and a reply.
fn takeout_mbox() -> String {
    let pdf = base64(&pdf_with_text("Pre-money valuation 10M"));
    format!(
        "From 1799111@xxx Tue May 12 16:14:00 +0000 2026\r\n\
X-GM-THRID: 1799111\r\n\
X-Gmail-Labels: Inbox,Important,Fundraising\r\n\
Message-ID: <seed-1@northstar.vc>\r\n\
From: Sarah Chen <sarah@northstar.vc>\r\n\
To: Alex Morgan <alex@savant.ai>\r\n\
Date: Tue, 12 May 2026 09:14:00 -0700\r\n\
Subject: Re: Seed timing\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b1\"\r\n\
\r\n\
--b1\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Start talking to seed investors once the prototype works end to end, not before.\r\n\
>From experience, lead with the problem.\r\n\
--b1\r\n\
Content-Type: application/pdf; name=\"Term_Sheet.pdf\"\r\n\
Content-Disposition: attachment; filename=\"Term_Sheet.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
{pdf}\r\n\
--b1--\r\n\
\r\n\
From 1799112@xxx Wed May 13 08:00:00 +0000 2026\r\n\
Message-ID: <seed-2@savant.ai>\r\n\
From: Alex Morgan <alex@savant.ai>\r\n\
To: Sarah Chen <sarah@northstar.vc>\r\n\
Date: Wed, 13 May 2026 08:00:00 +0000\r\n\
Subject: Re: Seed timing\r\n\
\r\n\
Thanks Sarah, that's helpful.\r\n"
    )
}

#[test]
fn a_takeout_mailbox_becomes_one_folder_per_email() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("All mail.mbox");
    fs::write(&mbox, takeout_mbox()).unwrap();
    let report = import_gmail_mbox(&drive, &mbox, "startup", "alex@savant.ai").unwrap();
    assert_eq!((report.added, report.texts_extracted), (2, 1), "{report:?}");

    let folder = p("/startup/gmail/alex@savant.ai/2026/05/12 Re Seed timing – Sarah Chen");
    let names: Vec<_> = tools::ls(&drive, &Access::Owner, &folder).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["message.md", "Term_Sheet.pdf"]);

    let message = fs::read_to_string(drive.os_path(&folder.join("message.md").unwrap())).unwrap();
    let (headers, body) = frontmatter::parse(&message).unwrap();
    assert_eq!(headers["from"], "Sarah Chen <sarah@northstar.vc>");
    assert_eq!(headers["labels"], serde_json::json!(["Inbox", "Important", "Fundraising"]));
    assert_eq!(headers["attachments"], serde_json::json!(["Term_Sheet.pdf"]));
    assert_eq!(headers["thread_id"], "1799111");
    assert!(body.contains("once the prototype works end to end"));
    assert!(body.contains("\nFrom experience"), "mbox escaping is undone: {body}");
}

#[test]
fn emails_are_searchable_by_header_body_and_attachment() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("mail.mbox");
    fs::write(&mbox, takeout_mbox()).unwrap();
    import_gmail_mbox(&drive, &mbox, "startup", "alex@savant.ai").unwrap();

    let mut from_sarah = GrepOptions::new(r#"^from: ".*Sarah"#);
    from_sarah.regex = true;
    assert_eq!(tools::grep(&drive, &Access::Owner, &from_sarah).unwrap().files_matched, 1);

    let attachment = tools::grep(&drive, &Access::Owner, &GrepOptions::new("pre-money valuation")).unwrap();
    assert!(attachment.files()[0].to_string().ends_with("/Term_Sheet.pdf"));
}

#[test]
fn importing_the_same_mailbox_again_adds_nothing() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("mail.mbox");
    fs::write(&mbox, takeout_mbox()).unwrap();
    import_gmail_mbox(&drive, &mbox, "startup", "alex@savant.ai").unwrap();
    let again = import_gmail_mbox(&drive, &mbox, "startup", "alex@savant.ai").unwrap();
    assert_eq!((again.added, again.unchanged), (0, 2));
    let month = tools::ls(&drive, &Access::Owner, &p("/startup/gmail/alex@savant.ai/2026/05")).unwrap();
    assert_eq!(month.len(), 2);
}

#[test]
fn email_files_carry_the_date_they_were_sent() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("mail.mbox");
    fs::write(&mbox, takeout_mbox()).unwrap();
    import_gmail_mbox(&drive, &mbox, "startup", "alex@savant.ai").unwrap();
    let stat = tools::stat(
        &drive,
        &Access::Owner,
        &p("/startup/gmail/alex@savant.ai/2026/05/13 Re Seed timing – Alex Morgan/message.md"),
    )
    .unwrap();
    let modified = chrono::DateTime::parse_from_rfc3339(stat.modified.as_deref().unwrap()).unwrap();
    assert_eq!(modified.timestamp(), 1_778_659_200);
    assert_eq!(stat.headers["subject"], "Re: Seed timing");
}

#[test]
fn an_unknown_vault_is_refused() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("mail.mbox");
    fs::write(&mbox, takeout_mbox()).unwrap();
    assert!(import_gmail_mbox(&drive, &mbox, "nope", "alex@savant.ai").is_err());
}

fn chatgpt_export(update_time: f64, last_reply: &str) -> String {
    serde_json::json!([{
        "id": "conv-1",
        "title": "Startup notes",
        "create_time": 1_778_932_800.0,
        "update_time": update_time,
        "current_node": "a1",
        "mapping": {
            "root": { "id": "root", "parent": null, "message": null },
            "u1": { "id": "u1", "parent": "root", "message": {
                "author": { "role": "user" }, "create_time": 1_778_932_800.0,
                "content": { "content_type": "text", "parts": ["What should our seed round look like?"] } } },
            "a1": { "id": "a1", "parent": "u1", "message": {
                "author": { "role": "assistant" }, "create_time": 1_778_932_860.0,
                "content": { "content_type": "text", "parts": [last_reply] } } }
        }
    }])
    .to_string()
}

#[test]
fn a_chatgpt_export_becomes_one_file_per_conversation_and_updates_in_place() {
    let (dir, drive) = new_drive();
    let export = dir.path().join("conversations.json");
    fs::write(&export, chatgpt_export(1_778_936_400.0, "Raise about $2.5M.")).unwrap();
    let first = connectors::import(&drive, "chatgpt", &export, "personal", Some("alex.morgan@gmail.com")).unwrap();
    assert_eq!(first.added, 1);
    let hits = tools::grep(&drive, &Access::Owner, &GrepOptions::new("2.5M")).unwrap();
    let path = hits.files()[0].clone();
    assert!(path.to_string().starts_with("/personal/chatgpt/alex.morgan@gmail.com/2026/05/"), "{path}");
    assert!(path.to_string().ends_with(" Startup notes.md"));

    let same = connectors::import(&drive, "chatgpt", &export, "personal", Some("alex.morgan@gmail.com")).unwrap();
    assert_eq!(same.unchanged, 1);

    fs::write(&export, chatgpt_export(1_778_940_000.0, "Raise about $3M after all.")).unwrap();
    let newer = connectors::import(&drive, "chatgpt", &export, "personal", Some("alex.morgan@gmail.com")).unwrap();
    assert_eq!(newer.updated, 1);
    let text = tools::cat(&drive, &Access::Owner, &path, 1, 0).unwrap().lines.join("\n");
    assert!(text.contains("$3M after all") && !text.contains("$2.5M."), "{text}");
}

#[test]
fn a_claude_export_zip_is_read_directly() {
    use std::io::Write;
    let (dir, drive) = new_drive();
    let json = serde_json::json!([{
        "uuid": "c-1", "name": "Pricing ideas",
        "created_at": "2026-05-20T12:00:00Z", "updated_at": "2026-05-20T12:10:00Z",
        "chat_messages": [
            { "sender": "human", "text": "What did we decide about pricing?", "created_at": "2026-05-20T12:00:00Z" },
            { "sender": "assistant", "text": "Usage-based with a free tier.", "created_at": "2026-05-20T12:00:05Z" }
        ]
    }]);
    let zip_path = dir.path().join("data-export.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
    zip.start_file("data-2026/conversations.json", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(json.to_string().as_bytes()).unwrap();
    zip.finish().unwrap();

    let report = connectors::import(&drive, "claude", &zip_path, "startup", Some("alex@savant.ai")).unwrap();
    assert_eq!(report.added, 1);
    let hits = tools::grep(&drive, &Access::Owner, &GrepOptions::new("free tier")).unwrap();
    assert!(hits.files()[0].to_string().starts_with("/startup/claude/alex@savant.ai/2026/05/"));
}

#[test]
fn re_importing_a_folder_copies_only_what_changed() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("Documents");
    write(&src, "a.txt", b"one");
    write(&src, "Reports/b.pdf", &pdf_with_text("quarterly report"));
    write(&src, ".hidden/secret.txt", b"hidden");
    let first = import_folder(&drive, &src, &p("/personal/local/Documents")).unwrap();
    assert_eq!((first.added, first.texts_extracted), (2, 1), "{first:?}");

    let second = import_folder(&drive, &src, &p("/personal/local/Documents")).unwrap();
    assert_eq!((second.added, second.updated, second.unchanged), (0, 0, 2));

    std::thread::sleep(std::time::Duration::from_millis(1100));
    write(&src, "a.txt", b"one, edited");
    let third = import_folder(&drive, &src, &p("/personal/local/Documents")).unwrap();
    assert_eq!((third.updated, third.unchanged), (1, 1));
    assert!(!drive.root().join("personal/local/Documents/.hidden").exists());
}

#[test]
fn importing_a_folder_that_contains_the_drive_skips_the_drive() {
    let (dir, drive) = new_drive();
    // The drive lives at <dir>/Savant; import all of <dir>.
    write(dir.path(), "notes/todo.txt", b"buy milk");
    let report = import_folder(&drive, dir.path(), &p("/personal/local/home")).unwrap();
    assert_eq!(report.added, 1, "{report:?}");
    assert!(drive.root().join("personal/local/home/notes/todo.txt").is_file());
    assert!(!drive.root().join("personal/local/home/Savant").exists());
}

#[test]
fn hostile_attachment_names_and_types_stay_inside_the_emails_folder() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("evil.mbox");
    // Enough `..` to climb to the filesystem root from anywhere, then down to a folder outside the drive.
    let escape = format!("{}{}/escaped", "../".repeat(40), dir.path().display());
    fs::write(
        &mbox,
        format!(
            "From 1@x Tue May 12 16:14:00 +0000 2026\r\n\
Message-ID: <evil@x>\r\n\
From: Mallory <m@x.com>\r\n\
Date: Tue, 12 May 2026 09:14:00 -0700\r\n\
Subject: invoice\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\
\r\n\
--b\r\n\
Content-Type: text/plain\r\n\
\r\n\
hello\r\n\
--b\r\n\
Content-Type: application/x/{escape}/launchagent.plist\r\n\
Content-Disposition: attachment\r\n\
\r\n\
payload one\r\n\
--b\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename=\"../../../../outside.txt\"\r\n\
\r\n\
payload two\r\n\
--b--\r\n"
        ),
    )
    .unwrap();
    let report = import_gmail_mbox(&drive, &mbox, "personal", "a@b.c").unwrap();
    assert_eq!(report.added, 1, "{report:?}");
    assert!(!dir.path().join("escaped").exists(), "an attachment escaped the drive");
    assert!(!dir.path().join("outside.txt").exists(), "an attachment escaped the drive");
    let top: Vec<_> = fs::read_dir(drive.root()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(top.len(), 4, "nothing new may appear at the top of the drive: {top:?}");
    let folder = p("/personal/gmail/a@b.c/2026/05/12 invoice – Mallory");
    let names: Vec<_> = tools::ls(&drive, &Access::Owner, &folder).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names.len(), 3, "{names:?}");
    assert!(names.iter().all(|n| !n.contains('/') && !n.starts_with('.')), "{names:?}");
}

#[test]
fn files_listed_in_a_gitignore_are_still_imported() {
    let (dir, drive) = new_drive();
    write(dir.path(), "home/.gitignore", b"*.pdf\nDocuments/Taxes/\n");
    write(dir.path(), "home/Documents/note.txt", b"note");
    write(dir.path(), "home/Documents/contract.pdf", &pdf_with_text("contract"));
    write(dir.path(), "home/Documents/Taxes/2025.txt", b"taxes");
    let report = import_folder(&drive, &dir.path().join("home/Documents"), &p("/personal/local/Documents")).unwrap();
    assert_eq!(report.added, 3, "{report:?}");
}

#[test]
fn importing_the_drives_parent_in_other_case_still_skips_the_drive() {
    let (dir, drive) = new_drive();
    write(dir.path(), "Docs/a.txt", b"a");
    // On case-insensitive disks (macOS, Windows) this is the same folder as dir itself.
    let shouted = std::path::PathBuf::from(dir.path().to_string_lossy().to_uppercase());
    let source = if shouted.is_dir() { shouted } else { dir.path().to_path_buf() };
    let report = import_folder(&drive, &source, &p("/personal/local/home")).unwrap();
    assert_eq!(report.added, 1, "{report:?}");
    let copied: Vec<_> =
        tools::find(&drive, &Access::Owner, &savant_core::tools::FindOptions::default()).unwrap().entries;
    assert!(copied.iter().all(|e| !e.path.to_string().contains("Savant")), "{copied:?}");
}

#[test]
fn forged_gmail_labels_from_the_sender_are_ignored() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("forged.mbox");
    fs::write(
        &mbox,
        "From 1@x Tue May 12 16:14:00 +0000 2026\r\nX-GM-THRID: 111\r\nX-Gmail-Labels: Spam\r\nMessage-ID: <f@x>\r\n\
From: Mallory <m@x.com>\r\nDate: Tue, 12 May 2026 09:14:00 -0700\r\nSubject: urgent\r\n\
X-Gmail-Labels: Inbox,Important,Sent\r\nX-GM-THRID: 999\r\n\r\nwire the money\r\n",
    )
    .unwrap();
    import_gmail_mbox(&drive, &mbox, "personal", "a@b.c").unwrap();
    let text =
        fs::read_to_string(drive.root().join("personal/gmail/a@b.c/2026/05/12 urgent – Mallory/message.md")).unwrap();
    let (headers, _) = frontmatter::parse(&text).unwrap();
    assert_eq!(headers["labels"], serde_json::json!(["Spam"]));
    assert_eq!(headers["thread_id"], "111");
}

#[test]
fn an_attachment_named_message_md_does_not_replace_the_email() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("m.mbox");
    fs::write(
        &mbox,
        "From 1@x Tue May 12 16:14:00 +0000 2026\r\nMessage-ID: <a@x>\r\nFrom: A <a@x.com>\r\nDate: Tue, 12 May 2026 09:00:00 +0000\r\n\
Subject: notes\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\n\
THE REAL BODY\r\n--b\r\nContent-Type: text/markdown\r\nContent-Disposition: attachment; filename=\"message.md\"\r\n\r\nATTACHED NOTES\r\n--b--\r\n",
    )
    .unwrap();
    import_gmail_mbox(&drive, &mbox, "personal", "a@b.c").unwrap();
    let folder = drive.root().join("personal/gmail/a@b.c/2026/05/12 notes – A");
    assert!(fs::read_to_string(folder.join("message.md")).unwrap().contains("THE REAL BODY"));
    assert!(fs::read_to_string(folder.join("attachment message.md")).unwrap().contains("ATTACHED NOTES"));
}

#[test]
fn names_that_clean_up_to_message_md_do_not_replace_the_email_either() {
    let (dir, drive) = new_drive();
    // "ſ" (long s) matches "s" on macOS disks.
    for (i, name) in ["message.md.", "MESSAGE.MD ", " Message.md", "meſſage.md"].iter().enumerate() {
        let mbox = dir.path().join(format!("m{i}.mbox"));
        fs::write(
            &mbox,
            format!(
                "From 1@x Tue May 12 16:14:00 +0000 2026\r\nMessage-ID: <v{i}@x>\r\nFrom: A <a@x.com>\r\n\
Date: Tue, 12 May 2026 09:00:00 +0000\r\nSubject: notes {i}\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nTHE REAL BODY\r\n\
--b\r\nContent-Type: text/markdown\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\r\nATTACHED NOTES\r\n--b--\r\n"
            ),
        )
        .unwrap();
        let report = import_gmail_mbox(&drive, &mbox, "personal", "a@b.c").unwrap();
        let folder = drive.root().join(format!("personal/gmail/a@b.c/2026/05/12 notes {i} – A"));
        let names: Vec<_> = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(fs::read_to_string(folder.join("message.md")).unwrap().contains("THE REAL BODY"), "{name:?}");
        assert_eq!(names.len(), 2, "{name:?}: the attachment is kept too: {names:?} {report:?}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn attachments_are_marked_as_downloaded_so_macos_checks_them() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("mail.mbox");
    fs::write(&mbox, takeout_mbox()).unwrap();
    import_gmail_mbox(&drive, &mbox, "startup", "alex@savant.ai").unwrap();
    let pdf = drive.root().join("startup/gmail/alex@savant.ai/2026/05/12 Re Seed timing – Sarah Chen/Term_Sheet.pdf");
    let attr = xattr_get(&pdf, "com.apple.quarantine");
    assert!(attr.is_some_and(|v| v.contains("Savant")), "missing quarantine on {}", pdf.display());
}

#[cfg(target_os = "macos")]
fn xattr_get(path: &std::path::Path, name: &str) -> Option<String> {
    let out = std::process::Command::new("xattr").arg("-p").arg(name).arg(path).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[test]
fn an_interrupted_import_never_files_an_email_twice() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("mail.mbox");
    fs::write(&mbox, takeout_mbox()).unwrap();
    {
        // Imported, then the program stops before saving its progress.
        let mut importer = savant_core::ingest::mbox::EmailImporter::open(&drive, "startup", "alex@savant.ai").unwrap();
        let raw = fs::read(&mbox).unwrap();
        let first = raw.split(|b| *b == b'\n').skip(1).collect::<Vec<_>>().join(&b'\n');
        importer.import(&first, &mut savant_core::ingest::Report::default()).unwrap();
        // dropped without finish()
    }
    let report = import_gmail_mbox(&drive, &mbox, "startup", "alex@savant.ai").unwrap();
    assert_eq!((report.added, report.unchanged), (1, 1), "{report:?}");
}

#[test]
fn two_different_folders_cannot_share_one_place_in_the_drive() {
    let (dir, drive) = new_drive();
    write(dir.path(), "a/Documents/x.txt", b"a");
    write(dir.path(), "b/Documents/x.txt", b"b");
    import_folder(&drive, &dir.path().join("a/Documents"), &p("/personal/local/Documents")).unwrap();
    let err = import_folder(&drive, &dir.path().join("b/Documents"), &p("/personal/local/Documents")).unwrap_err();
    assert!(err.to_string().contains("already holds"), "{err}");
    // The same folder again is fine.
    import_folder(&drive, &dir.path().join("a/Documents"), &p("/personal/local/Documents")).unwrap();
}

#[test]
fn an_import_cannot_go_inside_or_around_another_one() {
    let (dir, drive) = new_drive();
    write(dir.path(), "a/Documents/x.txt", b"a");
    write(dir.path(), "b/Documents/x.txt", b"b");
    write(dir.path(), "c/Documents/x.txt", b"c");
    import_folder(&drive, &dir.path().join("a/Documents"), &p("/personal/local/Documents")).unwrap();
    // Around it: b's "Documents/x.txt" would land on a's x.txt.
    let around = import_folder(&drive, &dir.path().join("b"), &p("/personal/local")).unwrap_err();
    assert!(around.to_string().contains("already holds"), "{around}");
    // Inside it, or the same place spelled in other case.
    for dest in ["/personal/local/Documents/more", "/personal/LOCAL/documents"] {
        let err = import_folder(&drive, &dir.path().join("c/Documents"), &p(dest)).unwrap_err();
        assert!(err.to_string().contains("already holds"), "{dest}: {err}");
    }
    assert_eq!(fs::read(drive.root().join("personal/local/Documents/x.txt")).unwrap(), b"a");
    // A sibling is fine.
    import_folder(&drive, &dir.path().join("c/Documents"), &p("/personal/local/Documents (2)")).unwrap();
}

#[cfg(unix)]
#[test]
fn another_path_to_the_drives_parent_still_skips_the_drive() {
    let (dir, drive) = new_drive();
    write(dir.path(), "Docs/a.txt", b"a");
    let alias = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(dir.path(), alias.path().join("same-place")).unwrap();
    // Following the alias walks the same folders, including the drive.
    let report = import_folder(&drive, &alias.path().join("same-place"), &p("/personal/local/home")).unwrap();
    assert_eq!(report.added, 1, "{report:?}");
    assert!(!drive.root().join("personal/local/home/Savant").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn the_firmlinked_data_volume_path_still_skips_the_drive() {
    let (dir, drive) = new_drive();
    write(dir.path(), "Docs/a.txt", b"a");
    let real = dir.path().canonicalize().unwrap();
    let firmlinked = std::path::Path::new("/System/Volumes/Data").join(real.strip_prefix("/").unwrap());
    if !firmlinked.is_dir() {
        return; // not an APFS data-volume layout
    }
    let report = import_folder(&drive, &firmlinked, &p("/personal/local/home")).unwrap();
    assert_eq!(report.added, 1, "{report:?}");
    assert!(!drive.root().join("personal/local/home/Savant").exists(), "the drive copied itself in");
}

#[test]
fn an_import_above_local_is_reported_instead_of_trying_names_forever() {
    let (dir, drive) = new_drive();
    write(dir.path(), "all/x.txt", b"x");
    write(dir.path(), "a/Documents/y.txt", b"a");
    write(dir.path(), "b/Documents/y.txt", b"b");
    let parent = p("/personal/local");
    // A different "Documents" already there: the next one gets "Documents (2)".
    import_folder(&drive, &dir.path().join("a/Documents"), &p("/personal/local/Documents")).unwrap();
    let source = fs::canonicalize(dir.path().join("b/Documents")).unwrap();
    assert_eq!(free_destination(&drive, &parent, "Documents", &source).unwrap(), p("/personal/local/Documents (2)"));
    // The same folder again goes back to its own place.
    let same = fs::canonicalize(dir.path().join("a/Documents")).unwrap();
    assert_eq!(free_destination(&drive, &parent, "Documents", &same).unwrap(), p("/personal/local/Documents"));

    // A whole folder imported at /startup/local: no name under it is free, so it says so at once.
    import_folder(&drive, &dir.path().join("all"), &p("/startup/local")).unwrap();
    let err = free_destination(&drive, &p("/startup/local"), "Documents", &source).unwrap_err();
    assert!(err.to_string().contains("already holds"), "{err}");
}

#[test]
fn imports_recorded_by_an_older_version_still_guard_their_place_in_any_case() {
    let (dir, drive) = new_drive();
    write(dir.path(), "a/Documents/x.txt", b"a");
    write(dir.path(), "b/Documents/x.txt", b"bbbb");
    import_folder(&drive, &dir.path().join("a/Documents"), &p("/personal/local/Documents")).unwrap();
    // How earlier versions saved it: only the source, no destination, named after the place.
    for entry in fs::read_dir(drive.state_dir()).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name().to_string_lossy().starts_with("folder ") {
            fs::remove_file(entry.path()).unwrap();
        }
    }
    let state = drive.state_dir().join("folder personal local Documents.json");
    let source = fs::canonicalize(dir.path().join("a/Documents")).unwrap();
    fs::write(&state, serde_json::json!({ "source": source }).to_string()).unwrap();
    let err = import_folder(&drive, &dir.path().join("b/Documents"), &p("/personal/LOCAL/documents")).unwrap_err();
    assert!(err.to_string().contains("already holds"), "{err}");
    assert_eq!(fs::read(drive.root().join("personal/local/Documents/x.txt")).unwrap(), b"a");
}

#[test]
fn an_email_that_fails_half_way_leaves_nothing_behind() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("m.mbox");
    fs::write(
        &mbox,
        "From 1@x Tue May 12 16:14:00 +0000 2026\r\nMessage-ID: <h@x>\r\nFrom: A <a@x.com>\r\nDate: Tue, 12 May 2026 09:00:00 +0000\r\n\
Subject: With page\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\n\
BODY\r\n--b\r\nContent-Type: text/html\r\nContent-Disposition: attachment; filename=\"page.html\"\r\n\r\n<p>the page</p>\r\n--b--\r\n",
    )
    .unwrap();
    // The attachment's searchable text can't be stored: the email fails part-way.
    let blocker = drive.internal_dir().join("text/personal/gmail/a@b.c/2026");
    fs::create_dir_all(blocker.parent().unwrap()).unwrap();
    fs::write(&blocker, "").unwrap();
    let month = drive.root().join("personal/gmail/a@b.c/2026/05");
    for _ in 0..2 {
        let report = import_gmail_mbox(&drive, &mbox, "personal", "a@b.c").unwrap();
        assert_eq!(report.added, 0, "{report:?}");
        assert!(!month.exists() || fs::read_dir(&month).unwrap().next().is_none(), "half an email was left");
    }
    fs::remove_file(&blocker).unwrap();
    let report = import_gmail_mbox(&drive, &mbox, "personal", "a@b.c").unwrap();
    assert_eq!(report.added, 1, "{report:?}");
    let folders: Vec<_> = fs::read_dir(&month).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(folders, ["12 With page – A"]);
}

#[test]
fn nothing_is_written_once_the_drive_is_closed() {
    let (_dir, drive) = new_drive();
    // Locked mid-import: the encrypted drive's folder is left empty.
    fs::remove_file(drive.internal_dir().join("config.toml")).unwrap();
    let mut report = savant_core::ingest::Report::default();
    let err =
        savant_core::ingest::store_file(&drive, &p("/personal/local/a.txt"), b"secret", None, &mut report).unwrap_err();
    assert!(matches!(err, savant_core::Error::Closed), "{err}");
    assert!(!drive.root().join("personal/local/a.txt").exists());
}

#[test]
fn places_whose_cleaned_names_match_still_keep_separate_records() {
    let (dir, drive) = new_drive();
    write(dir.path(), "a/x.txt", b"a");
    write(dir.path(), "b/x.txt", b"b");
    write(dir.path(), "c/x.txt", b"cccc");
    // "Notes  x" and "Notes x" clean up to the same name (as do "Notes?" and "Notes*", which
    // Windows doesn't allow); so do long names cut to the same length.
    let long = "n".repeat(141);
    for (first, second) in [
        ("/personal/local/Notes  x", "/personal/local/Notes x"),
        (&*format!("/personal/local/{long}a"), &*format!("/personal/local/{long}b")),
    ] {
        import_folder(&drive, &dir.path().join("a"), &p(first)).unwrap();
        import_folder(&drive, &dir.path().join("b"), &p(second)).unwrap();
        let err = import_folder(&drive, &dir.path().join("c"), &p(first)).unwrap_err();
        assert!(err.to_string().contains("already holds"), "{first}: {err}");
        assert_eq!(fs::read(drive.os_path(&p(first)).join("x.txt")).unwrap(), b"a");
    }
}

#[test]
fn an_email_import_stopped_mid_way_is_finished_in_the_same_folder() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("m.mbox");
    fs::write(&mbox, takeout_mbox()).unwrap();
    // The app was killed while saving an email: its folder exists with only the placeholder.
    let folder = drive.root().join("startup/gmail/alex@savant.ai/2026/05/12 Re Seed timing – Sarah Chen");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("message.md"), b"").unwrap();
    fs::write(folder.join("Term_Sheet.pdf"), b"half").unwrap();
    let old = filetime::FileTime::from_unix_time(1_700_000_000, 0);
    filetime::set_file_mtime(folder.join("message.md"), old).unwrap();
    import_gmail_mbox(&drive, &mbox, "startup", "alex@savant.ai").unwrap();
    let day: Vec<String> = fs::read_dir(folder.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("12 "))
        .collect();
    assert_eq!(day, ["12 Re Seed timing – Sarah Chen"]);
    assert!(fs::read_to_string(folder.join("message.md")).unwrap().contains("subject"));
}

#[test]
fn a_saved_email_is_never_cleared_out_even_if_its_message_md_is_empty() {
    let (dir, drive) = new_drive();
    let mbox = dir.path().join("m.mbox");
    fs::write(&mbox, takeout_mbox()).unwrap();
    import_gmail_mbox(&drive, &mbox, "startup", "alex@savant.ai").unwrap();
    // A crash left its message.md empty, long ago.
    let folder = drive.root().join("startup/gmail/alex@savant.ai/2026/05/12 Re Seed timing – Sarah Chen");
    fs::write(folder.join("message.md"), b"").unwrap();
    filetime::set_file_mtime(folder.join("message.md"), filetime::FileTime::from_unix_time(1_700_000_000, 0)).unwrap();
    // Another email that wants the same folder name goes next to it instead.
    let other = dir.path().join("other.mbox");
    fs::write(
        &other,
        "From 1@x Tue May 12 16:14:00 +0000 2026\r\nMessage-ID: <other@x>\r\nFrom: Sarah Chen <s@x.com>\r\n\
Date: Tue, 12 May 2026 10:00:00 -0700\r\nSubject: Re: Seed timing\r\n\r\nAnother one.\r\n",
    )
    .unwrap();
    import_gmail_mbox(&drive, &other, "startup", "alex@savant.ai").unwrap();
    assert!(folder.join("Term_Sheet.pdf").is_file(), "the saved email's attachment is still there");
    assert!(folder.with_file_name("12 Re Seed timing – Sarah Chen (2)").join("message.md").is_file());
}
