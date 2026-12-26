//! Google Contacts sync: one document per person —
//!
//! ```text
//! /personal/contacts/alex@gmail.com/Sarah Chen.md
//! ```
//!
//! with their emails, phones, work, birthday, links and notes (emails and phones also as headers,
//! so `grep "^emails: .*northstar"` finds them). Each person is tracked by Google's id, so a renamed
//! contact keeps its file. The first run lists everyone; later runs ask only for what changed (a
//! sync token). A contact deleted in Google keeps its file, marked `removed:`.

use std::collections::BTreeSet;

use savant_core::ingest::doc::{Doc, md_path, one_line, put_doc, put_text};
use savant_core::ingest::{self, Report};
use savant_core::state::{ItemState, SourceState};
use savant_core::{Drive, VPath};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::google::Google;
use crate::{Error, ProgressFn, Result, load_state, reporter, save_state};

const FIELDS: &str = "names,emailAddresses,phoneNumbers,organizations,birthdays,biographies,urls";

#[derive(Default, Serialize, Deserialize)]
struct ContactsState {
    /// Where to ask for changes from next time.
    sync_token: Option<String>,
}

pub async fn sync_contacts(
    google: &Google,
    drive: &Drive,
    vault: &str,
    account: &str,
    progress: ProgressFn<'_>,
) -> Result<Report> {
    let api = format!("{}/v1/people/me/connections", google.endpoints.people);
    let base = ingest::source_folder(drive, vault, "contacts", account)?;
    let key = format!("sync contacts {vault} {account}");
    let items_key = format!("contacts {vault} {account}");
    let mut state: ContactsState = load_state(drive, &key)?;
    let mut items = SourceState::load(drive, &items_key)?;
    let report_progress = reporter(progress, account, "contacts");
    report_progress("Checking your contacts", 0, 0);

    let (people, next_token, full) = match &state.sync_token {
        Some(token) => match list(google, &api, Some(token)).await {
            Ok((people, next)) => (people, next, false),
            // Sync tokens last a week: after that, list everyone again.
            Err(Error::Gone(_)) => {
                let (people, next) = list(google, &api, None).await?;
                (people, next, true)
            }
            Err(e) => return Err(e),
        },
        None => {
            let (people, next) = list(google, &api, None).await?;
            (people, next, true)
        }
    };

    let mut report = Report::default();
    let mut seen = BTreeSet::new();
    let total = people.len();
    for (done, person) in people.iter().enumerate() {
        let Some(id) = person.get("resourceName").and_then(Value::as_str).map(str::to_owned) else { continue };
        seen.insert(id.clone());
        if person.pointer("/metadata/deleted").and_then(Value::as_bool) == Some(true) {
            if let Some(item) = items.items.get(&id) {
                mark_removed(drive, &VPath::parse(&item.path)?, &mut report)?;
            }
            continue;
        }
        let Some(doc) = contact_doc(person) else { continue };
        let version = person.get("etag").and_then(Value::as_str).map(str::to_owned);
        let known = items.items.get(&id).cloned();
        let path = match &known {
            Some(item) => {
                let path = VPath::parse(&item.path)?;
                if item.version.is_some() && item.version == version && drive.os_path(&path).exists() {
                    report.unchanged += 1;
                    continue;
                }
                path
            }
            // Two people with the same name each get their own file.
            None => {
                let wanted = md_path(&base, &doc.title)?;
                let name = wanted.name().unwrap_or("contact.md").to_owned();
                ingest::unique_child(drive, &base, &name)?
            }
        };
        put_doc(drive, &path, &doc, None, &mut report)?;
        items.record(drive, &items_key, id, ItemState { path: path.to_string(), version })?;
        if (done + 1) % 100 == 0 {
            report_progress("Saving contacts", done + 1, total);
        }
    }
    if full {
        // Everyone is listed: whoever was filed before and isn't here any more was deleted.
        let gone: Vec<String> =
            items.items.iter().filter(|(id, _)| !seen.contains(*id)).map(|(_, i)| i.path.clone()).collect();
        for path in gone {
            mark_removed(drive, &VPath::parse(&path)?, &mut report)?;
        }
    }
    items.save(drive, &items_key)?;
    state.sync_token = next_token;
    save_state(drive, &key, &state)?;
    report_progress("Up to date", total, total);
    Ok(report)
}

/// Everyone (or what changed since `sync_token`), and the token to ask from next time.
async fn list(google: &Google, api: &str, sync_token: Option<&str>) -> Result<(Vec<Value>, Option<String>)> {
    let mut people = Vec::new();
    let mut page: Option<String> = None;
    loop {
        // The same parameters every time: Google requires it for sync tokens.
        let mut params = vec![
            ("personFields", FIELDS.to_owned()),
            ("pageSize", "1000".to_owned()),
            ("requestSyncToken", "true".to_owned()),
        ];
        if let Some(token) = sync_token {
            params.push(("syncToken", token.to_owned()));
        }
        if let Some(token) = &page {
            params.push(("pageToken", token.clone()));
        }
        let response: Value = google.get_json(api, &params).await?;
        people.extend(response.get("connections").and_then(Value::as_array).into_iter().flatten().cloned());
        match response.get("nextPageToken").and_then(Value::as_str) {
            Some(token) => page = Some(token.to_owned()),
            None => {
                let next = response.get("nextSyncToken").and_then(Value::as_str).map(str::to_owned);
                return Ok((people, next));
            }
        }
    }
}

/// A person's document, or `None` when there's nothing to call them by.
fn contact_doc(person: &Value) -> Option<Doc<'static>> {
    let list = |k: &str| person.get(k).and_then(Value::as_array).cloned().unwrap_or_default();
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty());
    // "sarah@x.com (work)": the value, with its kind when Google has one.
    let labelled = |v: &Value, k: &str| -> Option<String> {
        let value = text(v, k)?;
        Some(match text(v, "formattedType").or_else(|| text(v, "type")) {
            Some(kind) => format!("{value} ({})", kind.to_lowercase()),
            None => value,
        })
    };
    let emails: Vec<String> = list("emailAddresses").iter().filter_map(|e| text(e, "value")).collect();
    let phones: Vec<String> = list("phoneNumbers").iter().filter_map(|p| text(p, "value")).collect();
    let work: Vec<String> = list("organizations")
        .iter()
        .filter_map(|o| {
            let parts: Vec<String> = ["title", "department", "name"].iter().filter_map(|k| text(o, k)).collect();
            (!parts.is_empty()).then(|| parts.join(", "))
        })
        .collect();
    let name = list("names")
        .iter()
        .find_map(|n| text(n, "displayName").or_else(|| text(n, "unstructuredName")))
        .or_else(|| emails.first().cloned())
        .or_else(|| phones.first().cloned())
        .or_else(|| list("organizations").iter().find_map(|o| text(o, "name")))?;
    let birthday = list("birthdays").iter().find_map(|b| {
        let date = b.get("date")?;
        let (month, day) = (date.get("month")?.as_u64()?, date.get("day")?.as_u64()?);
        Some(match date.get("year").and_then(Value::as_u64).filter(|y| *y > 0) {
            Some(year) => format!("{year:04}-{month:02}-{day:02}"),
            None => format!("--{month:02}-{day:02}"),
        })
    });
    let birthday_text = list("birthdays").iter().find_map(|b| text(b, "text"));
    let urls: Vec<String> = list("urls").iter().filter_map(|u| text(u, "value")).collect();
    let notes: Vec<String> = list("biographies")
        .iter()
        .filter_map(|b| {
            b.get("value").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
        })
        .collect();

    let mut lines = Vec::new();
    lines.extend(list("emailAddresses").iter().filter_map(|e| labelled(e, "value")).map(|e| format!("- Email: {e}")));
    lines.extend(list("phoneNumbers").iter().filter_map(|p| labelled(p, "value")).map(|p| format!("- Phone: {p}")));
    lines.extend(work.iter().map(|w| format!("- Works as: {w}")));
    if let Some(day) = birthday.as_ref().or(birthday_text.as_ref()) {
        lines.push(format!("- Birthday: {day}"));
    }
    lines.extend(list("urls").iter().filter_map(|u| labelled(u, "value")).map(|u| format!("- Link: {u}")));
    let mut body = lines.join("\n");
    for note in &notes {
        body.push_str(&format!("\n\n{note}"));
    }
    Some(Doc {
        fields: vec![
            ("service", json!("Google Contacts")),
            ("name", json!(name)),
            ("emails", json!(emails)),
            ("phones", json!(phones)),
            ("work", json!(work)),
            ("birthday", json!(birthday.or(birthday_text).unwrap_or_default())),
            ("urls", json!(urls)),
        ],
        title: name,
        body,
    })
}

/// Marks a contact's document as deleted in Google (its file stays: your copy is yours).
fn mark_removed(drive: &Drive, path: &VPath, report: &mut Report) -> Result<()> {
    let Ok(text) = std::fs::read_to_string(drive.os_path(path)) else { return Ok(()) };
    let Some(header) = text.strip_prefix("---\n") else { return Ok(()) };
    let end = header.find("\n---\n").unwrap_or(0);
    if header[..end].lines().any(|l| l.starts_with("removed: ")) {
        return Ok(());
    }
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let marked =
        format!("---\nremoved: \"{today}\"\n{}\n\nDeleted from Google Contacts on {today}.\n", header.trim_end());
    put_text(drive, path, &marked, None, report)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contact_lists_how_to_reach_them() {
        let person = json!({
            "resourceName": "people/c1",
            "names": [{ "displayName": "Sarah Chen" }],
            "emailAddresses": [{ "value": "sarah@northstar.vc", "type": "work", "formattedType": "Work" }],
            "phoneNumbers": [{ "value": "+1 415 555 0100", "formattedType": "Mobile" }],
            "organizations": [{ "name": "Northstar Ventures", "title": "Partner" }],
            "birthdays": [{ "date": { "month": 4, "day": 12 } }],
            "biographies": [{ "value": "Met at the YC dinner." }],
            "urls": [{ "value": "https://northstar.vc" }]
        });
        let doc = contact_doc(&person).expect("doc");
        let text = doc.render();
        assert!(text.contains("emails: [\"sarah@northstar.vc\"]"), "{text}");
        assert!(text.contains("# Sarah Chen"), "{text}");
        assert!(text.contains("- Email: sarah@northstar.vc (work)"), "{text}");
        assert!(text.contains("- Works as: Partner, Northstar Ventures"), "{text}");
        assert!(text.contains("- Birthday: --04-12"), "{text}");
        assert!(text.ends_with("Met at the YC dinner.\n"), "{text}");
        assert!(contact_doc(&json!({ "resourceName": "people/c2" })).is_none());
    }
}
