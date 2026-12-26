//! Google Takeout, everything in one go. Each product in the export is filed in its own folder,
//! just as if it had been imported on its own:
//!
//! ```text
//! /personal/gmail/alex@gmail.com/…        Mail
//! /personal/youtube/alex@gmail.com/…      YouTube and YouTube Music
//! /personal/keep/alex@gmail.com/…         Keep
//! /personal/calendar/alex@gmail.com/…     Calendar
//! /personal/drive/alex@gmail.com/…        Drive
//! …and Contacts, Tasks, Maps, Chrome, Gemini and Google Pay.
//! ```
//!
//! Takeout comes in parts (`takeout-…-001.zip`, `-002.zip`…): the folder they're in, a single
//! part, or the folder they unzipped to all work. Everything is filed under one account: the
//! address in Profile, or the Gmail address the mail was delivered to.
//!
//! Google names the folders and files in the account's language ("Google Notizen",
//! "Meine Aktivitäten", "Verlauf.json"…). Products are known by those names in the common
//! languages, and a folder whose name isn't known by what a file or two in it look like.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::{self, Report};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "takeout",
    name: "Google Takeout",
    category: Category::Google,
    service: "google",
    brings: "Everything in one go: Gmail, Drive, YouTube, Calendar, Contacts, Keep, Tasks, Chrome, Maps, Gemini and Google Pay.",
    steps: &[
        "Go to takeout.google.com, choose what you want, and pick JSON wherever Google offers a format.",
        "Download every part into one folder, pick that folder (or the .zip if there's only one part), and import it.",
    ],
    url: Some("https://takeout.google.com/"),
    accepts: &["zip"],
    live: Some("google"),
    default_vault: "personal",
    unit: ("item", "items"),
};

/// The products Savant reads, in the order they're imported (Mail first, so the mailbox it may
/// already have read for the account doesn't stay in memory).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Product {
    Mail,
    YouTube,
    Gemini,
    Keep,
    Tasks,
    Maps,
    Chrome,
    Calendar,
    Contacts,
    GooglePay,
    Drive,
    Fitbit,
}

impl Product {
    fn name(self) -> &'static str {
        match self {
            Self::Mail => "Gmail",
            Self::YouTube => "YouTube",
            Self::Gemini => "Gemini",
            Self::Keep => "Keep",
            Self::Tasks => "Tasks",
            Self::Maps => "Maps",
            Self::Chrome => "Chrome",
            Self::Calendar => "Calendar",
            Self::Contacts => "Contacts",
            Self::GooglePay => "Google Pay",
            Self::Drive => "Drive",
            Self::Fitbit => "Google Health",
        }
    }
}

/// What's in a Takeout: the products Savant reads, and the product folders it doesn't.
struct Contents {
    products: Vec<Product>,
    unsupported: Vec<String>,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let contents = contents(export);
    if contents.products.is_empty() {
        let reason = if !looks_like_takeout(export) {
            "this doesn't look like a Google Takeout export: pick the takeout-….zip Google gave you, or the folder with all its parts".to_owned()
        } else if contents.unsupported.is_empty() {
            "this Takeout has nothing in it Savant can import: choose Mail, Drive, YouTube, Keep, Calendar or Contacts on takeout.google.com".to_owned()
        } else {
            format!("this Takeout only has things Savant can't import yet ({})", contents.unsupported.join(", "))
        };
        return Err(Error::Import(reason));
    }

    let mut mailbox = None;
    let found = account_in(export, &mut mailbox)?;
    let account = target.account(found);
    let each = Target { vault: target.vault, account: Some(&account) };
    let mut report = Report::default();
    let mut imported = Vec::new();
    let mut empty = Vec::new();
    for product in &contents.products {
        let result = match product {
            Product::Mail => import_mail(drive, export, target.vault, &account, mailbox.take()),
            Product::YouTube => ingest::youtube::import(drive, export, &each),
            Product::Gemini => ingest::gemini::import(drive, export, &each),
            Product::Keep => ingest::keep::import(drive, export, &each),
            Product::Tasks => ingest::google_tasks::import(drive, export, &each),
            Product::Maps => ingest::google_maps::import(drive, export, &each),
            Product::Chrome => ingest::chrome::import(drive, export, &each),
            Product::Calendar => ingest::calendar::import(drive, export, &each),
            Product::Contacts => ingest::contacts::import(drive, export, &each),
            Product::GooglePay => ingest::google_pay::import(drive, export, &each),
            Product::Drive => ingest::google_drive::import(drive, export, &each),
            Product::Fitbit => ingest::fitbit::import(drive, export, &each),
        };
        match result {
            // Something was read, but nothing in it could be filed: say so instead of "imported".
            Ok(more) if more.added + more.updated + more.unchanged == 0 => {
                if more.warnings.is_empty() {
                    report.warnings.push(format!("{}: nothing in it could be read", product.name()));
                }
                merge(&mut report, more, &format!("{}: ", product.name()));
                empty.push(product.name());
            }
            Ok(more) => {
                merge(&mut report, more, &format!("{}: ", product.name()));
                imported.push(product.name());
            }
            // A locked drive stops everything; one product that can't be read doesn't stop the rest.
            Err(Error::Closed) => return Err(Error::Closed),
            Err(e) => report.warnings.push(format!("{}: {e}", product.name())),
        }
    }

    let mut summary = Vec::new();
    if !imported.is_empty() {
        summary.push(format!("Imported from this Takeout: {}.", imported.join(", ")));
    }
    if !empty.is_empty() {
        summary.push(format!("Found but couldn't import anything from: {} (see the warnings).", empty.join(", ")));
    }
    if !contents.unsupported.is_empty() {
        summary.push(format!("Not imported, Savant can't read these yet: {}.", contents.unsupported.join(", ")));
    }
    report.info.extend(summary);
    Ok(report)
}

/// Whether an export is (part of) a Takeout: it has a `Takeout` folder, or Takeout's index page.
pub(crate) fn looks_like_takeout(export: &Archive) -> bool {
    export.names().any(|n| {
        archive::file_name(n).eq_ignore_ascii_case("archive_browser.html")
            || archive::parent(n).split('/').any(|part| part.eq_ignore_ascii_case("takeout"))
    })
}

/// Adds another import's counts to `into`, its warnings prefixed with `prefix` ("Keep: ").
pub(crate) fn merge(into: &mut Report, from: Report, prefix: &str) {
    into.added += from.added;
    into.updated += from.updated;
    into.unchanged += from.unchanged;
    into.texts_extracted += from.texts_extracted;
    into.bytes_written += from.bytes_written;
    into.info.extend(from.info.into_iter().map(|w| format!("{prefix}{w}")));
    into.warnings.extend(from.warnings.into_iter().map(|w| format!("{prefix}{w}")));
}

/// The product folder an entry is in: `Keep` for `…/Takeout/Keep/note.json`. Without a `Takeout`
/// folder (the folder Takeout unzipped to was picked), its first folder.
fn product_folder(name: &str) -> Option<&str> {
    split(name).map(|(_, folder, _)| folder)
}

/// (the path up to and with the product folder, the product folder, how deep inside it the entry
/// is: 1 for a file right in it).
fn split(name: &str) -> Option<(&str, &str, usize)> {
    let parts: Vec<&str> = name.split('/').collect();
    let start = parts.iter().rposition(|p| p.eq_ignore_ascii_case("takeout")).map_or(0, |i| i + 1);
    if parts.len() <= start + 1 {
        return None;
    }
    let end = parts[..=start].iter().map(|p| p.len() + 1).sum::<usize>() - 1;
    Some((&name[..end], parts[start], parts.len() - start - 1))
}

/// A folder or file name as the tables have it: lowercase, accents composed, Google's no-break
/// spaces ("Mon activité") as plain ones.
pub(crate) fn plain_name(name: &str) -> String {
    let spaced: String =
        name.chars().map(|c| if matches!(c, '\u{a0}' | '\u{202f}' | '\u{2007}') { ' ' } else { c }).collect();
    crate::vpath::fold(spaced.split_whitespace().collect::<Vec<_>>().join(" ").as_str())
}

/// What a product folder of a Takeout holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Holds {
    Mail,
    YouTube,
    /// My Activity: Gemini's activity is in a folder inside it.
    Activity,
    Keep,
    Tasks,
    /// "Maps (your places)" and "Maps".
    Maps,
    /// Saved lists of places ("Saved").
    Saved,
    Chrome,
    Calendar,
    Contacts,
    Profile,
    Drive,
    /// Google Pay and Google Wallet.
    Pay,
    /// Google Health, called Fitbit before 2026.
    Fitbit,
    /// Kept out of the content checks: big and never read ("Location History").
    Skipped,
}

/// Product folder names in the languages Takeout is most used in: English, German, Spanish,
/// French, Italian, Portuguese, Dutch, Japanese, and a few more. As `plain_name` writes them.
const FOLDER_NAMES: &[(Holds, &[&str])] = &[
    (
        Holds::Activity,
        &[
            "my activity",
            "meine aktivitäten",
            "mi actividad",
            "mon activité",
            "le mie attività",
            "la mia attività",
            "minha atividade",
            "a minha atividade",
            "mijn activiteit",
            "マイ アクティビティ",
            "マイアクティビティ",
            "我的活动",
            "我的活動",
            "내 활동",
            "мои действия",
            "moja aktywność",
            "etkinliğim",
            "min aktivitet",
            "oma toiminta",
        ],
    ),
    (Holds::Keep, &["keep", "google keep", "google notizen", "conservar", "notizen", "google 킵"]),
    // German Takeouts keep "Tasks" (their "Aufgaben" is something else); other names are found by
    // what's in them.
    (Holds::Tasks, &["tasks", "google tasks"]),
    (
        Holds::Saved,
        &[
            "saved",
            "gespeichert",
            "guardado",
            "guardados",
            "guardadas",
            "enregistré",
            "enregistrés",
            "enregistrées",
            "salvati",
            "salvos",
            "salvo",
            "opgeslagen",
            "保存済み",
            "已保存",
            "저장됨",
            "сохраненные",
            "zapisane",
            "kaydedilenler",
        ],
    ),
    (Holds::Chrome, &["chrome", "google chrome"]),
    (
        Holds::Calendar,
        &[
            "calendar",
            "google calendar",
            "kalender",
            "calendario",
            "calendrier",
            "calendário",
            "agenda",
            "カレンダー",
            "日历",
        ],
    ),
    (
        Holds::Contacts,
        &[
            "contacts",
            "google contacts",
            "kontakte",
            "contactos",
            "contatti",
            "contatos",
            "contacten",
            "連絡先",
            "通讯录",
        ],
    ),
    (
        Holds::Profile,
        &[
            "profile",
            "google profile",
            "profil",
            "perfil",
            "profilo",
            "profiel",
            "プロフィール",
            "个人资料",
            "個人資料",
            "프로필",
            "профиль",
        ],
    ),
    (Holds::Drive, &["drive", "google drive", "ドライブ", "云端硬盘", "드라이브", "диск"]),
    (Holds::Pay, &["google pay", "google wallet", "google pay send", "google pay (india)"]),
    (Holds::Fitbit, &["fitbit", "google health"]),
    (Holds::Mail, &["mail", "gmail", "e-mail", "correo", "courrier", "posta", "e-mails", "メール"]),
    (
        Holds::Skipped,
        &[
            "location history",
            "location history (timeline)",
            "standortverlauf",
            "standortverlauf (zeitachse)",
            "historial de ubicaciones",
            "historial de ubicaciones (cronología)",
            "historique des positions",
            "historique des positions (vos trajets)",
            "cronologia delle posizioni",
            "histórico de localização",
            "histórico de localização (linha do tempo)",
            "locatiegeschiedenis",
            "locatiegeschiedenis (tijdlijn)",
            "ロケーション履歴",
            "ロケーション履歴（タイムライン）",
            "google photos",
            "google fotos",
            "google foto",
            "google 포토",
            "google フォト",
            "fit",
            "google fit",
        ],
    ),
];

/// Whether some folder in an entry's path is named for `holds` ("Keep", "Google Notizen"…).
pub(crate) fn in_folder_named(name: &str, holds: Holds) -> bool {
    archive::parent(name).split('/').any(|part| holds_by_name(part) == Some(holds))
}

/// What a product folder holds, from its name alone.
pub(crate) fn holds_by_name(folder: &str) -> Option<Holds> {
    let folder = plain_name(folder);
    if folder.starts_with("youtube") {
        return Some(Holds::YouTube);
    }
    // "Maps (your places)", "Maps (Meine Orte)", "マップ（マイプレイス）"…
    if ["maps", "google maps", "マップ", "地图", "地圖", "지도", "карты", "mapy", "haritalar"]
        .iter()
        .any(|m| folder == *m || folder.starts_with(&format!("{m} (")) || folder.starts_with(&format!("{m}（")))
    {
        return Some(Holds::Maps);
    }
    FOLDER_NAMES.iter().find(|(_, names)| names.contains(&folder.as_str())).map(|(holds, _)| *holds)
}

/// What a JSON file's content shows it's from, whatever it's called.
pub(crate) fn holds_by_content(json: &Value) -> Option<Holds> {
    let has = |k: &str| json.get(k).is_some();
    if json.get("Browser History").is_some_and(Value::is_array) {
        return Some(Holds::Chrome);
    }
    if json.get("type").and_then(Value::as_str) == Some("FeatureCollection") {
        return Some(Holds::Maps);
    }
    if (has("createdTimestampUsec") || has("userEditedTimestampUsec"))
        && (has("textContent") || has("listContent") || has("textContentHtml"))
    {
        return Some(Holds::Keep);
    }
    if json.get("emails").and_then(Value::as_array).is_some_and(|e| e.iter().any(|e| e.get("value").is_some())) {
        return Some(Holds::Profile);
    }
    if json.get("kind").and_then(Value::as_str) == Some("tasks#taskLists") {
        return Some(Holds::Tasks);
    }
    let items = json.as_array()?;
    let first = items.iter().find(|i| i.get("time").is_some() && i.get("header").is_some())?;
    let named =
        |s: &str| items.iter().take(20).any(|i| i.get("header").and_then(Value::as_str).is_some_and(|h| h.contains(s)));
    if named("YouTube") || first.get("titleUrl").and_then(Value::as_str).is_some_and(|u| u.contains("youtube.com/")) {
        return Some(Holds::YouTube);
    }
    Some(Holds::Activity)
}

/// Whether a CSV file is a saved list of places: a URL column with Google Maps links in it.
fn is_places_list(text: &str) -> bool {
    let rows = ingest::doc::csv_rows(text);
    let Some(header) = rows.first() else { return false };
    let Some(url) = header.iter().position(|h| h.trim().eq_ignore_ascii_case("url")) else { return false };
    rows.iter().skip(1).take(50).filter_map(|r| r.get(url)).any(|u| is_maps_link(u))
}

pub(crate) fn is_maps_link(url: &str) -> bool {
    let url = url.trim().to_ascii_lowercase();
    url.contains("google.") && url.contains("/maps") || url.contains("maps.google.") || url.contains("goo.gl/maps")
}

/// The biggest file looked into to tell what a folder holds: a big one (an old Hangouts export) is
/// never read just to find out.
const MAX_SAMPLE_BYTES: u64 = 8 << 20;

/// Every product folder in a Takeout (`…/Takeout/Keep`, as the export writes it) and what it
/// holds: by its name, or else by a few small files in it. Folders that hold nothing Savant reads
/// are left out. Worked out once per export, however many products ask.
pub(crate) fn folders(export: &Archive) -> Vec<(String, Holds)> {
    export.takeout_folders.get_or_init(|| find_folders(export)).clone()
}

fn find_folders(export: &Archive) -> Vec<(String, Holds)> {
    // Each folder, with up to a few files right in it to look at.
    let mut found: BTreeMap<&str, (&str, Vec<&str>, bool)> = BTreeMap::new();
    for name in export.names() {
        let Some((prefix, folder, depth)) = split(name) else { continue };
        let entry = found.entry(prefix).or_insert((folder, Vec::new(), false));
        let lower = name.to_lowercase();
        if depth >= 2
            && archive::parent(&lower).rsplit('/').next().is_some_and(|p| p.contains("gemini") || p.contains("bard"))
        {
            entry.2 = true;
        }
        if depth == 1
            && entry.1.len() < 3
            && (lower.ends_with(".json") || lower.ends_with(".csv"))
            && archive::file_name(&lower) != "records.json"
        {
            entry.1.push(name);
        }
    }
    let mut out = Vec::new();
    for (prefix, (folder, samples, gemini_inside)) in found {
        let holds = holds_by_name(folder).or_else(|| {
            if gemini_inside {
                return Some(Holds::Activity);
            }
            let small = |name: &&&str| export.size(name).is_some_and(|size| size <= MAX_SAMPLE_BYTES);
            samples.iter().filter(small).find_map(|name| {
                if name.to_lowercase().ends_with(".csv") {
                    export.read_text(name).ok().filter(|t| is_places_list(t)).map(|_| Holds::Saved)
                } else {
                    export.read_json(name).ok().as_ref().and_then(holds_by_content)
                }
            })
        });
        if let Some(holds) = holds.filter(|h| *h != Holds::Skipped) {
            out.push((prefix.to_owned(), holds));
        }
    }
    out
}

/// The entries inside the folders that hold `holds`.
pub(crate) fn entries_in<'a>(export: &'a Archive, folders: &[(String, Holds)], holds: Holds) -> Vec<&'a str> {
    let prefixes: Vec<String> = folders.iter().filter(|(_, h)| *h == holds).map(|(p, _)| format!("{p}/")).collect();
    if prefixes.is_empty() {
        return Vec::new();
    }
    export.names().filter(|n| prefixes.iter().any(|p| n.starts_with(p.as_str()))).collect()
}

fn contents(export: &Archive) -> Contents {
    let mut products = Vec::new();
    let roles = folders(export);
    let by_prefix: HashMap<&str, Holds> = roles.iter().map(|(p, h)| (p.as_str(), *h)).collect();
    let role_of = |name: &str| -> Option<Holds> { by_prefix.get(split(name)?.0).copied() };
    // Product folders seen (as compared → as written), and the ones something was read from.
    let mut folders: BTreeMap<String, String> = BTreeMap::new();
    let mut handled: HashSet<String> = HashSet::new();
    let mut other_activity = false;
    let mut activity_folders: HashSet<String> = HashSet::new();
    for name in export.names() {
        let lower = name.to_lowercase();
        let file = archive::file_name(&lower);
        let folder = product_folder(name);
        let folder_key = folder.map(plain_name).unwrap_or_default();
        let role = role_of(name);
        let inside = split(name).map(|(prefix, _, _)| name[prefix.len()..].to_lowercase()).unwrap_or_default();
        let gemini =
            role == Some(Holds::Activity) && inside.split('/').any(|p| p.contains("gemini") || p.contains("bard"));
        let product = if file.ends_with(".mbox") {
            Some(Product::Mail)
        } else if file.ends_with(".ics") {
            Some(Product::Calendar)
        } else if file.ends_with(".vcf") {
            Some(Product::Contacts)
        } else if gemini {
            Some(Product::Gemini)
        } else {
            match role {
                Some(Holds::YouTube) => Some(Product::YouTube),
                Some(Holds::Keep) if file.ends_with(".json") => Some(Product::Keep),
                Some(Holds::Tasks) if file.ends_with(".json") => Some(Product::Tasks),
                Some(Holds::Maps | Holds::Saved) => Some(Product::Maps),
                Some(Holds::Chrome) if file.ends_with(".json") || file.ends_with(".html") => Some(Product::Chrome),
                Some(Holds::Pay) if file.ends_with(".csv") || file.ends_with(".json") => Some(Product::GooglePay),
                Some(Holds::Drive) => Some(Product::Drive),
                Some(Holds::Fitbit) if file.ends_with(".csv") || file.ends_with(".json") => Some(Product::Fitbit),
                _ if file == "tasks.json" => Some(Product::Tasks),
                _ if matches!(file, "labeled places.json" | "labelled places.json") => Some(Product::Maps),
                _ => None,
            }
        };
        if let Some(product) = product {
            if !products.contains(&product) {
                products.push(product);
            }
            handled.insert(folder_key.clone());
        } else if role == Some(Holds::Activity) {
            other_activity = true;
        }
        if role == Some(Holds::Activity) {
            activity_folders.insert(folder_key.clone());
        }
        if role == Some(Holds::Profile) {
            handled.insert(folder_key.clone());
        }
        if let Some(folder) = folder {
            folders.entry(folder_key).or_insert_with(|| folder.to_owned());
        }
    }
    products.sort();
    // Profile counts as handled: it names the account.
    let unsupported = folders
        .into_iter()
        .filter_map(|(key, folder)| match handled.contains(&key) {
            // One line, Google's no-break spaces as plain ones ("Mon activité").
            false => Some(ingest::doc::one_line(&folder)),
            true if activity_folders.contains(&key) && other_activity => {
                Some(format!("{} (except Gemini)", ingest::doc::one_line(&folder)))
            }
            true => None,
        })
        .collect();
    Contents { products, unsupported }
}

/// The account a Takeout belongs to: the address in Profile, or the one most of the mail was
/// delivered to. A mailbox read to find it is kept for the import, so it's only read once.
fn account_in(export: &Archive, mailbox: &mut Option<(String, Vec<u8>)>) -> Result<Option<String>> {
    let roles = folders(export);
    let profiles =
        entries_in(export, &roles, Holds::Profile).into_iter().filter(|n| n.to_lowercase().ends_with(".json"));
    for name in profiles {
        let Ok(profile) = export.read_json(name) else { continue };
        let emails = profile.get("emails").and_then(Value::as_array).cloned().unwrap_or_default();
        let value = |e: &Value| e.get("value").and_then(Value::as_str).map(|v| v.trim().to_owned());
        let value = |e: &Value| value(e).filter(|v| v.contains('@'));
        let account = emails.iter().find(|e| e.get("type").and_then(Value::as_str) == Some("account")).and_then(value);
        if let Some(email) = account.or_else(|| emails.iter().find_map(value)) {
            return Ok(Some(email));
        }
    }
    let Some(name) = export.matching(|n| n.ends_with(".mbox")).first().map(|n| (*n).to_owned()) else {
        return Ok(None);
    };
    let bytes = export.read(&name)?;
    let found = delivered_to(&bytes);
    *mailbox = Some((name, bytes));
    Ok(found)
}

/// The address most emails in a mailbox were delivered to: each email's first `Delivered-To:`
/// header, which Gmail adds for the account itself, over the first few hundred emails.
fn delivered_to(mbox: &[u8]) -> Option<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let (mut in_headers, mut counted, mut previous_blank, mut emails) = (false, false, true, 0);
    for line in mbox.split(|&b| b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if previous_blank && line.starts_with(b"From ") {
            emails += 1;
            if emails > 500 {
                break;
            }
            (in_headers, counted, previous_blank) = (true, false, false);
            continue;
        }
        previous_blank = line.is_empty();
        if !in_headers {
            continue;
        }
        if line.is_empty() {
            in_headers = false;
        } else if !counted && line.len() > 13 && line[..13].eq_ignore_ascii_case(b"delivered-to:") {
            counted = true;
            let address = String::from_utf8_lossy(&line[13..]).trim().trim_matches(['<', '>']).to_lowercase();
            if address.contains('@') && !address.contains(char::is_whitespace) {
                *counts.entry(address).or_default() += 1;
            }
        }
    }
    counts.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))).map(|(address, _)| address)
}

/// Every mailbox in the Takeout, filed as Gmail (the same folder and records as the Gmail import
/// and live sync, so nothing is filed twice).
fn import_mail(
    drive: &Drive,
    export: &Archive,
    vault: &str,
    account: &str,
    mut read: Option<(String, Vec<u8>)>,
) -> Result<Report> {
    let mut report = Report::default();
    for name in export.matching(|n| n.ends_with(".mbox")) {
        let bytes = match read.take() {
            Some((already, bytes)) if already == name => bytes,
            _ => export.read(name)?,
        };
        let more = ingest::mbox::import_mbox_from(drive, std::io::Cursor::new(bytes), "gmail", vault, account)?;
        merge(&mut report, more, "");
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_account_is_where_most_mail_was_delivered() {
        let mbox = b"From 1@xxx Tue May 12 16:14:00 +0000 2026\r\nX-GM-THRID: 1\r\nDelivered-To: alex@gmail.com\r\nReceived: x\r\n\
Delivered-To: alex@old-job.com\r\nSubject: a\r\n\r\nDelivered-To: body@line.com\r\n\r\n\
From 2@xxx Tue May 12 17:00:00 +0000 2026\r\nDelivered-To: Alex@Gmail.com\r\nSubject: b\r\n\r\nhi\r\n\r\n\
From 3@xxx Tue May 12 18:00:00 +0000 2026\r\nX-Gmail-Labels: Sent\r\nSubject: sent, no Delivered-To\r\n\r\nhi\r\n";
        assert_eq!(delivered_to(mbox).as_deref(), Some("alex@gmail.com"));
        assert_eq!(delivered_to(b"From 1@x Mon Jan 1 00:00:00 2026\nSubject: s\n\nbody\n"), None);
    }

    #[test]
    fn product_folders_are_found_inside_parts_and_unzipped_folders() {
        assert_eq!(product_folder("takeout-001.zip/Takeout/Keep/note.json"), Some("Keep"));
        assert_eq!(product_folder("Keep/note.json"), Some("Keep"));
        assert_eq!(product_folder("Takeout/archive_browser.html"), None);
        assert_eq!(
            split("t-001.zip/Takeout/Google Notizen/a.json"),
            Some(("t-001.zip/Takeout/Google Notizen", "Google Notizen", 1))
        );
    }

    #[test]
    fn a_folder_known_by_its_files_is_looked_into_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let note = dir.path().join("Takeout/Notas de Google/nota.json");
        std::fs::create_dir_all(note.parent().expect("folder")).expect("mkdir");
        std::fs::write(&note, r#"{"title":"Lista","textContent":"leche","createdTimestampUsec":1}"#).expect("write");
        let export = Archive::open(dir.path()).expect("open");
        let keep = vec![("Takeout/Notas de Google".to_owned(), Holds::Keep)];
        assert_eq!(folders(&export), keep);
        // Asked again (each product's import asks), the file isn't read again.
        std::fs::write(&note, "not JSON any more").expect("write");
        assert_eq!(folders(&export), keep);
    }

    #[test]
    fn folder_names_are_known_in_other_languages() {
        assert_eq!(holds_by_name("Mon\u{a0}activité"), Some(Holds::Activity));
        assert_eq!(holds_by_name("Meine Aktivitäten"), Some(Holds::Activity));
        assert_eq!(holds_by_name("Google Notizen"), Some(Holds::Keep));
        assert_eq!(holds_by_name("Maps (Meine Orte)"), Some(Holds::Maps));
        assert_eq!(holds_by_name("YouTube und YouTube Music"), Some(Holds::YouTube));
        assert_eq!(holds_by_name("Profil"), Some(Holds::Profile));
        assert_eq!(holds_by_name("Gespeichert"), Some(Holds::Saved));
        assert_eq!(holds_by_name("Google Fotos"), Some(Holds::Skipped));
        assert_eq!(holds_by_name("Something new"), None);
    }
}
