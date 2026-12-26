#![allow(clippy::unwrap_used)]

//! Slack, Discord, Facebook, Instagram and X exports, end to end: a zip shaped like the one each
//! service gives you, through `connectors::import`, to Markdown an AI app can search. Times are at
//! noon UTC in mid-month, so the days and months asserted hold in any time zone.

mod common;

use common::{files_under, new_drive, read, write, zip};
use savant_core::connectors;
use savant_core::tools::{self, GrepOptions};

fn grep_files(drive: &savant_core::Drive, pattern: &str) -> Vec<String> {
    let hits = tools::grep(drive, &savant_core::Access::Owner, &GrepOptions::new(pattern)).unwrap();
    hits.files().iter().map(ToString::to_string).collect()
}

/// `json` with each placeholder replaced by its text written the way Meta's exports write text:
/// every byte of UTF-8 as a character of its own (a JSON escape), so "é" arrives as "Ã©".
fn meta_json(json: &str, texts: &[(&str, &str)]) -> Vec<u8> {
    let mangle = |text: &str| -> String {
        let escape = |b: u8| if b.is_ascii() { char::from(b).to_string() } else { format!("{}u{b:04x}", '\\') };
        text.bytes().map(escape).collect()
    };
    texts
        .iter()
        .fold(json.to_owned(), |json, (placeholder, text)| json.replace(placeholder, &mangle(text)))
        .into_bytes()
}

// --- Slack -----------------------------------------------------------------------------------

const SLACK_USERS: &[u8] = br#"[
  { "id": "U1", "name": "sarah", "real_name": "Sarah Chen", "profile": { "real_name": "Sarah Chen", "display_name": "sarah" } },
  { "id": "U2", "name": "alex", "profile": { "real_name": "Alex Morgan", "display_name": "" } }
]"#;
const SLACK_CHANNELS: &[u8] = br#"[{ "id": "C1", "name": "general", "created": 1700000000, "members": ["U1", "U2"],
  "topic": { "value": "" }, "purpose": { "value": "Company-wide announcements" } }]"#;
const SLACK_MAY: &[u8] = br#"[
  { "type": "message", "subtype": "channel_join", "user": "U2", "text": "<@U2> has joined the channel", "ts": "1778587100.000050" },
  { "type": "message", "user": "U1", "text": "Launch plan for <#C1>: <https://acme.com/plan|the plan> &amp; budget, <@U2>?",
    "ts": "1778587200.000100", "thread_ts": "1778587200.000100", "reply_count": 1,
    "files": [{ "id": "F1", "name": "deck.pdf", "title": "Deck v2", "permalink": "https:\/\/acme.slack.com\/files\/U1\/F1\/deck.pdf" }] },
  { "type": "message", "user": "U3", "user_profile": { "real_name": "Bo Diaz" }, "text": "Morning all", "ts": "1778587500.000200" },
  { "type": "message", "user": "U2", "text": "Looks good <!here>", "ts": "1778587800.000300", "thread_ts": "1778587200.000100", "parent_user_id": "U1" }
]"#;

#[test]
fn a_slack_export_files_each_channel_by_month_with_names_and_threads() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "Acme Slack export May 1 2026 - Jun 30 2026.zip",
        &[
            ("users.json", SLACK_USERS),
            ("channels.json", SLACK_CHANNELS),
            ("dms.json", br#"[{ "id": "D1", "created": 1700000000, "members": ["U1", "U2"] }]"#),
            ("integration_logs.json", b"[]"),
            ("general/2026-05-12.json", SLACK_MAY),
            (
                "general/2026-06-15.json",
                br#"[{ "type": "message", "user": "U1", "text": "Shipped :tada:", "ts": "1781524800.000100" }]"#,
            ),
            (
                "D1/2026-05-13.json",
                br#"[{ "type": "message", "user": "U2", "text": "Can we talk pricing?", "ts": "1778673600.000100" }]"#,
            ),
        ],
    );
    let report = connectors::import(&drive, "slack", &export, "work", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    // The workspace is named from its links (acme.slack.com).
    assert_eq!(
        files_under(&drive, "/work/slack"),
        [
            "/work/slack/acme/Sarah Chen, Alex Morgan/2026-05.md",
            "/work/slack/acme/general/2026-05.md",
            "/work/slack/acme/general/2026-06.md",
        ]
    );
    let may = read(&drive, "/work/slack/acme/general/2026-05.md");
    assert!(may.contains("# #general — May 2026"), "{may}");
    assert!(may.contains("about: \"Company-wide announcements\""), "{may}");
    assert!(
        may.contains(
            "**Sarah Chen**: Launch plan for #general: [the plan](https://acme.com/plan) & budget, @Alex Morgan?"
        ),
        "{may}"
    );
    assert!(may.contains("  📎 [Deck v2](https://acme.slack.com/files/U1/F1/deck.pdf)"), "{may}");
    // The reply sits under its thread, before the next message in the channel.
    let (reply, next) = (may.find("  - ").unwrap(), may.find("**Bo Diaz**: Morning all").unwrap());
    assert!(
        may[reply..].starts_with("  - ") && may[reply..next].contains("**Alex Morgan**: Looks good @here"),
        "{may}"
    );
    assert!(!may.contains("has joined"), "joins are noise: {may}");
    assert!(read(&drive, "/work/slack/acme/Sarah Chen, Alex Morgan/2026-05.md").contains("Can we talk pricing?"));

    assert_eq!(grep_files(&drive, "pricing"), ["/work/slack/acme/Sarah Chen, Alex Morgan/2026-05.md"]);
    let again = connectors::import(&drive, "slack", &export, "work", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");

    // A later export of June only: June gains a message, May keeps everything it had.
    let june = zip(
        dir.path(),
        "Acme Slack export Jun 2026.zip",
        &[
            ("users.json", SLACK_USERS),
            ("channels.json", SLACK_CHANNELS),
            (
                "general/2026-06-16.json",
                br#"[{ "type": "message", "user": "U2", "text": "Retro on Friday", "ts": "1781611200.000100",
                       "files": [{ "id": "F2", "name": "retro.md", "permalink": "https://acme.slack.com/files/U2/F2/retro.md" }] }]"#,
            ),
        ],
    );
    let later = connectors::import(&drive, "slack", &june, "work", None).unwrap();
    assert_eq!((later.added, later.updated), (0, 1), "{later:?}");
    let june_doc = read(&drive, "/work/slack/acme/general/2026-06.md");
    assert!(june_doc.contains("Shipped :tada:") && june_doc.contains("Retro on Friday"), "{june_doc}");
    assert!(read(&drive, "/work/slack/acme/general/2026-05.md").contains("Launch plan"));
}

// --- Discord ---------------------------------------------------------------------------------

#[test]
fn a_discord_package_files_your_messages_per_server_channel_and_dm() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "package.zip",
        &[
            (
                "Account/user.json",
                br#"{ "id": "100000000000000001", "username": "alexm", "global_name": "Alex", "email": "alex@example.com",
                      "relationships": [{ "id": "200000000000000002", "type": 1, "nickname": null,
                        "user": { "id": "200000000000000002", "username": "sarah", "global_name": "Sarah", "discriminator": "0" } }] }"#,
            ),
            ("Activities/Activities_1/users/user.json", br#"{ "id": "999", "username": "not-you" }"#),
            (
                "Messages/index.json",
                br#"{ "300000000000000003": "general in Rust Community", "400000000000000004": "Direct Message with sarah#0", "500000000000000005": null }"#,
            ),
            (
                "Messages/c300000000000000003/channel.json",
                br#"{ "id": "300000000000000003", "type": 0, "name": "general", "guild": { "id": "600000000000000006", "name": "Rust Community" } }"#,
            ),
            (
                "Messages/c300000000000000003/messages.json",
                br#"[{ "ID": 700000000000000007, "Timestamp": "2026-05-12 12:00:00", "Contents": "Hello <@200000000000000002>, borrow checker question in <#300000000000000003>", "Attachments": "https://cdn.discordapp.com/attachments/1/2/screenshot.png?ex=1" },
                     { "ID": 700000000000000008, "Timestamp": "2026-05-12 12:05:00", "Contents": "", "Attachments": "" }]"#,
            ),
            (
                "Messages/c400000000000000004/channel.json",
                br#"{ "id": "400000000000000004", "type": "DM", "recipients": ["100000000000000001", "200000000000000002"] }"#,
            ),
            (
                "Messages/c400000000000000004/messages.json",
                br#"[{ "ID": "700000000000000009", "Timestamp": "2026-05-13 12:00:00", "Contents": "See you at RustConf <:ferris:123>", "Attachments": "" }]"#,
            ),
            ("Servers/index.json", br#"{ "600000000000000006": "Rust Community" }"#),
        ],
    );
    let report = connectors::import(&drive, "discord", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/discord/alexm";
    assert_eq!(
        files_under(&drive, base),
        [format!("{base}/Rust Community/general.md"), format!("{base}/direct messages/Sarah.md")]
    );
    let general = read(&drive, &format!("{base}/Rust Community/general.md"));
    assert!(general.contains("# #general in Rust Community"), "{general}");
    assert!(general.contains("_Discord's data package only has the messages you sent._"), "{general}");
    assert!(general.contains("**alexm**: Hello @Sarah, borrow checker question in #general"), "{general}");
    assert!(
        general.contains("📎 [screenshot.png](https://cdn.discordapp.com/attachments/1/2/screenshot.png?ex=1)"),
        "{general}"
    );
    assert!(general.contains("messages: 1"), "an empty message isn't one: {general}");
    let dm = read(&drive, &format!("{base}/direct messages/Sarah.md"));
    assert!(dm.contains("# Direct messages with Sarah") && dm.contains("See you at RustConf :ferris:"), "{dm}");

    assert_eq!(grep_files(&drive, "borrow checker"), [format!("{base}/Rust Community/general.md")]);
    let again = connectors::import(&drive, "discord", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn an_older_discord_package_with_csv_messages_reads_too() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "package.zip",
        &[
            ("account/user.json", br#"{ "id": "100000000000000001", "username": "alexm" }"#),
            ("messages/index.json", br#"{ "123456789012345678": "Direct Message with Unknown Participant" }"#),
            ("messages/123456789012345678/channel.json", br#"{ "id": "123456789012345678", "type": 1, "recipients": ["100000000000000001", "1"] }"#),
            (
                "messages/123456789012345678/messages.csv",
                b"ID,Timestamp,Contents,Attachments\n800000000000000001,2021-03-15 12:00:00.123000+00:00,\"Old, but still here\",\n",
            ),
        ],
    );
    connectors::import(&drive, "discord", &export, "personal", None).unwrap();
    let dm = read(&drive, "/personal/discord/alexm/direct messages/Unknown Participant.md");
    assert!(dm.contains("Old, but still here") && dm.contains("2021"), "{dm}");
}

#[test]
fn a_long_conversation_is_filed_one_document_per_year() {
    let (dir, drive) = new_drive();
    // 1,200 messages, half in 2025 and half in 2026.
    let messages: Vec<String> = (0..1200)
        .map(|i| {
            let (year, day) = if i < 600 { (2025, 10 + i % 10) } else { (2026, 10 + i % 10) };
            format!(r#"{{ "ID": "{}", "Timestamp": "{year}-04-{day} 12:00:00", "Contents": "message {i}", "Attachments": "" }}"#, 900_000_000_000_000_000_u64 + i)
        })
        .collect();
    let json = format!("[{}]", messages.join(","));
    let export = zip(
        dir.path(),
        "package.zip",
        &[
            ("Account/user.json", br#"{ "id": "100000000000000001", "username": "alexm" }"#),
            ("Messages/index.json", br#"{ "300000000000000003": "general in Busy Server" }"#),
            (
                "Messages/c300000000000000003/channel.json",
                br#"{ "id": "300000000000000003", "type": 0, "name": "general", "guild": { "id": "6", "name": "Busy Server" } }"#,
            ),
            ("Messages/c300000000000000003/messages.json", json.as_bytes()),
        ],
    );
    connectors::import(&drive, "discord", &export, "personal", None).unwrap();
    let base = "/personal/discord/alexm/Busy Server/general";
    assert_eq!(files_under(&drive, "/personal/discord/alexm"), [format!("{base}/2025.md"), format!("{base}/2026.md")]);
    let year = read(&drive, &format!("{base}/2025.md"));
    assert!(year.contains("# #general in Busy Server — 2025") && year.contains("messages: 600"), "{}", &year[..300]);
}

// --- Facebook --------------------------------------------------------------------------------

const MESSENGER_NEWER: &str = r#"{
  "participants": [{ "name": "Sarah Chen" }, { "name": "Alex Morgan" }],
  "messages": [
    { "sender_name": "Alex Morgan", "timestamp_ms": 1778673600000, "content": "MERCI", "is_geoblocked_for_viewer": false },
    { "sender_name": "Sarah Chen", "timestamp_ms": 1778587500000, "content": "CAFE",
      "photos": [{ "uri": "your_facebook_activity/messages/inbox/sarahchen_10153/photos/beach_123.jpg", "creation_timestamp": 1778587500 }] }
  ],
  "title": "Sarah Chen", "is_still_participant": true, "thread_path": "inbox/sarahchen_10153", "magic_words": []
}"#;
const MESSENGER_OLDER: &[u8] = br#"{
  "participants": [{ "name": "Sarah Chen" }, { "name": "Alex Morgan" }],
  "messages": [{ "sender_name": "Sarah Chen", "timestamp_ms": 1778587200000, "content": "Are you free this week?",
                 "share": { "link": "https://bluebottlecoffee.com", "share_text": "Blue Bottle" } }],
  "title": "Sarah Chen", "is_still_participant": true, "thread_path": "inbox/sarahchen_10153"
}"#;

#[test]
fn a_facebook_export_repairs_text_and_files_chats_posts_and_comments() {
    let (dir, drive) = new_drive();
    let newer = meta_json(MESSENGER_NEWER, &[("MERCI", "Merci! à bientôt 😂"), ("CAFE", "Café tomorrow?")]);
    let posts = meta_json(
        r#"[{ "timestamp": 1778760000, "title": "Alex Morgan was at Blue Bottle Coffee.",
              "data": [{ "post": "CORTADO" }, { "update_timestamp": 1778760000 }],
              "attachments": [{ "data": [{ "media": { "uri": "your_facebook_activity/posts/media/Mobileuploads_1/999.jpg", "creation_timestamp": 1778760000, "description": "The bar" } }] },
                              { "data": [{ "place": { "name": "Blue Bottle Coffee", "address": "Oakland" } }] },
                              { "data": [{ "place": { "name": "Blue Bottle Coffee", "url": "https://www.facebook.com/bluebottle" } }] }],
              "tags": [{ "name": "Sarah Chen" }] }]"#,
        &[("CORTADO", "Best cortado in town ☕")],
    );
    let export = zip(
        dir.path(),
        "facebook-alexmorgan-2026-06-01-abc.zip",
        &[
            (
                "personal_information/profile_information/profile_information.json",
                br#"{ "profile_v2": { "name": { "full_name": "Alex Morgan" }, "emails": { "emails": ["alex@example.com"] } } }"#,
            ),
            ("your_facebook_activity/messages/inbox/sarahchen_10153/message_1.json", &newer),
            ("your_facebook_activity/messages/inbox/sarahchen_10153/message_2.json", MESSENGER_OLDER),
            ("your_facebook_activity/messages/inbox/sarahchen_10153/photos/beach_123.jpg", b"\xff\xd8 a photo"),
            ("your_facebook_activity/messages/autofill_information.json", br#"{ "autofill_information_v2": {} }"#),
            ("your_facebook_activity/posts/your_posts__check_ins__photos_and_videos_1.json", &posts),
            ("your_facebook_activity/posts/media/Mobileuploads_1/999.jpg", b"\xff\xd8 the bar"),
            (
                "your_facebook_activity/comments_and_reactions/comments.json",
                br#"{ "comments_v2": [{ "timestamp": 1778760000, "title": "Alex Morgan commented on Sarah Chen's post.",
                       "data": [{ "comment": { "timestamp": 1778760000, "comment": "Congrats on the launch!", "author": "Alex Morgan" } }] }] }"#,
            ),
        ],
    );
    let report = connectors::import(&drive, "facebook", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/facebook/alex@example.com";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/comments/2026-05.md"),
            format!("{base}/messages/Sarah Chen.md"),
            format!("{base}/messages/Sarah Chen/beach_123.jpg"),
            format!("{base}/posts/2026-05.md"),
            format!("{base}/posts/media/999.jpg"),
        ]
    );
    let chat = read(&drive, &format!("{base}/messages/Sarah Chen.md"));
    assert!(
        chat.contains("**Sarah Chen**: Café tomorrow?\n  📎 [beach_123.jpg](Sarah%20Chen/beach_123.jpg)"),
        "{chat}"
    );
    assert!(chat.contains("**Alex Morgan**: Merci! à bientôt 😂"), "{chat}");
    assert!(chat.contains("🔗 [Blue Bottle](https://bluebottlecoffee.com)"), "{chat}");
    // Both files of the chat, oldest first.
    assert!(chat.find("Are you free").unwrap() < chat.find("Café").unwrap(), "{chat}");
    let posts = read(&drive, &format!("{base}/posts/2026-05.md"));
    assert!(posts.contains("Best cortado in town ☕ — with Sarah Chen"), "{posts}");
    assert!(
        posts.contains("📷 [The bar](media/999.jpg)") && posts.matches("📍 Blue Bottle Coffee").count() == 1,
        "{posts}"
    );
    let comments = read(&drive, &format!("{base}/comments/2026-05.md"));
    assert!(comments.contains("Congrats on the launch! — _Alex Morgan commented on Sarah Chen's post._"), "{comments}");

    assert_eq!(grep_files(&drive, "bientôt"), [format!("{base}/messages/Sarah Chen.md")]);
    let again = connectors::import(&drive, "facebook", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_renamed_group_chat_keeps_its_file_and_a_partial_export_loses_nothing() {
    let (dir, drive) = new_drive();
    let group = |title: &str, ms: u64, text: &str| {
        format!(
            r#"{{ "participants": [{{ "name": "Sarah Chen" }}, {{ "name": "Bo Diaz" }}, {{ "name": "Alex Morgan" }}],
                 "messages": [{{ "sender_name": "Bo Diaz", "timestamp_ms": {ms}, "content": "{text}" }}],
                 "title": "{title}", "thread_type": "RegularGroup", "thread_path": "inbox/trip_42" }}"#
        )
    };
    let first = group("Trip", 1_778_587_200_000, "Flights booked");
    let export = zip(dir.path(), "first.zip", &[("messages/inbox/trip_42/message_1.json", first.as_bytes())]);
    connectors::import(&drive, "facebook", &export, "personal", None).unwrap();

    // A later export covering only the last few days, after the group was renamed.
    let second = group("Lisbon trip", 1_781_524_800_000, "Hotel too");
    let later = zip(dir.path(), "later.zip", &[("messages/inbox/trip_42/message_1.json", second.as_bytes())]);
    connectors::import(&drive, "facebook", &later, "personal", None).unwrap();

    assert_eq!(files_under(&drive, "/personal/facebook/me"), ["/personal/facebook/me/messages/Trip.md"]);
    let chat = read(&drive, "/personal/facebook/me/messages/Trip.md");
    assert!(chat.contains("# Lisbon trip") && chat.contains("Flights booked") && chat.contains("Hotel too"), "{chat}");
}

#[test]
fn a_facebook_export_in_html_is_told_to_pick_json() {
    let (dir, drive) = new_drive();
    let export =
        zip(dir.path(), "facebook.zip", &[("your_facebook_activity/messages/inbox/bob_1/message_1.html", b"<html>")]);
    let err = connectors::import(&drive, "facebook", &export, "personal", None).unwrap_err();
    assert!(err.to_string().contains("in HTML"), "{err}");
}

#[test]
fn messengers_download_of_encrypted_chats_reads_too() {
    let (dir, drive) = new_drive();
    let chat = meta_json(
        r#"{ "participants": ["Sarah Chen", "Alex Morgan"], "threadName": "Sarah Chen",
             "messages": [{ "isUnsent": false, "media": [], "reactions": [{ "reaction": "x", "actor": "Alex Morgan" }],
                            "senderName": "Sarah Chen", "text": "TEXT", "timestamp": 1778587200000, "type": "text" }] }"#,
        &[("TEXT", "Encrypted, still readable ✨")],
    );
    let export = zip(dir.path(), "messages.zip", &[("messages/Sarah Chen_12.json", &chat)]);
    connectors::import(&drive, "facebook", &export, "personal", None).unwrap();
    let doc = read(&drive, "/personal/facebook/me/messages/Sarah Chen.md");
    assert!(doc.contains("**Sarah Chen**: Encrypted, still readable ✨"), "{doc}");
}

// --- Instagram -------------------------------------------------------------------------------

#[test]
fn an_instagram_export_files_chats_posts_comments_likes_and_saved_posts() {
    let (dir, drive) = new_drive();
    let posts = meta_json(
        r#"[{ "media": [{ "uri": "media/posts/202605/17890.jpg", "creation_timestamp": 1778760000, "title": "SUNSET", "media_metadata": {} }] }]"#,
        &[("SUNSET", "Sunset at Ocean Beach 🌅")],
    );
    let comments = meta_json(
        r#"[{ "media_list_data": [{ "uri": "" }], "string_map_data": { "Comment": { "value": "SO_GOOD" },
              "Media Owner": { "value": "sf.views" }, "Time": { "timestamp": 1778760000 } } }]"#,
        &[("SO_GOOD", "So good 🔥")],
    );
    let export = zip(
        dir.path(),
        "instagram-alexm-2026-06-01-xyz.zip",
        &[
            (
                "personal_information/personal_information/personal_information.json",
                br#"{ "profile_user": [{ "title": "", "media_map_data": {}, "string_map_data": {
                      "Username": { "href": "", "value": "alexm", "timestamp": 0 }, "Name": { "href": "", "value": "Alex Morgan", "timestamp": 0 } } }] }"#,
            ),
            (
                "your_instagram_activity/messages/inbox/sarahchen_1784/message_1.json",
                br#"{ "participants": [{ "name": "sarah.chen" }, { "name": "alexm" }],
                      "messages": [
                        { "sender_name": "alexm", "timestamp_ms": 1778673600000, "content": "Haha, see you there",
                          "photos": [{ "uri": "your_instagram_activity/messages/inbox/sarahchen_1784/photos/1.jpg", "creation_timestamp": 1778673600 }] },
                        { "sender_name": "sarah.chen", "timestamp_ms": 1778587200000, "content": "sarah.chen sent an attachment.",
                          "share": { "link": "https://www.instagram.com/reel/XYZ/", "share_text": "Ocean Beach sunsets", "original_content_owner": "sf.views" } }
                      ],
                      "title": "sarah.chen", "is_still_participant": true, "thread_path": "inbox/sarahchen_1784" }"#,
            ),
            ("your_instagram_activity/messages/inbox/sarahchen_1784/photos/1.jpg", b"\xff\xd8 dm photo"),
            ("your_instagram_activity/media/posts_1.json", &posts),
            ("media/posts/202605/17890.jpg", b"\xff\xd8 post photo"),
            ("your_instagram_activity/comments/post_comments_1.json", &comments),
            (
                "your_instagram_activity/likes/liked_posts.json",
                br#"[{ "timestamp": 1778760000, "media": [], "label_values": [
                       { "label": "URL", "value": "https://www.instagram.com/p/AAA/", "href": "https://www.instagram.com/p/AAA/" },
                       { "title": "Owner", "dict": [{ "title": "", "dict": [{ "label": "Username", "value": "nasa" }] }] } ] }]"#,
            ),
            (
                "your_instagram_activity/saved/saved_posts.json",
                br#"{ "saved_saved_media": [{ "title": "bonappetitmag", "string_map_data": {
                       "Saved on": { "href": "https://www.instagram.com/p/BBB/", "timestamp": 1778760000 } } }] }"#,
            ),
        ],
    );
    let report = connectors::import(&drive, "instagram", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/instagram/alexm";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/comments/2026-05.md"),
            format!("{base}/likes/2026-05.md"),
            format!("{base}/messages/sarah.chen.md"),
            format!("{base}/messages/sarah.chen/1.jpg"),
            format!("{base}/posts/2026-05.md"),
            format!("{base}/posts/media/17890.jpg"),
            format!("{base}/saved/2026-05.md"),
        ]
    );
    let posts = read(&drive, &format!("{base}/posts/2026-05.md"));
    assert!(posts.contains("Sunset at Ocean Beach 🌅\n  📷 [17890.jpg](media/17890.jpg)"), "{posts}");
    let chat = read(&drive, &format!("{base}/messages/sarah.chen.md"));
    assert!(
        chat.contains("**sarah.chen**: 🔗 [Ocean Beach sunsets](https://www.instagram.com/reel/XYZ/) — from @sf.views"),
        "{chat}"
    );
    assert!(!chat.contains("sent an attachment"), "{chat}");
    assert!(chat.contains("📎 [1.jpg](sarah.chen/1.jpg)"), "{chat}");
    assert!(read(&drive, &format!("{base}/comments/2026-05.md")).contains("So good 🔥 — on @sf.views's post"));
    assert!(
        read(&drive, &format!("{base}/likes/2026-05.md"))
            .contains("Liked [@nasa's post](https://www.instagram.com/p/AAA/)")
    );
    assert!(
        read(&drive, &format!("{base}/saved/2026-05.md"))
            .contains("Saved [@bonappetitmag's post](https://www.instagram.com/p/BBB/)")
    );

    assert_eq!(
        grep_files(&drive, "Ocean Beach"),
        [format!("{base}/messages/sarah.chen.md"), format!("{base}/posts/2026-05.md")]
    );
    let again = connectors::import(&drive, "instagram", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn an_older_instagram_layout_reads_too() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "instagram-alexm.zip",
        &[
            (
                "messages/inbox/bo_99/message_1.json",
                br#"{ "participants": [{ "name": "bo" }, { "name": "alexm" }], "title": "bo",
                      "messages": [{ "sender_name": "bo", "timestamp_ms": 1778587200000, "content": "Old layout hello" }] }"#,
            ),
            (
                "content/posts_1.json",
                br#"[{ "media": [{ "uri": "media/posts/1.jpg", "creation_timestamp": 1778587200 }, { "uri": "media/posts/2.jpg", "creation_timestamp": 1778587200 }],
                       "title": "Two photos", "creation_timestamp": 1778587200 }]"#,
            ),
            (
                "comments/post_comments.json",
                br#"{ "comments_media_comments": [{ "string_map_data": { "Comment": { "value": "Nice one" }, "Media Owner": { "value": "bo" }, "Time": { "timestamp": 1778587200 } } }] }"#,
            ),
        ],
    );
    let report = connectors::import(&drive, "instagram", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    assert!(read(&drive, "/personal/instagram/me/messages/bo.md").contains("Old layout hello"));
    let posts = read(&drive, "/personal/instagram/me/posts/2026-05.md");
    assert!(posts.contains("Two photos\n  📷 1.jpg (not in the export)\n  📷 2.jpg (not in the export)"), "{posts}");
    assert!(read(&drive, "/personal/instagram/me/comments/2026-05.md").contains("Nice one — on @bo's post"));
}

// --- X ---------------------------------------------------------------------------------------

const GROUP_MESSAGES: &str = r#"window.YTD.direct_messages_group.part0 = [ {
  "dmConversation" : {
    "conversationId" : "1790000000000000999",
    "messages" : [
      { "messageCreate" : { "reactions" : [ ], "urls" : [ ], "text" : "Standup moved to 10", "mediaUrls" : [ ], "senderId" : "222", "id" : "5001", "createdAt" : "2026-05-14T12:05:00.000Z" } },
      { "conversationNameUpdate" : { "initiatingUserId" : "111", "name" : "Launch crew", "createdAt" : "2026-05-14T12:00:00.000Z" } },
      { "joinConversation" : { "initiatingUserId" : "111", "participantsSnapshot" : [ "111", "222", "333" ], "createdAt" : "2026-05-14T11:59:00.000Z" } }
    ]
  }
} ]"#;

#[test]
fn an_x_archive_files_posts_likes_and_messages_with_links_expanded() {
    let (dir, drive) = new_drive();
    let tweets = r#"window.YTD.tweets.part0 = [ {
  "tweet" : {
    "id_str" : "2054169717765046272", "created_at" : "Tue May 12 12:00:00 +0000 2026", "retweeted" : false,
    "full_text" : "We just launched Savant &amp; it's private by default https://t.co/abc https://t.co/pic",
    "entities" : { "urls" : [ { "url" : "https://t.co/abc", "expanded_url" : "https://savant.ai/launch", "display_url" : "savant.ai/launch" } ],
                   "user_mentions" : [ ], "hashtags" : [ ] },
    "extended_entities" : { "media" : [ { "url" : "https://t.co/pic", "media_url_https" : "https://pbs.twimg.com/media/AbCd.jpg", "type" : "photo" } ] }
  }
}, {
  "tweet" : {
    "id_str" : "2054169717765046273", "created_at" : "Tue May 12 12:05:00 +0000 2026",
    "full_text" : "@sarahc Thank you!", "in_reply_to_status_id_str" : "2054169717765046100", "in_reply_to_screen_name" : "sarahc",
    "in_reply_to_user_id_str" : "222", "entities" : { "urls" : [ ], "user_mentions" : [ { "screen_name" : "sarahc", "id_str" : "222" } ] }
  }
} ]"#;
    let messages = r#"window.YTD.direct_messages.part0 = [ {
  "dmConversation" : {
    "conversationId" : "111-222",
    "messages" : [
      { "messageCreate" : { "recipientId" : "222", "reactions" : [ ], "urls" : [ { "url" : "https://t.co/xyz", "expanded" : "https://savant.ai/pricing", "display" : "savant.ai/pricing" } ],
          "text" : "Pricing is here https://t.co/xyz", "mediaUrls" : [ ], "senderId" : "111", "id" : "3001", "createdAt" : "2026-05-13T12:05:00.000Z" } },
      { "messageCreate" : { "recipientId" : "111", "reactions" : [ ], "urls" : [ ], "text" : "Congrats on the launch!",
          "mediaUrls" : [ "https://ton.twitter.com/dm/3000/4000/party.jpg" ], "senderId" : "222", "id" : "3000", "createdAt" : "2026-05-13T12:00:00.000Z" } }
    ]
  }
} ]"#;
    let export = zip(
        dir.path(),
        "twitter-2026-06-01-abc.zip",
        &[
            (
                "data/account.js",
                br#"window.YTD.account.part0 = [ { "account" : { "email" : "alex@example.com", "createdVia" : "web", "username" : "alexm", "accountId" : "111", "createdAt" : "2010-01-01T00:00:00.000Z", "accountDisplayName" : "Alex" } } ]"#,
            ),
            ("data/tweets.js", tweets.as_bytes()),
            (
                "data/tweets-part1.js",
                br#"window.YTD.tweets.part1 = [ { "tweet" : { "id_str" : "2054169717765046274", "created_at" : "Tue May 12 12:10:00 +0000 2026", "full_text" : "RT @sarahc: Savant is the AI drive I wanted" } } ]"#,
            ),
            ("data/tweets_media/2054169717765046272-AbCd.jpg", b"\xff\xd8 launch photo"),
            (
                "data/like.js",
                br#"window.YTD.like.part0 = [ { "like" : { "tweetId" : "2054894493496246272", "fullText" : "Local-first software is back", "expandedUrl" : "https://twitter.com/i/web/status/2054894493496246272" } } ]"#,
            ),
            ("data/direct-messages.js", messages.as_bytes()),
            ("data/direct-messages-group.js", GROUP_MESSAGES.as_bytes()),
            ("data/direct_messages_media/3000-party.jpg", b"\xff\xd8 party"),
        ],
    );
    let report = connectors::import(&drive, "x", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/x/alexm";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/likes/2026-05.md"),
            format!("{base}/messages/@sarahc.md"),
            format!("{base}/messages/@sarahc/3000-party.jpg"),
            format!("{base}/messages/Launch crew.md"),
            format!("{base}/posts/2026-05.md"),
            format!("{base}/posts/media/2054169717765046272-AbCd.jpg"),
        ]
    );
    let posts = read(&drive, &format!("{base}/posts/2026-05.md"));
    assert!(posts.contains("We just launched Savant & it's private by default https://savant.ai/launch · [on X](https://x.com/alexm/status/2054169717765046272)"), "{posts}");
    assert!(posts.contains("📷 [2054169717765046272-AbCd.jpg](media/2054169717765046272-AbCd.jpg)"), "{posts}");
    assert!(
        posts.contains("Replying to [@sarahc](https://x.com/sarahc/status/2054169717765046100): @sarahc Thank you!"),
        "{posts}"
    );
    assert!(posts.contains("Reposted @sarahc: Savant is the AI drive I wanted"), "{posts}");
    let likes = read(&drive, &format!("{base}/likes/2026-05.md"));
    assert!(
        likes.contains("Local-first software is back") && likes.contains("Thursday 14 May"),
        "dated by the post: {likes}"
    );
    let chat = read(&drive, &format!("{base}/messages/@sarahc.md"));
    assert!(chat.contains("# Messages with @sarahc"), "{chat}");
    assert!(
        chat.contains("**@sarahc**: Congrats on the launch!\n  📎 [3000-party.jpg](@sarahc/3000-party.jpg)"),
        "{chat}"
    );
    assert!(chat.contains("**@alexm**: Pricing is here https://savant.ai/pricing"), "{chat}");
    let group = read(&drive, &format!("{base}/messages/Launch crew.md"));
    assert!(group.contains("participants: [\"@sarahc\",\"user 333\"]"), "{group}");
    assert!(
        group.contains("**@alexm**: _named the conversation “Launch crew”_") && group.contains("Standup moved to 10"),
        "{group}"
    );

    assert_eq!(grep_files(&drive, "savant.ai/pricing"), [format!("{base}/messages/@sarahc.md")]);
    let again = connectors::import(&drive, "x", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

// --- All of them -----------------------------------------------------------------------------

#[test]
fn the_wrong_export_says_so_for_each_social_connector() {
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "something.zip", &[("notes.txt", b"hello")]);
    for (id, export_name) in [
        ("slack", "a Slack export"),
        ("discord", "a Discord data package"),
        ("facebook", "a Facebook export"),
        ("instagram", "an Instagram export"),
        ("x", "an X archive"),
    ] {
        let err = connectors::import(&drive, id, &export, "personal", None).unwrap_err();
        assert!(err.to_string().contains(&format!("doesn't look like {export_name}")), "{id}: {err}");
    }
    assert!(files_under(&drive, "/personal").is_empty(), "nothing is written for the wrong export");
}

#[test]
fn an_unzipped_export_folder_imports_like_the_zip() {
    let (dir, drive) = new_drive();
    let folder = dir.path().join("twitter-2026");
    write(
        &folder,
        "data/account.js",
        br#"window.YTD.account.part0 = [ { "account" : { "username" : "alexm", "accountId" : "111" } } ]"#,
    );
    write(
        &folder,
        "data/tweet.js",
        br#"window.YTD.tweet.part0 = [ { "id_str" : "2054169717765046272", "created_at" : "Tue May 12 12:00:00 +0000 2026", "full_text" : "An older archive, without the tweet wrapper" } ]"#,
    );
    connectors::import(&drive, "x", &folder, "personal", Some("alex-x")).unwrap();
    assert!(
        read(&drive, "/personal/x/alex-x/posts/2026-05.md").contains("An older archive, without the tweet wrapper")
    );
}
