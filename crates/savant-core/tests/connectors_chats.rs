#![allow(clippy::unwrap_used)]

//! ChatGPT and Claude exports as people download them in 2026, end to end: the .zip, the folder it
//! unzipped to, the parts of a split download, or a single file, through `connectors::import`, to
//! documents an AI app can search. Fixtures follow real exports (ChatGPT's July 2026 export with
//! 11 parts, voice chats and web citations; Claude's September 2026 manifest download). Days are
//! worked out in the time zone the tests run in, like the importers do.

mod common;

use std::fs;
use std::path::Path;

use common::{files_under, new_drive, p, read, write, zip};
use savant_core::connectors;
use savant_core::tools::{self, GrepOptions};
use serde_json::{Value, json};

/// The `YYYY/MM/DD` a moment (seconds since 1970) is filed under in this computer's time zone.
fn day(seconds: i64) -> String {
    chrono::DateTime::from_timestamp(seconds, 0).unwrap().with_timezone(&chrono::Local).format("%Y/%m/%d").to_string()
}

fn day_of(moment: &str) -> String {
    day(chrono::DateTime::parse_from_rfc3339(moment).unwrap().timestamp())
}

fn hits(drive: &savant_core::Drive, pattern: &str) -> Vec<String> {
    let found = tools::grep(drive, &savant_core::Access::Owner, &GrepOptions::new(pattern)).unwrap();
    found.files().iter().map(|p| p.to_string()).collect()
}

fn json_bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(v).unwrap()
}

// ---------------------------------------------------------------------------------------------
// ChatGPT

/// A ChatGPT conversation whose messages follow one another (the branch you're on ends at the last).
fn gpt_conversation(id: &str, title: &str, created: f64, updated: f64, messages: &[Value]) -> Value {
    let mut mapping = serde_json::Map::new();
    mapping
        .insert("client-created-root".into(), json!({ "id": "client-created-root", "message": null, "parent": null }));
    let mut parent = "client-created-root".to_owned();
    for (i, message) in messages.iter().enumerate() {
        let node = format!("{id}-n{i}");
        let mut message = message.clone();
        message["id"] = json!(node);
        mapping.insert(node.clone(), json!({ "id": node, "message": message, "parent": parent, "children": [] }));
        parent = node;
    }
    json!({
        "id": id, "conversation_id": id, "title": title, "create_time": created, "update_time": updated,
        "current_node": parent, "mapping": mapping, "default_model_slug": "gpt-4o", "is_archived": false,
        "conversation_template_id": null, "voice": null
    })
}

fn said(role: &str, text: &str, at: f64) -> Value {
    json!({ "author": { "role": role, "name": null }, "create_time": at, "recipient": "all",
            "content": { "content_type": "text", "parts": [text] }, "metadata": {} })
}

fn simple_gpt(n: usize, question: &str, answer: &str) -> Value {
    let at = 1_786_000_000.0 + (n as f64) * 86_400.0;
    gpt_conversation(
        &format!("conv-{n:03}"),
        &format!("Chat {n:03}"),
        at,
        at + 60.0,
        &[said("user", question, at), said("assistant", answer, at + 30.0)],
    )
}

const GPT_USER: &str = r#"{ "birth_year": 1990, "chatgpt_plus_user": true, "email": "alex@gmail.com", "id": "user-MFaRdnjH3tDuN7NVqlVxzJkI", "phone_number": null }"#;

/// `export_manifest.json` as ChatGPT writes it for a history split into `parts` files.
fn gpt_manifest(parts: usize) -> Vec<u8> {
    let shards: Vec<String> = (0..parts).map(|i| format!("conversations-{i:03}.json")).collect();
    let mut files: Vec<Value> = shards.iter().map(|s| json!({ "path": s, "size_bytes": 1000 })).collect();
    files.push(json!({ "path": "user.json", "size_bytes": 165 }));
    json_bytes(&json!({
        "export_files": files,
        "logical_files": {
            "conversations.json": { "files": shards, "shard_count": parts, "sharded": true },
            "user.json": { "files": ["user.json"], "sharded": false }
        },
        "manifest_file": "export_manifest.json",
        "version": 1
    }))
}

/// Three parts of 2 conversations each, like a big history in files of 100.
fn gpt_parts() -> Vec<Vec<u8>> {
    (0..3)
        .map(|part| {
            let list: Vec<Value> = (0..2)
                .map(|i| {
                    let n = part * 2 + i;
                    simple_gpt(n, &format!("Question {n}"), &format!("Answer number {n} from part {part}"))
                })
                .collect();
            json_bytes(&Value::Array(list))
        })
        .collect()
}

#[test]
fn a_chatgpt_export_split_into_parts_brings_in_every_part() {
    let (dir, drive) = new_drive();
    let parts = gpt_parts();
    let manifest = gpt_manifest(3);
    let export = zip(
        dir.path(),
        "chatgpt-export.zip",
        &[
            ("conversations-000.json", &parts[0]),
            ("conversations-001.json", &parts[1]),
            ("conversations-002.json", &parts[2]),
            ("export_manifest.json", &manifest),
            ("user.json", GPT_USER.as_bytes()),
            ("chat.html", b"<html></html>"),
            ("file-1pLcR5fmch3ecZW3yVoN9S.dat", b"\x89PNG"),
        ],
    );
    let report = connectors::import(&drive, "chatgpt", &export, "personal", None).unwrap();
    assert_eq!(report.added, 6, "{report:?}");
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/chatgpt/alex@gmail.com";
    let filed = files_under(&drive, base);
    assert_eq!(filed.len(), 6, "{filed:?}");
    let last = format!("{base}/{} Chat 005.md", day(1_786_000_000 + 5 * 86_400));
    assert!(filed.contains(&last), "{filed:?}");
    assert!(read(&drive, &last).contains("Answer number 5 from part 2"));
    assert_eq!(hits(&drive, "from part 1").len(), 2);

    let again = connectors::import(&drive, "chatgpt", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated, again.unchanged), (0, 0, 6), "{again:?}");
}

#[test]
fn chatgpt_pictures_are_saved_and_linked_where_they_were_in_the_chat() {
    let (dir, drive) = new_drive();
    let at = 1_786_000_000.0;
    let image =
        |pointer: &str| json!({ "content_type": "image_asset_pointer", "asset_pointer": pointer, "size_bytes": 9 });
    let upload = json!({ "author": { "role": "user", "name": null }, "create_time": at, "recipient": "all",
        "content": { "content_type": "multimodal_text",
                     "parts": [image("file-service://file-Cat123"), "What breed is this?", image("file-service://file-Gone99")] },
        "metadata": { "attachments": [{ "name": "cat.png", "mime_type": "image/png" }] } });
    let made = json!({ "author": { "role": "tool", "name": "dalle.text2im" }, "create_time": at + 20.0, "recipient": "all",
        "content": { "content_type": "multimodal_text", "parts": [image("sediment://file_00000000abc")] }, "metadata": {} });
    let chat = gpt_conversation(
        "conv-cat",
        "Cat breed",
        at,
        at + 60.0,
        &[upload, said("assistant", "A British Shorthair. Here it is as a painting:", at + 10.0), made],
    );
    let export = zip(
        dir.path(),
        "chatgpt-export.zip",
        &[
            ("conversations.json", &json_bytes(&Value::Array(vec![chat]))),
            ("user.json", GPT_USER.as_bytes()),
            ("file-Cat123-cat.png", b"\x89PNG cat"),
            ("dalle-generations/file_00000000abc-7f3e.webp", b"RIFF webp"),
        ],
    );
    let report = connectors::import(&drive, "chatgpt", &export, "personal", None).unwrap();
    assert_eq!(report.added, 1, "{report:?}");
    assert!(report.info.contains(&"Saved 2 pictures from the conversations.".to_owned()), "{report:?}");
    let base = "/personal/chatgpt/alex@gmail.com";
    let filed = files_under(&drive, base);
    assert!(filed.contains(&format!("{base}/images/file-Cat123-cat.png")), "{filed:?}");
    assert!(filed.contains(&format!("{base}/images/file_00000000abc-7f3e.webp")), "{filed:?}");
    let doc = format!("{base}/{} Cat breed.md", day(1_786_000_000));
    let text = read(&drive, &doc);
    assert!(text.contains(&format!("[image: {base}/images/file-Cat123-cat.png]")), "{text}");
    assert!(text.contains(&format!("[image: {base}/images/file_00000000abc-7f3e.webp]")), "{text}");
    // A picture the export doesn't have stays a plain mark, and no mark is left half-made.
    assert!(text.contains("[image]") && !text.contains('\u{1}'), "{text}");

    let again = connectors::import(&drive, "chatgpt", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated, again.unchanged), (0, 0, 1), "{again:?}");
    assert!(again.info.iter().all(|line| !line.starts_with("Saved")), "{again:?}");
}

#[test]
fn an_unzipped_chatgpt_folder_imports_like_the_zip_and_keeps_the_newest_copy() {
    let (dir, drive) = new_drive();
    let folder = dir.path().join("chatgpt-export");
    let parts = gpt_parts();
    for (i, part) in parts.iter().enumerate() {
        write(&folder, &format!("conversations-{i:03}.json"), part);
    }
    write(&folder, "export_manifest.json", &gpt_manifest(3));
    write(&folder, "user.json", GPT_USER.as_bytes());
    // An older single-file export left in the same folder: its copy of conv-000 is older.
    let older = simple_gpt(0, "Question 0", "An older answer");
    let mut older = older.clone();
    older["update_time"] = json!(1_786_000_010.0);
    write(&folder, "old/conversations.json", &json_bytes(&json!([older])));

    let report = connectors::import(&drive, "chatgpt", &folder, "personal", None).unwrap();
    assert_eq!(report.added, 6, "{report:?}");
    let first = format!("/personal/chatgpt/alex@gmail.com/{} Chat 000.md", day(1_786_000_000));
    let text = read(&drive, &first);
    assert!(text.contains("Answer number 0") && !text.contains("An older answer"), "{text}");

    let again = connectors::import(&drive, "chatgpt", &folder, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_chatgpt_part_picked_alone_says_to_import_the_others() {
    let (dir, drive) = new_drive();
    let parts = gpt_parts();
    let one = dir.path().join("conversations-001.json");
    fs::write(&one, &parts[1]).unwrap();
    let report = connectors::import(&drive, "chatgpt", &one, "personal", Some("alex@gmail.com")).unwrap();
    assert_eq!(report.added, 2, "{report:?}");
    assert_eq!(report.warnings.len(), 1, "{report:?}");
    assert!(
        report.warnings[0].contains("conversations-001.json is one part") && report.warnings[0].contains("folder"),
        "{report:?}"
    );

    // The manifest alone has no conversations: it says what to pick instead.
    let manifest = dir.path().join("export_manifest.json");
    fs::write(&manifest, gpt_manifest(3)).unwrap();
    let err = connectors::import(&drive, "chatgpt", &manifest, "personal", None).unwrap_err().to_string();
    assert!(err.contains("export_manifest.json only lists") && err.contains("folder"), "{err}");

    // A folder with some parts and the manifest names the parts that are missing.
    let folder = dir.path().join("partial");
    write(&folder, "conversations-000.json", &parts[0]);
    write(&folder, "export_manifest.json", &gpt_manifest(3));
    let report = connectors::import(&drive, "chatgpt", &folder, "personal", Some("alex@gmail.com")).unwrap();
    assert!(
        report.warnings[0].contains("3 conversation files and 2 of them weren't found")
            && report.warnings[0].contains("conversations-001.json and conversations-002.json"),
        "{report:?}"
    );
}

/// A conversation as the July 2026 export has it: voice turns, a picture, ChatGPT's reasoning,
/// a web search with citation markers, a memory write, code it ran, an image it made and a canvas.
fn gpt_everything() -> Value {
    let t = 1_786_500_000.0;
    let tool = |name: &str, content: Value, recipient: &str| json!({ "author": { "role": "tool", "name": name }, "create_time": t, "recipient": recipient, "content": content, "metadata": {} });
    let call = |recipient: &str, content: Value| json!({ "author": { "role": "assistant", "name": null }, "create_time": t, "recipient": recipient, "content": content, "metadata": {} });
    let messages = [
        json!({ "author": { "role": "system" }, "content": { "content_type": "text", "parts": [""] }, "recipient": "all",
                "metadata": { "is_visually_hidden_from_conversation": true } }),
        json!({ "author": { "role": "user" }, "recipient": "all",
                "content": { "content_type": "user_editable_context", "user_profile": "", "user_instructions": "Be terse. Speak directly." },
                "metadata": { "is_visually_hidden_from_conversation": true } }),
        // A voice chat: what you said and what ChatGPT said back, transcribed.
        json!({ "author": { "role": "user" }, "create_time": t, "recipient": "all", "metadata": {},
                "content": { "content_type": "multimodal_text", "parts": [
                    { "content_type": "real_time_user_audio_video_asset_pointer", "audio_start_timestamp": 19.8,
                      "audio_asset_pointer": { "asset_pointer": "sediment://file_00000000ce60", "content_type": "audio_asset_pointer", "format": "wav", "size_bytes": 308_718 },
                      "frames_asset_pointers": [], "video_container_asset_pointer": null },
                    { "content_type": "audio_transcription", "decoding_id": null, "direction": "in", "text": "What should our seed round look like?" } ] } }),
        json!({ "author": { "role": "assistant" }, "create_time": t + 5.0, "recipient": "all", "metadata": {},
                "content": { "content_type": "multimodal_text", "parts": [
                    { "content_type": "audio_transcription", "decoding_id": null, "direction": "out", "text": "Most seed rounds sell fifteen to twenty-five percent of the company." },
                    { "content_type": "audio_asset_pointer", "asset_pointer": "sediment://file_000000009050", "format": "wav", "size_bytes": 4_680_078 } ] } }),
        // A picture and a PDF with a question.
        json!({ "author": { "role": "user" }, "create_time": t + 60.0, "recipient": "all",
                "content": { "content_type": "multimodal_text", "parts": [
                    { "content_type": "image_asset_pointer", "asset_pointer": "file-service://file-5CKEzDdbV8jgrpkqWGNXsM", "size_bytes": 69_242, "width": 151, "height": 2048, "fovea": null, "metadata": { "sanitized": true } },
                    "What does this cap table say?" ] },
                "metadata": { "attachments": [
                    { "id": "file-5CKEzDdbV8jgrpkqWGNXsM", "mime_type": "image/png", "name": "cap-table.png", "size": 69_242 },
                    { "id": "file-9", "mime_type": "application/pdf", "name": "Term Sheet.pdf", "size": 120_000 } ] } }),
        json!({ "author": { "role": "assistant" }, "create_time": t + 61.0, "recipient": "all", "metadata": {},
                "content": { "content_type": "thoughts", "source_analysis_msg_id": "f7db6ae5",
                             "thoughts": [{ "summary": "Reading the cap table", "content": "The user wants the founders' share.", "chunks": [], "finished": true }] } }),
        json!({ "author": { "role": "assistant" }, "create_time": t + 62.0, "recipient": "all", "metadata": {},
                "content": { "content_type": "reasoning_recap", "content": "Thought for 5 seconds" } }),
        call(
            "web.run",
            json!({ "content_type": "code", "language": "unknown", "response_format_name": null,
                               "text": "{\"search_query\": [{\"q\": \"median seed round 2026\"}]}" }),
        ),
        tool(
            "web.run",
            json!({ "content_type": "tether_quote", "url": "https://example.com/seed-report", "domain": "example.com",
                                "title": "Seed report 2026", "text": "Median seed: $3M" }),
            "all",
        ),
        json!({ "author": { "role": "assistant" }, "create_time": t + 70.0, "recipient": "all",
                "content": { "content_type": "text", "parts": [
                    "Founders keep 72%. \u{e203}The median seed round is $3M.\u{e204} \u{e200}cite\u{e202}turn0search0\u{e201}\u{e206} Compare with \u{e200}entity\u{e202}[\"company\",\"Carta\",0]\u{e201}." ] },
                "metadata": { "content_references": [
                    { "type": "grouped_webpages", "matched_text": "\u{e200}cite\u{e202}turn0search0\u{e201}", "alt": "([carta.com](https://carta.com/seed?utm_source=chatgpt.com))",
                      "items": [{ "title": "State of seed 2026", "url": "https://carta.com/seed?utm_source=chatgpt.com", "attribution": "carta.com" }] },
                    { "type": "sources_footnote", "sources": [{ "title": "State of seed 2026", "url": "https://carta.com/seed?utm_source=chatgpt.com" }] } ] } }),
        call(
            "bio",
            json!({ "content_type": "code", "language": "unknown", "text": "Is raising a $3M seed round for Savant." }),
        ),
        tool("bio", json!({ "content_type": "text", "parts": ["Model set context updated."] }), "assistant"),
        said("user", "Chart the dilution.", t + 120.0),
        call(
            "python",
            json!({ "content_type": "code", "language": "python", "text": "import matplotlib.pyplot as plt\nplt.plot([100, 72])" }),
        ),
        tool(
            "python",
            json!({ "content_type": "execution_output", "text": "[<matplotlib.lines.Line2D at 0x7f3a>]" }),
            "all",
        ),
        tool(
            "python",
            json!({ "content_type": "multimodal_text", "parts": [{ "content_type": "image_asset_pointer", "asset_pointer": "file-service://file-chart" }] }),
            "all",
        ),
        said("assistant", "Here's the dilution chart.", t + 130.0),
        said("user", "Draw a logo and write a pitch.", t + 200.0),
        call(
            "dalle.text2im",
            json!({ "content_type": "text", "parts": ["{\n  \"prompt\": \"A minimal logo of a pastel ball\",\n  \"size\": \"1024x1024\"\n}"] }),
        ),
        tool(
            "dalle.text2im",
            json!({ "content_type": "multimodal_text", "parts": [{ "content_type": "image_asset_pointer", "asset_pointer": "file-service://file-AZgZ", "metadata": { "dalle": { "gen_id": "i8V8" } } }] }),
            "all",
        ),
        tool(
            "dalle.text2im",
            json!({ "content_type": "text", "parts": ["\nDALL·E displayed 1 images. The images are already plainly visible, so don't repeat the descriptions in detail."] }),
            "all",
        ),
        call(
            "canmore.create_textdoc",
            json!({ "content_type": "code", "language": "json",
                "text": "{\"name\": \"Savant pitch\", \"type\": \"document\", \"content\": \"Savant is a private AI drive.\"}" }),
        ),
        tool(
            "canmore.create_textdoc",
            json!({ "content_type": "text", "parts": ["Successfully created text document 'Savant Pitch'"] }),
            "all",
        ),
        said("assistant", "Done: a logo and a pitch.", t + 230.0),
    ];
    gpt_conversation("conv-voice", "Seed round by voice", t, t + 300.0, &messages)
}

#[test]
fn chatgpt_voice_chats_pictures_and_tool_use_are_filed_as_what_happened() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "export.zip",
        &[("conversations.json", &json_bytes(&json!([gpt_everything()]))), ("user.json", GPT_USER.as_bytes())],
    );
    let report = connectors::import(&drive, "chatgpt", &export, "personal", None).unwrap();
    assert_eq!(report.added, 1, "{report:?}");
    let path = format!("/personal/chatgpt/alex@gmail.com/{} Seed round by voice.md", day(1_786_500_000));
    let text = read(&drive, &path);

    // Voice chats are kept, both sides.
    assert!(text.contains("What should our seed round look like?"), "{text}");
    assert!(text.contains("Most seed rounds sell fifteen to twenty-five percent of the company."), "{text}");
    // Pictures are mentioned, files named.
    assert!(text.contains("[image]\n\nWhat does this cap table say?\n\n[attached: Term Sheet.pdf]"), "{text}");
    // Custom instructions and reasoning are left out.
    for hidden in ["Be terse", "Reading the cap table", "founders' share", "Thought for"] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
    // Tool calls are short lines, never ChatGPT's reply.
    assert!(text.contains("*Searched the web: median seed round 2026*"), "{text}");
    assert!(text.contains("*Saved to memory: Is raising a $3M seed round for Savant.*"), "{text}");
    assert!(
        text.contains("*Ran code:*\n\n```python\nimport matplotlib.pyplot as plt\nplt.plot([100, 72])\n```"),
        "{text}"
    );
    assert!(text.contains("Output:\n\n```\n[<matplotlib.lines.Line2D at 0x7f3a>]\n```"), "{text}");
    assert!(text.contains("*Made an image: A minimal logo of a pastel ball*"), "{text}");
    assert!(text.contains("**Canvas: Savant pitch**\n\n```markdown\nSavant is a private AI drive.\n```"), "{text}");
    for internal in ["search_query", "\"size\"", "Model set context", "DALL·E displayed", "Successfully created"] {
        assert!(!text.contains(internal), "{internal}: {text}");
    }
    // Citation markers are gone; what they named stays, and the pages are listed.
    assert!(!text.chars().any(|c| ('\u{e200}'..='\u{e2ff}').contains(&c)), "{text}");
    assert!(!text.contains("turn0search0") && !text.contains("cite"), "{text}");
    assert!(text.contains("The median seed round is $3M.") && text.contains("Compare with Carta."), "{text}");
    assert!(
        text.contains("Sources:\n\n1. [Seed report 2026](https://example.com/seed-report)\n2. [State of seed 2026](https://carta.com/seed)"),
        "{text}"
    );
    // One block per turn: four of yours, four of ChatGPT's.
    assert_eq!(text.matches("**You** · ").count(), 4, "{text}");
    assert_eq!(text.matches("**ChatGPT** · ").count(), 4, "{text}");
    assert!(text.contains("messages: 8"), "{text}");
    assert_eq!(hits(&drive, "fifteen to twenty-five"), [path]);
}

/// The whole download of `parts` (with the manifest and `user.json`), zipped.
fn gpt_zip(dir: &Path, parts: &[Vec<u8>]) -> std::path::PathBuf {
    let names: Vec<String> = (0..parts.len()).map(|i| format!("conversations-{i:03}.json")).collect();
    let manifest = gpt_manifest(parts.len());
    let mut files: Vec<(&str, &[u8])> = names.iter().map(String::as_str).zip(parts.iter().map(Vec::as_slice)).collect();
    files.push(("export_manifest.json", &manifest));
    files.push(("user.json", GPT_USER.as_bytes()));
    zip(dir, "chatgpt-export.zip", &files)
}

#[test]
fn a_chatgpt_part_imported_alone_and_then_the_whole_zip_files_nothing_twice() {
    let (dir, drive) = new_drive();
    let parts = gpt_parts();
    let one = dir.path().join("conversations-001.json");
    fs::write(&one, &parts[1]).unwrap();
    let first = connectors::import(&drive, "chatgpt", &one, "personal", None).unwrap();
    assert_eq!(first.added, 2, "{first:?}");
    assert!(first.warnings[0].contains("Import the other parts too"), "{first:?}");

    // The whole download names the account (user.json), but what came in first keeps its file,
    // and the rest of the export joins it.
    let export = gpt_zip(dir.path(), &parts);
    let second = connectors::import(&drive, "chatgpt", &export, "personal", None).unwrap();
    assert_eq!((second.added, second.updated, second.unchanged), (4, 0, 2), "{second:?}");
    let filed = files_under(&drive, "/personal/chatgpt");
    assert_eq!(filed.len(), 6, "{filed:#?}");
    assert!(filed.iter().all(|f| f.starts_with("/personal/chatgpt/me/")), "{filed:#?}");

    let again = connectors::import(&drive, "chatgpt", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated, again.unchanged), (0, 0, 6), "{again:?}");
}

#[test]
fn chatgpt_conversations_an_older_import_filed_under_me_stay_there() {
    let (dir, drive) = new_drive();
    let parts = gpt_parts();
    let export = gpt_zip(dir.path(), &parts[..2]);
    // Older versions filed under "me" unless an account was typed in.
    connectors::import(&drive, "chatgpt", &export, "personal", Some("me")).unwrap();
    let again = connectors::import(&drive, "chatgpt", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated, again.unchanged), (0, 0, 4), "{again:?}");
    // A newer export, with a new conversation, still goes with the rest.
    let newer = gpt_zip(dir.path(), &parts);
    let report = connectors::import(&drive, "chatgpt", &newer, "personal", None).unwrap();
    assert_eq!((report.added, report.updated), (2, 0), "{report:?}");
    assert_eq!(files_under(&drive, "/personal/chatgpt/me").len(), 6);
    assert_eq!(files_under(&drive, "/personal/chatgpt").len(), 6);
}

#[test]
fn a_chatgpt_part_without_user_json_goes_under_the_account_imported_before() {
    let (dir, drive) = new_drive();
    let parts = gpt_parts();
    let export = gpt_zip(dir.path(), &parts[..2]);
    connectors::import(&drive, "chatgpt", &export, "personal", None).unwrap();
    let last = dir.path().join("conversations-002.json");
    fs::write(&last, &parts[2]).unwrap();
    let report = connectors::import(&drive, "chatgpt", &last, "personal", None).unwrap();
    assert_eq!(report.added, 2, "{report:?}");
    let filed = files_under(&drive, "/personal/chatgpt");
    assert_eq!(filed.len(), 6, "{filed:#?}");
    assert!(filed.iter().all(|f| f.starts_with("/personal/chatgpt/alex@gmail.com/")), "{filed:#?}");
}

#[test]
fn two_chatgpt_accounts_exports_in_one_folder_are_filed_under_their_own_accounts() {
    let (dir, drive) = new_drive();
    let folder = dir.path().join("exports");
    fs::create_dir_all(&folder).unwrap();
    let personal = json_bytes(&json!([simple_gpt(0, "Home question", "Home answer")]));
    let work = json_bytes(&json!([simple_gpt(1, "Work question", "Work answer")]));
    zip(&folder, "personal.zip", &[("conversations.json", &personal), ("user.json", GPT_USER.as_bytes())]);
    zip(
        &folder,
        "work.zip",
        &[("conversations.json", &work), ("user.json", br#"{ "email": "alex@acme.com", "id": "user-2" }"#.as_slice())],
    );
    let report = connectors::import(&drive, "chatgpt", &folder, "personal", None).unwrap();
    assert_eq!(
        files_under(&drive, "/personal/chatgpt"),
        [
            format!("/personal/chatgpt/alex@acme.com/{} Chat 001.md", day(1_786_000_000 + 86_400)),
            format!("/personal/chatgpt/alex@gmail.com/{} Chat 000.md", day(1_786_000_000)),
        ],
        "{report:?}"
    );
}

#[test]
fn private_use_characters_you_typed_to_chatgpt_are_kept() {
    let (dir, drive) = new_drive();
    // An icon font's character, and one that starts ChatGPT's citation markers, in your own words.
    let typed = "My prompt shows \u{e235} and \u{e200} python 3.12 and then the error: ModuleNotFoundError";
    let at = 1_786_000_000.0;
    let c = gpt_conversation(
        "conv-pua",
        "Prompt",
        at,
        at + 60.0,
        &[said("user", typed, at), said("assistant", "Install it.", at + 30.0)],
    );
    let export = dir.path().join("conversations.json");
    fs::write(&export, json_bytes(&json!([c]))).unwrap();
    connectors::import(&drive, "chatgpt", &export, "personal", Some("alex@gmail.com")).unwrap();
    let text = read(&drive, &format!("/personal/chatgpt/alex@gmail.com/{} Prompt.md", day(1_786_000_000)));
    assert!(text.contains(typed), "{text}");
}

#[test]
fn a_chatgpt_citation_cut_off_at_the_end_of_a_line_is_dropped() {
    let (dir, drive) = new_drive();
    let at = 1_786_000_000.0;
    let reply = "Nova Micro is fast. \u{e200}cite\u{e202}turn0search3\nNext line.";
    let c = gpt_conversation(
        "conv-cut",
        "Cut",
        at,
        at + 60.0,
        &[said("user", "Which model?", at), said("assistant", reply, at + 30.0)],
    );
    let export = dir.path().join("conversations.json");
    fs::write(&export, json_bytes(&json!([c]))).unwrap();
    connectors::import(&drive, "chatgpt", &export, "personal", Some("alex@gmail.com")).unwrap();
    let text = read(&drive, &format!("/personal/chatgpt/alex@gmail.com/{} Cut.md", day(1_786_000_000)));
    assert!(text.contains("Nova Micro is fast. \nNext line."), "{text:?}");
    assert!(!text.contains('\u{e200}') && !text.contains("cite"), "{text:?}");
}

#[test]
fn a_chatgpt_conversation_whose_links_loop_files_each_message_once() {
    let (dir, drive) = new_drive();
    let mut c = simple_gpt(0, "Question 0", "Answer 0");
    // The question says it follows the answer.
    c["mapping"]["conv-000-n0"]["parent"] = json!("conv-000-n1");
    let export = dir.path().join("conversations.json");
    fs::write(&export, json_bytes(&json!([c]))).unwrap();
    connectors::import(&drive, "chatgpt", &export, "personal", Some("alex@gmail.com")).unwrap();
    let text = read(&drive, &format!("/personal/chatgpt/alex@gmail.com/{} Chat 000.md", day(1_786_000_000)));
    assert_eq!((text.matches("Question 0").count(), text.matches("Answer 0").count()), (1, 1), "{text}");
}

#[test]
fn a_date_stamped_chatgpt_file_is_not_taken_for_a_part() {
    let (dir, drive) = new_drive();
    let folder = dir.path().join("chatgpt");
    let list = json_bytes(&json!([simple_gpt(0, "Q", "A")]));
    write(&folder, "conversations.json", &list);
    write(&folder, "backup/conversations-20260915.json", &list);
    let start = std::time::Instant::now();
    let report = connectors::import(&drive, "chatgpt", &folder, "personal", Some("alex@gmail.com")).unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
    assert!(report.warnings.is_empty(), "{report:?}");

    // Real gaps are still named, the first few of them.
    let parts = dir.path().join("parts");
    write(&parts, "conversations-000.json", &list);
    write(&parts, "conversations-009.json", &list);
    let report = connectors::import(&drive, "chatgpt", &parts, "personal", Some("alex@gmail.com")).unwrap();
    assert!(
        report.warnings[0].contains(
            "(conversations-001.json, conversations-002.json, conversations-003.json, conversations-004.json and 4 more)"
        ),
        "{report:?}"
    );
}

// ---------------------------------------------------------------------------------------------
// Claude

const ROOT: &str = "00000000-0000-4000-8000-000000000000";

/// `conversations.json` from Claude's September 2026 export: artifacts, attachments, a retried
/// answer, and a deleted chat (a stub with no messages).
fn claude_conversations() -> Value {
    json!([
      {
        "uuid": "c-launch", "name": "Launch plan", "summary": "",
        "created_at": "2026-08-20T12:00:00.000000Z", "updated_at": "2026-08-20T12:10:00.000000Z",
        "account": { "uuid": "acct-1" },
        "chat_messages": [
          { "uuid": "m1", "sender": "human", "parent_message_uuid": ROOT,
            "created_at": "2026-08-20T12:00:00.000000Z", "updated_at": "2026-08-20T12:00:00.000000Z",
            "text": "Draft our launch plan.",
            "content": [{ "start_timestamp": "2026-08-20T12:00:00Z", "stop_timestamp": "2026-08-20T12:00:00Z", "type": "text", "text": "Draft our launch plan.", "citations": [] }],
            "attachments": [
              { "file_name": "", "file_size": 120, "file_type": "txt", "extracted_content": "Launch date: October 14.\nBudget: $20k." },
              { "file_name": "deck.pdf", "file_size": 2000, "file_type": "pdf", "extracted_content": "Savant deck: a private AI drive for everyone." }
            ],
            "files": [{ "file_name": "logo.png" }, { "file_name": "deck.pdf" }] },
          { "uuid": "m2", "sender": "assistant", "parent_message_uuid": "m1",
            "created_at": "2026-08-20T12:00:10.000000Z", "updated_at": "2026-08-20T12:00:10.000000Z",
            "text": " A first try you retried.",
            "content": [{ "type": "text", "text": " A first try you retried.", "citations": [] }],
            "attachments": [], "files": [] },
          { "uuid": "m3", "sender": "assistant", "parent_message_uuid": "m1",
            "created_at": "2026-08-20T12:01:00.000000Z", "updated_at": "2026-08-20T12:01:00.000000Z",
            "text": " Here's the plan.\n```\nThis block is not supported on your current device yet.\n```\n\n```\nThis block is not supported on your current device yet.\n```\n",
            "content": [
              { "type": "thinking", "thinking": "They want a plan with dates.", "summaries": [{ "summary": "Planning the launch" }], "cut_off": false },
              { "type": "text", "text": " Here's the plan.", "citations": [] },
              { "type": "tool_use", "name": "artifacts", "message": null, "integration_name": null,
                "input": { "id": "launch_plan", "type": "text/markdown", "title": "Launch Plan", "command": "create",
                           "content": "# Launch Plan\n\n1. Beta on October 14\n2. Press on October 15", "version_uuid": "v1" } },
              { "type": "tool_result", "name": "artifacts", "content": [{ "type": "text", "text": "OK", "uuid": "r1" }], "is_error": false },
              { "type": "token_budget" },
              { "type": "tool_use", "name": "artifacts",
                "input": { "id": "launch_plan", "command": "update", "old_str": "Beta on October 14", "new_str": "Public beta on October 14", "version_uuid": "v2" } },
              { "type": "tool_result", "name": "artifacts", "content": [{ "type": "text", "text": "OK" }], "is_error": false },
              { "type": "tool_use", "name": "web_search", "input": { "query": "launch week checklist" }, "message": "Searching the web" },
              { "type": "tool_result", "name": "web_search", "is_error": false,
                "content": [{ "type": "knowledge", "title": "The launch week checklist", "url": "https://example.com/launch", "text": "…" }] },
              { "type": "text", "text": "Ship it on a Tuesday.",
                "citations": [{ "uuid": "x1", "start_index": 0, "end_index": 20, "details": { "type": "web_search_citation", "url": "https://example.com/launch" } }] }
            ],
            "attachments": [], "files": [] }
        ]
      },
      { "uuid": "c-deleted", "name": "", "summary": "", "created_at": "2026-08-21T09:00:00Z", "updated_at": "2026-08-21T09:00:00Z",
        "account": { "uuid": "acct-1" }, "chat_messages": [] }
    ])
}

fn claude_project() -> Value {
    json!({
        "uuid": "p-1", "name": "Savant launch", "description": "Everything for the October launch.",
        "is_private": true, "is_starter_project": false, "prompt_template": "Answer as our launch strategist.",
        "created_at": "2026-08-01T10:00:00Z", "updated_at": "2026-08-02T10:00:00Z",
        "creator": { "uuid": "acct-1", "full_name": "Alex Morgan" },
        "docs": [
            { "uuid": "d1", "filename": "press-release.md", "content": "Savant launches the private AI drive.", "created_at": "2026-08-01T11:00:00Z" },
            { "uuid": "d2", "filename": "About this project.txt", "content": "A file named like the overview.", "created_at": "2026-08-01T12:00:00Z" }
        ]
    })
}

const CLAUDE_USERS: &str = r#"[{ "uuid": "acct-1", "full_name": "Alex Morgan", "email_address": "alex@savant.ai", "verified_phone_number": null }]"#;

fn claude_manifest() -> Vec<u8> {
    let file = |i: usize, category: &str| {
        json!({ "batch_index": i, "export_url": "https://claude.ai/export/94daeba8-redacted", "category": category, "part": 0,
                "filename": format!("{category}-000.zip") })
    };
    json_bytes(&json!({
        "instructions": "Download each file using the export_url. Note: Each export URL can only be used once.",
        "created_at": "2026-09-01T09:23:21Z",
        "total_files": 4,
        "data_files": [file(0, "light_metadata"), file(1, "projects"), file(2, "conversations"), file(3, "memories")],
        "version": "1.0"
    }))
}

/// The four zips of a 2026 download, written into `folder`.
fn claude_download(folder: &Path, with_memories: bool) {
    fs::create_dir_all(folder).unwrap();
    fs::write(folder.join("manifest-94daeba8.json"), claude_manifest()).unwrap();
    zip(folder, "conversations-000.zip", &[("conversations.json", &json_bytes(&claude_conversations()))]);
    zip(folder, "projects-000.zip", &[("projects/p-1.json", &json_bytes(&claude_project()))]);
    zip(
        folder,
        "light_metadata-000.zip",
        &[("users.json", CLAUDE_USERS.as_bytes()), ("login_history.json", b"[]".as_slice())],
    );
    if with_memories {
        let summary = json!({ "conversations_memory": "Alex is founding Savant, a private AI drive.",
                              "project_memories": { "p-1": "The launch is on October 14." }, "account_uuid": "acct-1" });
        let file = json!({ "path": "/people/sarah.md", "content": "Sarah designs the logo.", "updated_at": "2026-08-30T10:00:00Z" });
        zip(
            folder,
            "memories-000.zip",
            &[("memories/m-1.json", &json_bytes(&summary)), ("memories/m-2.json", &json_bytes(&file))],
        );
    }
}

#[test]
fn a_2026_claude_download_brings_in_conversations_projects_and_memory_from_the_folder_or_a_zip() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Claude export");
    claude_download(&folder, true);
    // The same files zipped together (the zips inside are read too).
    let inner: Vec<(String, Vec<u8>)> = fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), fs::read(&p).unwrap()))
        .collect();
    let inner_refs: Vec<(&str, &[u8])> = inner.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    let zipped = zip(dir.path(), "claude-export.zip", &inner_refs);

    for source in [&folder, &zipped] {
        let (_d, drive) = new_drive();
        let report = connectors::import(&drive, "claude", source, "personal", None).unwrap();
        assert!(report.warnings.is_empty(), "{report:?}");
        assert_eq!(report.info, ["Includes 1 project (2 files) and Claude's memory."], "{report:?}");
        let base = "/personal/claude/alex@savant.ai";
        let conversation = format!("{base}/{} Launch plan.md", day_of("2026-08-20T12:00:00Z"));
        let project = format!("{base}/projects/Savant launch");
        assert_eq!(
            files_under(&drive, base),
            [
                conversation.clone(),
                format!("{base}/memories/Memory.md"),
                format!("{base}/memories/people/sarah.md"),
                format!("{project}/About this project (2).md"),
                format!("{project}/About this project.md"),
                format!("{project}/Project memory.md"),
                format!("{project}/press-release.md"),
            ],
            "the deleted chat isn't filed"
        );
        let about = read(&drive, &format!("{project}/About this project.md"));
        assert!(about.contains("# Savant launch\n\nEverything for the October launch."), "{about}");
        assert!(about.contains("## Instructions\n\nAnswer as our launch strategist."), "{about}");
        assert!(read(&drive, &format!("{project}/press-release.md")).contains("Savant launches the private AI drive."));
        assert!(read(&drive, &format!("{project}/Project memory.md")).contains("The launch is on October 14."));
        assert!(read(&drive, &format!("{base}/memories/Memory.md")).contains("Alex is founding Savant"));
        assert!(read(&drive, &format!("{base}/memories/people/sarah.md")).contains("Sarah designs the logo."));
        assert!(read(&drive, &conversation).contains("Public beta on October 14"));

        let again = connectors::import(&drive, "claude", source, "personal", None).unwrap();
        assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
    }
}

#[test]
fn the_claude_manifest_says_which_files_to_add() {
    let (dir, drive) = new_drive();
    let manifest = dir.path().join("manifest-94daeba8.json");
    fs::write(&manifest, claude_manifest()).unwrap();
    let err = connectors::import(&drive, "claude", &manifest, "personal", None).unwrap_err().to_string();
    assert!(err.contains("the list of files in your Claude export"), "{err}");
    for file in ["light_metadata-000.zip", "projects-000.zip", "conversations-000.zip", "memories-000.zip"] {
        assert!(err.contains(file), "{file}: {err}");
    }

    // The folder without the memories zip imports the rest and names what's missing.
    let folder = dir.path().join("download");
    claude_download(&folder, false);
    let report = connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    assert!(report.added > 0, "{report:?}");
    assert!(report.warnings[0].contains("weren't found (memories-000.zip)"), "{report:?}");
}

#[test]
fn claude_artifacts_are_kept_and_placeholders_dropped() {
    let (dir, drive) = new_drive();
    let export = dir.path().join("conversations.json");
    fs::write(&export, json_bytes(&claude_conversations())).unwrap();
    connectors::import(&drive, "claude", &export, "personal", Some("alex@savant.ai")).unwrap();
    let text =
        read(&drive, &format!("/personal/claude/alex@savant.ai/{} Launch plan.md", day_of("2026-08-20T12:00:00Z")));
    assert!(text.contains("Here's the plan.\n\n**Artifact: Launch Plan**\n\n```markdown\n# Launch Plan\n\n1. Beta on October 14\n2. Press on October 15\n```"), "{text}");
    assert!(
        text.contains("**Artifact: Launch Plan** (edited)\n\n```markdown\nPublic beta on October 14\n```"),
        "{text}"
    );
    assert!(text.contains("*Searched the web: launch week checklist*"), "{text}");
    assert!(
        text.contains(
            "Ship it on a Tuesday.\n\nSources:\n\n1. [The launch week checklist](https://example.com/launch)"
        ),
        "{text}"
    );
    assert!(!text.contains("not supported on your current device"), "{text}");
    assert!(!text.contains("plan with dates") && !text.contains("Planning the launch"), "no thinking: {text}");
    assert!(!text.contains("\nOK\n"), "{text}");
}

#[test]
fn claude_attachments_keep_their_text_and_never_a_blank_name() {
    let (dir, drive) = new_drive();
    let export = dir.path().join("conversations.json");
    fs::write(&export, json_bytes(&claude_conversations())).unwrap();
    connectors::import(&drive, "claude", &export, "personal", Some("alex@savant.ai")).unwrap();
    let path = format!("/personal/claude/alex@savant.ai/{} Launch plan.md", day_of("2026-08-20T12:00:00Z"));
    let text = read(&drive, &path);
    assert!(
        text.contains("Draft our launch plan.\n\n<details>\n<summary>Pasted text</summary>\n\n> Launch date: October 14.\n> Budget: $20k.\n\n</details>"),
        "{text}"
    );
    assert!(
        text.contains("<summary>Attached: deck.pdf</summary>\n\n> Savant deck: a private AI drive for everyone."),
        "{text}"
    );
    assert!(text.contains("[attached: logo.png]"), "the picture is named, the PDF isn't twice: {text}");
    assert!(!text.contains("[attached: ,") && !text.contains(", ]"), "{text}");
    assert_eq!(hits(&drive, "Budget: $20k"), std::slice::from_ref(&path));
    assert_eq!(hits(&drive, "private AI drive for everyone"), [path]);
}

#[test]
fn claude_files_only_the_newest_of_retried_answers() {
    let (dir, drive) = new_drive();
    let export = dir.path().join("conversations.json");
    fs::write(&export, json_bytes(&claude_conversations())).unwrap();
    connectors::import(&drive, "claude", &export, "personal", Some("alex@savant.ai")).unwrap();
    let text =
        read(&drive, &format!("/personal/claude/alex@savant.ai/{} Launch plan.md", day_of("2026-08-20T12:00:00Z")));
    assert!(!text.contains("A first try you retried"), "{text}");
    assert_eq!(text.matches("**Claude** · ").count(), 1, "{text}");
    assert!(text.contains("messages: 2"), "{text}");
}

#[test]
fn an_old_single_claude_zip_files_projects_and_memory_and_names_never_escape_the_account() {
    let (dir, drive) = new_drive();
    let conversations = json!([{
        "uuid": "c-old", "name": "../../Escape plan", "created_at": "2025-06-10T17:54:23Z", "updated_at": "2025-06-10T17:55:05Z",
        "account": { "uuid": "acct-1" },
        "chat_messages": [
            { "uuid": "o1", "sender": "human", "text": "Make me a chart.", "created_at": "2025-06-10T17:54:23Z", "attachments": [], "files": [] },
            { "uuid": "o2", "sender": "assistant", "created_at": "2025-06-10T17:54:30Z", "attachments": [], "files": [],
              "text": " Here it is.\n```\nViewing artifacts created via the Analysis Tool web feature preview isn’t yet supported on mobile.\n```\n\nAnything else?" }
        ]
    }]);
    let projects = |name: &str| {
        json!([{
            "uuid": "p-9", "name": name, "description": "", "prompt_template": "", "is_private": true,
            "created_at": "2025-05-01T10:00:00Z", "updated_at": "2025-05-02T10:00:00Z",
            "docs": [{ "uuid": "d9", "filename": "../../../outside.md", "content": "Kept inside.", "created_at": "2025-05-01T11:00:00Z" }]
        }])
    };
    let memories = json!([{ "conversations_memory": "Alex likes charts.", "project_memories": { "p-unknown": "Lost project." }, "account_uuid": "acct-1" }]);
    let export = zip(
        dir.path(),
        "data-2025-06-11.zip",
        &[
            ("users.json", CLAUDE_USERS.as_bytes()),
            ("conversations.json", &json_bytes(&conversations)),
            ("projects.json", &json_bytes(&projects("../../../Escaped / project"))),
            ("memories.json", &json_bytes(&memories)),
        ],
    );
    let report = connectors::import(&drive, "claude", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/claude/alex@savant.ai/";
    let all = files_under(&drive, "/personal");
    assert!(all.iter().all(|f| f.starts_with(base)), "{all:?}");
    assert_eq!(all.len(), 5, "{all:?}");
    let chat = all.iter().find(|f| f.ends_with("Escape plan.md")).unwrap();
    let text = read(&drive, chat);
    assert!(text.contains("Here it is.\n\nAnything else?") && !text.contains("Viewing artifacts"), "{text}");
    let project_file = all.iter().find(|f| f.ends_with("outside.md")).unwrap();
    assert!(project_file.starts_with(&format!("{base}projects/")), "{project_file}");
    assert!(read(&drive, project_file).contains("Kept inside."));
    assert!(read(&drive, &format!("{base}memories/Memory.md")).contains("Alex likes charts."));
    assert!(all.iter().any(|f| f.starts_with(&format!("{base}memories/Project memory p-unknow"))), "{all:?}");

    // A newer export where the project was renamed: it stays in its folder, with the new name inside.
    let renamed = zip(
        dir.path(),
        "data-2025-07-01.zip",
        &[("users.json", CLAUDE_USERS.as_bytes()), ("projects.json", &json_bytes(&projects("Charts")))],
    );
    let report = connectors::import(&drive, "claude", &renamed, "personal", None).unwrap();
    // The overview and the file (whose header names the project) are updated; nothing is added.
    assert_eq!((report.added, report.updated), (0, 2), "{report:?}");
    assert_eq!(files_under(&drive, "/personal").len(), 5);
    let about = all.iter().find(|f| f.ends_with("About this project.md")).unwrap();
    assert!(read(&drive, about).contains("# Charts"), "{about}");
}

#[test]
fn a_claude_export_given_to_chatgpt_says_which_connector_to_use() {
    let (dir, drive) = new_drive();
    let export = dir.path().join("conversations.json");
    fs::write(&export, json_bytes(&claude_conversations())).unwrap();
    let err = connectors::import(&drive, "chatgpt", &export, "personal", None).unwrap_err().to_string();
    assert!(err.contains("looks like a Claude export"), "{err}");
    let gpt = dir.path().join("gpt").join("conversations.json");
    fs::create_dir_all(gpt.parent().unwrap()).unwrap();
    fs::write(&gpt, json_bytes(&json!([simple_gpt(1, "Q", "A")]))).unwrap();
    let err = connectors::import(&drive, "claude", &gpt, "personal", None).unwrap_err().to_string();
    assert!(err.contains("looks like a ChatGPT export"), "{err}");
}

/// A Claude conversation of two messages from `account` (its id), on 20 August 2026.
fn claude_chat(id: &str, account: &str) -> Value {
    json!({
        "uuid": id, "name": format!("Chat {id}"), "created_at": "2026-08-20T12:00:00Z", "updated_at": "2026-08-20T12:10:00Z",
        "account": { "uuid": account },
        "chat_messages": [
            { "uuid": format!("{id}-1"), "sender": "human", "created_at": "2026-08-20T12:00:00Z",
              "content": [{ "type": "text", "text": "Hi" }], "attachments": [], "files": [] },
            { "uuid": format!("{id}-2"), "sender": "assistant", "parent_message_uuid": format!("{id}-1"),
              "created_at": "2026-08-20T12:00:10Z", "content": [{ "type": "text", "text": "Sure." }], "attachments": [], "files": [] }
        ]
    })
}

/// A Claude project with files called `docs` (name, text).
fn claude_project_with(name: &str, docs: &[(&str, &str)]) -> Value {
    let docs: Vec<Value> = docs
        .iter()
        .map(|(file, text)| json!({ "filename": file, "content": text, "created_at": "2026-08-01T11:00:00Z" }))
        .collect();
    json!({ "uuid": format!("p-{name}"), "name": name, "description": "Plan", "prompt_template": "",
            "created_at": "2026-08-01T10:00:00Z", "updated_at": "2026-08-02T10:00:00Z", "docs": docs })
}

#[test]
fn claude_files_whose_names_change_length_in_lowercase_keep_their_names() {
    let (dir, drive) = new_drive();
    let docs =
        [("GROẞ.md", "One."), ("İŞ İLİŞKİLERİ.md", "Two."), ("STRAẞE.md", "Three."), ("\u{212a}elvin.MD", "Four.")];
    let memory =
        json!({ "path": "/people/GROẞ.md", "content": "Remember this.", "updated_at": "2026-08-30T10:00:00Z" });
    let export = zip(
        dir.path(),
        "claude.zip",
        &[
            ("users.json", CLAUDE_USERS.as_bytes()),
            ("conversations.json", &json_bytes(&json!([claude_chat("c1", "acct-1")]))),
            ("projects.json", &json_bytes(&json!([claude_project_with("Launch", &docs)]))),
            ("memories/m-1.json", &json_bytes(&memory)),
        ],
    );
    let report = connectors::import(&drive, "claude", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/claude/alex@savant.ai";
    for (file, text) in [
        ("projects/Launch/GROẞ.md", "One."),
        ("projects/Launch/İŞ İLİŞKİLERİ.md", "Two."),
        ("projects/Launch/STRAẞE.md", "Three."),
        ("projects/Launch/\u{212a}elvin.md", "Four."),
        ("memories/people/GROẞ.md", "Remember this."),
    ] {
        assert!(read(&drive, &format!("{base}/{file}")).contains(text), "{file}");
    }
    assert_eq!(files_under(&drive, base).len(), 7);
}

#[cfg(unix)]
#[test]
fn a_claude_import_that_stops_halfway_uses_the_same_project_folders_when_tried_again() {
    let (dir, drive) = new_drive();
    let mut later = claude_project_with("Blocked", &[("notes.md", "Notes.")]);
    later["created_at"] = json!("2026-08-03T10:00:00Z");
    let projects = json!([claude_project_with("Launch", &[("notes.md", "Notes.")]), later]);
    let export = zip(
        dir.path(),
        "claude.zip",
        &[("users.json", CLAUDE_USERS.as_bytes()), ("projects.json", &json_bytes(&projects))],
    );
    // A link to nowhere where the second project's folder goes stops the import after the first.
    let root = drive.os_path(&p("/personal/claude/alex@savant.ai/projects"));
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(dir.path().join("nowhere"), root.join("Blocked")).unwrap();
    for _ in 0..3 {
        assert!(connectors::import(&drive, "claude", &export, "personal", None).is_err());
    }
    let mut folders: Vec<String> =
        fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    folders.sort();
    assert_eq!(folders, ["Blocked", "Launch"]);
}

#[test]
fn adding_the_missing_claude_light_metadata_zip_files_nothing_twice() {
    let (dir, drive) = new_drive();
    let folder = dir.path().join("download");
    claude_download(&folder, true);
    fs::remove_file(folder.join("light_metadata-000.zip")).unwrap();
    let first = connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    assert!(first.warnings[0].contains("weren't found (light_metadata-000.zip)"), "{first:?}");
    // Without users.json, the account isn't known.
    let filed = files_under(&drive, "/personal/claude");
    assert_eq!(filed.len(), 7, "{filed:#?}");
    assert!(filed.iter().all(|f| f.starts_with("/personal/claude/me/")), "{filed:#?}");

    // As the warning says: download it, put it with the others, import the folder again.
    claude_download(&folder, true);
    let again = connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    assert!(again.warnings.is_empty(), "{again:?}");
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
    assert_eq!(files_under(&drive, "/personal/claude"), filed);
}

#[test]
fn two_claude_accounts_exports_in_one_folder_are_filed_under_their_own_accounts() {
    let (dir, drive) = new_drive();
    let folder = dir.path().join("exports");
    fs::create_dir_all(&folder).unwrap();
    let memory = |text: &str, account: &str| json!([{ "conversations_memory": text, "project_memories": {}, "account_uuid": account }]);
    zip(
        &folder,
        "personal.zip",
        &[
            ("users.json", CLAUDE_USERS.as_bytes()),
            ("conversations.json", &json_bytes(&json!([claude_chat("c-home", "acct-1")]))),
            ("memories.json", &json_bytes(&memory("Alex is founding Savant.", "acct-1"))),
        ],
    );
    // The work account's 2026 download: its account is only in light_metadata, next to the others.
    let work = folder.join("work");
    fs::create_dir_all(&work).unwrap();
    zip(
        &work,
        "conversations-000.zip",
        &[("conversations.json", &json_bytes(&json!([claude_chat("c-work", "acct-2")])))],
    );
    zip(&work, "memories-000.zip", &[("memories.json", &json_bytes(&memory("Alex runs the Acme pilot.", "acct-2")))]);
    let users = br#"[{ "uuid": "acct-2", "email_address": "alex@acme.com" }]"#;
    zip(&work, "light_metadata-000.zip", &[("users.json", users.as_slice())]);
    let report = connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    let day = day_of("2026-08-20T12:00:00Z");
    assert_eq!(
        files_under(&drive, "/personal/claude"),
        [
            format!("/personal/claude/alex@acme.com/{day} Chat c-work.md"),
            "/personal/claude/alex@acme.com/memories/Memory.md".to_owned(),
            format!("/personal/claude/alex@savant.ai/{day} Chat c-home.md"),
            "/personal/claude/alex@savant.ai/memories/Memory.md".to_owned(),
        ],
        "{report:?}"
    );
    assert!(read(&drive, "/personal/claude/alex@acme.com/memories/Memory.md").contains("Acme pilot"));
    assert!(read(&drive, "/personal/claude/alex@savant.ai/memories/Memory.md").contains("founding Savant"));
}

#[test]
fn claude_memory_in_two_downloads_in_one_folder_is_filed_once_from_the_newer() {
    let (dir, drive) = new_drive();
    let folder = dir.path().join("Downloads");
    fs::create_dir_all(&folder).unwrap();
    let memories = |when: &str| {
        json!([{ "conversations_memory": format!("{when}: Alex works on Savant."),
                 "project_memories": { "p-gone": format!("{when}: launch in October.") } }])
    };
    for (file, when) in [("data-2025-06-11.zip", "OLD"), ("data-2025-09-01.zip", "NEW")] {
        zip(&folder, file, &[("users.json", CLAUDE_USERS.as_bytes()), ("memories.json", &json_bytes(&memories(when)))]);
    }
    connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    let base = "/personal/claude/alex@savant.ai/memories";
    assert_eq!(files_under(&drive, base), [format!("{base}/Memory.md"), format!("{base}/Project memory p-gone.md")]);
    for file in ["Memory.md", "Project memory p-gone.md"] {
        let text = read(&drive, &format!("{base}/{file}"));
        assert!(text.contains("NEW:") && !text.contains("OLD:"), "{text}");
    }
    let again = connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn claude_memories_without_a_path_are_each_filed_once() {
    let (dir, drive) = new_drive();
    let folder = dir.path().join("Downloads");
    fs::create_dir_all(&folder).unwrap();
    let memories = json!([{ "memories": [
        { "content": "Alex prefers TypeScript.", "updated_at": "2026-08-30T10:00:00Z" },
        { "content": "Alex lives in Berlin.", "updated_at": "2026-08-30T10:00:00Z" },
        { "content": "Alex's cofounder is Sam.", "updated_at": "2026-08-30T10:00:00Z" }
    ] }]);
    // Two downloads with the same memories in them.
    for file in ["data-2026-08-30.zip", "data-2026-09-01.zip"] {
        zip(&folder, file, &[("users.json", CLAUDE_USERS.as_bytes()), ("memories.json", &json_bytes(&memories))]);
    }
    connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    let base = "/personal/claude/alex@savant.ai/memories";
    let filed = files_under(&drive, base);
    assert_eq!(filed, [format!("{base}/Memory (2).md"), format!("{base}/Memory (3).md"), format!("{base}/Memory.md")]);
    let texts: Vec<String> = filed.iter().map(|f| read(&drive, f)).collect();
    for fact in ["TypeScript", "Berlin", "Sam"] {
        assert_eq!(texts.iter().filter(|t| t.contains(fact)).count(), 1, "{fact}: {texts:#?}");
    }
    let again = connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn claudes_summary_and_memory_files_named_alike_are_each_kept() {
    let (dir, drive) = new_drive();
    let summary = json!({ "conversations_memory": "SUMMARY: Alex is founding Savant.", "project_memories": {} });
    let file = |path: &str, text: &str| json!({ "path": path, "content": text, "updated_at": "2026-08-30T10:00:00Z" });
    let export = zip(
        dir.path(),
        "claude.zip",
        &[
            ("users.json", CLAUDE_USERS.as_bytes()),
            ("memories/m-1.json", &json_bytes(&summary)),
            ("memories/m-2.json", &json_bytes(&file("/Memory.md", "FILE: Alex's notes file."))),
            // Only their last four folders are filed, which these two share.
            ("memories/m-3.json", &json_bytes(&file("/home/a/b/c/notes.md", "HOME: first notes."))),
            ("memories/m-4.json", &json_bytes(&file("/work/a/b/c/notes.md", "WORK: other notes."))),
        ],
    );
    connectors::import(&drive, "claude", &export, "personal", None).unwrap();
    let base = "/personal/claude/alex@savant.ai/memories";
    let filed = files_under(&drive, base);
    assert_eq!(filed.len(), 4, "{filed:#?}");
    let all: String = filed.iter().map(|f| read(&drive, f)).collect();
    for text in ["SUMMARY:", "FILE:", "HOME:", "WORK:"] {
        assert!(all.contains(text), "{text} in {all}");
    }
    let again = connectors::import(&drive, "claude", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_claude_memory_zip_imported_alone_and_then_the_whole_download_files_memory_once() {
    let (dir, drive) = new_drive();
    let folder = dir.path().join("download");
    fs::create_dir_all(&folder).unwrap();
    let summary =
        json!({ "conversations_memory": "Alex is founding Savant.", "project_memories": {}, "account_uuid": "acct-1" });
    let file = json!({ "path": "/people/sarah.md", "content": "Sarah designs the logo.", "updated_at": "2026-08-30T10:00:00Z" });
    let memories = zip(
        &folder,
        "memories-000.zip",
        &[("memories/m-1.json", &json_bytes(&summary)), ("memories/m-2.json", &json_bytes(&file))],
    );
    // The memory zip picked on its own first: it has no users.json.
    connectors::import(&drive, "claude", &memories, "personal", None).unwrap();
    let first = files_under(&drive, "/personal/claude");
    assert_eq!(first, ["/personal/claude/me/memories/Memory.md", "/personal/claude/me/memories/people/sarah.md"]);

    // Then the rest of the same download, and the folder picked.
    zip(
        &folder,
        "conversations-000.zip",
        &[("conversations.json", &json_bytes(&json!([claude_chat("c1", "acct-1")])))],
    );
    zip(&folder, "light_metadata-000.zip", &[("users.json", CLAUDE_USERS.as_bytes())]);
    let report = connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    let filed = files_under(&drive, "/personal/claude");
    let memory_files: Vec<&String> = filed.iter().filter(|f| f.contains("/memories/")).collect();
    assert_eq!(memory_files, first.iter().collect::<Vec<_>>(), "{report:?}");
    assert_eq!(report.updated, 0, "{report:?}");
}

#[test]
fn a_claude_chat_of_an_account_no_users_json_lists_isnt_filed_under_another_account() {
    let (dir, drive) = new_drive();
    let folder = dir.path().join("exports");
    fs::create_dir_all(&folder).unwrap();
    zip(
        &folder,
        "personal.zip",
        &[
            ("users.json", CLAUDE_USERS.as_bytes()),
            ("conversations.json", &json_bytes(&json!([claude_chat("c-home", "acct-1")]))),
        ],
    );
    // The work account's download, its light_metadata (users.json) not downloaded yet.
    let work = folder.join("work");
    fs::create_dir_all(&work).unwrap();
    zip(
        &work,
        "conversations-000.zip",
        &[("conversations.json", &json_bytes(&json!([claude_chat("c-work", "acct-2")])))],
    );
    connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    let day = day_of("2026-08-20T12:00:00Z");
    // acct-2 isn't alex@savant.ai: the users.json there lists acct-1 only.
    assert_eq!(
        files_under(&drive, "/personal/claude"),
        [
            format!("/personal/claude/alex@savant.ai/{day} Chat c-home.md"),
            format!("/personal/claude/me/{day} Chat c-work.md")
        ]
    );

    // Later the work account's whole download, with its users.json and a new conversation: it
    // follows the first, never to the personal account.
    let later = dir.path().join("work-later");
    fs::create_dir_all(&later).unwrap();
    let both = json!([claude_chat("c-work", "acct-2"), claude_chat("c-work-2", "acct-2")]);
    zip(&later, "conversations-000.zip", &[("conversations.json", &json_bytes(&both))]);
    let users = br#"[{ "uuid": "acct-2", "email_address": "alex@acme.com" }]"#;
    zip(&later, "light_metadata-000.zip", &[("users.json", users.as_slice())]);
    connectors::import(&drive, "claude", &later, "personal", None).unwrap();
    let filed = files_under(&drive, "/personal/claude");
    assert!(filed.contains(&format!("/personal/claude/me/{day} Chat c-work-2.md")), "{filed:#?}");
    assert_eq!(filed.len(), 3, "{filed:#?}");
}

#[test]
fn a_claude_chat_goes_to_the_account_that_lists_it_though_another_users_json_is_nearer() {
    let (dir, drive) = new_drive();
    // A personal export unzipped at the top of the folder, the work account's 2026 download in
    // a folder inside it.
    let folder = dir.path().join("Claude exports");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("users.json"), CLAUDE_USERS).unwrap();
    fs::write(folder.join("conversations.json"), json_bytes(&json!([claude_chat("c-home", "acct-1")]))).unwrap();
    let work = folder.join("work");
    fs::create_dir_all(&work).unwrap();
    zip(
        &work,
        "conversations-000.zip",
        &[("conversations.json", &json_bytes(&json!([claude_chat("c-work", "acct-2")])))],
    );
    let users = br#"[{ "uuid": "acct-2", "email_address": "alex@acme.com" }]"#;
    zip(&work, "light_metadata-000.zip", &[("users.json", users.as_slice())]);
    // An old export of the work account in another folder, with no users.json of its own.
    let old = folder.join("old");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("conversations.json"), json_bytes(&json!([claude_chat("c-old-work", "acct-2")]))).unwrap();
    connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    let day = day_of("2026-08-20T12:00:00Z");
    assert_eq!(
        files_under(&drive, "/personal/claude"),
        [
            format!("/personal/claude/alex@acme.com/{day} Chat c-old-work.md"),
            format!("/personal/claude/alex@acme.com/{day} Chat c-work.md"),
            format!("/personal/claude/alex@savant.ai/{day} Chat c-home.md"),
        ]
    );
}

#[test]
fn two_2026_claude_downloads_side_by_side_file_memory_files_under_their_own_accounts() {
    let (dir, drive) = new_drive();
    let folder = dir.path().join("exports");
    for (sub, account, email, who) in
        [("personal", "acct-1", "alex@savant.ai", "Sarah"), ("work", "acct-2", "alex@acme.com", "Priya")]
    {
        let download = folder.join(sub);
        fs::create_dir_all(&download).unwrap();
        let chats = json!([claude_chat(&format!("c-{sub}"), account)]);
        zip(&download, "conversations-000.zip", &[("conversations.json", &json_bytes(&chats))]);
        // Memory files don't name their account: their download's users.json, in another zip, does.
        let file = json!({ "path": format!("/people/{}.md", who.to_lowercase()), "content": format!("{who} works with Alex."),
                           "updated_at": "2026-08-30T10:00:00Z" });
        zip(&download, "memories-000.zip", &[("memories/m-2.json", &json_bytes(&file))]);
        let users = format!(r#"[{{ "uuid": "{account}", "email_address": "{email}" }}]"#);
        zip(&download, "light_metadata-000.zip", &[("users.json", users.as_bytes())]);
    }
    connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    let filed = files_under(&drive, "/personal/claude");
    let day = day_of("2026-08-20T12:00:00Z");
    assert_eq!(
        filed,
        [
            format!("/personal/claude/alex@acme.com/{day} Chat c-work.md"),
            "/personal/claude/alex@acme.com/memories/people/priya.md".to_owned(),
            format!("/personal/claude/alex@savant.ai/{day} Chat c-personal.md"),
            "/personal/claude/alex@savant.ai/memories/people/sarah.md".to_owned(),
        ]
    );
    let again = connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_very_long_claude_conversation_is_filed_quickly_and_whole() {
    let (dir, drive) = new_drive();
    let n = 80_000;
    let messages: Vec<Value> = (0..n)
        .map(|i| {
            let mut m = json!({ "uuid": format!("m{i}"), "sender": if i % 2 == 0 { "human" } else { "assistant" },
                                "created_at": "2026-08-20T12:00:00Z", "content": [{ "type": "text", "text": "x" }] });
            if i > 0 {
                m["parent_message_uuid"] = json!(format!("m{}", i - 1));
            }
            m
        })
        .collect();
    let convo =
        json!([{ "uuid": "big", "name": "Big", "created_at": "2026-08-20T12:00:00Z", "chat_messages": messages }]);
    let export = dir.path().join("conversations.json");
    fs::write(&export, json_bytes(&convo)).unwrap();
    let start = std::time::Instant::now();
    connectors::import(&drive, "claude", &export, "personal", Some("a")).unwrap();
    // Following the branch took 17 seconds here when each message was checked against the chain.
    assert!(start.elapsed() < std::time::Duration::from_secs(10), "{:?}", start.elapsed());
    let text = read(&drive, &format!("/personal/claude/a/{} Big.md", day_of("2026-08-20T12:00:00Z")));
    assert!(text.contains(&format!("messages: {n}")), "{}", &text[..300]);
}

#[test]
fn a_claude_conversation_that_links_only_its_later_messages_keeps_its_start() {
    let (dir, drive) = new_drive();
    let convo = json!([{ "uuid": "c1", "name": "Mixed", "created_at": "2024-01-01T00:00:00Z",
        "chat_messages": [
            { "uuid": "a", "sender": "human", "created_at": "2024-01-01T00:00:00Z", "text": "FIRST question" },
            { "uuid": "b", "sender": "assistant", "created_at": "2024-01-01T00:00:01Z", "text": "FIRST answer" },
            { "uuid": "c", "sender": "human", "parent_message_uuid": "b", "created_at": "2024-06-01T00:00:00Z", "text": "SECOND question" },
            { "uuid": "d", "sender": "assistant", "parent_message_uuid": "c", "created_at": "2024-06-01T00:00:01Z", "text": "SECOND answer" }
        ] }]);
    let export = dir.path().join("conversations.json");
    fs::write(&export, json_bytes(&convo)).unwrap();
    connectors::import(&drive, "claude", &export, "personal", Some("a")).unwrap();
    let text = read(&drive, &format!("/personal/claude/a/{} Mixed.md", day_of("2024-01-01T00:00:00Z")));
    let order: Vec<usize> = ["FIRST question", "FIRST answer", "SECOND question", "SECOND answer"]
        .iter()
        .map(|t| text.find(t).unwrap_or_else(|| panic!("{t}: {text}")))
        .collect();
    assert!(order.is_sorted(), "{text}");
    assert!(text.contains("messages: 4"), "{text}");
}

#[test]
fn claude_project_files_named_alike_but_encoded_differently_are_both_kept() {
    let (dir, drive) = new_drive();
    // macOS often uploads names decomposed (e + combining accent); disks treat both as one name.
    let docs = [("R\u{e9}sum\u{e9}.md", "VERSION ONE"), ("Re\u{301}sume\u{301}.md", "VERSION TWO")];
    let export = zip(
        dir.path(),
        "claude.zip",
        &[
            ("users.json", CLAUDE_USERS.as_bytes()),
            ("projects.json", &json_bytes(&json!([claude_project_with("Jobs", &docs)]))),
        ],
    );
    let first = connectors::import(&drive, "claude", &export, "personal", None).unwrap();
    assert_eq!(first.added, 3, "{first:?}");
    let filed = files_under(&drive, "/personal/claude/alex@savant.ai/projects/Jobs");
    assert_eq!(filed.len(), 3, "{filed:#?}");
    let texts: Vec<String> = filed.iter().map(|f| read(&drive, f)).collect();
    for version in ["VERSION ONE", "VERSION TWO"] {
        assert_eq!(texts.iter().filter(|t| t.contains(version)).count(), 1, "{version}: {filed:#?}");
    }
    let again = connectors::import(&drive, "claude", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn blank_lines_in_code_in_old_claude_text_are_kept() {
    let (dir, drive) = new_drive();
    let code = "```python\ndef a():\n    pass\n\n\ndef b():\n    pass\n```";
    let reply = format!("Here:\n\n\n\n{code}\n\n\n\nDone.");
    let convo = json!([{ "uuid": "c1", "name": "Code", "created_at": "2024-01-01T00:00:00Z",
        "chat_messages": [
            { "uuid": "a", "sender": "human", "created_at": "2024-01-01T00:00:00Z", "text": "Write two functions" },
            { "uuid": "b", "sender": "assistant", "created_at": "2024-01-01T00:00:01Z", "text": reply }
        ] }]);
    let export = dir.path().join("conversations.json");
    fs::write(&export, json_bytes(&convo)).unwrap();
    connectors::import(&drive, "claude", &export, "personal", Some("a")).unwrap();
    let text = read(&drive, &format!("/personal/claude/a/{} Code.md", day_of("2024-01-01T00:00:00Z")));
    // Blank lines around the code are still collapsed.
    assert!(text.contains(&format!("Here:\n\n{code}\n\nDone.")), "{text}");
}

#[test]
fn claude_projects_and_memory_are_left_alone_when_only_their_local_times_would_differ() {
    let (dir, drive) = new_drive();
    let folder = dir.path().join("Claude export");
    claude_download(&folder, true);
    connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    // The same files as another time zone shows them: the times are written in local time.
    let base = "/personal/claude/alex@savant.ai";
    let elsewhere = |path: &str, field: &str| {
        let os = drive.os_path(&p(&format!("{base}/{path}")));
        let text = fs::read_to_string(&os).unwrap();
        let line = text.lines().find(|l| l.starts_with(&format!("{field}: "))).unwrap().to_owned();
        let tokyo = text.replace(&line, &format!("{field}: \"2026-08-01T19:00:00+09:00\""));
        fs::write(&os, &tokyo).unwrap();
        tokyo
    };
    let about = elsewhere("projects/Savant launch/About this project.md", "created");
    let file = elsewhere("projects/Savant launch/press-release.md", "added");
    let memory = elsewhere("memories/people/sarah.md", "updated");

    let again = connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    assert_eq!((again.added, again.updated, again.unchanged), (0, 0, 7), "{again:?}");
    assert_eq!(read(&drive, &format!("{base}/projects/Savant launch/About this project.md")), about);
    assert_eq!(read(&drive, &format!("{base}/projects/Savant launch/press-release.md")), file);
    assert_eq!(read(&drive, &format!("{base}/memories/people/sarah.md")), memory);

    // A file that's gone is written again.
    fs::remove_file(drive.os_path(&p(&format!("{base}/projects/Savant launch/press-release.md")))).unwrap();
    let report = connectors::import(&drive, "claude", &folder, "personal", None).unwrap();
    assert_eq!(report.added, 1, "{report:?}");
    assert!(read(&drive, &format!("{base}/projects/Savant launch/press-release.md")).contains("Savant launches"));
}
