//! What LinkedIn's own site gets from LinkedIn ("Voyager", its internal API), as the Savant app's
//! LinkedIn window passes it on: who's signed in, the conversation list, and a conversation's
//! messages. LinkedIn changes these answers without notice, so every field is optional here and
//! anything unexpected is skipped rather than failing the sync.

use chrono::{TimeZone, Utc};
use serde_json::Value;

use super::LiveMessage;
use crate::ingest::doc::one_line;

/// Who's signed in.
#[derive(Debug, Clone, PartialEq)]
pub struct Me {
    pub name: String,
    /// The profile's address name (linkedin.com/in/<public_id>).
    pub public_id: Option<String>,
    /// `urn:li:fsd_profile:…`: the mailbox conversations are listed from.
    pub urn: String,
}

/// A conversation in the list.
#[derive(Debug, Clone, PartialEq)]
pub struct Conversation {
    /// What its messages are asked for by (`urn:li:msg_conversation:…`).
    pub urn: String,
    /// The thread's id, as LinkedIn's export names it ("2-YjE2…").
    pub thread: String,
    pub title: String,
    /// When anything last happened in it, in milliseconds.
    pub last_activity: i64,
    /// Everyone in it, by name (you included).
    pub people: Vec<String>,
}

/// `/voyager/api/me`: your mini profile, among the `included` entities (or at the top).
pub fn me(json: &Value) -> Option<Me> {
    let mut candidates: Vec<&Value> = json.get("included").and_then(Value::as_array).into_iter().flatten().collect();
    candidates.push(json.get("data").unwrap_or(json));
    let profile = candidates.into_iter().find(|v| {
        v.get("$type").and_then(Value::as_str).is_some_and(|t| t.contains("MiniProfile"))
            || v.get("firstName").is_some()
    })?;
    let name = full_name(profile)?;
    let public_id = text(profile.get("publicIdentifier")).filter(|p| !p.is_empty());
    let urn = text(profile.get("entityUrn")).unwrap_or_default();
    let id = urn.rsplit(':').next().unwrap_or_default();
    if id.is_empty() {
        return None;
    }
    Some(Me { name, public_id, urn: format!("urn:li:fsd_profile:{id}") })
}

/// A page of the conversation list (whatever LinkedIn calls the query: the first object under
/// `data` with `elements`).
pub fn conversations(json: &Value) -> Vec<Conversation> {
    elements(json)
        .iter()
        .filter_map(|c| {
            let urn = text(c.get("entityUrn"))?;
            let people: Vec<String> = c
                .get("conversationParticipants")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|p| p.pointer("/participantType/member").and_then(full_name))
                .collect();
            Some(Conversation {
                thread: thread_id(&urn, text(c.get("backendUrn")).as_deref()),
                title: c.get("title").and_then(|t| text(Some(t))).map(|t| one_line(&t)).unwrap_or_default(),
                last_activity: c.get("lastActivityAt").and_then(Value::as_i64).unwrap_or_default(),
                people,
                urn,
            })
        })
        .collect()
}

/// A conversation's messages, as they came (LinkedIn gives the newest ones).
pub fn messages(json: &Value) -> Vec<LiveMessage> {
    elements(json)
        .iter()
        .filter_map(|m| {
            let at = Utc.timestamp_millis_opt(m.get("deliveredAt").and_then(Value::as_i64)?).single()?;
            let sender = m.get("sender")?;
            let from = sender
                .pointer("/participantType/member")
                .or_else(|| sender.get("memberProfile"))
                .and_then(full_name)
                .unwrap_or_else(|| "LinkedIn Member".to_owned());
            let mut text = m.get("body").and_then(|b| text(Some(b))).unwrap_or_default().trim().to_owned();
            let attachments: Vec<String> =
                m.get("renderContent").and_then(Value::as_array).into_iter().flatten().filter_map(attachment).collect();
            for a in attachments {
                text = if text.is_empty() { a } else { format!("{text} {a}") };
            }
            (!text.is_empty()).then_some(LiveMessage { at, from, text })
        })
        .collect()
}

/// The thread id in a conversation's urn: `urn:li:messagingThread:2-abc==`, or the last part of
/// `urn:li:msg_conversation:(urn:li:fsd_profile:…,2-abc==)`; else the urn itself.
fn thread_id(urn: &str, backend: Option<&str>) -> String {
    if let Some(id) = backend.and_then(|b| b.split_once("messagingThread:")).map(|(_, id)| id.trim())
        && !id.is_empty()
    {
        return id.to_owned();
    }
    if let Some(inner) = urn.strip_suffix(')').and_then(|u| u.rsplit_once(',')).map(|(_, id)| id.trim())
        && !inner.is_empty()
    {
        return inner.to_owned();
    }
    urn.to_owned()
}

/// "[photo]", "[file: deck.pdf]"… for what a message carries besides its text.
fn attachment(content: &Value) -> Option<String> {
    if let Some(file) = content.get("file") {
        return Some(match text(file.get("name")) {
            Some(name) if !name.is_empty() => format!("[file: {}]", one_line(&name)),
            _ => "[file]".to_owned(),
        });
    }
    if content.get("vectorImage").is_some() {
        return Some("[photo]".to_owned());
    }
    if content.get("video").is_some() {
        return Some("[video]".to_owned());
    }
    if content.get("audio").is_some() {
        return Some("[voice message]".to_owned());
    }
    None
}

/// The `elements` of the first object under `data` that has them.
fn elements(json: &Value) -> Vec<Value> {
    let data = json.get("data").unwrap_or(json);
    let found = data.get("elements").or_else(|| data.as_object()?.values().find_map(|v| v.get("elements")));
    found.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// "First Last" from `firstName` and `lastName`.
fn full_name(v: &Value) -> Option<String> {
    let name = one_line(&format!(
        "{} {}",
        text(v.get("firstName")).unwrap_or_default(),
        text(v.get("lastName")).unwrap_or_default()
    ));
    (!name.is_empty()).then_some(name)
}

/// A string, or the `text` of a text object (`{"text": "…"}`), as LinkedIn writes either.
fn text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("text").and_then(Value::as_str).map(str::to_owned),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn who_is_signed_in_comes_from_the_mini_profile() {
        let answer = json!({ "data": { "plainId": 252701747 }, "included": [
            { "$type": "com.linkedin.voyager.identity.shared.MiniProfile", "entityUrn": "urn:li:fs_miniProfile:ACoAAB123",
              "publicIdentifier": "alexmorgan", "firstName": "Alex", "lastName": "Morgan" } ] });
        assert_eq!(
            me(&answer),
            Some(Me {
                name: "Alex Morgan".into(),
                public_id: Some("alexmorgan".into()),
                urn: "urn:li:fsd_profile:ACoAAB123".into()
            })
        );
        assert_eq!(me(&json!({ "included": [] })), None);
    }

    #[test]
    fn conversations_read_their_thread_people_and_activity() {
        let page = json!({ "data": { "messengerConversationsBySyncToken": { "elements": [
            { "entityUrn": "urn:li:msg_conversation:(urn:li:fsd_profile:ACoAAB123,2-abc==)", "lastActivityAt": 1778602440000_i64,
              "title": null,
              "conversationParticipants": [
                { "participantType": { "member": { "firstName": { "text": "Sarah" }, "lastName": { "text": "Chen" } } } },
                { "participantType": { "member": { "firstName": "Alex", "lastName": "Morgan" } } },
                { "participantType": { "organization": { "name": "Acme" } } } ] },
            { "entityUrn": "urn:li:msg_conversation:CONV2", "backendUrn": "urn:li:messagingThread:2-def==",
              "title": { "text": "Founders dinner" }, "lastActivityAt": 1778000000000_i64, "conversationParticipants": [] },
            { "title": "no urn, skipped" } ] } } });
        let got = conversations(&page);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].thread, "2-abc==");
        assert_eq!(got[0].people, ["Sarah Chen", "Alex Morgan"]);
        assert_eq!((got[0].title.as_str(), got[0].last_activity), ("", 1_778_602_440_000));
        assert_eq!((got[1].thread.as_str(), got[1].title.as_str()), ("2-def==", "Founders dinner"));
    }

    #[test]
    fn messages_read_their_sender_text_and_attachments() {
        let page = json!({ "data": { "messengerMessagesByConversation": { "elements": [
            { "entityUrn": "urn:li:msg_message:M1", "deliveredAt": 1778602440000_i64, "body": { "text": "Thursday works." },
              "sender": { "participantType": { "member": { "firstName": { "text": "Sarah" }, "lastName": { "text": "Chen" } } } } },
            { "deliveredAt": 1778602500000_i64, "body": { "text": "" },
              "sender": { "memberProfile": { "firstName": "Alex", "lastName": "Morgan" } },
              "renderContent": [ { "file": { "name": "deck.pdf" } } ] },
            { "deliveredAt": 1778602560000_i64, "body": { "text": "  " }, "sender": {} } ] } } });
        let got = messages(&page);
        assert_eq!(got.len(), 2, "a message with nothing in it is skipped");
        assert_eq!((got[0].from.as_str(), got[0].text.as_str()), ("Sarah Chen", "Thursday works."));
        assert_eq!(got[0].at.timestamp(), 1_778_602_440);
        assert_eq!((got[1].from.as_str(), got[1].text.as_str()), ("Alex Morgan", "[file: deck.pdf]"));
    }
}
