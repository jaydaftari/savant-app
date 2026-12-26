#![allow(clippy::unwrap_used)]

//! Notion, Evernote and mail-app exports, end to end: the export a person downloads, through
//! `connectors::import`, to files an AI app can search.

mod common;

use common::{files_under, new_drive, read, write, zip};
use savant_core::connectors;
use savant_core::tools::{self, GrepOptions};

/// The files a search finds.
fn found(drive: &savant_core::Drive, pattern: &str) -> Vec<String> {
    let hits = tools::grep(drive, &savant_core::Access::Owner, &GrepOptions::new(pattern)).unwrap();
    hits.files().into_iter().map(ToString::to_string).collect()
}

/// A Notion page or database id (32 hex characters).
fn id(c: char) -> String {
    c.to_string().repeat(32)
}

/// A workspace export as Notion sends it: a zip holding `Export-…-Part-1.zip`.
fn notion_export(dir: &std::path::Path, name: &str, q3_title: &str) -> std::path::PathBuf {
    let (roadmap, q3, tasks, ship, ideas, ideas_too) = (id('a'), id('b'), id('c'), id('d'), id('e'), id('f'));
    let q3_file = q3_title.replace(' ', "%20");
    let roadmap_page = format!(
        "# Roadmap\n\nOur plan for 2026. Start with [{q3_title}](Roadmap%20{roadmap}/{q3_file}%20{q3}.md) and the \
         [task list](Roadmap%20{roadmap}/Tasks%20{tasks}.csv).\n\n![diagram.png](Roadmap%20{roadmap}/diagram.png)\n\n\
         Older thoughts are in [Ideas](https://www.notion.so/acme/Ideas-{ideas}?pvs=4) and [elsewhere](https://example.com/notes).\n"
    );
    let q3_page = format!(
        "# {q3_title}\n\nOwner: Sarah Chen\nStatus: In progress\n\nLaunch the mobile app before the September board \
         meeting. Back to [Roadmap](../Roadmap%20{roadmap}.md).\n"
    );
    let files: Vec<(String, Vec<u8>)> = vec![
        (format!("Roadmap {roadmap}.md"), roadmap_page.into_bytes()),
        (format!("Roadmap {roadmap}/{q3_title} {q3}.md"), q3_page.into_bytes()),
        (format!("Roadmap {roadmap}/diagram.png"), b"\x89PNG diagram".to_vec()),
        (format!("Roadmap {roadmap}/Tasks {tasks}.csv"), "\u{feff}Name,Status\nShip v2,Done\nHire designer,To do\n".into()),
        (
            format!("Roadmap {roadmap}/Tasks {tasks}_all.csv"),
            "\u{feff}Name,Status,Assignee,Notes\nShip v2,Done,Sarah Chen,Shipped on time\nHire designer,To do,Alex Morgan,\n"
                .into(),
        ),
        (
            format!("Roadmap {roadmap}/Tasks {tasks}/Ship v2 {ship}.md"),
            b"# Ship v2\n\nStatus: Done\nAssignee: Sarah Chen\n\nRelease notes for the v2 launch.\n".to_vec(),
        ),
        (format!("Ideas {ideas}.md"), b"# Ideas\n\nA podcast about seed rounds.\n".to_vec()),
        (format!("Ideas {ideas_too}.md"), b"# Ideas\n\nA newsletter for founders.\n".to_vec()),
    ];
    let files: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    let part = zip(dir, "Export-2c1f7a3e-9d4e-4f8a-9b0c-1d2e3f4a5b6c-Part-1.zip", &files);
    let part_bytes = std::fs::read(&part).unwrap();
    zip(dir, name, &[("Export-2c1f7a3e-9d4e-4f8a-9b0c-1d2e3f4a5b6c-Part-1.zip", &part_bytes)])
}

#[test]
fn a_notion_workspace_becomes_a_tree_of_pages_with_links_tables_and_files() {
    let (dir, drive) = new_drive();
    let export = notion_export(dir.path(), "a7c1_Export-2c1f7a3e.zip", "Q3 launch");
    let report = connectors::import(&drive, "notion", &export, "work", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/work/notion/me";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/Ideas (2).md"),
            format!("{base}/Ideas.md"),
            format!("{base}/Roadmap.md"),
            format!("{base}/Roadmap/Q3 launch.md"),
            format!("{base}/Roadmap/Tasks.md"),
            format!("{base}/Roadmap/Tasks/Ship v2.md"),
            format!("{base}/Roadmap/diagram.png"),
        ]
    );

    // Links point at the files here, ids gone; links elsewhere are left alone.
    let roadmap = read(&drive, &format!("{base}/Roadmap.md"));
    for link in [
        "[Q3 launch](Roadmap/Q3%20launch.md)",
        "[task list](Roadmap/Tasks.md)",
        "![diagram.png](Roadmap/diagram.png)",
        "[Ideas](Ideas.md)",
        "[elsewhere](https://example.com/notes)",
    ] {
        assert!(roadmap.contains(link), "{link} in {roadmap}");
    }
    assert!(roadmap.starts_with("---\nservice: \"Notion\"\nnotion_id: \"aaaa"), "{roadmap}");
    let q3 = read(&drive, &format!("{base}/Roadmap/Q3 launch.md"));
    assert!(q3.contains("# Q3 launch\n") && q3.contains("Back to [Roadmap](../Roadmap.md)."), "{q3}");
    assert_eq!(q3.matches("# Q3 launch").count(), 1, "the title isn't repeated: {q3}");

    // The database is a table (from the "_all" CSV, which has every column) linking to each row's page.
    let tasks = read(&drive, &format!("{base}/Roadmap/Tasks.md"));
    assert!(tasks.contains("rows: 2") && tasks.contains("| Name | Status | Assignee | Notes |"), "{tasks}");
    assert!(tasks.contains("| [Ship v2](Tasks/Ship%20v2.md) | Done | Sarah Chen | Shipped on time |"), "{tasks}");
    assert!(tasks.contains("| Hire designer | To do | Alex Morgan |  |"), "{tasks}");
    assert!(read(&drive, &format!("{base}/Roadmap/Tasks/Ship v2.md")).contains("database: \"Tasks\""));
    assert!(read(&drive, &format!("{base}/Ideas (2).md")).contains("A newsletter for founders."));

    assert_eq!(found(&drive, "September board meeting"), [format!("{base}/Roadmap/Q3 launch.md")]);
    let again = connectors::import(&drive, "notion", &export, "work", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_page_renamed_in_notion_updates_the_same_file() {
    let (dir, drive) = new_drive();
    let first = notion_export(dir.path(), "first.zip", "Q3 launch");
    connectors::import(&drive, "notion", &first, "work", None).unwrap();
    let before = files_under(&drive, "/work/notion/me");

    let renamed = notion_export(dir.path(), "renamed.zip", "Q3 mobile launch");
    let report = connectors::import(&drive, "notion", &renamed, "work", None).unwrap();
    assert_eq!((report.added, report.updated), (0, 2), "the page and the link to it: {report:?}");
    assert_eq!(files_under(&drive, "/work/notion/me"), before);
    let q3 = read(&drive, "/work/notion/me/Roadmap/Q3 launch.md");
    assert!(q3.contains("# Q3 mobile launch\n"), "{q3}");
    assert!(read(&drive, "/work/notion/me/Roadmap.md").contains("[Q3 mobile launch](Roadmap/Q3%20launch.md)"));
}

/// Base64 with line breaks, the way Evernote writes a note's files.
fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for (i, chunk) in bytes.chunks(3).enumerate() {
        if i > 0 && i % 19 == 0 {
            out.push('\n');
        }
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            out.push(if i <= chunk.len() { LETTERS[((n >> (18 - 6 * i)) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

const MAP: &[u8] = b"PNG: shinkansen route map";
/// MD5 of `MAP`, which the note's <en-media> names it by.
const MAP_HASH: &str = "55c51e818c003812e2cdc4563a5b84fb";

fn travel_enex() -> String {
    let ticket = common::pdf_with_text("Shinkansen ticket Tokyo to Kyoto");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE en-export SYSTEM "http://xml.evernote.com/pub/evernote-export4.dtd">
<en-export export-date="20260601T120000Z" application="Evernote" version="10.105.4">
  <note>
    <title>Japan trip</title>
    <content>
      <![CDATA[<?xml version="1.0" encoding="UTF-8" standalone="no"?>
<!DOCTYPE en-note SYSTEM "http://xml.evernote.com/pub/enml2.dtd">
<en-note><div>Day 3: <b>Fushimi Inari</b> at sunrise, then Nara.</div><div><en-media hash="{MAP_HASH}" type="image/png" /></div><div><a href="https://www.japan-guide.com/e/e3915.html">Fushimi guide</a></div></en-note>]]>
    </content>
    <created>20260512T091400Z</created>
    <updated>20260520T180000Z</updated>
    <tag>travel</tag>
    <tag>japan</tag>
    <note-attributes>
      <author>Alex Morgan</author>
      <source-url>https://www.japan-guide.com/</source-url>
    </note-attributes>
    <task>
      <title>Book ryokan</title>
      <created>20260512T091500Z</created>
      <updated>20260512T091500Z</updated>
      <taskStatus>open</taskStatus>
      <inNote>true</inNote>
      <taskFlag>false</taskFlag>
      <sortWeight>A</sortWeight>
      <noteLevelID>t1</noteLevelID>
      <taskGroupNoteLevelID>g1</taskGroupNoteLevelID>
    </task>
    <resource>
      <data encoding="base64">{map}</data>
      <mime>image/png</mime>
      <width>640</width>
      <height>480</height>
      <resource-attributes><file-name>shinkansen map.png</file-name></resource-attributes>
    </resource>
    <resource>
      <data encoding="base64">
{ticket}
      </data>
      <mime>application/pdf</mime>
      <resource-attributes><file-name>ticket.pdf</file-name><attachment>true</attachment></resource-attributes>
    </resource>
  </note>
  <note>
    <title>Packing list</title>
    <content><![CDATA[<en-note><div><en-todo checked="true"/>Passport</div><div><en-todo checked="false"/>Rail pass</div></en-note>]]></content>
    <created>20260501T080000Z</created>
    <tag>travel</tag>
  </note>
  <note>
    <title>Packing list</title>
    <content><![CDATA[<en-note><div><en-todo/>Sunscreen</div></en-note>]]></content>
    <created>20260601T080000Z</created>
  </note>
</en-export>
"#,
        map = base64(MAP),
        ticket = base64(&ticket),
    )
}

#[test]
fn evernote_notebooks_become_notes_with_tags_checkboxes_and_their_files() {
    let (dir, drive) = new_drive();
    let export = dir.path().join("Evernote");
    write(&export, "Travel.enex", travel_enex().as_bytes());
    write(
        &export,
        "Stacks/Work notes.enex",
        br#"<en-export><note><title>Food &amp; drinks budget</title><content><![CDATA[<en-note><div>Team dinner: 400&#160;EUR</div></en-note>]]></content><created>20260301T100000Z</created></note></en-export>"#,
    );
    let report = connectors::import(&drive, "evernote", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    assert_eq!(report.texts_extracted, 1, "the PDF is searchable");
    let base = "/personal/evernote/me";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/Travel/Japan trip files/shinkansen map.png"),
            format!("{base}/Travel/Japan trip files/ticket.pdf"),
            format!("{base}/Travel/Japan trip.md"),
            format!("{base}/Travel/Packing list (2).md"),
            format!("{base}/Travel/Packing list.md"),
            format!("{base}/Work notes/Food & drinks budget.md"),
        ]
    );

    let trip = read(&drive, &format!("{base}/Travel/Japan trip.md"));
    for expected in [
        "notebook: \"Travel\"",
        "created: \"2026-05-12T09:14:00Z\"",
        "tags: [\"travel\",\"japan\"]",
        "author: \"Alex Morgan\"",
        "source_url: \"https://www.japan-guide.com/\"",
        "attachments: [\"shinkansen map.png\",\"ticket.pdf\"]",
        "# Japan trip\n",
        "**Fushimi Inari** at sunrise",
        "![shinkansen map.png](Japan%20trip%20files/shinkansen%20map.png)",
        "- [ticket.pdf](Japan%20trip%20files/ticket.pdf)",
    ] {
        assert!(trip.contains(expected), "{expected} in {trip}");
    }
    assert!(trip.contains("Tasks:\n\n☐ Book ryokan"), "a task is listed, its title isn't the note's: {trip}");
    let map = std::fs::read(drive.os_path(&common::p(&format!("{base}/Travel/Japan trip files/shinkansen map.png"))))
        .unwrap();
    assert_eq!(map, MAP);
    let packing = read(&drive, &format!("{base}/Travel/Packing list.md"));
    assert!(packing.contains("☑ Passport\n☐ Rail pass"), "the earlier note keeps the plain name: {packing}");
    assert!(read(&drive, &format!("{base}/Travel/Packing list (2).md")).contains("☐ Sunscreen"));
    assert!(read(&drive, &format!("{base}/Work notes/Food & drinks budget.md")).contains("Team dinner: 400 EUR"));

    assert_eq!(found(&drive, "Fushimi Inari"), [format!("{base}/Travel/Japan trip.md")]);
    assert_eq!(found(&drive, "Shinkansen ticket"), [format!("{base}/Travel/Japan trip files/ticket.pdf")]);
    let again = connectors::import(&drive, "evernote", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
    // The same notebook picked on its own is the same notes.
    let single = connectors::import(&drive, "evernote", &export.join("Travel.enex"), "personal", None).unwrap();
    assert_eq!((single.added, single.updated), (0, 0), "{single:?}");
}

const INBOX: &str = "From sarah@northstar.vc Tue May 12 16:14:00 2026
Return-Path: <sarah@northstar.vc>
Delivered-To: alex@icloud.com
From: Sarah Chen <sarah@northstar.vc>
To: Alex Morgan <alex@icloud.com>
Subject: Re: Seed timing
Date: Tue, 12 May 2026 16:14:00 +0000
Message-ID: <seed-1@northstar.vc>
MIME-Version: 1.0
Content-Type: multipart/mixed; boundary=\"b1\"

--b1
Content-Type: text/plain; charset=utf-8

Let's close the seed round before the September board meeting.

From our side the term sheet is ready.
--b1
Content-Type: application/pdf; name=\"Term_Sheet.pdf\"
Content-Disposition: attachment; filename=\"Term_Sheet.pdf\"
Content-Transfer-Encoding: base64

{PDF}
--b1--

From noreply@icloud.com Wed May 13 09:00:00 2026
From: Apple <noreply@icloud.com>
To: alex@icloud.com
Subject: Your storage is almost full
Date: Wed, 13 May 2026 09:00:00 +0000
Message-ID: <storage-1@icloud.com>

Upgrade to iCloud+.
";

const WORK: &str = "From sarah@northstar.vc Thu May 14 10:00:00 2026
From: Sarah Chen <sarah@northstar.vc>
To: alex@icloud.com
Subject: Board deck
Date: Thu, 14 May 2026 10:00:00 +0000
Message-ID: <deck-1@northstar.vc>

Draft board deck attached soon.

From noreply@icloud.com Wed May 13 09:00:00 2026
From: Apple <noreply@icloud.com>
To: alex@icloud.com
Subject: Your storage is almost full
Date: Wed, 13 May 2026 09:00:00 +0000
Message-ID: <storage-1@icloud.com>

Upgrade to iCloud+.
";

/// Thunderbird: "From - <date>" envelopes, its own status headers, and Windows line ends.
const THUNDERBIRD: &str = "From - Mon Mar 02 08:30:00 2026\r
X-Mozilla-Status: 0001\r
X-Mozilla-Status2: 00000000\r
From: Priya Patel <priya@acme.io>\r
To: alex@icloud.com\r
Subject: Offsite venue\r
Date: Mon, 02 Mar 2026 08:30:00 +0000\r
Message-ID: <venue-1@acme.io>\r
\r
The offsite venue in Lisbon is booked.\r
\r
From - Tue Mar 03 09:00:00 2026\r
X-Mozilla-Status: 0001\r
From: Priya Patel <priya@acme.io>\r
To: alex@icloud.com\r
Subject: Offsite agenda\r
Date: Tue, 03 Mar 2026 09:00:00 +0000\r
Message-ID: <agenda-1@acme.io>\r
\r
Agenda: hiring, runway, roadmap.\r
";

#[test]
fn apple_mail_and_thunderbird_mailboxes_are_filed_by_day_with_their_mailbox_as_label() {
    let (dir, drive) = new_drive();
    let export = dir.path().join("Mail export");
    let pdf = base64(&common::pdf_with_text("Valuation cap 12M"));
    write(&export, "Inbox.mbox/mbox", INBOX.replace("{PDF}", &pdf).as_bytes());
    write(&export, "Inbox.mbox/table_of_contents", b"\x00\x01binary index");
    write(&export, "Inbox.mbox/Info.plist", b"<?xml version=\"1.0\"?><plist/>");
    write(&export, "Work.mbox/mbox", WORK.as_bytes());
    write(&export, "Thunderbird/Local Folders/Archives", b"");
    write(&export, "Thunderbird/Local Folders/Archives.sbd/2025", THUNDERBIRD.as_bytes());
    write(&export, "Thunderbird/Local Folders/Archives.sbd/2025.msf", b"// <!-- <mdb:mork:z v=\"1.4\"/> -->");
    write(&export, "Thunderbird/Local Folders/README", b"Not a mailbox.\n");
    write(
        &export,
        "Receipts/receipt.eml",
        b"From: Stripe <receipts@stripe.com>\r\nTo: alex@icloud.com\r\nSubject: Your receipt from Figma\r\nDate: Wed, 20 May 2026 12:00:00 +0000\r\nMessage-ID: <rcpt-1@stripe.com>\r\n\r\nFigma Professional, $15.00.\r\n",
    );

    let report = connectors::import(&drive, "mail", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/mail/alex@icloud.com";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/2026/03/02 Offsite venue – Priya Patel/message.md"),
            format!("{base}/2026/03/03 Offsite agenda – Priya Patel/message.md"),
            format!("{base}/2026/05/12 Re Seed timing – Sarah Chen/Term_Sheet.pdf"),
            format!("{base}/2026/05/12 Re Seed timing – Sarah Chen/message.md"),
            format!("{base}/2026/05/13 Your storage is almost full – Apple/message.md"),
            format!("{base}/2026/05/14 Board deck – Sarah Chen/message.md"),
            format!("{base}/2026/05/20 Your receipt from Figma – Stripe/message.md"),
        ]
    );
    let label = |path: &str| {
        let text = read(&drive, &format!("{base}/{path}/message.md"));
        text.lines().find(|l| l.starts_with("labels: ")).map(str::to_owned).unwrap_or_default()
    };
    assert_eq!(label("2026/05/12 Re Seed timing – Sarah Chen"), "labels: [\"Inbox\"]");
    assert_eq!(
        label("2026/05/13 Your storage is almost full – Apple"),
        "labels: [\"Inbox\"]",
        "filed once, from the inbox"
    );
    assert_eq!(label("2026/05/14 Board deck – Sarah Chen"), "labels: [\"Work\"]");
    assert_eq!(label("2026/03/02 Offsite venue – Priya Patel"), "labels: [\"Archives/2025\"]");
    assert_eq!(label("2026/05/20 Your receipt from Figma – Stripe"), "labels: [\"Receipts\"]");
    let seed = read(&drive, &format!("{base}/2026/05/12 Re Seed timing – Sarah Chen/message.md"));
    assert!(seed.contains("From our side the term sheet is ready."), "{seed}");

    assert_eq!(found(&drive, "Lisbon"), [format!("{base}/2026/03/02 Offsite venue – Priya Patel/message.md")]);
    assert_eq!(
        found(&drive, "Valuation cap"),
        [format!("{base}/2026/05/12 Re Seed timing – Sarah Chen/Term_Sheet.pdf")]
    );
    let again = connectors::import(&drive, "mail", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_single_mbox_file_goes_under_the_account_you_name() {
    let (dir, drive) = new_drive();
    write(dir.path(), "Archive.mbox", THUNDERBIRD.as_bytes());
    let report =
        connectors::import(&drive, "mail", &dir.path().join("Archive.mbox"), "work", Some("alex@acme.io")).unwrap();
    assert_eq!(report.added, 2, "{report:?}");
    let venue = read(&drive, "/work/mail/alex@acme.io/2026/03/02 Offsite venue – Priya Patel/message.md");
    assert!(venue.contains("labels: [\"Archive\"]"), "{venue}");
}

#[test]
fn the_wrong_export_says_so() {
    let (dir, drive) = new_drive();
    let other = zip(dir.path(), "something.zip", &[("notes.txt", b"hello")]);
    for (connector, says) in [
        ("notion", "doesn't look like a Notion export"),
        ("evernote", "doesn't look like an Evernote export"),
        ("mail", "doesn't look like a mailbox export"),
    ] {
        let err = connectors::import(&drive, connector, &other, "personal", None).unwrap_err();
        assert!(err.to_string().contains(says), "{connector}: {err}");
    }
    let html = zip(dir.path(), "notion-html.zip", &[(&format!("Roadmap {}.html", id('a')), b"<html></html>")]);
    let err = connectors::import(&drive, "notion", &html, "work", None).unwrap_err();
    assert!(err.to_string().contains("choose Markdown & CSV"), "{err}");
    write(dir.path(), "Travel.enex", b"<html><body>Not a note</body></html>");
    let err = connectors::import(&drive, "evernote", &dir.path().join("Travel.enex"), "personal", None).unwrap_err();
    assert!(err.to_string().contains("doesn't look like an Evernote export"), "{err}");
}
