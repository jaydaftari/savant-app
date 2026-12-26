//! A Telegram message as Markdown, written the way the export importer writes the same message
//! (`savant_core::ingest::telegram`), so a chat reads the same whichever way it came in.

use std::collections::HashMap;

use savant_core::ingest::doc::{link, one_line};

/// A message as Telegram sent it, before it's written as Markdown.
#[derive(Debug, Clone, Default)]
pub(crate) struct Incoming {
    pub id: i32,
    /// Unix seconds.
    pub at: i64,
    /// Who sent it, by name; `None` when Telegram didn't say (a deleted account).
    pub sender: Option<String>,
    pub text: String,
    pub entities: Vec<Entity>,
    /// Forwarded from someone else: `Some(name)`, or `Some("")` when the name is hidden.
    pub forwarded_from: Option<String>,
    pub reply_to: Option<i32>,
    pub media: Option<Media>,
    pub action: Option<Action>,
}

/// A styled stretch of a message's text. Offsets and lengths count UTF-16 units, as Telegram's do.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Entity {
    pub style: Style,
    pub offset: usize,
    pub length: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Style {
    Bold,
    Italic,
    Strike,
    Code,
    Pre(String),
    Link(String),
    Quote,
}

/// A photo, file or other thing attached to a message.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Media {
    Photo,
    Video { name: Option<String>, seconds: Option<u32> },
    VideoMessage { seconds: Option<u32> },
    Voice { seconds: Option<u32> },
    Audio { performer: Option<String>, title: Option<String>, seconds: Option<u32> },
    Gif,
    Sticker { emoji: String },
    File { name: Option<String> },
    Contact { first: String, last: String, phone: String },
    Poll { question: String, answers: Vec<String> },
    Place { title: Option<String>, latitude: f64, longitude: f64 },
}

/// What one of Telegram's own notices says happened.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    CreatedGroup(String),
    CreatedChannel(String),
    Renamed(String),
    ChangedPhoto,
    RemovedPhoto,
    Added(usize),
    Joined,
    Removed,
    Left,
    JoinedByLink,
    Upgraded,
    Pinned,
    ClearedHistory,
    JoinedTelegram,
    Screenshot,
    Call { seconds: Option<u32>, missed: bool },
    Other(String),
}

/// A message as the chat document shows it: who sent it (empty for a notice), its Markdown, and
/// whether it's partial (it has a photo or file that wasn't downloaded). `said` holds the start of
/// messages earlier in the same chat, for the replies that quote them.
pub(crate) fn render(m: &Incoming, said: &HashMap<i32, String>) -> (String, String, bool) {
    let who = m.sender.as_deref().map(one_line).filter(|n| !n.is_empty()).unwrap_or_else(|| "Deleted Account".into());
    if let Some(action) = &m.action {
        return (String::new(), notice(&who, action), false);
    }
    let mut parts = Vec::new();
    match m.forwarded_from.as_deref().map(one_line) {
        Some(from) if !from.is_empty() => parts.push(format!("(forwarded from {from})")),
        Some(_) => parts.push("(forwarded)".to_owned()),
        None => {}
    }
    if let Some(reply) = m.reply_to {
        parts.push(match said.get(&reply) {
            Some(quote) => format!("(replying to {quote})"),
            None => "(replying to an earlier message)".to_owned(),
        });
    }
    let text = markdown(&m.text, &m.entities);
    if !text.trim().is_empty() {
        parts.push(text.trim().to_owned());
    }
    let mut partial = false;
    if let Some(media) = &m.media {
        let (shown, downloadable) = media_text(media);
        parts.push(shown);
        partial = downloadable;
    }
    (who, parts.join(" "), partial)
}

/// What a reply to this message quotes: "Sarah: “Did you see the…”".
pub(crate) fn quote(who: &str, text: &str) -> String {
    let line = one_line(text);
    let short = if line.chars().count() <= 60 {
        line
    } else {
        format!("{}…", line.chars().take(60).collect::<String>().trim_end())
    };
    if who.is_empty() { format!("“{short}”") } else { format!("{who}: “{short}”") }
}

/// Telegram's text with its styled stretches as Markdown, like the export's styled pieces. Where
/// styles overlap, the first one wins (the export has one style per piece too).
pub(crate) fn markdown(text: &str, entities: &[Entity]) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut sorted: Vec<&Entity> = entities.iter().filter(|e| e.length > 0).collect();
    sorted.sort_by_key(|e| (e.offset, std::cmp::Reverse(e.length)));
    let mut out = String::new();
    let mut at = 0;
    for e in sorted {
        let start = e.offset.min(units.len());
        let end = (e.offset + e.length).min(units.len());
        if start < at || start >= end {
            continue;
        }
        out.push_str(&String::from_utf16_lossy(&units[at..start]));
        out.push_str(&styled(&String::from_utf16_lossy(&units[start..end]), &e.style));
        at = end;
    }
    out.push_str(&String::from_utf16_lossy(&units[at..]));
    out
}

/// One styled stretch, written like the export importer's: marks touch the words, spaces stay
/// outside them.
fn styled(text: &str, style: &Style) -> String {
    let core = text.trim();
    if core.is_empty() {
        return text.to_owned();
    }
    let lead = &text[..text.len() - text.trim_start().len()];
    let trail = &text[text.trim_end().len()..];
    let marked = match style {
        Style::Bold => format!("**{core}**"),
        Style::Italic => format!("_{core}_"),
        Style::Strike => format!("~~{core}~~"),
        Style::Code => format!("`{core}`"),
        Style::Link(url) => link(core, url),
        Style::Pre(language) => return format!("\n```{language}\n{}\n```\n", text.trim_end()),
        Style::Quote => {
            let quoted: Vec<String> = core.lines().map(|l| format!("> {l}")).collect();
            return format!("\n{}\n", quoted.join("\n"));
        }
    };
    format!("{lead}{marked}{trail}")
}

/// How a photo or file shows in the chat, and whether it's one that could be downloaded (so the
/// message is partial without it). Polls, places and contacts are all there is to them.
fn media_text(media: &Media) -> (String, bool) {
    let length = |seconds: &Option<u32>| seconds.map(|s| format!(" ({}:{:02})", s / 60, s % 60)).unwrap_or_default();
    let what = match media {
        Media::Photo => "photo".to_owned(),
        Media::Video { name, seconds } => format!("{}{}", name.as_deref().unwrap_or("video"), length(seconds)),
        Media::VideoMessage { seconds } => format!("video message{}", length(seconds)),
        Media::Voice { seconds } => format!("voice message{}", length(seconds)),
        Media::Audio { performer, title, seconds } => {
            let named: Vec<&str> = [performer.as_deref(), title.as_deref()].into_iter().flatten().collect();
            let named = if named.is_empty() { "audio".to_owned() } else { named.join(" — ") };
            format!("{named}{}", length(seconds))
        }
        Media::Gif => "GIF".to_owned(),
        Media::Sticker { emoji } => format!("sticker {emoji}").trim().to_owned(),
        Media::File { name } => name.as_deref().unwrap_or("file").to_owned(),
        Media::Contact { first, last, phone } => {
            let parts: Vec<&str> = [first, last, phone].iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
            return (format!("Contact: {}", parts.join(" ")), false);
        }
        Media::Poll { question, answers } => {
            return (format!("Poll: {} — {}", one_line(question), answers.join(", ")), false);
        }
        Media::Place { title, latitude, longitude } => {
            let title = title.as_deref().map(|t| format!("{} ", one_line(t))).unwrap_or_default();
            return (format!("Location: {title}{latitude}, {longitude}"), false);
        }
    };
    (format!("[{}]", one_line(&what)), true)
}

/// A notice as a sentence: "Sarah created the group “Founders”".
fn notice(actor: &str, action: &Action) -> String {
    let what = match action {
        Action::CreatedGroup(title) => format!("created the group “{}”", one_line(title)),
        Action::CreatedChannel(title) => format!("created the channel “{}”", one_line(title)),
        Action::Renamed(title) => format!("renamed the group to “{}”", one_line(title)),
        Action::ChangedPhoto => "changed the group photo".to_owned(),
        Action::RemovedPhoto => "removed the group photo".to_owned(),
        Action::Added(1) => "added someone".to_owned(),
        Action::Added(n) => format!("added {n} people"),
        Action::Joined => "joined the group".to_owned(),
        Action::Removed => "removed someone".to_owned(),
        Action::Left => "left the group".to_owned(),
        Action::JoinedByLink => "joined by invite link".to_owned(),
        Action::Upgraded => "upgraded the group".to_owned(),
        Action::Pinned => "pinned a message".to_owned(),
        Action::ClearedHistory => "cleared the history".to_owned(),
        Action::JoinedTelegram => "joined Telegram".to_owned(),
        Action::Screenshot => "took a screenshot".to_owned(),
        Action::Call { missed: true, .. } => "called (missed)".to_owned(),
        Action::Call { seconds: Some(s), .. } => format!("called ({}:{:02})", s / 60, s % 60),
        Action::Call { .. } => "called".to_owned(),
        Action::Other(name) => name.clone(),
    };
    format!("{actor} {what}")
}
