#![allow(clippy::unwrap_used)]

//! Grok, Gemini, DeepSeek, WhatsApp and Telegram exports, end to end: the file a person downloads,
//! through `connectors::import`, to documents an AI app can search. AI conversations are filed by
//! the day they happened where you are, so those paths are worked out for the time zone the tests
//! run in; chat apps record the phone's own clock, which reads the same everywhere.

mod common;

use common::{files_under, new_drive, read, write, zip};
use savant_core::connectors;
use savant_core::tools::{self, GrepOptions};

/// The `YYYY/MM/DD` a moment is filed under in this computer's time zone.
fn day(moment: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(moment).unwrap().with_timezone(&chrono::Local).format("%Y/%m/%d").to_string()
}

fn hits(drive: &savant_core::Drive, pattern: &str) -> Vec<String> {
    let found = tools::grep(drive, &savant_core::Access::Owner, &GrepOptions::new(pattern)).unwrap();
    found.files().iter().map(|p| p.to_string()).collect()
}

// ---------------------------------------------------------------------------------------------
// Grok

const GROK_ACCOUNT: &str =
    r#"{ "user": { "userId": "0d9c4f", "email": "alex@gmail.com", "givenName": "Alex" }, "sessions": [] }"#;

fn grok_export(title: &str, follow_up: bool) -> String {
    let follow = if follow_up {
        r#",{ "response": { "_id": "r4", "message": "And at a $12M cap?", "sender": "human", "parent_response_id": "r3",
              "create_time": { "$date": { "$numberLong": "1778587320000" } } } }"#
    } else {
        ""
    };
    format!(
        r#"{{ "conversations": [
  {{ "conversation": {{ "id": "c-seed", "user_id": "0d9c4f", "title": "{title}", "create_time": "2026-05-12T12:00:00.000000Z",
      "modify_time": "2026-05-12T12:05:00.000000Z", "starred": false, "system_prompt_name": "" }},
    "responses": [
      {{ "response": {{ "_id": "r1", "message": "How much should we raise for an 18-month runway?", "sender": "human",
          "create_time": {{ "$date": {{ "$numberLong": "1778587200000" }} }}, "parent_response_id": "", "model": "grok-3" }}, "share_link": null }},
      {{ "response": {{ "_id": "r2", "message": "(an answer you regenerated)", "sender": "assistant", "parent_response_id": "r1",
          "create_time": {{ "$date": {{ "$numberLong": "1778587210000" }} }}, "model": "grok-3" }} }},
      {{ "response": {{ "_id": "r3", "message": "About $2.5M at your burn rate.", "sender": "ASSISTANT", "parent_response_id": "r1",
          "create_time": {{ "$date": {{ "$numberLong": "1778587260000" }} }}, "model": "grok-3", "thinking_trace": "Let me compute the burn." }} }}
      {follow}
    ] }},
  {{ "conversation": {{ "id": "c-name", "title": "Naming ideas", "create_time": "2026-05-14T12:00:00Z", "modify_time": "2026-05-14T12:01:00Z" }},
    "responses": [
      {{ "response": {{ "_id": "n1", "message": "Ideas for an AI drive name?", "sender": "human", "create_time": {{ "$date": {{ "$numberLong": "1778760000000" }} }} }} }},
      {{ "response": {{ "_id": "n2", "message": "Savant, Vault, Attic.", "sender": "grok-3", "parent_response_id": "n1",
          "create_time": {{ "$date": {{ "$numberLong": "1778760030000" }} }} }} }}
    ] }}
], "projects": [], "tasks": [] }}"#
    )
}

#[test]
fn grok_attachments_are_saved_by_their_kind_and_linked_where_they_were() {
    let (dir, drive) = new_drive();
    let folder = "ttl/30d/export_data/0d9c4f";
    let chat = r#"{ "conversations": [
  { "conversation": { "id": "c-deck", "title": "Deck review", "create_time": "2026-05-12T12:00:00Z", "modify_time": "2026-05-12T12:05:00Z" },
    "responses": [
      { "response": { "_id": "r1", "message": "Thoughts on this slide and the deck?", "sender": "human",
          "create_time": { "$date": { "$numberLong": "1778587200000" } }, "file_attachments": ["a-slide", "a-deck", "a-lost"] } },
      { "response": { "_id": "r2", "message": "The slide is busy; the deck reads well.", "sender": "assistant", "parent_response_id": "r1",
          "create_time": { "$date": { "$numberLong": "1778587260000" } } } }
    ] }
], "projects": [] }"#;
    let export = zip(
        dir.path(),
        "grok-export.zip",
        &[
            (&format!("{folder}/prod-grok-backend.json"), chat.as_bytes()),
            (&format!("{folder}/prod-mc-auth-mgmt-api.json"), GROK_ACCOUNT.as_bytes()),
            (&format!("{folder}/prod-mc-asset-server/a-slide/content"), b"\x89PNG\r\n\x1a\nslide"),
            (&format!("{folder}/prod-mc-asset-server/a-deck/content"), b"%PDF-1.4 deck"),
            (&format!("{folder}/prod-mc-asset-server/a-unused/content"), b"\x89PNG\r\n\x1a\nnot shown"),
        ],
    );
    let report = connectors::import(&drive, "grok", &export, "personal", None).unwrap();
    assert_eq!(report.added, 1, "{report:?}");
    assert!(report.info.contains(&"Saved 2 attached files from the conversations.".to_owned()), "{report:?}");
    let base = "/personal/grok/alex@gmail.com";
    let doc = format!("{base}/{} Deck review.md", day("2026-05-12T12:00:00Z"));
    assert_eq!(
        files_under(&drive, base),
        [doc.clone(), format!("{base}/files/a-deck.pdf"), format!("{base}/files/a-slide.png")]
    );
    let text = read(&drive, &doc);
    assert!(text.contains(&format!("[image: {base}/files/a-slide.png]")), "{text}");
    assert!(text.contains(&format!("[attached: {base}/files/a-deck.pdf]")), "{text}");
    assert!(text.contains("[attached file]") && !text.contains('\u{1}'), "{text}");

    let again = connectors::import(&drive, "grok", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated, again.unchanged), (0, 0, 1), "{again:?}");
    assert!(again.info.iter().all(|line| !line.starts_with("Saved")), "{again:?}");
}

#[test]
fn a_grok_export_files_each_conversation_by_day_under_the_account() {
    let (dir, drive) = new_drive();
    let folder = "ttl/30d/export_data/0d9c4f";
    let export = zip(
        dir.path(),
        "grok-export.zip",
        &[
            (&format!("{folder}/prod-grok-backend.json"), grok_export("Seed round math", false).as_bytes()),
            (&format!("{folder}/prod-mc-auth-mgmt-api.json"), GROK_ACCOUNT.as_bytes()),
            (&format!("{folder}/prod-mc-billing.json"), b"{}"),
            (&format!("{folder}/prod-mc-asset-server/5b1c/content"), b"\x89PNG"),
        ],
    );
    let report = connectors::import(&drive, "grok", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/grok/alex@gmail.com";
    let seed_path = format!("{base}/{} Seed round math.md", day("2026-05-12T12:00:00Z"));
    assert_eq!(
        files_under(&drive, base),
        [seed_path.clone(), format!("{base}/{} Naming ideas.md", day("2026-05-14T12:00:00Z"))]
    );
    let seed = read(&drive, &seed_path);
    assert!(seed.contains("service: \"Grok\"") && seed.contains("conversation_id: \"c-seed\""), "{seed}");
    assert!(seed.contains("**You** · ") && seed.contains("How much should we raise"), "{seed}");
    assert!(seed.contains("**Grok** · ") && seed.contains("About $2.5M at your burn rate."), "{seed}");
    assert!(!seed.contains("regenerated") && !seed.contains("compute the burn"), "the last branch only: {seed}");

    assert_eq!(hits(&drive, "burn rate"), std::slice::from_ref(&seed_path));
    let again = connectors::import(&drive, "grok", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated, again.unchanged), (0, 0, 2), "{again:?}");

    // A newer export: the conversation was renamed and went on. It's updated where it is.
    let newer = zip(
        dir.path(),
        "grok-export-2.zip",
        &[(&format!("{folder}/prod-grok-backend.json"), grok_export("Raising our seed", true).as_bytes())],
    );
    let report = connectors::import(&drive, "grok", &newer, "personal", Some("alex@gmail.com")).unwrap();
    assert_eq!((report.added, report.updated, report.unchanged), (0, 1, 1), "{report:?}");
    assert_eq!(files_under(&drive, base).len(), 2, "no duplicate for the new title");
    let seed = read(&drive, &seed_path);
    assert!(seed.contains("# Raising our seed") && seed.contains("And at a $12M cap?"), "{seed}");
}

// ---------------------------------------------------------------------------------------------
// Gemini

const GEMINI_ACTIVITY: &str = r#"[{
  "header": "Gemini Apps",
  "title": "Prompted How should I price our seed round?",
  "time": "2026-05-12T12:00:00.123Z",
  "products": ["Gemini Apps"],
  "activityControls": ["Gemini Apps Activity"],
  "safeHtmlItem": [{ "html": "<p>Start from <b>dilution</b>: most seed rounds sell 15–25%.</p><ul><li>Raise 18–24 months of runway</li></ul>" }]
},{
  "header": "Gemini Apps",
  "title": "Prompted Summarise the attached term sheet",
  "subtitles": [{ "name": "Attached 1 file." }, { "name": "-  Term Sheet.pdf" }],
  "time": "2026-05-12T12:10:00.000Z",
  "products": ["Gemini Apps"],
  "activityControls": ["Gemini Apps Activity"],
  "safeHtmlItem": [{ "html": "<p>It&#39;s a post-money SAFE with a $10M cap.</p>" }],
  "attachedFiles": ["Term Sheet-ff413d00619dec91.pdf"]
},{
  "header": "Gemini Apps",
  "title": "Used Gemini Apps",
  "time": "2026-05-12T12:20:00.000Z",
  "products": ["Gemini Apps"]
},{
  "header": "Gemini Apps",
  "title": "Prompted Ideas for a launch tweet",
  "time": "2026-05-13T12:00:00.000Z",
  "products": ["Gemini Apps"],
  "safeHtmlItem": [{ "html": "<p>Your files, searchable by any AI app.</p>" }]
}]"#;

const YOUTUBE_ACTIVITY: &str = r#"[{ "header": "YouTube", "title": "Watched How to raise a seed round", "titleUrl": "https://www.youtube.com/watch?v=abc123DEF45", "time": "2026-05-12T12:30:00Z", "products": ["YouTube"] }]"#;

#[test]
fn gemini_activity_in_a_whole_takeout_becomes_one_document_per_day() {
    let (dir, drive) = new_drive();
    let pdf = common::pdf_with_text("Liquidation preference one times");
    let export = zip(
        dir.path(),
        "takeout-20260601T120000Z-001.zip",
        &[
            ("Takeout/archive_browser.html", b"<html><body>Your Takeout</body></html>"),
            ("Takeout/My Activity/Gemini Apps/MyActivity.json", GEMINI_ACTIVITY.as_bytes()),
            ("Takeout/My Activity/Gemini Apps/Term Sheet-ff413d00619dec91.pdf", &pdf),
            ("Takeout/My Activity/YouTube/MyActivity.json", YOUTUBE_ACTIVITY.as_bytes()),
            ("Takeout/YouTube and YouTube Music/history/watch-history.json", YOUTUBE_ACTIVITY.as_bytes()),
        ],
    );
    let report = connectors::import(&drive, "gemini", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/gemini/me";
    let (first, second) = (day("2026-05-12T12:00:00Z"), day("2026-05-13T12:00:00Z"));
    assert_eq!(
        files_under(&drive, "/personal"),
        [
            format!("{base}/{first} files/Term Sheet-ff413d00619dec91.pdf"),
            format!("{base}/{first}.md"),
            format!("{base}/{second}.md"),
        ],
        "only Gemini's activity is imported"
    );
    let text = read(&drive, &format!("{base}/{first}.md"));
    assert!(text.contains("prompts: 2") && text.contains("# Gemini — "), "{text}");
    assert!(text.contains("**You** · ") && text.contains("How should I price our seed round?"), "{text}");
    assert!(
        text.contains("**Gemini**") && text.contains("**dilution**") && text.contains("Raise 18–24 months"),
        "{text}"
    );
    let dd = &first[8..];
    let files = format!("Files: [Term Sheet-ff413d00619dec91.pdf]({dd}%20files/Term%20Sheet-ff413d00619dec91.pdf)");
    assert!(text.contains(&files), "{text}");
    assert!(!text.contains("Used Gemini Apps"), "activity that isn't a prompt is left out: {text}");

    assert_eq!(hits(&drive, "post-money SAFE"), [format!("{base}/{first}.md")]);
    let again = connectors::import(&drive, "gemini", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn bard_html_and_a_later_json_takeout_merge_without_doubling() {
    let (dir, drive) = new_drive();
    let html = r#"<html><body><div class="mdl-grid">
<div class="outer-cell mdl-cell mdl-cell--12-col mdl-shadow--2dp"><div class="mdl-grid"><div class="header-cell mdl-cell mdl-cell--12-col"><p class="mdl-typography--title">Bard<br></p></div><div class="content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1">Prompted&nbsp;How should I price our seed round?<br>May 12, 2026, 5:00:00&#8239;AM PDT<br><p>Start from <b>dilution</b>.</p></div><div class="content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1 mdl-typography--text-right"></div><div class="content-cell mdl-cell mdl-cell--12-col mdl-typography--caption"><b>Products:</b><br>&emsp;Bard<br></div></div></div>
<div class="outer-cell mdl-cell mdl-cell--12-col mdl-shadow--2dp"><div class="mdl-grid"><div class="header-cell mdl-cell mdl-cell--12-col"><p class="mdl-typography--title">Bard<br></p></div><div class="content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1">Prompted&nbsp;Write a haiku about runway<br>May 11, 2026, 5:00:00&#8239;AM PDT<br><p>Cash burns like a fuse</p></div></div></div>
</div></body></html>"#;
    let old = zip(dir.path(), "takeout-2025.zip", &[("Takeout/My Activity/Bard/MyActivity.html", html.as_bytes())]);
    connectors::import(&drive, "gemini", &old, "personal", None).unwrap();
    let (eleventh, twelfth) = (day("2026-05-11T12:00:00Z"), day("2026-05-12T12:00:00Z"));
    assert!(read(&drive, &format!("/personal/gemini/me/{eleventh}.md")).contains("Cash burns like a fuse"));

    // The newer Takeout no longer reaches back to the 11th, and has the 12th in JSON.
    let newer = zip(
        dir.path(),
        "takeout-2026.zip",
        &[("Takeout/My Activity/Gemini Apps/MyActivity.json", GEMINI_ACTIVITY.as_bytes())],
    );
    connectors::import(&drive, "gemini", &newer, "personal", None).unwrap();
    let text = read(&drive, &format!("/personal/gemini/me/{twelfth}.md"));
    assert!(text.contains("prompts: 2"), "the same prompt from HTML and JSON is one prompt: {text}");
    assert_eq!(text.matches("How should I price our seed round?").count(), 1, "{text}");
    let older = read(&drive, &format!("/personal/gemini/me/{eleventh}.md"));
    assert!(older.contains("Cash burns like a fuse"), "older days stay: {older}");
}

// ---------------------------------------------------------------------------------------------
// DeepSeek

const DEEPSEEK_CONVERSATIONS: &str = r#"[
  { "id": "6f1d9a", "title": "Seed round", "inserted_at": "2026-05-12T20:00:00.000000+08:00", "updated_at": "2026-05-12T20:05:00.000000+08:00",
    "mapping": {
      "root": { "id": "root", "parent": null, "children": ["1"], "message": null },
      "1": { "id": "1", "parent": "root", "children": ["2", "3"], "message": { "files": [{ "id": "file-1", "file_name": "Term_Sheet.pdf", "content": "" }],
        "model": "deepseek-chat", "inserted_at": "2026-05-12T20:00:00.004000+08:00",
        "fragments": [{ "type": "REQUEST", "content": "How much runway does $2.5M buy us?" }] } },
      "2": { "id": "2", "parent": "1", "children": [], "message": { "files": [], "model": "deepseek-chat", "inserted_at": "2026-05-12T20:00:00.000000+08:00",
        "fragments": [{ "type": "RESPONSE", "content": "(an answer you regenerated)" }] } },
      "3": { "id": "3", "parent": "1", "children": [], "message": { "files": [], "model": "deepseek-reasoner", "inserted_at": "2026-05-12T20:03:00.000000+08:00",
        "fragments": [
          { "type": "THINK", "content": "Monthly burn is about $120k." },
          { "type": "SEARCH", "results": [{ "url": "https://example.com/runway", "title": "Startup runway guide" }] },
          { "type": "RESPONSE", "content": "About 20 months at a $120k monthly burn.[citation:1]" }
        ] } }
    } },
  { "id": "7a2e0b", "title": "Pricing page copy", "inserted_at": "2026-05-14T20:00:00.000000+08:00", "updated_at": "2026-05-14T20:01:00.000000+08:00",
    "mapping": {
      "root": { "id": "root", "parent": null, "children": ["1"], "message": null },
      "1": { "id": "1", "parent": "root", "children": ["2"], "message": { "inserted_at": "2026-05-14T20:00:00+08:00",
        "fragments": [{ "type": "REQUEST", "content": "Write a headline for our pricing page" }] } },
      "2": { "id": "2", "parent": "1", "children": [], "message": { "inserted_at": "2026-05-14T20:00:30+08:00",
        "fragments": [{ "type": "RESPONSE", "content": "Your AI drive, priced like a notebook." }] } }
    } }
]"#;

#[test]
fn a_deepseek_export_files_each_conversation_without_its_thinking() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "deepseek_data-2026-05-14.zip",
        &[
            ("conversations.json", DEEPSEEK_CONVERSATIONS.as_bytes()),
            ("user.json", br#"{ "user_id": "u-42", "email": "alex@gmail.com", "mobile": null }"#),
        ],
    );
    let report = connectors::import(&drive, "deepseek", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/deepseek/alex@gmail.com";
    let pricing = format!("{base}/{} Pricing page copy.md", day("2026-05-14T12:00:00Z"));
    let seed_path = format!("{base}/{} Seed round.md", day("2026-05-12T12:00:00Z"));
    assert_eq!(files_under(&drive, base), [seed_path.clone(), pricing.clone()]);
    let seed = read(&drive, &seed_path);
    assert!(seed.contains("How much runway does $2.5M buy us?\n\n[attached: Term_Sheet.pdf]"), "{seed}");
    assert!(seed.contains("**DeepSeek** · ") && seed.contains("About 20 months"), "{seed}");
    assert!(seed.contains("1. [Startup runway guide](https://example.com/runway)"), "{seed}");
    assert!(!seed.contains("regenerated") && !seed.contains("Monthly burn is"), "{seed}");

    assert_eq!(hits(&drive, "priced like a notebook"), [pricing]);
    let again = connectors::import(&drive, "deepseek", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated, again.unchanged), (0, 0, 2), "{again:?}");
}

// ---------------------------------------------------------------------------------------------
// WhatsApp

const IPHONE_CHAT: &str = "[30/12/2025, 12:00:00] Sarah Chen: \u{200e}Messages and calls are end-to-end encrypted. No one outside of this chat, not even WhatsApp, can read or listen to them.
[30/12/2025, 12:00:05] Sarah Chen: Happy new year, a little early!
[12/05/2026, 09:14:05] Sarah Chen: Did you see the term sheet?
It's on page 3.
[12/05/2026, 09:15:10] Alex Morgan: \u{200e}<attached: 00000012-PHOTO-2026-05-12-09-15-10.jpg>
[12/05/2026, 09:16:00] Alex Morgan: Term_Sheet.pdf \u{2022} \u{200e}3 pages \u{200e}<attached: 00000013-Term_Sheet.pdf>
[13/05/2026, 18:02:11] Sarah Chen: \u{200e}image omitted
";

#[test]
fn an_iphone_chat_export_becomes_a_document_per_year_with_its_media() {
    let (dir, drive) = new_drive();
    let pdf = common::pdf_with_text("Liquidation preference one times");
    let export = zip(
        dir.path(),
        "WhatsApp Chat - Sarah Chen.zip",
        &[
            ("_chat.txt", IPHONE_CHAT.as_bytes()),
            ("00000012-PHOTO-2026-05-12-09-15-10.jpg", b"\xff\xd8\xff\xe0 a photo"),
            ("00000013-Term_Sheet.pdf", &pdf),
        ],
    );
    let report = connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let chat = "/personal/whatsapp/me/Sarah Chen";
    assert_eq!(
        files_under(&drive, chat),
        [
            format!("{chat}/2025.md"),
            format!("{chat}/2026.md"),
            format!("{chat}/media/00000012-PHOTO-2026-05-12-09-15-10.jpg"),
            format!("{chat}/media/00000013-Term_Sheet.pdf"),
        ]
    );
    let year = read(&drive, &format!("{chat}/2026.md"));
    assert!(
        year.contains("# Sarah Chen — 2026") && year.contains("people: [\"Alex Morgan\",\"Sarah Chen\"]"),
        "{year}"
    );
    assert!(year.contains("## Tuesday 12 May"), "{year}");
    assert!(year.contains("- 09:14 · **Sarah Chen**: Did you see the term sheet?\n  It's on page 3.\n"), "{year}");
    assert!(
        year.contains(
            "**Alex Morgan**: [00000012-PHOTO-2026-05-12-09-15-10.jpg](media/00000012-PHOTO-2026-05-12-09-15-10.jpg)"
        ),
        "{year}"
    );
    assert!(
        year.contains("Term_Sheet.pdf • 3 pages [00000013-Term_Sheet.pdf](media/00000013-Term_Sheet.pdf)"),
        "{year}"
    );
    assert!(year.contains("- 18:02 · **Sarah Chen**: _image omitted_"), "{year}");
    let older = read(&drive, &format!("{chat}/2025.md"));
    assert!(older.contains("· _Messages and calls are end-to-end encrypted."), "a notice, not a message: {older}");

    assert_eq!(hits(&drive, "term sheet"), [format!("{chat}/2026.md")]);
    let again = connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");

    // Exported again a few days later: it no longer reaches back to 2025, and has a new message.
    let later_chat = format!(
        "{}[14/05/2026, 08:00:00] Sarah Chen: Signed!\n",
        IPHONE_CHAT.lines().skip(2).map(|l| format!("{l}\n")).collect::<String>()
    );
    let later = zip(dir.path(), "WhatsApp Chat - Sarah Chen (1).zip", &[("_chat.txt", later_chat.as_bytes())]);
    let report = connectors::import(&drive, "whatsapp", &later, "personal", None).unwrap();
    assert_eq!((report.added, report.updated), (0, 1), "{report:?}");
    let year = read(&drive, &format!("{chat}/2026.md"));
    assert!(year.contains("**Sarah Chen**: Signed!"), "{year}");
    assert_eq!(year.matches("Did you see the term sheet?").count(), 1, "{year}");
    assert!(year.contains("(media/00000012-PHOTO-2026-05-12-09-15-10.jpg)"), "the photo stays linked: {year}");
    assert!(read(&drive, &format!("{chat}/2025.md")).contains("Happy new year"), "older messages are kept");
}

#[test]
fn an_iphone_chat_is_named_after_its_zip_or_folder() {
    let (dir, drive) = new_drive();
    let text = b"[12/05/2026, 09:00:00] Sarah: Kickoff at 10?\n[12/05/2026, 09:01:00] Bob: Works for me\n";
    let export = zip(dir.path(), "WhatsApp Chat - Founders.zip", &[("_chat.txt", text)]);
    connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    write(dir.path(), "WhatsApp Chat - Book club/_chat.txt", b"[13/05/2026, 20:00:00] Ana: Chapter 3 tonight\n");
    connectors::import(&drive, "whatsapp", &dir.path().join("WhatsApp Chat - Book club"), "personal", None).unwrap();
    assert_eq!(
        files_under(&drive, "/personal/whatsapp/me"),
        ["/personal/whatsapp/me/Book club/2026.md", "/personal/whatsapp/me/Founders/2026.md"]
    );
}

#[test]
fn an_android_chat_text_reads_12_hour_times_notices_and_left_out_media() {
    let (dir, drive) = new_drive();
    let text = "5/12/26, 9:00\u{202f}AM - Messages and calls are end-to-end encrypted. No one outside of this chat, not even WhatsApp, can read or listen to them. Tap to learn more.
5/12/26, 9:00\u{202f}AM - Sarah created group \"Founders\"
5/12/26, 9:01\u{202f}AM - Sarah: Kickoff at 10?
5/12/26, 9:02\u{202f}PM - Bob: <Media omitted>
5/13/26, 12:30\u{202f}PM - Bob: Works for me: see you there
IMG-20260513-WA0001.jpg (file attached)
";
    write(dir.path(), "WhatsApp Chat with Founders.txt", text.as_bytes());
    let export = dir.path().join("WhatsApp Chat with Founders.txt");
    connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    assert_eq!(files_under(&drive, "/personal/whatsapp/me"), ["/personal/whatsapp/me/Founders/2026.md"]);
    let year = read(&drive, "/personal/whatsapp/me/Founders/2026.md");
    assert!(year.contains("- 09:00 · _Sarah created group \"Founders\"_"), "{year}");
    assert!(year.contains("- 09:01 · **Sarah**: Kickoff at 10?"), "{year}");
    assert!(year.contains("- 21:02 · **Bob**: _Media omitted_"), "{year}");
    assert!(
        year.contains("- 12:30 · **Bob**: Works for me: see you there\n  IMG-20260513-WA0001.jpg (file attached)"),
        "{year}"
    );
    assert_eq!(hits(&drive, "Kickoff"), ["/personal/whatsapp/me/Founders/2026.md"]);
}

// ---------------------------------------------------------------------------------------------
// Telegram

const TELEGRAM_EXPORT: &str = r#"{
 "about": "Here is the data you requested. Remember: Telegram is ad free, it doesn't sell your data.",
 "personal_information": { "user_id": 1001, "first_name": "Alex", "last_name": "Morgan", "phone_number": "+1 555 0100", "username": "@alexm", "bio": "" },
 "chats": { "about": "This page lists all chats from this export.", "list": [
  { "name": "Sarah Chen", "type": "personal_chat", "id": 2002, "messages": [
    { "id": 1, "type": "message", "date": "2025-12-30T12:00:00", "date_unixtime": "1767096000", "from": "Sarah Chen", "from_id": "user2002",
      "text": "Happy new year, a little early!", "text_entities": [{ "type": "plain", "text": "Happy new year, a little early!" }] },
    { "id": 2, "type": "message", "date": "2026-05-12T12:00:00", "date_unixtime": "1778587200", "from": "Sarah Chen", "from_id": "user2002",
      "text": ["Can you send ", { "type": "bold", "text": "the deck" }, "?"],
      "text_entities": [{ "type": "plain", "text": "Can you send " }, { "type": "bold", "text": "the deck" }, { "type": "plain", "text": "?" }] },
    { "id": 3, "type": "message", "date": "2026-05-12T12:01:00", "date_unixtime": "1778587260", "from": "Alex Morgan", "from_id": "user1001",
      "reply_to_message_id": 2, "file": "chats/chat_001/files/deck.pdf", "file_name": "deck.pdf", "file_size": 2048, "mime_type": "application/pdf",
      "text": "Here it is", "text_entities": [{ "type": "plain", "text": "Here it is" }] },
    { "id": 4, "type": "message", "date": "2026-05-12T12:02:00", "date_unixtime": "1778587320", "from": "Sarah Chen", "from_id": "user2002",
      "photo": "chats/chat_001/photos/photo_1@12-05-2026_12-02-00.jpg", "photo_file_size": 9, "width": 800, "height": 600, "text": "", "text_entities": [] },
    { "id": 5, "type": "message", "date": "2026-05-12T12:03:00", "date_unixtime": "1778587380", "from": "Sarah Chen", "from_id": "user2002",
      "file": "(File not included. Change data exporting settings to download.)", "file_name": "demo.mp4", "media_type": "video_file",
      "duration_seconds": 42, "text": "", "text_entities": [] }
  ] },
  { "name": "Founders", "type": "private_supergroup", "id": 3003, "messages": [
    { "id": 10, "type": "service", "date": "2026-05-12T12:00:00", "date_unixtime": "1778587200", "actor": "Sarah Chen", "actor_id": "user2002",
      "action": "create_group", "title": "Founders", "members": ["Alex Morgan", "Bob"], "text": "", "text_entities": [] },
    { "id": 11, "type": "message", "date": "2026-05-12T12:01:00", "date_unixtime": "1778587260", "edited": "2026-05-12T12:02:00", "edited_unixtime": "1778587320",
      "from": "Bob", "from_id": "user4004", "text": "Kickoff at 10?", "text_entities": [{ "type": "plain", "text": "Kickoff at 10?" }] },
    { "id": 12, "type": "message", "date": "2026-05-12T12:02:00", "date_unixtime": "1778587320", "from": "Alex Morgan", "from_id": "user1001",
      "forwarded_from": "Sarah Chen", "text": "Bring the deck", "text_entities": [{ "type": "plain", "text": "Bring the deck" }] },
    { "id": 13, "type": "message", "date": "2026-05-12T12:03:00", "date_unixtime": "1778587380", "from": "Bob", "from_id": "user4004",
      "poll": { "question": "Lunch?", "closed": false, "total_voters": 3, "answers": [
        { "text": "Pizza", "voters": 2, "chosen": true }, { "text": "Sushi", "voters": 1, "chosen": false } ] }, "text": "", "text_entities": [] }
  ] }
 ] },
 "left_chats": { "about": "This page lists all supergroups and channels from this export that you left.", "list": [] }
}"#;

#[test]
fn a_telegram_export_files_each_chat_by_year_with_its_photos_and_files() {
    let (dir, drive) = new_drive();
    let pdf = common::pdf_with_text("Seed deck");
    let root = "Telegram Desktop/DataExport_2026-05-14";
    let export = zip(
        dir.path(),
        "Telegram Desktop.zip",
        &[
            (&format!("{root}/result.json"), TELEGRAM_EXPORT.as_bytes()),
            (&format!("{root}/chats/chat_001/files/deck.pdf"), &pdf),
            (&format!("{root}/chats/chat_001/photos/photo_1@12-05-2026_12-02-00.jpg"), b"\xff\xd8\xff a photo"),
            (&format!("{root}/export_results.html"), b"<html></html>"),
        ],
    );
    let report = connectors::import(&drive, "telegram", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/telegram/alexm";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/Founders/2026.md"),
            format!("{base}/Sarah Chen/2025.md"),
            format!("{base}/Sarah Chen/2026.md"),
            format!("{base}/Sarah Chen/media/deck.pdf"),
            format!("{base}/Sarah Chen/media/photo_1@12-05-2026_12-02-00.jpg"),
        ]
    );
    let sarah = read(&drive, &format!("{base}/Sarah Chen/2026.md"));
    assert!(sarah.contains("kind: \"personal chat\""), "{sarah}");
    assert!(sarah.contains("**Sarah Chen**: Can you send **the deck**?"), "{sarah}");
    assert!(
        sarah.contains("**Alex Morgan**: (replying to Sarah Chen: “Can you send **the deck**?”) Here it is [deck.pdf](media/deck.pdf)"),
        "{sarah}"
    );
    assert!(sarah.contains("**Sarah Chen**: [photo](media/photo_1@12-05-2026_12-02-00.jpg)"), "{sarah}");
    assert!(sarah.contains("[demo.mp4 (0:42): not included in the export]"), "{sarah}");
    let founders = read(&drive, &format!("{base}/Founders/2026.md"));
    assert!(founders.contains("· _Sarah Chen created the group “Founders”_"), "{founders}");
    assert!(founders.contains("**Alex Morgan**: (forwarded from Sarah Chen) Bring the deck"), "{founders}");
    assert!(founders.contains("**Bob**: Poll: Lunch? — Pizza (2), Sushi (1)"), "{founders}");

    assert_eq!(hits(&drive, "Kickoff"), [format!("{base}/Founders/2026.md")]);
    let again = connectors::import(&drive, "telegram", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");

    // One chat exported on its own later, after the group was renamed: same folder, one more message.
    let single = r#"{ "name": "Founders HQ", "type": "private_supergroup", "id": 3003, "messages": [
        { "id": 14, "type": "message", "date": "2026-05-20T12:00:00", "date_unixtime": "1779278400", "from": "Bob", "from_id": "user4004",
          "text": "Demo day is booked", "text_entities": [{ "type": "plain", "text": "Demo day is booked" }] } ] }"#;
    write(dir.path(), "ChatExport_2026-05-20/result.json", single.as_bytes());
    let report =
        connectors::import(&drive, "telegram", &dir.path().join("ChatExport_2026-05-20"), "personal", Some("alexm"))
            .unwrap();
    assert_eq!((report.added, report.updated), (0, 1), "{report:?}");
    let founders = read(&drive, &format!("{base}/Founders/2026.md"));
    assert!(founders.contains("# Founders HQ — 2026") && founders.contains("Demo day is booked"), "{founders}");
    assert!(founders.contains("Kickoff at 10?"), "earlier messages stay: {founders}");
}

#[test]
fn telegram_html_exports_say_to_choose_json() {
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "export.zip", &[("ChatExport_2026-05-20/messages.html", b"<html></html>")]);
    let err = connectors::import(&drive, "telegram", &export, "personal", None).unwrap_err();
    assert!(err.to_string().contains("Machine-readable JSON"), "{err}");
}

// ---------------------------------------------------------------------------------------------
// The wrong export

#[test]
fn the_wrong_export_says_so_for_each_connector() {
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "something.zip", &[("notes.txt", b"hello"), ("data.json", b"{}")]);
    for (id, name) in [
        ("grok", "Grok"),
        ("gemini", "Gemini"),
        ("deepseek", "DeepSeek"),
        ("whatsapp", "WhatsApp"),
        ("telegram", "Telegram"),
    ] {
        let err = connectors::import(&drive, id, &export, "personal", None).unwrap_err();
        assert!(err.to_string().contains(&format!("doesn't look like a {name} export")), "{id}: {err}");
    }
    // ChatGPT's export has a conversations.json too.
    let chatgpt = zip(
        dir.path(),
        "chatgpt.zip",
        &[(
            "conversations.json",
            br#"[{ "id": "c1", "title": "Hi", "create_time": 1.0, "mapping": { "a": { "message": null } } }]"#,
        )],
    );
    let err = connectors::import(&drive, "deepseek", &chatgpt, "personal", None).unwrap_err();
    assert!(err.to_string().contains("doesn't look like a DeepSeek export"), "{err}");
    assert!(files_under(&drive, "/personal").is_empty());
}
