//! Google Maps, from Google Takeout ("Maps (your places)", "Saved" and "Maps"):
//!
//! ```text
//! /personal/maps/me/saved places.md        starred places, with your notes
//! /personal/maps/me/lists/Want to go.md    each saved list
//! /personal/maps/me/labeled places.md      Home, Work and your other labels
//! /personal/maps/me/reviews.md             your reviews and ratings
//! ```
//!
//! Places come as GeoJSON, in two versions (today's `location`/`google_maps_url` fields and the
//! older `Title`/`Location`/`Google Maps URL` ones); each saved list is a CSV. Google translates
//! the folder and file names ("Maps (Meine Orte)/Gespeicherte Orte.json", "Gespeichert/…"), so a
//! file it doesn't know by name is known by what's in it.

use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, Local};
use serde_json::{Value, json};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, csv_rows, link, one_line, put_doc};
use crate::ingest::keep::ItemFiles;
use crate::ingest::{Report, source_folder, takeout};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "google-maps",
    name: "Google Maps",
    category: Category::Google,
    service: "maps",
    brings: "Saved and starred places, your lists, labels and reviews, with your notes.",
    steps: &[
        "Go to takeout.google.com and choose Maps (your places) and Saved (add Maps for labeled places).",
        "Download it and import the .zip.",
    ],
    url: Some("https://takeout.google.com/"),
    accepts: &["zip", "json", "csv"],
    live: None,
    default_vault: "personal",
    unit: ("place", "places"),
};

struct Place {
    name: String,
    address: Option<String>,
    url: Option<String>,
    date: Option<DateTime<Local>>,
    /// Your note, comment and tags.
    notes: Vec<String>,
    rating: Option<usize>,
    review: Option<String>,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    let mut recognised = false;

    let folders = takeout::folders(export);
    let in_maps = takeout::entries_in(export, &folders, takeout::Holds::Maps);
    let lone = export.names().count() == 1;
    let mut kinds: BTreeMap<Kind, Vec<Place>> = BTreeMap::new();
    for name in export.names() {
        let lower = name.to_lowercase();
        let named = kind_by_name(archive::file_name(&lower));
        if !lower.ends_with(".json") || (named.is_none() && !lone && !in_maps.contains(&name)) {
            continue;
        }
        // Other products have a Reviews.json too: only GeoJSON is a Maps file.
        let Some(json) = export.read_json(name).ok() else { continue };
        let Some(more) = places_from_geojson(&json) else { continue };
        let Some(kind) = named.or_else(|| kind_by_content(&json)) else { continue };
        kinds.entry(kind).or_default().extend(more);
    }
    for (kind, places) in kinds {
        recognised = true;
        let (file, title, verb) = match kind {
            Kind::Saved => ("saved places.md", "Saved places", "saved"),
            Kind::Labeled => ("labeled places.md", "Labeled places", "added"),
            Kind::Reviews => ("reviews.md", "Your reviews", "reviewed"),
        };
        let doc = places_doc(title, None, &dedupe(places), verb);
        put_doc(drive, &base.join(file)?, &doc, None, &mut report)?;
    }

    let mut lists: BTreeMap<String, Vec<Place>> = BTreeMap::new();
    let takeout = takeout::looks_like_takeout(export);
    let saved = takeout::entries_in(export, &folders, takeout::Holds::Saved);
    for name in export.matching(|n| {
        n.ends_with(".csv") && (!takeout || saved.contains(&n) || takeout::in_folder_named(n, takeout::Holds::Saved))
    }) {
        let Some(places) = places_from_csv(&export.read_text(name)?) else { continue };
        recognised = true;
        let file = archive::file_name(name);
        let list = one_line(&file[..file.len() - 4]);
        lists.entry(list).or_default().extend(places);
    }
    // Each list keeps its own document, even when two names clean up the same.
    let mut files = ItemFiles::load(drive, format!("maps {} {account} lists", target.vault))?;
    let folder = base.join("lists")?;
    for (list, places) in lists {
        let doc = places_doc(&list, Some(&list), &dedupe(places), "saved");
        let path = files.path_adopting(drive, &crate::vpath::nfc(&list), &folder, &list)?;
        put_doc(drive, &path, &doc, None, &mut report)?;
    }
    files.save(drive)?;

    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a Google Maps export: choose Maps (your places) and Saved on takeout.google.com"
                .into(),
        ));
    }
    Ok(report)
}

/// Which places document a GeoJSON file goes to.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Saved,
    Labeled,
    Reviews,
}

/// The document a Maps file goes to by its (lowercase) name, in the languages Takeout is most used in.
fn kind_by_name(file: &str) -> Option<Kind> {
    const SAVED: &[&str] = &[
        "saved places.json",
        "gespeicherte orte.json",
        "sitios guardados.json",
        "lugares guardados.json",
        "lieux enregistrés.json",
        "adresses enregistrées.json",
        "luoghi salvati.json",
        "locais salvos.json",
        "lugares salvos.json",
        "locais guardados.json",
        "opgeslagen plaatsen.json",
        "保存した場所.json",
    ];
    const LABELED: &[&str] = &[
        "labeled places.json",
        "labelled places.json",
        "markierte orte.json",
        "orte mit beschriftungen.json",
        "mit label versehene orte.json",
        "sitios etiquetados.json",
        "lugares etiquetados.json",
        "lieux étiquetés.json",
        "adresses étiquetées.json",
        "luoghi etichettati.json",
        "locais marcados.json",
        "lugares marcados.json",
        "gelabelde plaatsen.json",
        "ラベル付きの場所.json",
    ];
    const REVIEWS: &[&str] = &[
        "reviews.json",
        "rezensionen.json",
        "bewertungen.json",
        "reseñas.json",
        "opiniones.json",
        "avis.json",
        "recensioni.json",
        "avaliações.json",
        "comentários.json",
        "クチコミ.json",
    ];
    [(SAVED, Kind::Saved), (LABELED, Kind::Labeled), (REVIEWS, Kind::Reviews)]
        .iter()
        .find(|(names, _)| names.contains(&file))
        .map(|(_, kind)| *kind)
}

/// The document a Maps GeoJSON file goes to by what its places have: a rating or review text
/// (reviews), a date or a Maps link (saved places), or a name and an address and nothing more
/// (labels). `None` for other GeoJSON (commute routes…).
fn kind_by_content(json: &Value) -> Option<Kind> {
    let features = json.get("features").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let has = |f: &Value, k: &str| f.pointer(&format!("/properties/{k}")).is_some();
    let any = |keys: &[&str]| features.iter().any(|f| keys.iter().any(|k| has(f, k)));
    if any(&["five_star_rating_published", "review_text_published"]) {
        Some(Kind::Reviews)
    } else if any(&["date", "Published", "Updated", "google_maps_url", "Google Maps URL", "Comment"]) {
        Some(Kind::Saved)
    } else if !features.is_empty() && features.iter().all(|f| has(f, "address") && has(f, "name")) {
        Some(Kind::Labeled)
    } else {
        None
    }
}

fn parse_time(text: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(text.trim()).ok().map(|t| t.with_timezone(&Local))
}

/// The places in a GeoJSON `FeatureCollection`. `None` when it isn't one.
fn places_from_geojson(json: &Value) -> Option<Vec<Place>> {
    if json.get("type").and_then(Value::as_str) != Some("FeatureCollection") {
        return None;
    }
    Some(json.get("features")?.as_array()?.iter().filter_map(place_from_feature).collect())
}

fn place_from_feature(feature: &Value) -> Option<Place> {
    let p = feature.get("properties")?;
    let text = |v: Option<&Value>| v.and_then(Value::as_str).map(one_line).filter(|s| !s.is_empty());
    let location = p.get("location").or_else(|| p.get("Location"));
    let at = |k: &str| text(location.and_then(|l| l.get(k)));
    let coordinates = feature
        .pointer("/geometry/coordinates")
        .and_then(Value::as_array)
        .and_then(|c| Some((c.first()?.as_f64()?, c.get(1)?.as_f64()?)))
        .filter(|(lng, lat)| *lng != 0.0 || *lat != 0.0);
    let address = at("address").or_else(|| at("Address")).or_else(|| text(p.get("address")));
    let name = at("name")
        .or_else(|| at("Business Name"))
        .or_else(|| text(p.get("Title")))
        .or_else(|| text(p.get("name")))
        .or_else(|| address.clone())
        .or_else(|| coordinates.map(|(lng, lat)| format!("{lat:.5}, {lng:.5}")))?;
    let url = text(p.get("google_maps_url")).or_else(|| text(p.get("Google Maps URL"))).or_else(|| {
        coordinates.map(|(lng, lat)| format!("https://www.google.com/maps/search/?api=1&query={lat},{lng}"))
    });
    let notes = [text(p.get("Comment")), at("Comment"), text(p.get("comment"))].into_iter().flatten().collect();
    let rating = p.get("five_star_rating_published").and_then(|r| r.as_u64().or_else(|| r.as_str()?.parse().ok()));
    Some(Place {
        name,
        address,
        url,
        date: text(p.get("date"))
            .or_else(|| text(p.get("Published")))
            .or_else(|| text(p.get("Updated")))
            .and_then(|d| parse_time(&d)),
        notes,
        rating: rating.and_then(|r| usize::try_from(r.min(5)).ok()),
        review: p
            .get("review_text_published")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(str::to_owned),
    })
}

/// A saved list's CSV (`Title,Note,URL,Tags,Comment`, with the headers in the account's language:
/// `Titel,Notiz,URL,Tags,Kommentar`). `None` when it has no URL column.
fn places_from_csv(text: &str) -> Option<Vec<Place>> {
    const TITLE: &[&str] =
        &["title", "titel", "título", "titre", "titolo", "タイトル", "标题", "제목", "название", "tytuł"];
    const NOTE: &[&str] =
        &["note", "notiz", "nota", "remarque", "notitie", "メモ", "备注", "메모", "заметка", "notatka"];
    const COMMENT: &[&str] = &[
        "comment",
        "kommentar",
        "comentario",
        "comentário",
        "commentaire",
        "commento",
        "opmerking",
        "コメント",
        "评论",
        "댓글",
        "комментарий",
        "komentarz",
    ];
    const TAGS: &[&str] =
        &["tags", "etiquetas", "étiquettes", "etichette", "tag", "タグ", "标签", "태그", "теги", "tagi"];
    let rows = csv_rows(text);
    let start = rows.iter().position(|r| r.iter().any(|c| c.trim().eq_ignore_ascii_case("url")))?;
    let header: Vec<String> = rows[start].iter().map(|h| h.trim().to_lowercase()).collect();
    let col = |names: &[&str]| header.iter().position(|h| names.contains(&h.as_str()));
    let url = col(&["url"])?;
    // A header in a language not listed here: only a list with Google Maps links in it.
    if col(TITLE).is_none() && !rows[start + 1..].iter().any(|r| r.get(url).is_some_and(|u| takeout::is_maps_link(u))) {
        return None;
    }
    let title = col(TITLE).unwrap_or(0);
    let extra = [col(NOTE), col(COMMENT)];
    let tags = col(TAGS);
    let places = rows[start + 1..]
        .iter()
        .filter_map(|row| {
            let get = |i: Option<usize>| i.and_then(|i| row.get(i)).map(|s| one_line(s)).filter(|s| !s.is_empty());
            let url = get(Some(url));
            let name = get(Some(title)).or_else(|| url.clone())?;
            let mut notes: Vec<String> = extra.iter().filter_map(|&c| get(c)).collect();
            if let Some(tags) = get(tags) {
                notes.push(format!("tags: {tags}"));
            }
            Some(Place { name, address: None, url, date: None, notes, rating: None, review: None })
        })
        .collect();
    Some(places)
}

/// The same place twice (a list exported in two Takeout parts) is listed once.
fn dedupe(places: Vec<Place>) -> Vec<Place> {
    let mut seen = HashSet::new();
    places.into_iter().filter(|p| seen.insert((p.name.clone(), p.url.clone()))).collect()
}

fn places_doc(title: &str, list: Option<&str>, places: &[Place], verb: &str) -> Doc<'static> {
    let mut body = String::new();
    for place in places {
        let mut line =
            format!("- {}", place.url.as_deref().map_or_else(|| place.name.clone(), |u| link(&place.name, u)));
        if let Some(address) = place.address.as_ref().filter(|a| **a != place.name) {
            line.push_str(&format!(" — {address}"));
        }
        if let Some(stars) = place.rating {
            line.push_str(&format!(" · {}{} ({stars}/5)", "★".repeat(stars), "☆".repeat(5 - stars)));
        }
        if let Some(date) = place.date {
            line.push_str(&format!(" · {verb} {}", date.format("%-d %B %Y")));
        }
        for note in &place.notes {
            line.push_str(&format!(" · {note}"));
        }
        for review_line in place.review.iter().flat_map(|r| r.lines()).filter(|l| !l.trim().is_empty()) {
            line.push_str(&format!("\n  {}", review_line.trim()));
        }
        body.push_str(&line);
        body.push('\n');
    }
    if places.is_empty() {
        body.push_str("No places.\n");
    }
    Doc {
        fields: vec![
            ("service", INFO.name.into()),
            ("list", list.map(str::to_owned).into()),
            ("places", json!(places.len())),
        ],
        title: title.to_owned(),
        body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_saved_places_versions_read() {
        let current = json!({ "type": "FeatureCollection", "features": [{ "geometry": { "coordinates": [-122.42, 37.77], "type": "Point" },
            "properties": { "date": "2026-05-12T16:14:00Z", "google_maps_url": "http://maps.google.com/?cid=123",
                "location": { "address": "315 Linden St, San Francisco, CA", "name": "Blue Bottle Coffee", "country_code": "US" },
                "Comment": "Best cortado" }, "type": "Feature" }] });
        let older = json!({ "type": "FeatureCollection", "features": [{ "geometry": { "coordinates": [4.895168, 52.370216], "type": "Point" },
            "properties": { "Google Maps URL": "http://maps.google.com/?q=Amsterdam", "Location": { "Latitude": "52.370216", "Longitude": "4.895168" },
                "Published": "2018-02-01T12:00:51Z", "Title": "Amsterdam, Nederland", "Updated": "2018-02-01T12:00:51Z" }, "type": "Feature" }] });
        let places = places_from_geojson(&current).expect("geojson");
        assert_eq!(
            (places[0].name.as_str(), places[0].notes.as_slice()),
            ("Blue Bottle Coffee", &["Best cortado".to_owned()][..])
        );
        let doc = places_doc("Saved places", None, &places, "saved").render();
        assert!(
            doc.contains(
                "- [Blue Bottle Coffee](http://maps.google.com/?cid=123) — 315 Linden St, San Francisco, CA · saved "
            ),
            "{doc}"
        );
        let places = places_from_geojson(&older).expect("geojson");
        assert_eq!(places[0].name, "Amsterdam, Nederland");
        assert!(places_from_geojson(&json!({ "reviews": [] })).is_none());
    }

    #[test]
    fn a_saved_list_reads_notes_and_tags() {
        let csv = "Title,Note,URL,Tags,Comment\n,,,,\nTartine,Get the morning bun,https://www.google.com/maps/place/Tartine,bakery,\n";
        let places = places_from_csv(csv).expect("a list");
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].notes, ["Get the morning bun", "tags: bakery"]);
        assert!(places_from_csv("Name,Address\nx,y\n").is_none());
    }
}
