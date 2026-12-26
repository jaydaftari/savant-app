#![allow(clippy::unwrap_used)]

//! Telegram live sync against a fake Telegram: first sync, later runs that ask only for what's new,
//! a first sync that stops and carries on, Telegram asking Savant to slow down, and live chats
//! joining an export's. Nothing here talks to Telegram.

use std::collections::HashMap;
use std::sync::Mutex;

use savant_core::{Drive, VPath};

use super::text::{Action, Entity, Incoming, Media, Style, markdown};
use super::{Chat, Kind, Run, Source, sync};
use crate::{Error, Result};

/// 12 May 2026, midday UTC: the same year wherever the tests run.
const MAY_12: i64 = 1_778_587_200;

struct Fake {
    chats: Vec<Chat>,
    /// Each chat's messages, oldest first.
    messages: HashMap<i64, Vec<Incoming>>,
    calls: Mutex<Vec<String>>,
    /// `older` asks that succeed before Telegram asks Savant to slow down.
    slow_down_after: Mutex<Option<usize>>,
}

impl Fake {
    fn new() -> Self {
        Self {
            chats: Vec::new(),
            messages: HashMap::new(),
            calls: Mutex::new(Vec::new()),
            slow_down_after: Mutex::new(None),
        }
    }

    fn chat(&mut self, id: i64, name: &str, kind: Kind, messages: Vec<Incoming>) {
        let top = messages.iter().map(|m| m.id).max();
        self.chats.push(Chat { id, name: name.into(), kind, top, handle: self.chats.len() });
        self.messages.insert(id, messages);
    }

    /// A new message arrives in a chat.
    fn arrive(&mut self, id: i64, message: Incoming) {
        let chat = self.chats.iter_mut().find(|c| c.id == id).unwrap();
        chat.top = Some(message.id);
        self.messages.get_mut(&id).unwrap().push(message);
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

impl Source for Fake {
    async fn chats(&self) -> Result<Vec<Chat>> {
        self.calls.lock().unwrap().push("chats".into());
        Ok(self.chats.clone())
    }

    async fn newer(&self, chat: &Chat, after: i32, limit: usize) -> Result<Vec<Incoming>> {
        self.calls.lock().unwrap().push(format!("newer {} after {after}", chat.name));
        Ok(self.messages[&chat.id].iter().filter(|m| m.id > after).take(limit).cloned().collect())
    }

    async fn older(&self, chat: &Chat, before: i32, limit: usize) -> Result<Vec<Incoming>> {
        self.calls.lock().unwrap().push(format!("older {} before {before}", chat.name));
        if let Some(left) = self.slow_down_after.lock().unwrap().as_mut() {
            if *left == 0 {
                return Err(Error::SlowDown("Telegram", 600));
            }
            *left -= 1;
        }
        Ok(self.messages[&chat.id].iter().rev().filter(|m| before == 0 || m.id < before).take(limit).cloned().collect())
    }
}

fn said(id: i32, minute: i64, sender: &str, text: &str) -> Incoming {
    Incoming { id, at: MAY_12 + minute * 60, sender: Some(sender.into()), text: text.into(), ..Incoming::default() }
}

fn drive() -> (tempfile::TempDir, Drive) {
    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::init(&dir.path().join("Savant")).unwrap();
    (dir, drive)
}

fn read(drive: &Drive, path: &str) -> String {
    std::fs::read_to_string(drive.os_path(&VPath::parse(path).unwrap())).unwrap()
}

fn exists(drive: &Drive, path: &str) -> bool {
    drive.os_path(&VPath::parse(path).unwrap()).exists()
}

fn services(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

type Outcomes = Vec<(String, Result<savant_core::ingest::Report>)>;

async fn outcomes(fake: &Fake, drive: &Drive, services: &[String], max_messages: Option<usize>) -> Outcomes {
    let run = Run { drive, vault: "personal", account: "alexm", services, since: None, max_messages };
    sync(fake, &run, &|_| {}).await.unwrap()
}

/// A run in which every service went through.
async fn run(
    fake: &Fake,
    drive: &Drive,
    services: &[String],
    max_messages: Option<usize>,
) -> Vec<(String, savant_core::ingest::Report)> {
    outcomes(fake, drive, services, max_messages).await.into_iter().map(|(s, r)| (s, r.unwrap())).collect()
}

#[tokio::test]
async fn chats_and_groups_are_filed_like_an_export_and_later_runs_only_ask_for_whats_new() {
    let (_dir, drive) = drive();
    let mut fake = Fake::new();
    let mut deck = said(2, 1, "Sarah Chen", "Can you send the deck?");
    deck.entities = vec![Entity { style: Style::Bold, offset: 13, length: 8 }];
    let mut reply = said(3, 2, "Alex Morgan", "Here it is");
    reply.reply_to = Some(2);
    reply.media = Some(Media::File { name: Some("deck.pdf".into()) });
    fake.chat(2002, "Sarah Chen", Kind::Personal, vec![said(1, 0, "Sarah Chen", "Morning!"), deck, reply]);
    let created = Incoming {
        id: 10,
        at: MAY_12,
        sender: Some("Sarah Chen".into()),
        action: Some(Action::CreatedGroup("Founders".into())),
        ..Incoming::default()
    };
    let mut poll = said(11, 1, "Bob", "");
    poll.media = Some(Media::Poll { question: "Lunch?".into(), answers: vec!["Pizza".into(), "Sushi".into()] });
    fake.chat(3003, "Founders", Kind::PrivateSupergroup, vec![created, poll]);
    fake.chat(4004, "Big News", Kind::PublicChannel, vec![said(1, 0, "Big News", "Breaking")]);

    let reports = run(&fake, &drive, &services(&["chats", "groups"]), None).await;
    assert_eq!(reports.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["chats", "groups"]);
    assert!(reports.iter().all(|(_, r)| r.warnings.is_empty() && r.added == 1), "{reports:?}");

    let base = "/personal/telegram/alexm";
    let sarah = read(&drive, &format!("{base}/Sarah Chen/2026.md"));
    assert!(sarah.contains("kind: \"personal chat\""), "{sarah}");
    assert!(sarah.contains("**Sarah Chen**: Can you send **the deck**?"), "{sarah}");
    assert!(
        sarah.contains("**Alex Morgan**: (replying to Sarah Chen: “Can you send **the deck**?”) Here it is [deck.pdf]"),
        "{sarah}"
    );
    let founders = read(&drive, &format!("{base}/Founders/2026.md"));
    assert!(founders.contains("kind: \"private supergroup\""), "{founders}");
    assert!(founders.contains("· _Sarah Chen created the group “Founders”_"), "{founders}");
    assert!(founders.contains("**Bob**: Poll: Lunch? — Pizza, Sushi"), "{founders}");
    assert!(!exists(&drive, &format!("{base}/Big News")), "channels only come in when asked for");
    assert_eq!(
        fake.calls(),
        ["chats", "older Sarah Chen before 0", "older Founders before 0"],
        "a short history takes one ask"
    );

    // Nothing new: nothing is asked but the chat list.
    let again = run(&fake, &drive, &services(&["chats", "groups"]), None).await;
    assert!(again.iter().all(|(_, r)| r.added + r.updated == 0), "{again:?}");
    assert_eq!(fake.calls(), ["chats"]);

    // A new message in one chat: only that chat is asked, for what came after the newest filed.
    fake.arrive(2002, said(4, 30, "Sarah Chen", "Got it, thanks"));
    let later = run(&fake, &drive, &services(&["chats", "groups"]), None).await;
    assert_eq!(later[0].1.updated, 1, "{later:?}");
    assert_eq!(fake.calls(), ["chats", "newer Sarah Chen after 3"]);
    let sarah = read(&drive, &format!("{base}/Sarah Chen/2026.md"));
    assert!(sarah.contains("Morning!") && sarah.contains("**Sarah Chen**: Got it, thanks"), "{sarah}");
    assert_eq!(sarah.matches("Got it, thanks").count(), 1);

    // Channels when asked for.
    run(&fake, &drive, &services(&["channels"]), None).await;
    assert!(read(&drive, &format!("{base}/Big News/2026.md")).contains("kind: \"public channel\""));
}

#[tokio::test]
async fn a_long_first_sync_can_stop_part_way_and_carries_on_where_it_left_off() {
    let (_dir, drive) = drive();
    let mut fake = Fake::new();
    let history: Vec<Incoming> =
        (1..=250).map(|n| said(n, i64::from(n), "Sarah Chen", &format!("message {n}"))).collect();
    fake.chat(2002, "Sarah Chen", Kind::Personal, history);

    // Trying it out: only the newest 100 messages.
    run(&fake, &drive, &services(&["chats"]), Some(100)).await;
    assert_eq!(fake.calls(), ["chats", "older Sarah Chen before 0"]);
    let doc = read(&drive, "/personal/telegram/alexm/Sarah Chen/2026.md");
    assert!(doc.contains("message 250") && doc.contains("message 151") && !doc.contains("message 150\n"), "{doc}");

    // Telegram asks Savant to slow down part-way: what came in stays, and the run says why it stopped.
    *fake.slow_down_after.lock().unwrap() = Some(1);
    fake.chat(3003, "Founders", Kind::PrivateGroup, vec![said(1, 0, "Bob", "Kickoff at 10?")]);
    let stopped = outcomes(&fake, &drive, &services(&["chats", "groups"]), None).await;
    assert_eq!(fake.calls(), ["chats", "older Sarah Chen before 151", "older Sarah Chen before 51"]);
    let said_why = |service: usize| match &stopped[service].1 {
        Err(e) => e.to_string(),
        Ok(report) => format!("{report:?}"),
    };
    assert_eq!(said_why(0), "Telegram asked Savant to slow down for 10 minutes — the rest comes in on the next sync");
    assert!(said_why(1).contains("slow down"), "Founders wasn't reached either: {}", said_why(1));
    assert!(read(&drive, "/personal/telegram/alexm/Sarah Chen/2026.md").contains("message 51\n"));

    // Next time it carries on from there, and then the whole history is in.
    *fake.slow_down_after.lock().unwrap() = None;
    let done = run(&fake, &drive, &services(&["chats", "groups"]), None).await;
    assert!(done.iter().all(|(_, r)| r.warnings.is_empty()), "{done:?}");
    assert_eq!(fake.calls(), ["chats", "older Sarah Chen before 51", "older Founders before 0"]);
    let doc = read(&drive, "/personal/telegram/alexm/Sarah Chen/2026.md");
    assert!(doc.contains("**Sarah Chen**: message 1\n") && doc.contains("messages: 250"), "{doc}");
    run(&fake, &drive, &services(&["chats", "groups"]), None).await;
    assert_eq!(fake.calls(), ["chats"], "finished: nothing more to ask");
}

#[tokio::test]
async fn trying_it_out_reads_the_newest_messages_of_every_chat() {
    let (_dir, drive) = drive();
    let mut fake = Fake::new();
    for (id, name) in [(2002, "Sarah Chen"), (5005, "Bob")] {
        let history = (1..=150).map(|n| said(n, i64::from(n), name, &format!("{name} {n}"))).collect();
        fake.chat(id, name, Kind::Personal, history);
    }
    run(&fake, &drive, &services(&["chats"]), Some(100)).await;
    assert_eq!(fake.calls(), ["chats", "older Sarah Chen before 0", "older Bob before 0"]);
    for name in ["Sarah Chen", "Bob"] {
        let doc = read(&drive, &format!("/personal/telegram/alexm/{name}/2026.md"));
        assert!(doc.contains("messages: 100") && doc.contains(&format!("{name} 150\n")), "{doc}");
    }
}

#[tokio::test]
async fn only_messages_from_the_since_day_come_in() {
    let (_dir, drive) = drive();
    let mut fake = Fake::new();
    let old = Incoming {
        id: 1,
        at: MAY_12 - 400 * 86_400,
        sender: Some("Sarah Chen".into()),
        text: "Last year".into(),
        ..Incoming::default()
    };
    fake.chat(2002, "Sarah Chen", Kind::Personal, vec![old, said(2, 0, "Sarah Chen", "This year")]);
    let services = services(&["chats"]);
    let since = chrono::NaiveDate::from_ymd_opt(2026, 1, 1);
    let run =
        Run { drive: &drive, vault: "personal", account: "alexm", services: &services, since, max_messages: None };
    sync(&fake, &run, &|_| {}).await.unwrap();
    let doc = read(&drive, "/personal/telegram/alexm/Sarah Chen/2026.md");
    assert!(doc.contains("This year"), "{doc}");
    assert!(!exists(&drive, "/personal/telegram/alexm/Sarah Chen/2025.md"));
}

#[tokio::test]
async fn live_chats_join_the_chat_an_export_brought_in() {
    let (dir, drive) = drive();
    let export = r#"{ "personal_information": { "first_name": "Alex", "username": "@alexm" },
      "chats": { "list": [ { "name": "Sarah Chen", "type": "personal_chat", "id": 2002, "messages": [
        { "id": 1, "type": "message", "date_unixtime": "1778587200", "from": "Sarah Chen", "text": "Morning!" },
        { "id": 2, "type": "message", "date_unixtime": "1778587260", "from": "Sarah Chen",
          "photo": "chats/chat_001/photos/p.jpg", "text": "" } ] } ] } }"#;
    let folder = dir.path().join("DataExport");
    std::fs::create_dir_all(folder.join("chats/chat_001/photos")).unwrap();
    std::fs::write(folder.join("result.json"), export).unwrap();
    std::fs::write(folder.join("chats/chat_001/photos/p.jpg"), b"\xff\xd8\xff a photo").unwrap();
    savant_core::connectors::import(&drive, "telegram", &folder, "personal", None).unwrap();

    // Live, the photo isn't downloaded: the export's message with its photo stays as it was.
    let mut fake = Fake::new();
    let mut photo = said(2, 1, "Sarah Chen", "");
    photo.media = Some(Media::Photo);
    fake.chat(
        2002,
        "Sarah C.",
        Kind::Personal,
        vec![said(1, 0, "Sarah Chen", "Morning!"), photo, said(3, 2, "Sarah Chen", "Lunch?")],
    );
    run(&fake, &drive, &services(&["chats"]), None).await;

    let base = "/personal/telegram/alexm";
    let folders: Vec<String> = std::fs::read_dir(drive.os_path(&VPath::parse(base).unwrap()))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(folders, ["Sarah Chen"], "the chat keeps the export's folder");
    let doc = read(&drive, &format!("{base}/Sarah Chen/2026.md"));
    assert_eq!(doc.matches("Morning!").count(), 1, "{doc}");
    assert!(doc.contains("**Sarah Chen**: [photo](media/p.jpg)"), "{doc}");
    assert!(!doc.contains("[photo]\n"), "{doc}");
    assert!(doc.contains("**Sarah Chen**: Lunch?"), "{doc}");
}

#[test]
fn styled_text_becomes_markdown_counting_like_telegram() {
    // "👋 " is three UTF-16 units: offsets after it still land on the right words.
    let text = "👋 See the deck here, now";
    let entities = vec![
        Entity { style: Style::Bold, offset: 7, length: 9 },
        Entity { style: Style::Italic, offset: 7, length: 4 },
        Entity { style: Style::Link("https://example.com/deck".into()), offset: 16, length: 4 },
    ];
    assert_eq!(markdown(text, &entities), "👋 See **the deck** [here](https://example.com/deck), now");
    let code = vec![Entity { style: Style::Pre("rust".into()), offset: 4, length: 9 }];
    assert_eq!(markdown("Try let x = 1", &code), "Try \n```rust\nlet x = 1\n```\n");
    let past_the_end = vec![Entity { style: Style::Code, offset: 3, length: 40 }];
    assert_eq!(markdown("ok then", &past_the_end), "ok `then`");
}

#[test]
fn photos_files_and_notices_read_like_the_export() {
    use super::text::render;
    let none = HashMap::new();
    let with = |media: Media| Incoming { media: Some(media), sender: Some("Sarah".into()), ..Incoming::default() };
    let shown = |m: &Incoming| {
        let (_, text, partial) = render(m, &none);
        (text, partial)
    };
    assert_eq!(shown(&with(Media::Voice { seconds: Some(75) })), ("[voice message (1:15)]".into(), true));
    assert_eq!(
        shown(&with(Media::Audio {
            performer: Some("Daft Punk".into()),
            title: Some("One More Time".into()),
            seconds: None
        })),
        ("[Daft Punk — One More Time]".into(), true)
    );
    assert_eq!(shown(&with(Media::Sticker { emoji: "😀".into() })), ("[sticker 😀]".into(), true));
    assert_eq!(
        shown(&with(Media::Place { title: None, latitude: 37.5, longitude: -122.25 })),
        ("Location: 37.5, -122.25".into(), false)
    );
    let mut forwarded = Incoming { sender: None, text: "Bring the deck".into(), ..Incoming::default() };
    forwarded.forwarded_from = Some(String::new());
    assert_eq!(render(&forwarded, &none), ("Deleted Account".into(), "(forwarded) Bring the deck".into(), false));
    let call = Incoming {
        sender: Some("Bob".into()),
        action: Some(Action::Call { seconds: Some(185), missed: false }),
        ..Incoming::default()
    };
    assert_eq!(render(&call, &none), (String::new(), "Bob called (3:05)".into(), false));
}
