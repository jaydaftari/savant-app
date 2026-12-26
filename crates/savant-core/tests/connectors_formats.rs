#![allow(clippy::unwrap_used)]

//! Exports as people really get them in 2026, in other languages and newer formats: translated
//! Takeout folders, YouTube and Gemini dates in the account's language, YouTube ads, WhatsApp chats
//! from Latin America and from iPhones in other languages, X long posts, Evernote 10's tasks and
//! checklists, LinkedIn's backslash-escaped comments, Russian Kindles, and names that collide on
//! disk. Fixtures are copied from real exports (personal details replaced). Also what an earlier
//! version left behind, written here the way it saved it, so importing again after an upgrade
//! neither duplicates nor loses anything.

mod common;

use std::fs;
use std::time::{Duration, Instant};

use common::{files_under, new_drive, p, read, zip};
use savant_core::connectors;
use savant_core::state::SourceState;
use serde_json::Value;

/// Every file under `folder`, read and joined, for checking what a history holds whatever month
/// this computer's zone puts an entry in.
fn read_all(drive: &savant_core::Drive, folder: &str) -> String {
    files_under(drive, folder).iter().map(|f| read(drive, f)).collect::<Vec<_>>().join("\n")
}

/// FNV-1a, the hash Savant makes lasting ids with (`naming::stable_hash`).
fn stable_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, b| (hash ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// The files in `.savant/state` whose names start with `prefix`.
fn state_files(drive: &savant_core::Drive, prefix: &str) -> Vec<std::path::PathBuf> {
    let mut found: Vec<_> = fs::read_dir(drive.state_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().starts_with(prefix))
        .collect();
    found.sort();
    found
}

/// Rewrites a JSON file of saved entries (id → entry) with `change`.
fn rewrite_saved(path: &std::path::Path, change: impl FnOnce(&mut serde_json::Map<String, Value>)) {
    let mut saved: serde_json::Map<String, Value> = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    change(&mut saved);
    fs::write(path, Value::Object(saved).to_string()).unwrap();
}

// ---------------------------------------------------------------------------------------------
// 1. Takeouts in other languages

const PROFIL: &[u8] = br#"{"name":{"givenName":"Alex","familyName":"Morgan","formattedName":"Alex Morgan"},"displayName":"Alex Morgan","emails":[{"value":"alex@gmail.com","type":"account"}],"gender":{"type":"unknown"}}"#;

const NOTIZ: &[u8] = br#"{"color":"DEFAULT","isTrashed":false,"isPinned":false,"isArchived":false,"textContent":"Hafermilch\nKaffeebohnen","title":"Einkaufsliste","userEditedTimestampUsec":1660538810979000,"createdTimestampUsec":1660538810979000,"labels":[{"name":"Zuhause"}]}"#;

const NOTIZ_MIT_BILD: &[u8] = br#"{"attachments":[{"filePath":"19867134770.80bb5d7bbfd16af1.jpg","mimetype":"image/jpeg"}],"color":"DEFAULT","isTrashed":false,"isPinned":false,"isArchived":false,"textContent":"Whiteboard nach dem Pitch","title":"","userEditedTimestampUsec":1754079466889000,"createdTimestampUsec":1754079230884000}"#;

const VERLAUF: &[u8] = br#"{"Browser History":[{"favicon_url":"https://www.heise.de/favicon.ico","page_transition_qualifier":"CHAIN_END","title":"heise online - IT-News","ptoken":{},"url":"https://www.heise.de/","client_id":"cGFzc3dvcmQ=","time_usec":1756324494123456}]}"#;

const LESEZEICHEN: &[u8] = b"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<!-- This is an automatically generated file.
     It will be read and overwritten.
     DO NOT EDIT! -->
<META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">
<TITLE>Bookmarks</TITLE>
<H1>Bookmarks</H1>
<DL><p>
    <DT><H3 ADD_DATE=\"1700000000\" LAST_MODIFIED=\"1700000000\" PERSONAL_TOOLBAR_FOLDER=\"true\">Lesezeichenleiste</H3>
    <DL><p>
        <DT><A HREF=\"https://www.tagesschau.de/\" ADD_DATE=\"1700000000\">tagesschau.de</A>
    </DL><p>
</DL><p>
";

const GESPEICHERTE_ORTE: &str = r#"{"type":"FeatureCollection","features":[{"geometry":{"coordinates":[13.3299,52.5023],"type":"Point"},"properties":{"date":"2026-05-02T10:12:41Z","google_maps_url":"http://maps.google.com/?cid=4421337","location":{"address":"Kurfürstenstraße 58, 10785 Berlin, Deutschland","name":"Café Einstein Stammhaus","country_code":"DE"},"Comment":"Bester Apfelstrudel"},"type":"Feature"}]}"#;

const BEWERTUNGEN: &[u8] = br#"{"type":"FeatureCollection","features":[{"geometry":{"coordinates":[13.4049,52.52],"type":"Point"},"properties":{"date":"2026-04-20T18:00:00.000Z","five_star_rating_published":4,"google_maps_url":"http://maps.google.com/?cid=99","location":{"address":"Alexanderplatz, Berlin","name":"Fernsehturm","country_code":"DE"},"review_text_published":"Tolle Aussicht, lange Schlange."},"type":"Feature"}]}"#;

const BESCHRIFTET: &[u8] = br#"{"type":"FeatureCollection","features":[{"geometry":{"coordinates":[13.4132,52.5219],"type":"Point"},"properties":{"address":"Karl-Marx-Allee 1, 10178 Berlin","name":"Zuhause"},"type":"Feature"}]}"#;

const FAVORITEN: &[u8] = b"Titel,Notiz,URL,Tags,Kommentar\n,,,,\nMarkthalle Neun,Street Food Thursday,https://www.google.com/maps/place/Markthalle+Neun/data=!4m2!3m1!1s0x47a84e3b:0x1,,\n";

/// German watch history, as hoschi/all-personal-projects has it: the verb after the title, and
/// ads marked "Von Google Anzeigen".
const WIEDERGABEVERLAUF: &str = r#"[{
    "header": "YouTube",
    "title": "Bambu Lab P2S | Der beste 3D-Drucker jetzt noch BESSER?! (XXL Test) angesehen",
    "titleUrl": "https://www.youtube.com/watch?v=PVdxJm9LcAE",
    "subtitles": [{ "name": "mpoxDE", "url": "https://www.youtube.com/channel/UCJZnRJATAFN5rbXpewp7Vyw" }],
    "time": "2025-10-22T08:30:11.364Z",
    "products": ["YouTube"],
    "activityControls": ["YouTube-Wiedergabeverlauf"]
  }, {
    "header": "YouTube",
    "title": "David Hasselhoff x Nura - Looking for Schnitzel | Uber Eats angesehen",
    "titleUrl": "https://www.youtube.com/watch?v=b2mWrJUZ0Wo",
    "description": "Angesehen um 20:50",
    "time": "2024-11-13T19:50:47.432Z",
    "products": ["YouTube"],
    "details": [{ "name": "Von Google Anzeigen" }],
    "activityControls": ["Web- & App-Aktivitäten", "YouTube-Wiedergabeverlauf", "YouTube-Suchverlauf"]
  }, {
    "header": "YouTube",
    "title": "Hat Anzeigen auf der YouTube-Startseite angesehen",
    "time": "2025-06-04T15:58:06.730Z",
    "products": ["YouTube"],
    "details": [{ "name": "Von Google Anzeigen" }],
    "activityControls": ["Web- & App-Aktivitäten", "YouTube-Wiedergabeverlauf"]
  }]"#;

const ABOS: &[u8] = b"Kanal-ID,Kanal-URL,Kanaltitel\nUCJZnRJATAFN5rbXpewp7Vyw,http://www.youtube.com/channel/UCJZnRJATAFN5rbXpewp7Vyw,mpoxDE\n";

const GEMINI_DE: &str = r#"[{"header":"Gemini Apps","title":"Prompted Wie groß sollte eine Seed-Runde sein?","time":"2026-05-12T11:00:00.000Z","products":["Gemini Apps"],"activityControls":["Gemini-Apps-Aktivitäten"],"safeHtmlItem":[{"html":"<p>Meist 1–3 Mio. €.</p>"}]}]"#;

#[test]
fn a_german_takeout_files_every_product_it_has_under_the_profile_account() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "takeout-20260827T101010Z-001.zip",
        &[
            ("Takeout/Archiv_Übersicht.html", b"<html><body>Archiv</body></html>"),
            ("Takeout/Profil/Profil.json", PROFIL),
            ("Takeout/Profil/Profilbild.jpg", b"\xff\xd8\xff\xe0 me"),
            ("Takeout/Google Notizen/Einkaufsliste.json", NOTIZ),
            ("Takeout/Google Notizen/Einkaufsliste.html", b"<html><body>Einkaufsliste</body></html>"),
            ("Takeout/Google Notizen/2026-02-17T05_38_27.193+01_00.json", NOTIZ_MIT_BILD),
            ("Takeout/Google Notizen/19867134770.80bb5d7bbfd16af1.jpg", b"\xff\xd8\xff\xe0 whiteboard"),
            ("Takeout/Google Notizen/Labels.txt", b"Zuhause\n"),
            ("Takeout/Chrome/Verlauf.json", VERLAUF),
            ("Takeout/Chrome/Lesezeichen.html", LESEZEICHEN),
            ("Takeout/Chrome/Erweiterungen.json", br#"{"Extensions":[]}"#),
            ("Takeout/Maps (Meine Orte)/Gespeicherte Orte.json", GESPEICHERTE_ORTE.as_bytes()),
            ("Takeout/Maps (Meine Orte)/Bewertungen.json", BEWERTUNGEN),
            ("Takeout/Maps/Meine Orte mit Beschriftungen/Orte mit Beschriftungen.json", BESCHRIFTET),
            ("Takeout/Gespeichert/Favoriten.csv", FAVORITEN),
            ("Takeout/YouTube und YouTube Music/Verlauf/Wiedergabeverlauf.json", WIEDERGABEVERLAUF.as_bytes()),
            ("Takeout/YouTube und YouTube Music/Abos/Abos.csv", ABOS),
            ("Takeout/Meine Aktivitäten/Gemini Apps/MeineAktivitäten.json", GEMINI_DE.as_bytes()),
            (
                "Takeout/Meine Aktivitäten/Google Suche/MeineAktivitäten.json",
                br#"[{"header":"Suche","title":"Nach Seed-Runde gesucht","time":"2026-05-12T10:00:00.000Z","products":["Suche"]}]"#,
            ),
            ("Takeout/Location History (Timeline)/Records.json", br#"{"locations":[]}"#),
            ("Takeout/Discover/Mit „Folgen“ markiert.csv", b"Thema\nStartups\n"),
        ],
    );
    let report = connectors::import(&drive, "takeout", &export, "personal", None).unwrap();
    let info = report.info.join("\n");
    assert!(info.contains("Imported from this Takeout: YouTube, Gemini, Keep, Maps, Chrome."), "{info}");
    assert!(
        info.contains(
            "Not imported, Savant can't read these yet: Discover, Location History (Timeline), Meine Aktivitäten (except Gemini)."
        ),
        "{info}"
    );
    assert!(!info.contains("Profil") && !info.contains("Google Notizen"), "{info}");
    assert!(report.warnings.is_empty(), "{report:?}");

    let account = "alex@gmail.com";
    let keep = format!("/personal/keep/{account}");
    assert_eq!(
        files_under(&drive, &keep),
        [
            format!("{keep}/Einkaufsliste.md"),
            format!("{keep}/Whiteboard nach dem Pitch.md"),
            format!("{keep}/attachments/19867134770.80bb5d7bbfd16af1.jpg"),
        ]
    );
    assert!(read(&drive, &format!("{keep}/Einkaufsliste.md")).contains("Hafermilch\nKaffeebohnen"));
    assert!(read_all(&drive, &format!("/personal/chrome/{account}/history")).contains("[heise online - IT-News]"));
    assert!(read_all(&drive, &format!("/personal/bookmarks/{account}")).contains("tagesschau.de"));
    let maps = format!("/personal/maps/{account}");
    assert_eq!(
        files_under(&drive, &maps),
        [
            format!("{maps}/labeled places.md"),
            format!("{maps}/lists/Favoriten.md"),
            format!("{maps}/reviews.md"),
            format!("{maps}/saved places.md"),
        ]
    );
    assert!(read(&drive, &format!("{maps}/saved places.md")).contains("[Café Einstein Stammhaus]"));
    assert!(read(&drive, &format!("{maps}/reviews.md")).contains("★★★★☆ (4/5)"));
    let labeled = read(&drive, &format!("{maps}/labeled places.md"));
    assert!(labeled.contains("[Zuhause](") && labeled.contains(" — Karl-Marx-Allee 1, 10178 Berlin"), "{labeled}");
    assert!(read(&drive, &format!("{maps}/lists/Favoriten.md")).contains("[Markthalle Neun]"));
    let watched = read_all(&drive, &format!("/personal/youtube/{account}/watch history"));
    assert!(
        watched.contains("[Bambu Lab P2S | Der beste 3D-Drucker jetzt noch BESSER?! (XXL Test)](https://www.youtube.com/watch?v=PVdxJm9LcAE) — [mpoxDE]"),
        "the verb is gone: {watched}"
    );
    assert!(!watched.contains("Hasselhoff") && !watched.contains("Startseite"), "ads are left out: {watched}");
    assert!(read(&drive, &format!("/personal/youtube/{account}/subscriptions.md")).contains("[mpoxDE]"));
    assert!(read_all(&drive, &format!("/personal/gemini/{account}")).contains("Wie groß sollte eine Seed-Runde sein?"));

    let again = connectors::import(&drive, "takeout", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn each_product_reads_its_translated_takeout_on_its_own() {
    let (dir, drive) = new_drive();
    // Keep in German, Spanish, and under a name no table knows (found by what the notes look like).
    for (n, (zip_name, folder)) in
        [("de.zip", "Google Notizen"), ("es.zip", "Conservar"), ("unknown.zip", "Keep のメモ")].into_iter().enumerate()
    {
        let created = format!("166053881097900{n}");
        let note =
            String::from_utf8_lossy(NOTIZ).replace("Einkaufsliste", folder).replace("1660538810979000", &created);
        let export = zip(
            dir.path(),
            zip_name,
            &[
                ("Takeout/archive_browser.html", b"<html></html>"),
                (&format!("Takeout/{folder}/{folder}.json"), note.as_bytes()),
            ],
        );
        connectors::import(&drive, "keep", &export, "personal", None).unwrap_or_else(|e| panic!("{folder}: {e}"));
        assert!(drive.os_path(&common::p(&format!("/personal/keep/me/{folder}.md"))).is_file(), "{folder}");
    }

    let chrome = zip(
        dir.path(),
        "chrome-es.zip",
        &[("Takeout/archive_browser.html", b"<html></html>"), ("Takeout/Chrome/Historial.json", VERLAUF)],
    );
    connectors::import(&drive, "chrome", &chrome, "personal", None).unwrap();
    assert!(read_all(&drive, "/personal/chrome/me/history").contains("heise online"));

    let maps = zip(
        dir.path(),
        "maps-de.zip",
        &[
            ("Takeout/Archiv_Übersicht.html", b"<html></html>"),
            ("Takeout/Maps (Meine Orte)/Gespeicherte Orte.json", GESPEICHERTE_ORTE.as_bytes()),
            ("Takeout/Gespeichert/Favoriten.csv", FAVORITEN),
        ],
    );
    connectors::import(&drive, "google-maps", &maps, "personal", None).unwrap();
    assert_eq!(
        files_under(&drive, "/personal/maps/me"),
        ["/personal/maps/me/lists/Favoriten.md", "/personal/maps/me/saved places.md"]
    );

    let youtube = zip(
        dir.path(),
        "youtube-es.zip",
        &[(
            "Takeout/YouTube y YouTube Music/historial/historial-de-reproducciones.html",
            html_history(&[(
                "Has visto\u{a0}<a href=\"https://www.youtube.com/watch?v=kyj_FL1doyU\">Cómo levantar una ronda semilla</a><br><a href=\"https://www.youtube.com/channel/UC3\">Emprende</a><br>20 may 2026, 5:39:37\u{202f}p.m. GMT-03:00",
                "",
            )])
            .as_bytes(),
        )],
    );
    let report = connectors::import(&drive, "youtube", &youtube, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    assert!(read_all(&drive, "/personal/youtube/me/watch history").contains("[Cómo levantar una ronda semilla]"));

    // French My Activity: "Mon activité" with a no-break space, the Gemini folder translated.
    let gemini_html = gemini_block("Prompted Comment lever des fonds ?", "12 mai 2026, 14:05:33 UTC+02:00");
    let french = zip(
        dir.path(),
        "takeout-fr.zip",
        &[
            ("Takeout/archive_browser.html", b"<html></html>"),
            ("Takeout/Mon\u{a0}activité/Applications Gemini/MonActivité.html", gemini_html.as_bytes()),
        ],
    );
    let report = connectors::import(&drive, "takeout", &french, "personal", None).unwrap();
    let info = report.info.join("\n");
    assert!(info.contains("Imported from this Takeout: Gemini."), "{info}");
    assert!(!info.contains("activité"), "{info}");
    assert!(read_all(&drive, "/personal/gemini/me").contains("Comment lever des fonds ?"));
}

#[test]
fn a_big_file_in_a_folder_takeout_doesnt_name_isnt_read_to_tell_what_it_holds() {
    let (dir, drive) = new_drive();
    // An old Hangouts export: one big JSON file in a folder no table names. It's shaped like a
    // Keep note, so reading it would take the folder for Keep.
    let big = format!(
        r#"{{"title":"Hangouts","textContent":"{}","createdTimestampUsec":1660538810979000,"userEditedTimestampUsec":1660538810979000}}"#,
        "a".repeat(9 << 20)
    );
    let export = zip(
        dir.path(),
        "takeout.zip",
        &[
            ("Takeout/archive_browser.html", b"<html></html>"),
            ("Takeout/Hangouts/Hangouts.json", big.as_bytes()),
            ("Takeout/Keep/Einkaufsliste.json", NOTIZ),
        ],
    );
    drop(big);
    let report = connectors::import(&drive, "takeout", &export, "personal", None).unwrap();
    let info = report.info.join("\n");
    assert!(info.contains("Imported from this Takeout: Keep."), "{info}");
    assert!(info.contains("Savant can't read these yet: Hangouts."), "{info}");
    assert_eq!(files_under(&drive, "/personal/keep/me").len(), 1, "{report:?}");
}

// ---------------------------------------------------------------------------------------------
// 2 and 3. YouTube HTML history: dates in the account's language, ads, translated verbs

/// Takeout's HTML history page with one `outer-cell` per (body, caption).
fn html_history(entries: &[(&str, &str)]) -> String {
    let mut html = String::from(
        "<html><head><title>My Activity History</title><style type=\"text/css\">/**/</style></head><body><div class=\"mdl-grid\">",
    );
    for (body, details) in entries {
        html.push_str(&format!(
            "<div class=\"outer-cell mdl-cell mdl-cell--12-col mdl-shadow--2dp\"><div class=\"mdl-grid\"><div class=\"header-cell mdl-cell mdl-cell--12-col\"><p class=\"mdl-typography--title\">YouTube<br></p></div><div class=\"content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1\">{body}</div><div class=\"content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1 mdl-typography--text-right\"></div><div class=\"content-cell mdl-cell mdl-cell--12-col mdl-typography--caption\"><b>Products:</b><br>&emsp;YouTube<br>{details}<b>Why is this here?</b><br>&emsp;This activity was saved to your Google Account because the following settings were on:&nbsp;YouTube watch history.&nbsp;You can control these settings &nbsp;<a href=\"https://myaccount.google.com/activitycontrols\">here</a>.</div></div></div>"
        ));
    }
    html.push_str("</div></body></html>");
    html
}

fn watched(title: &str, id: &str, verb_before: &str, verb_after: &str, date: &str) -> String {
    format!(
        "{verb_before}<a href=\"https://www.youtube.com/watch?v={id}\">{title}</a>{verb_after}<br><a href=\"https://www.youtube.com/channel/UC3-dfVmlcFoeW_eJ_4jP3gw\">O Meu Canal de Games</a><br>{date}"
    )
}

#[test]
fn youtube_html_history_reads_dates_in_every_common_language_and_leaves_out_ads() {
    let (dir, drive) = new_drive();
    let cells = [
        // The real English cell: a no-break space after "Watched", a narrow one before AM.
        watched(
            "TOP 50: JOGOS QUE VOCÊ PRECISA JOGAR URGENTEMENTE",
            "kyj_FL1doyU",
            "Watched\u{a0}",
            "",
            "May 31, 2025, 11:48:41\u{202f}AM GMT-03:00",
        ),
        watched("Seed rounds explained", "aaaaaaaaaa1", "Watched\u{a0}", "", "12 Mar 2024, 14:05:33 GMT"),
        watched("Gründen in Berlin", "aaaaaaaaaa2", "", "&nbsp;angesehen", "27.08.2026, 20:04:54 MESZ"),
        watched("Cómo levantar capital", "aaaaaaaaaa3", "Has visto\u{a0}", "", "20 may 2026, 5:39:37 p.m. GMT-03:00"),
        watched("Come raccogliere fondi", "aaaaaaaaaa4", "Hai guardato\u{a0}", "", "12 mag 2026, 14:05:33 CEST"),
        watched("Hoe je geld ophaalt", "aaaaaaaaaa5", "", "&nbsp;bekeken", "15 jun 2026, 20:30:41 CEST"),
        watched("Como captar investimento", "aaaaaaaaaa6", "Assistiu a\u{a0}", "", "20 de abr. de 2026, 23:35:26 BRT"),
        watched("如何融资", "aaaaaaaaaa7", "Watched\u{a0}", "", "2026年7月30日 00:23:06 CEST"),
        watched("Lever des fonds", "aaaaaaaaaa8", "Vous avez regardé\u{a0}", "", "12 mai 2026, 09:14:00 UTC+02:00"),
        watched("Broken date", "aaaaaaaaaa9", "Watched\u{a0}", "", "sometime last week"),
    ];
    let mut entries: Vec<(&str, &str)> = cells.iter().map(|c| (c.as_str(), "")).collect();
    // Two real ads: a video ad, and ads on the home page (no link at all).
    let ad = "Watched\u{a0}<a href=\"https://www.youtube.com/watch?v=8xXC7ced_g4\">VALORANT ARES21 RETAKECINEMATIC 16x9 60 PT BR v02</a><br>Watched at 11:48\u{202f}AM<br>May 31, 2025, 11:48:17\u{202f}AM GMT-03:00";
    entries.push((ad, "<b>Details:</b><br>&emsp;From Google Ads<br>"));
    entries.push((
        "Viewed Ads On YouTube Homepage<br>May 31, 2025, 11:35:16\u{202f}PM GMT-03:00",
        "<b>Details:</b><br>&emsp;From Google Ads<br>",
    ));
    // The same in German: "Details" and "Von Google Anzeigen".
    let german_ad = watched("Werbung", "bbbbbbbbbb1", "", "&nbsp;angesehen", "27.08.2026, 20:05:00 MESZ");
    entries.push((&german_ad, "<b>Details:</b><br>&emsp;Von Google Anzeigen<br>"));
    let export = zip(
        dir.path(),
        "youtube.zip",
        &[("Takeout/YouTube and YouTube Music/history/watch-history.html", html_history(&entries).as_bytes())],
    );
    let report = connectors::import(&drive, "youtube", &export, "personal", None).unwrap();
    assert_eq!(report.warnings, ["Watch history: 1 entries couldn't be read (date format)"], "{report:?}");
    let history = read_all(&drive, "/personal/youtube/me/watch history");
    for title in [
        "TOP 50: JOGOS QUE VOCÊ PRECISA JOGAR URGENTEMENTE",
        "Seed rounds explained",
        "Gründen in Berlin",
        "Cómo levantar capital",
        "Come raccogliere fondi",
        "Hoe je geld ophaalt",
        "Como captar investimento",
        "如何融资",
        "Lever des fonds",
    ] {
        assert!(history.contains(&format!("[{title}](")), "{title} in {history}");
    }
    assert!(!history.contains("VALORANT") && !history.contains("Werbung"), "{history}");
    let entries: usize =
        history.lines().filter_map(|l| l.strip_prefix("entries: ")).map(|n| n.parse::<usize>().unwrap()).sum();
    assert_eq!(entries, 9, "{history}");
}

#[test]
fn youtube_json_ads_in_any_language_are_left_out_and_verbs_are_stripped() {
    let (dir, drive) = new_drive();
    let item = |title: &str, id: &str, details: &str| {
        format!(
            r#"{{"header":"YouTube","title":"{title}","titleUrl":"https://www.youtube.com/watch?v={id}","time":"2026-05-12T12:00:{s:02}.000Z","products":["YouTube"]{details}}}"#,
            s = id.len() % 60
        )
    };
    let items = [
        item("Has visto Cómo levantar una ronda semilla", "cccccccccc1", ""),
        item("Vous avez regardé 【REDIFF LIVE】Le VTubing en France Ft @TheGreatReview", "JD9lXAPYWRo", ""),
        item("Hai guardato Come raccogliere fondi", "cccccccccc2", ""),
        item("Pitch deck teardown angesehen", "cccccccccc3", ""),
        item("Annonce", "dddddddddd1", r#","details":[{"name":"Des annonces Google"}]"#),
        item("Anuncio", "dddddddddd2", r#","details":[{"name":"De anuncios de Google"}]"#),
        item("Anzeige angesehen", "dddddddddd3", r#","details":[{"name":"Von Google Anzeigen"}]"#),
        item("Annuncio", "dddddddddd4", r#","details":[{"name":"Da programmi pubblicitari Google"}]"#),
    ];
    let json = format!("[{}]", items.join(","));
    let export = zip(
        dir.path(),
        "youtube.zip",
        &[("Takeout/YouTube y YouTube Music/historial/historial-de-reproducciones.json", json.as_bytes())],
    );
    let report = connectors::import(&drive, "youtube", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let history = read_all(&drive, "/personal/youtube/me/watch history");
    for title in [
        "[Cómo levantar una ronda semilla](",
        "[【REDIFF LIVE】Le VTubing en France Ft @TheGreatReview](",
        "[Come raccogliere fondi](",
        "[Pitch deck teardown](",
    ] {
        assert!(history.contains(title), "{title} in {history}");
    }
    for ad in ["Annonce", "Anuncio", "Anzeige", "Annuncio"] {
        assert!(!history.contains(ad), "{ad} in {history}");
    }
}

#[test]
fn youtube_titles_that_start_or_end_like_a_verb_keep_those_words() {
    let (dir, drive) = new_drive();
    // In JSON the verb is part of the title: only one is taken off, the one before it.
    let json = r#"[{"header":"YouTube","title":"Watched Aktenzeichen XY: Zeugen gesucht","titleUrl":"https://www.youtube.com/watch?v=ffffffffff1","time":"2026-05-12T12:00:00.000Z","products":["YouTube"]}]"#;
    // In HTML the verb is outside the link, whose text is the whole title.
    let cells = [
        watched(
            "Viewed from Space: The Great Wall",
            "ffffffffff2",
            "Watched\u{a0}",
            "",
            "May 12, 2026, 9:14:00 AM PDT",
        ),
        watched("Seed rounds angesehen", "ffffffffff3", "", "&nbsp;angesehen", "27.08.2026, 20:04:54 MESZ"),
    ];
    let html = html_history(&cells.iter().map(|c| (c.as_str(), "")).collect::<Vec<_>>());
    let export = zip(
        dir.path(),
        "youtube.zip",
        &[
            ("Takeout/YouTube and YouTube Music/history/watch-history.json", json.as_bytes()),
            ("Takeout/YouTube and YouTube Music/history/Wiedergabeverlauf.html", html.as_bytes()),
        ],
    );
    connectors::import(&drive, "youtube", &export, "personal", None).unwrap();
    let history = read_all(&drive, "/personal/youtube/me/watch history");
    for title in
        ["[Aktenzeichen XY: Zeugen gesucht](", "[Viewed from Space: The Great Wall](", "[Seed rounds angesehen]("]
    {
        assert!(history.contains(title), "{title} in {history}");
    }
}

#[test]
fn youtube_music_searches_are_filed_as_searches() {
    let (dir, drive) = new_drive();
    let json = r#"[{"header":"YouTube Music","title":"Searched for lofi beats","titleUrl":"https://music.youtube.com/search?q=lofi+beats","time":"2026-05-12T12:00:00.000Z","products":["YouTube"]}]"#;
    let export = zip(
        dir.path(),
        "youtube.zip",
        &[("Takeout/YouTube and YouTube Music/history/search-history.json", json.as_bytes())],
    );
    connectors::import(&drive, "youtube", &export, "personal", None).unwrap();
    let files = files_under(&drive, "/personal/youtube/me");
    assert!(!files.is_empty() && files.iter().all(|f| f.contains("/search history/")), "{files:?}");
    let searches = read_all(&drive, "/personal/youtube/me/search history");
    assert!(
        searches.contains("Searched [“lofi beats”](https://music.youtube.com/search?q=lofi+beats) · YouTube Music"),
        "{searches}"
    );
}

#[test]
fn a_takeout_whose_youtube_history_cant_be_read_doesnt_claim_it_was_imported() {
    let (dir, drive) = new_drive();
    let html =
        html_history(&[(&watched("Unreadable", "eeeeeeeeee1", "Watched\u{a0}", "", "the day before yesterday"), "")]);
    let export = zip(
        dir.path(),
        "takeout.zip",
        &[
            ("Takeout/archive_browser.html", b"<html></html>"),
            ("Takeout/YouTube and YouTube Music/history/watch-history.html", html.as_bytes()),
            ("Takeout/Keep/Einkaufsliste.json", NOTIZ),
        ],
    );
    let report = connectors::import(&drive, "takeout", &export, "personal", None).unwrap();
    let info = report.info.join("\n");
    assert!(info.contains("Imported from this Takeout: Keep."), "{info}");
    assert!(info.contains("Found but couldn't import anything from: YouTube"), "{info}");
    assert!(
        report.warnings.iter().any(|w| w == "YouTube: Watch history: 1 entries couldn't be read (date format)"),
        "{report:?}"
    );
}

#[test]
fn a_gmt_time_in_a_video_title_doesnt_make_an_indian_history_irish() {
    let (dir, drive) = new_drive();
    let file = "Takeout/YouTube and YouTube Music/history/watch-history.html";
    let page = |cells: &[&String]| html_history(&cells.iter().map(|c| (c.as_str(), "")).collect::<Vec<_>>());
    let seed = watched("Seed rounds explained", "aaaaaaaaaa2", "Watched\u{a0}", "", "13 May 2026, 23:30:00 IST");
    let export = zip(dir.path(), "takeout-1.zip", &[(file, page(&[&seed]).as_bytes())]);
    connectors::import(&drive, "youtube", &export, "personal", None).unwrap();

    // A newer Takeout: the same entry, and a new video whose title ends with a time in GMT. Every
    // date is still India's, so the entry keeps its time and isn't added again.
    let live =
        watched("India vs England LIVE 9:30 GMT", "aaaaaaaaaa1", "Watched\u{a0}", "", "14 May 2026, 14:05:33 IST");
    let export = zip(dir.path(), "takeout-2.zip", &[(file, page(&[&live, &seed]).as_bytes())]);
    connectors::import(&drive, "youtube", &export, "personal", None).unwrap();
    let history = read_all(&drive, "/personal/youtube/me/watch history");
    let entries: usize =
        history.lines().filter_map(|l| l.strip_prefix("entries: ")).map(|n| n.parse::<usize>().unwrap()).sum();
    assert_eq!(entries, 2, "{history}");
}

// ---------------------------------------------------------------------------------------------
// 4, 12 and 18. Gemini: dates and verbs in other languages, absurd offsets

fn gemini_block(title: &str, date: &str) -> String {
    format!(
        "<div class=\"outer-cell mdl-cell mdl-cell--12-col mdl-shadow--2dp\"><div class=\"mdl-grid\"><div class=\"header-cell mdl-cell mdl-cell--12-col\"><p class=\"mdl-typography--title\">Gemini Apps<br></p></div><div class=\"content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1\">{title}<br>{date}<br><p>Una risposta.</p></div><div class=\"content-cell mdl-cell mdl-cell--6-col mdl-typography--body-1 mdl-typography--text-right\"></div><div class=\"content-cell mdl-cell mdl-cell--12-col mdl-typography--caption\"><b>Produtos:</b><br>&emsp;Gemini Apps<br></div></div></div>"
    )
}

#[test]
fn gemini_html_dates_and_prompts_read_in_other_languages() {
    let (dir, drive) = new_drive();
    let html = [
        gemini_block("Prompted&nbsp;Quanto dovrei raccogliere?", "12 mag 2026, 14:05:33 CEST"),
        gemini_block("Consultaste ¿Cuánto debería levantar?", "20 may 2026, 5:39:37 p.m. GMT-03:00"),
        gemini_block("Prompted Quanto devo captar?", "20 de abr. de 2026, 23:35:26 BRT"),
        gemini_block("Prompt gesendet: Wie viel soll ich aufnehmen?", "27.08.2026, 20:04:54 MESZ"),
        gemini_block("Какой раунд мне нужен?", "12 мая 2026 г., 14:05:33 MSK"),
        // An offset nobody has: the entry is skipped, nothing overflows.
        gemini_block("Prompted Overflow?", "May 12, 2026, 9:14:00 AM GMT+99999999"),
    ]
    .concat();
    let export = zip(
        dir.path(),
        "takeout.zip",
        &[("Takeout/My Activity/Gemini Apps/MyActivity.html", format!("<html><body>{html}</body></html>").as_bytes())],
    );
    let report = connectors::import(&drive, "gemini", &export, "personal", None).unwrap();
    assert_eq!(report.warnings, ["1 activity entries couldn't be read and were skipped"], "{report:?}");
    let all = read_all(&drive, "/personal/gemini/me");
    for prompt in [
        "**You** · ",
        "\nQuanto dovrei raccogliere?\n",
        "\n¿Cuánto debería levantar?\n",
        "\nQuanto devo captar?\n",
        "\nWie viel soll ich aufnehmen?\n",
        "\nКакой раунд мне нужен?\n",
    ] {
        assert!(all.contains(prompt), "{prompt:?} in {all}");
    }
    assert!(!all.contains("Consultaste") && !all.contains("Prompt gesendet"), "{all}");
}

#[test]
fn prompts_an_earlier_version_saved_with_their_translated_verb_arent_added_again() {
    let (dir, drive) = new_drive();
    let title = "Gefragt Wie groß sollte eine Seed-Runde sein?";
    let json = format!(
        r#"[{{"header":"Gemini Apps","title":"{title}","time":"2026-05-12T11:00:00.000Z","products":["Gemini Apps"],"safeHtmlItem":[{{"html":"<p>Meist 1–3 Mio. €.</p>"}}]}}]"#
    );
    let export =
        zip(dir.path(), "takeout.zip", &[("Takeout/My Activity/Gemini Apps/MyActivity.json", json.as_bytes())]);
    connectors::import(&drive, "gemini", &export, "personal", None).unwrap();
    // How earlier versions saved it: the title whole, verb and all, its id made from that.
    let [month] = &state_files(&drive, "gemini gemini personal me ")[..] else { panic!("one month saved") };
    rewrite_saved(month, |saved| {
        let id = saved.keys().next().unwrap().clone();
        let mut entry = saved.remove(&id).unwrap();
        let at = id.split('|').next().unwrap().to_owned();
        let text = entry["text"].as_str().unwrap().replacen("Wie groß", title, 1);
        entry["text"] = text.into();
        saved.insert(format!("{at}|{:016x}", stable_hash(title.as_bytes())), entry);
    });
    let [day] = &files_under(&drive, "/personal/gemini/me")[..] else { panic!("one day") };
    let old = read(&drive, day).replacen("\nWie groß", &format!("\n{title}"), 1);
    fs::write(drive.os_path(&p(day)), old).unwrap();

    connectors::import(&drive, "gemini", &export, "personal", None).unwrap();
    let text = read(&drive, day);
    assert!(text.contains("prompts: 1") && !text.contains("Gefragt"), "{text}");
    assert_eq!(text.matches("Wie groß sollte eine Seed-Runde sein?").count(), 1, "{text}");
    let again = connectors::import(&drive, "gemini", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

// ---------------------------------------------------------------------------------------------
// 5, 6 and 13. WhatsApp

/// A Mexican Android export (JulianEmirGR/symmetrical-octo-umbrella#2, names replaced): day
/// first, no number over 12, a 12-hour clock with "p. m.".
const MEXICAN_CHAT: &str = "06/02/25 3:56\u{202f}p.\u{202f}m. - Los mensajes y las llamadas están cifrados de extremo a extremo. Nadie fuera de este chat, ni siquiera WhatsApp, puede leerlos ni escucharlos. Toca para obtener más información.
07/02/25 11:46\u{202f}p.\u{202f}m. - Ana✨: Hola
07/02/25 11:46\u{202f}p.\u{202f}m. - Beto: Pero si claro que sí
08/02/25 12:00\u{202f}a.\u{202f}m. - Beto: …
08/02/25 8:26\u{202f}p.\u{202f}m. - Beto: <Multimedia omitido>
08/02/25 10:34\u{202f}p.\u{202f}m. - Beto: Se eliminó este mensaje.
09/02/25 4:15\u{202f}p.\u{202f}m. - Ana✨: Garcías <Se editó este mensaje.>
10/02/25 1:54\u{202f}p.\u{202f}m. - Beto: null
";

#[test]
fn a_short_latin_american_chat_reads_day_first_with_a_12_hour_clock() {
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "chat.zip", &[("Chat de WhatsApp con Beto.txt", MEXICAN_CHAT.as_bytes())]);
    connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    assert_eq!(files_under(&drive, "/personal/whatsapp/me"), ["/personal/whatsapp/me/Beto/2025.md"]);
    let year = read(&drive, "/personal/whatsapp/me/Beto/2025.md");
    for expected in [
        "## Thursday 6 February",
        "## Friday 7 February\n\n- 23:46 · **Ana✨**: Hola",
        "## Saturday 8 February\n\n- 00:00 · **Beto**: …",
        "- 20:26 · **Beto**: _Multimedia omitido_",
        "## Monday 10 February\n\n- 13:54 · **Beto**: _view-once photo or video (not in the export)_",
    ] {
        assert!(year.contains(expected), "{expected} in {year}");
    }
    assert!(!year.contains("June"), "{year}");
}

#[test]
fn iphone_chats_in_other_languages_keep_their_attachments_and_senders() {
    let (dir, drive) = new_drive();
    let chat = "[17.07.26, 09:57:50] Sarah Chen: \u{200e}Nachrichten und Anrufe sind Ende-zu-Ende-verschlüsselt.
[17.07.26, 09:57:57] Alex: \u{200e}<Anhang: 00003018-PHOTO-2026-07-17-09-57-57.jpg>
[17.07.26, 09:58:10] Sarah Chen: \u{200e}<adjunto: 00003019-term sheet.pdf>
[17.07.26, 09:58:20] Alex: \u{200e}<pie\u{300}ce jointe : 00003020-AUDIO-2026-07-17-09-58-20.opus>
[17.07.26, 09:58:30] Sarah Chen: \u{200e}Bild weggelassen
[17.07.26, 09:58:40] Alex: \u{200e}imagem ocultada
[17.07.26, 09:59:00] Sarah Chen: \u{200e}Verpasster Sprachanruf
[17.07.26, 09:59:30] Sarah Chen: Das ist ausgeschlossen
";
    let export = zip(
        dir.path(),
        "WhatsApp Chat - Sarah Chen.zip",
        &[
            ("_chat.txt", chat.as_bytes()),
            ("00003018-PHOTO-2026-07-17-09-57-57.jpg", b"\xff\xd8 photo"),
            ("00003019-term sheet.pdf", &common::pdf_with_text("Term sheet")),
            ("00003020-AUDIO-2026-07-17-09-58-20.opus", b"OggS voice"),
        ],
    );
    let report = connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let base = "/personal/whatsapp/me/Sarah Chen";
    let year = read(&drive, &format!("{base}/2026.md"));
    for expected in [
        "· _Nachrichten und Anrufe sind Ende-zu-Ende-verschlüsselt._",
        "**Alex**: [00003018-PHOTO-2026-07-17-09-57-57.jpg](media/00003018-PHOTO-2026-07-17-09-57-57.jpg)",
        "**Sarah Chen**: [00003019-term sheet.pdf](media/00003019-term%20sheet.pdf)",
        "**Alex**: [00003020-AUDIO-2026-07-17-09-58-20.opus](media/00003020-AUDIO-2026-07-17-09-58-20.opus)",
        "**Sarah Chen**: _Bild weggelassen_",
        "**Alex**: _imagem ocultada_",
        "- 09:59 · **Sarah Chen**: Verpasster Sprachanruf",
        "**Sarah Chen**: Das ist ausgeschlossen",
    ] {
        assert!(year.contains(expected), "{expected} in {year}");
    }
    assert_eq!(files_under(&drive, &format!("{base}/media")).len(), 3);
}

#[test]
fn android_left_out_media_is_marked_in_any_language() {
    let (dir, drive) = new_drive();
    let chat = "17/07/2026, 09:00 - Lena: <Medien ausgeschlossen>
17/07/2026, 09:01 - Lena: <Médias omis>
17/07/2026, 09:02 - Lena: <Media weggelaten>
17/07/2026, 09:03 - Lena: <View once video omitted>
17/07/2026, 09:04 - Lena: <Se editó este mensaje.>
";
    let export = zip(dir.path(), "chat.zip", &[("WhatsApp-Chat mit Lena.txt", chat.as_bytes())]);
    connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    let year = read(&drive, "/personal/whatsapp/me/Lena/2026.md");
    for expected in [
        "**Lena**: _Medien ausgeschlossen_",
        "**Lena**: _Médias omis_",
        "**Lena**: _Media weggelaten_",
        "**Lena**: _View once video omitted_",
        "**Lena**: <Se editó este mensaje.>",
    ] {
        assert!(year.contains(expected), "{expected} in {year}");
    }
}

#[test]
fn chats_whose_names_clean_up_the_same_get_their_own_folders() {
    let (dir, drive) = new_drive();
    let text = |who: &str| format!("12/05/2026, 09:00 - {who}: hi from {who}\n");
    let mom_q = zip(dir.path(), "a.zip", &[("WhatsApp Chat with Mom?.txt", text("Mom?").as_bytes())]);
    let mom_star = zip(dir.path(), "b.zip", &[("WhatsApp Chat with Mom*.txt", text("Mom*").as_bytes())]);
    // The same contact exported from an iPhone (accent decomposed) and from Android (composed).
    let jose_nfd = zip(dir.path(), "c.zip", &[("WhatsApp Chat with Jose\u{301}.txt", text("Jose\u{301}").as_bytes())]);
    let jose_nfc =
        zip(dir.path(), "d.zip", &[("WhatsApp Chat with José.txt", "13/05/2026, 10:00 - José: later\n".as_bytes())]);
    for export in [&mom_q, &mom_star, &jose_nfd, &jose_nfc, &mom_q, &mom_star] {
        connectors::import(&drive, "whatsapp", export, "personal", None).unwrap();
    }
    let files = files_under(&drive, "/personal/whatsapp/me");
    assert_eq!(files.len(), 3, "{files:?}");
    assert!(read(&drive, "/personal/whatsapp/me/Mom/2026.md").contains("hi from Mom?"));
    assert!(read(&drive, "/personal/whatsapp/me/Mom (2)/2026.md").contains("hi from Mom*"));
    let jose = files.iter().find(|f| f.contains("Jos")).unwrap();
    let both = read(&drive, jose);
    assert!(both.contains("hi from") && both.contains("later"), "one chat: {both}");
}

#[test]
fn iphone_notices_in_a_chat_with_one_person_arent_their_messages() {
    let (dir, drive) = new_drive();
    let chat = "[12/05/2026, 09:00:00] Sarah Chen: \u{200e}Messages and calls are end-to-end encrypted. No one outside of this chat, not even WhatsApp, can read or listen to them.
[12/05/2026, 09:01:00] Sarah Chen: Hi Alex
[12/05/2026, 09:02:00] Sarah Chen: \u{200e}You blocked this contact. Tap to unblock.
[12/05/2026, 09:03:00] Sarah Chen: \u{200e}Your security code with Sarah Chen changed. Tap to learn more.
[12/05/2026, 09:04:00] Sarah Chen: \u{200e}image omitted
";
    let export = zip(dir.path(), "WhatsApp Chat - Sarah Chen.zip", &[("_chat.txt", chat.as_bytes())]);
    connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    let year = read(&drive, "/personal/whatsapp/me/Sarah Chen/2026.md");
    for expected in [
        "- 09:01 · **Sarah Chen**: Hi Alex",
        "- 09:02 · _You blocked this contact. Tap to unblock._",
        "- 09:03 · _Your security code with Sarah Chen changed. Tap to learn more._",
        "- 09:04 · **Sarah Chen**: _image omitted_",
    ] {
        assert!(year.contains(expected), "{expected} in {year}");
    }
}

#[test]
fn an_iphone_contacts_location_missed_call_and_poll_keep_their_sender() {
    let (dir, drive) = new_drive();
    let chat = "[12/05/2026, 09:14:00] Sarah Chen: \u{200e}Messages and calls are end-to-end encrypted. No one outside of this chat, not even WhatsApp, can read or listen to them.
[12/05/2026, 09:14:05] Sarah Chen: Where are you?
[12/05/2026, 09:15:00] Alex Morgan: On my way
[12/05/2026, 09:16:00] Sarah Chen: \u{200e}Location: https://maps.google.com/?q=52.52,13.40
[12/05/2026, 09:16:30] Sarah Chen: \u{200e}Standort: https://maps.google.com/?q=52.53,13.41
[12/05/2026, 09:17:00] Sarah Chen: \u{200e}Missed voice call
[12/05/2026, 09:18:00] Sarah Chen: \u{200e}This message was deleted.
[12/05/2026, 09:19:00] Sarah Chen: \u{200e}POLL:
Lunch?
\u{200e}OPTION: Pizza (1 vote)
\u{200e}OPTION: Sushi (0 votes)
[12/05/2026, 09:20:00] Sarah Chen: \u{200e}Disappearing messages were turned off. Tap to change.
[12/05/2026, 09:21:00] Sarah Chen: \u{200e}You unblocked this contact.
";
    let export = zip(dir.path(), "WhatsApp Chat - Sarah Chen.zip", &[("_chat.txt", chat.as_bytes())]);
    connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    let year = read(&drive, "/personal/whatsapp/me/Sarah Chen/2026.md");
    for expected in [
        "- 09:14 · _Messages and calls are end-to-end encrypted.",
        "- 09:16 · **Sarah Chen**: Location: https://maps.google.com/?q=52.52,13.40",
        "- 09:16 · **Sarah Chen**: Standort: https://maps.google.com/?q=52.53,13.41",
        "- 09:17 · **Sarah Chen**: Missed voice call",
        "- 09:18 · **Sarah Chen**: This message was deleted.",
        "- 09:19 · **Sarah Chen**: POLL:\n  Lunch?\n  OPTION: Pizza (1 vote)",
        "- 09:20 · _Disappearing messages were turned off. Tap to change._",
        "- 09:21 · _You unblocked this contact._",
    ] {
        assert!(year.contains(expected), "{expected} in {year}");
    }
}

#[test]
fn a_link_in_angle_brackets_is_text_not_an_attachment() {
    let (dir, drive) = new_drive();
    let chat = "12/05/2026, 09:00 - Sarah: The deck is here <https://example.com/deck.pdf> see you at 10\n\
12/05/2026, 09:01 - Alex: <mailto:alex@example.com> works too\n";
    let export = zip(dir.path(), "chat.zip", &[("WhatsApp Chat with Sarah.txt", chat.as_bytes())]);
    connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    let year = read(&drive, "/personal/whatsapp/me/Sarah/2026.md");
    assert!(year.contains("**Sarah**: The deck is here <https://example.com/deck.pdf> see you at 10"), "{year}");
    assert!(year.contains("**Alex**: <mailto:alex@example.com> works too"), "{year}");
    assert!(!year.contains("not in the export"), "{year}");
}

const WHATSAPP_KEY: &str = "whatsapp personal me";

/// Rewrites how a WhatsApp chat's messages were saved the way versions before accents were
/// composed saved them: the chat known by `old_id` (its name as written, lowercased), and the
/// message `author` sent at `at` under an id made from `author_as_written`.
fn saved_before_composing(
    drive: &savant_core::Drive,
    id: &str,
    old_id: &str,
    at: &str,
    author: &str,
    author_as_written: &str,
) {
    let mut state = SourceState::load(drive, WHATSAPP_KEY).unwrap();
    let item = state.items.remove(id).unwrap();
    state.items.insert(old_id.to_owned(), item);
    state.save(drive, WHATSAPP_KEY).unwrap();
    let [saved] = &state_files(drive, &format!("chat {WHATSAPP_KEY} {id} "))[..] else { panic!("one year saved") };
    let message = |name: &str| format!("{:016x}-1", stable_hash(format!("{at}|{name}").as_bytes()));
    rewrite_saved(saved, |lines| {
        let mut line = lines.remove(&message(author)).unwrap();
        line["who"] = author_as_written.into();
        lines.insert(message(author_as_written), line);
    });
    // Named for the chat's id: "chat <key> <hash of the key> 2026.json".
    let old_key = format!("{WHATSAPP_KEY} {old_id}");
    let year = saved.file_name().unwrap().to_string_lossy().rsplit(' ').next().unwrap().to_owned();
    let renamed = format!("chat {old_key} {:016x} {year}", stable_hash(old_key.as_bytes()));
    fs::rename(saved, drive.state_dir().join(renamed)).unwrap();
}

#[test]
fn a_chat_saved_under_its_decomposed_name_keeps_its_folder_and_messages_after_an_upgrade() {
    let (dir, drive) = new_drive();
    // An iPhone wrote the contact's name (and so the chat's) with its accent decomposed.
    let chat = "12/05/2026, 09:00 - Jose\u{301}: hola\n12/05/2026, 09:01 - Alex: hi\n";
    let export = zip(dir.path(), "chat.zip", &[("WhatsApp Chat with Jose\u{301}.txt", chat.as_bytes())]);
    connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    saved_before_composing(&drive, "josé", "jose\u{301}", "2026-05-12 09:00:00", "José", "Jose\u{301}");
    let before = files_under(&drive, "/personal/whatsapp/me");

    let report = connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    assert_eq!(files_under(&drive, "/personal/whatsapp/me"), before, "{report:?}");
    let year = read(&drive, &before[0]);
    assert!(year.contains("messages: 2") && year.matches("hola").count() == 1, "{year}");
    assert_eq!((report.added, report.updated), (0, 0), "{report:?}");
}

#[test]
fn messages_saved_under_a_decomposed_authors_name_arent_added_again_after_an_upgrade() {
    let (dir, drive) = new_drive();
    // A group with a plain name; one member's name is written decomposed.
    let chat = "12/05/2026, 09:00 - Jose\u{301}: hola\n12/05/2026, 09:01 - Alex: hi\n";
    let export = zip(dir.path(), "chat.zip", &[("WhatsApp Chat with Family.txt", chat.as_bytes())]);
    connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    saved_before_composing(&drive, "family", "family", "2026-05-12 09:00:00", "José", "Jose\u{301}");

    connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    let year = read(&drive, "/personal/whatsapp/me/Family/2026.md");
    assert!(year.contains("messages: 2") && year.matches("hola").count() == 1, "{year}");
    let again = connectors::import(&drive, "whatsapp", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn chats_an_earlier_version_filed_in_one_folder_get_their_own() {
    let (dir, drive) = new_drive();
    let text = |who: &str| format!("12/05/2026, 09:00 - {who}: hi from {who}\n");
    let mom_q = zip(dir.path(), "a.zip", &[("WhatsApp Chat with Mom?.txt", text("Mom?").as_bytes())]);
    let mom_star = zip(dir.path(), "b.zip", &[("WhatsApp Chat with Mom*.txt", text("Mom*").as_bytes())]);
    for export in [&mom_q, &mom_star] {
        connectors::import(&drive, "whatsapp", export, "personal", None).unwrap();
    }
    // How earlier versions filed them: both in Mom/, holding whichever was imported last.
    let base = "/personal/whatsapp/me";
    let mut state = SourceState::load(&drive, WHATSAPP_KEY).unwrap();
    for item in state.items.values_mut() {
        item.path = format!("{base}/Mom");
    }
    state.save(&drive, WHATSAPP_KEY).unwrap();
    let second = drive.os_path(&p(&format!("{base}/Mom (2)")));
    fs::rename(second.join("2026.md"), drive.os_path(&p(&format!("{base}/Mom/2026.md")))).unwrap();
    fs::remove_dir(second).unwrap();

    let mut counts = Vec::new();
    for _ in 0..2 {
        for export in [&mom_q, &mom_star] {
            let report = connectors::import(&drive, "whatsapp", export, "personal", None).unwrap();
            counts.push((report.added, report.updated));
        }
    }
    let files = files_under(&drive, base);
    assert_eq!(files.len(), 2, "{files:?}");
    let all = read_all(&drive, base);
    assert!(all.contains("hi from Mom?") && all.contains("hi from Mom*"), "{all}");
    assert_eq!(counts[2..], [(0, 0), (0, 0)], "importing again changes nothing: {counts:?}");
}

// ---------------------------------------------------------------------------------------------
// 7. X long posts

#[test]
fn x_long_posts_keep_their_whole_text_from_note_tweets() {
    let (dir, drive) = new_drive();
    let tweets = r#"window.YTD.tweets.part0 = [{"tweet": {"edit_info": {"initial": {"editTweetIds": ["1811234567890123456"],"editableUntil": "2026-07-12T03:50:07.000Z","editsRemaining": "5","isEditEligible": true}},"retweeted": false,"source": "<a href=\"https://mobile.twitter.com\" rel=\"nofollow\">Twitter Web App</a>","entities": {"hashtags": [],"symbols": [],"user_mentions": [],"urls": [{"url": "https://t.co/Qx1","expanded_url": "https://x.com/alexm/status/1811234567890123456","display_url": "x.com/alexm/status/1…","indices": ["283","306"]}]},"display_text_range": ["0","306"],"favorite_count": "3","id_str": "1811234567890123456","truncated": false,"retweet_count": "0","id": "1811234567890123456","possibly_sensitive": false,"created_at": "Sun Jul 12 02:50:07 +0000 2026","favorited": false,"full_text": "How we priced our seed round, in one thread. First, dilution: we started from the 18 months of runway we needed and worked back to the round size, then asked what share of the company that was worth giving up for it. Second, the cap… https://t.co/Qx1","lang": "en"}},
{"tweet": {"id_str": "1811234567890123457","id": "1811234567890123457","created_at": "Sun Jul 12 09:00:00 +0000 2026","full_text": "Short and sweet.","entities": {"urls": []}}}]"#;
    let notes = r#"window.YTD.note_tweet.part0 = [{"noteTweet": {"noteTweetId": "1811234567712345678","updatedAt": "2026-07-12T02:50:07.000Z","lifecycle": {"value": "1","name": "Active","originalName": "Active","annotations": {}},"createdAt": "2026-07-12T02:50:07.000Z","core": {"styletags": [],"urls": [{"shortUrl": "https://t.co/Zz9","expandedUrl": "https://savant.ai/seed","displayUrl": "savant.ai/seed"}],"text": "How we priced our seed round, in one thread. First, dilution: we started from the 18 months of runway we needed and worked back to the round size, then asked what share of the company that was worth giving up for it. Second, the cap table: keep a pool for the first ten hires. Third, the lead: pick the partner, not the brand. Notes at https://t.co/Zz9","mentions": [],"cashtags": [],"hashtags": []}}}]"#;
    let export = zip(
        dir.path(),
        "twitter-2026-07-20.zip",
        &[
            (
                "data/account.js",
                br#"window.YTD.account.part0 = [{"account": {"accountId": "42", "username": "alexm"}}]"#,
            ),
            ("data/tweets.js", tweets.as_bytes()),
            ("data/note-tweet.js", notes.as_bytes()),
        ],
    );
    connectors::import(&drive, "x", &export, "personal", None).unwrap();
    let posts = read(&drive, "/personal/x/alexm/posts/2026-07.md");
    assert!(
        posts.contains("Third, the lead: pick the partner, not the brand. Notes at https://savant.ai/seed"),
        "{posts}"
    );
    assert!(!posts.contains("the cap…"), "{posts}");
    assert!(posts.contains("Short and sweet."), "{posts}");
}

// ---------------------------------------------------------------------------------------------
// 8, 15 and 16. Evernote 10 and 11

/// Trilium's Formatting.enex (Evernote 11.21.5): tasks beside the content, their group's place
/// marked in it, and the new checklists.
const TASKS_ENEX: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE en-export SYSTEM "http://xml.evernote.com/pub/evernote-export4.dtd">
<en-export export-date="20260626T212144Z" application="Evernote" version="11.21.5">
  <note>
    <title>Formatting</title>
    <created>20260626T211000Z</created>
    <updated>20260626T211527Z</updated>
    <content>
      <![CDATA[<?xml version="1.0" encoding="UTF-8" standalone="no"?>
<!DOCTYPE en-note SYSTEM "http://xml.evernote.com/pub/enml2.dtd"><en-note><div>Before the tasks</div><div style="--en-task-group:true; --en-id:f6a92a27-4f38-41e4-a427-5b9d43d156bc;--en-content-hash:320401613e001d1e2f75fccc788323aa;-webkit-user-modify:read-only;-moz-user-modify:read-only;user-modify:read-only;border-radius:3px;border:1px solid rgba(182,182,182,0.09);background:rgba(174,174,174,0.09);overflow:hidden;color:#868686"><div style="background:rgba(182,182,182,0.09) no-repeat 6px 6px url(&quot;data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=&quot;);padding:8px 38px;font-weight:600">Content not supported</div></div><div>After the tasks</div><ul style="--en-todo:true;"><li style="--en-checked:false;"><div>Checkbox</div></li><ul style="--en-todo:true;"><li style="--en-checked:false;"><div>Sub</div></li></ul><li style="--en-checked:true;"><div>Checked</div></li></ul></en-note>]]>
    </content>
    <task>
      <title>Task</title>
      <created>20260626T211511Z</created>
      <updated>20260626T211518Z</updated>
      <taskStatus>open</taskStatus>
      <taskFlag>false</taskFlag>
      <sortWeight>B</sortWeight>
      <noteLevelID>9b6efd38-1c42-41ba-82a5-5a130afa83f6</noteLevelID>
      <taskGroupNoteLevelID>f6a92a27-4f38-41e4-a427-5b9d43d156bc</taskGroupNoteLevelID>
      <repeatAfterCompletion>false</repeatAfterCompletion>
      <statusUpdated>20260626T211511Z</statusUpdated>
      <creator>83639451</creator>
      <lastEditor>83639451</lastEditor>
    </task>
    <task>
      <title> Another task</title>
      <created>20260626T211518Z</created>
      <updated>20260626T211527Z</updated>
      <taskStatus>completed</taskStatus>
      <taskFlag>true</taskFlag>
      <sortWeight>J</sortWeight>
      <noteLevelID>5b254a4a-d653-4b7f-96fb-2e614589a352</noteLevelID>
      <taskGroupNoteLevelID>f6a92a27-4f38-41e4-a427-5b9d43d156bc</taskGroupNoteLevelID>
      <dueDate>20260701T120000Z</dueDate>
      <dueDateUIOption>date_only</dueDateUIOption>
      <repeatAfterCompletion>false</repeatAfterCompletion>
      <statusUpdated>20260626T211518Z</statusUpdated>
      <creator>83639451</creator>
      <lastEditor>83639451</lastEditor>
    </task>
  </note>
</en-export>
"#;

#[test]
fn evernote_tasks_and_ticked_checklist_items_are_kept() {
    let (dir, drive) = new_drive();
    common::write(dir.path(), "Notebook.enex", TASKS_ENEX.as_bytes());
    let report = connectors::import(&drive, "evernote", &dir.path().join("Notebook.enex"), "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let note = read(&drive, "/personal/evernote/me/Notebook/Formatting.md");
    let due = chrono::DateTime::parse_from_rfc3339("2026-07-01T12:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d")
        .to_string();
    let tasks = format!("Before the tasks\n☐ Task\n☑ Another task · due {due} · flagged\nAfter the tasks");
    assert!(note.contains(&tasks), "the tasks sit where their group is: {note}");
    assert!(note.contains("☐ Checkbox") && note.contains("☐ Sub") && note.contains("☑ Checked"), "{note}");
    assert!(!note.contains("Content not supported"), "{note}");
}

fn enex(notes: &[(&str, &str, Option<&[u8]>)]) -> String {
    use base64_free::encode;
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<en-export application=\"Evernote\" version=\"10.105.4\">\n",
    );
    for (i, (title, body, file)) in notes.iter().enumerate() {
        out.push_str(&format!(
            "<note><title>{title}</title><content><![CDATA[<en-note><div>{body}</div></en-note>]]></content><created>2026051{i}T091400Z</created>"
        ));
        if let Some(bytes) = file {
            out.push_str(&format!(
                "<resource><data encoding=\"base64\">{}</data><mime>application/pdf</mime><resource-attributes><file-name>receipt.pdf</file-name></resource-attributes></resource>",
                encode(bytes)
            ));
        }
        out.push_str("</note>\n");
    }
    out.push_str("</en-export>\n");
    out
}

/// A tiny Base64 encoder, so the test needs nothing extra.
mod base64_free {
    pub fn encode(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for i in 0..4 {
                if i <= chunk.len() {
                    out.push(TABLE[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }
}

#[test]
fn a_note_titled_like_a_document_doesnt_hide_another_note() {
    let (dir, drive) = new_drive();
    let text = enex(&[
        ("Trip.md", "Receipts for the trip", Some(b"%PDF-1.4 receipt")),
        ("Trip", "Itinerary: Tokyo, Kyoto", None),
    ]);
    common::write(dir.path(), "Travel.enex", text.as_bytes());
    connectors::import(&drive, "evernote", &dir.path().join("Travel.enex"), "personal", None).unwrap();
    let base = "/personal/evernote/me/Travel";
    assert_eq!(
        files_under(&drive, base),
        [format!("{base}/Trip.md"), format!("{base}/Trip.md files/receipt.pdf"), format!("{base}/Trip.md.md")]
    );
    assert!(read(&drive, &format!("{base}/Trip.md")).contains("Itinerary: Tokyo, Kyoto"));
    assert!(read(&drive, &format!("{base}/Trip.md.md")).contains("[receipt.pdf](Trip.md%20files/receipt.pdf)"));
}

#[test]
fn files_an_earlier_version_saved_in_the_notes_own_folder_move_beside_it() {
    let (dir, drive) = new_drive();
    let text = enex(&[("Japan trip", "Itinerary", Some(&common::pdf_with_text("Receipt 4711")))]);
    common::write(dir.path(), "Travel.enex", text.as_bytes());
    let enex_file = dir.path().join("Travel.enex");
    connectors::import(&drive, "evernote", &enex_file, "personal", None).unwrap();
    // How earlier versions filed the note's files: in "Japan trip/", linked from there.
    let base = "/personal/evernote/me/Travel";
    let (new, old) = (format!("{base}/Japan trip files"), format!("{base}/Japan trip"));
    let receipt = |folder: &str| p(&format!("{folder}/receipt.pdf"));
    fs::rename(drive.os_path(&p(&new)), drive.os_path(&p(&old))).unwrap();
    fs::create_dir_all(drive.text_path(&receipt(&old)).parent().unwrap()).unwrap();
    fs::rename(drive.text_path(&receipt(&new)), drive.text_path(&receipt(&old))).unwrap();
    let note = format!("{base}/Japan trip.md");
    let linked = read(&drive, &note).replace("Japan%20trip%20files/", "Japan%20trip/");
    fs::write(drive.os_path(&p(&note)), linked).unwrap();

    let report = connectors::import(&drive, "evernote", &enex_file, "personal", None).unwrap();
    assert_eq!(files_under(&drive, base), [format!("{new}/receipt.pdf"), note.clone()], "{report:?}");
    assert_eq!((report.added, report.updated), (0, 1), "the note's links change: {report:?}");
    assert!(read(&drive, &note).contains("(Japan%20trip%20files/receipt.pdf)"));
    assert!(!drive.os_path(&p(&old)).exists());
    assert!(drive.text_path(&receipt(&new)).exists() && !drive.text_path(&receipt(&old)).exists());
    let again = connectors::import(&drive, "evernote", &enex_file, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn deeply_nested_html_imports_in_reasonable_time() {
    let (dir, drive) = new_drive();
    let depth = 40_000;
    let nested = format!("{}deep text{}", "<div>".repeat(depth), "</div>".repeat(depth));
    let text = enex(&[("Deep", &nested, None)]);
    common::write(dir.path(), "Deep.enex", text.as_bytes());
    let started = Instant::now();
    connectors::import(&drive, "evernote", &dir.path().join("Deep.enex"), "personal", None).unwrap();
    assert!(read(&drive, "/personal/evernote/me/Deep/Deep.md").contains("deep text"));

    // A Gemini answer as deep.
    let record = serde_json::json!([{ "header": "Gemini Apps", "title": "Prompted Deep?", "time": "2026-05-12T12:00:00Z",
        "products": ["Gemini Apps"], "safeHtmlItem": [{ "html": nested }] }]);
    let export = zip(
        dir.path(),
        "gemini.zip",
        &[("Takeout/My Activity/Gemini Apps/MyActivity.json", record.to_string().as_bytes())],
    );
    connectors::import(&drive, "gemini", &export, "personal", None).unwrap();
    assert!(read_all(&drive, "/personal/gemini/me").contains("deep text"));
    assert!(started.elapsed() < Duration::from_secs(60), "took {:?}", started.elapsed());
}

// ---------------------------------------------------------------------------------------------
// 9. LinkedIn comments with backslash-escaped quotes

#[test]
fn linkedin_comments_keep_quotes_escaped_with_backslashes() {
    let (dir, drive) = new_drive();
    let comments = "Date,Link,Message\n2026-05-12 16:14:00,https://www.linkedin.com/feed/update/urn%3Ali%3Aactivity%3A7195000000000000000,\"Congrats! As they say, \\\"ship it\\\", and then iterate, one week at a time.\"\n";
    let export =
        zip(dir.path(), "Basic_LinkedInDataExport_06-01-2026.zip", &[("Comments_252701747.csv", comments.as_bytes())]);
    connectors::import(&drive, "linkedin", &export, "work", None).unwrap();
    let all = read_all(&drive, "/work/linkedin/me/comments");
    assert!(all.contains("As they say, \"ship it\", and then iterate, one week at a time."), "{all}");
}

#[test]
fn linkedin_comments_keep_other_backslashes_even_one_at_the_end() {
    let (dir, drive) = new_drive();
    let comments = "Date,Link,Message\n\
2026-05-12 16:14:00,https://www.linkedin.com/feed/update/urn:li:activity:1,\"Monday again ¯\\_(ツ)_/¯\"\n\
2026-05-13 16:14:00,https://www.linkedin.com/feed/update/urn:li:activity:2,\"Install it under C:\\\"\n\
2026-05-14 16:14:00,https://www.linkedin.com/feed/update/urn:li:activity:3,\"Congrats on the launch!\"\n";
    let export = zip(dir.path(), "Basic_LinkedInDataExport_06-01-2026.zip", &[("Comments.csv", comments.as_bytes())]);
    connectors::import(&drive, "linkedin", &export, "work", None).unwrap();
    let all = read_all(&drive, "/work/linkedin/me/comments");
    for comment in ["Monday again ¯\\_(ツ)_/¯", "Install it under C:\\", "Congrats on the launch!"] {
        assert!(all.contains(comment), "{comment} in {all}");
    }
}

#[test]
fn linkedin_comments_quoted_either_way_are_read_whole() {
    let (dir, drive) = new_drive();
    let comments = "Date,Link,Message\n\
2026-05-12 16:14:00,https://www.linkedin.com/feed/update/urn:li:activity:1,\"He said \"\"hi\"\", ok\"\n\
2026-05-13 16:14:00,https://www.linkedin.com/feed/update/urn:li:activity:2,\"two\nlines \\\"q\\\", end\"\n\
2026-05-14 16:14:00,https://www.linkedin.com/feed/update/urn:li:activity:3,plain unquoted words\n\
2026-05-15 16:14:00,https://www.linkedin.com/feed/update/urn:li:activity:4,\"\"\"Quoted\"\" start\"\n\
2026-05-16 16:14:00,https://www.linkedin.com/feed/update/urn:li:activity:5,\"ends with C:\\\"\n\
2026-05-17 16:14:00,https://www.linkedin.com/feed/update/urn:li:activity:6,\"\\\"Quoted\\\" too\"\n";
    let export = zip(dir.path(), "Basic_LinkedInDataExport_06-01-2026.zip", &[("Comments.csv", comments.as_bytes())]);
    connectors::import(&drive, "linkedin", &export, "work", None).unwrap();
    let all = read_all(&drive, "/work/linkedin/me/comments");
    for comment in [
        "He said \"hi\", ok",
        "two lines \"q\", end",
        "plain unquoted words",
        "\"Quoted\" start",
        "ends with C:\\",
        "\"Quoted\" too",
    ] {
        assert!(all.contains(comment), "{comment} in {all}");
    }
}

// ---------------------------------------------------------------------------------------------
// 10. How to export, as each service says it now

#[test]
fn export_steps_use_each_services_current_words() {
    let steps = |id: &str| connectors::find(id).unwrap().steps.join(" ");
    assert!(steps("linkedin").contains("Download your data"));
    for id in ["instagram", "facebook"] {
        let s = steps(id);
        assert!(
            s.contains("Export your information") && s.contains("Meta Account") && s.contains("Accounts Center"),
            "{s}"
        );
    }
    assert!(steps("whatsapp").contains("⋮ → More → Export chat"));
    let slack = steps("slack");
    assert!(
        slack.contains("Business+") && slack.contains("Enterprise") && slack.contains("public channels only"),
        "{slack}"
    );
    for id in ["linkedin", "instagram", "facebook", "whatsapp", "slack"] {
        let last = connectors::find(id).unwrap().steps.last().unwrap();
        assert!(last.ends_with("and import it."), "{id}: {last}");
    }
}

// ---------------------------------------------------------------------------------------------
// 11. Russian Kindle clippings

#[test]
fn russian_kindle_clippings_with_en_dashes_are_read() {
    let (dir, drive) = new_drive();
    let clippings = "\u{feff}Долгая прогулка (Стивен Кинг)\n\u{2013} Ваша заметка в месте 5685 | Добавлено: среда, 28 февраля 2024 г. в 10:07:53\n\nГоворит Бейкер, один из идущих\n==========\n\u{feff}Долгая прогулка (Стивен Кинг)\n\u{2013} Ваш выделенный отрывок в месте 5683\u{2013}5685 | Добавлено: среда, 28 февраля 2024 г. в 10:07:53\n\nВспоминаю, как читал «Женщину в белом» Уилки Коллинза…\n==========\n";
    common::write(dir.path(), "My Clippings.txt", clippings.as_bytes());
    let report = connectors::import(&drive, "kindle", &dir.path().join("My Clippings.txt"), "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    let book = read(&drive, "/personal/kindle/me/Долгая прогулка — Стивен Кинг.md");
    assert!(book.contains("> Вспоминаю, как читал «Женщину в белом» Уилки Коллинза…"), "{book}");
    assert!(book.contains("**Note:** Говорит Бейкер, один из идущих"), "{book}");
    assert!(book.contains("location 5683–5685"), "{book}");
}

// ---------------------------------------------------------------------------------------------
// 14 and 17. Names that clean up the same, or differ only in case

#[test]
fn playlists_books_and_lists_with_clashing_names_keep_their_own_documents() {
    let (dir, drive) = new_drive();
    let playlist = |id: &str| format!("Video ID,Playlist Video Creation Timestamp\n{id},2026-05-12T16:14:00+00:00\n");
    let (one, two) = (playlist("aaaaaaaaaa1"), playlist("aaaaaaaaaa2"));
    let youtube = zip(
        dir.path(),
        "youtube.zip",
        &[
            ("Takeout/YouTube and YouTube Music/playlists/Road trip-videos.csv", one.as_bytes()),
            ("Takeout/YouTube and YouTube Music/playlists/Road trip?-videos.csv", two.as_bytes()),
        ],
    );
    for _ in 0..2 {
        connectors::import(&drive, "youtube", &youtube, "personal", None).unwrap();
    }
    let lists = "/personal/youtube/me/playlists";
    assert_eq!(files_under(&drive, lists), [format!("{lists}/Road trip (2).md"), format!("{lists}/Road trip.md")]);
    assert!(read(&drive, &format!("{lists}/Road trip.md")).contains("aaaaaaaaaa1"));
    assert!(read(&drive, &format!("{lists}/Road trip (2).md")).contains("aaaaaaaaaa2"));

    let clippings = "Q&A: Startups (Graham, Paul)\n- Your Highlight at location 10-11 | Added on Tuesday, 12 May 2026 09:14:00\n\nMake something people want.\n==========\nQ&A Startups (Graham, Paul)\n- Your Highlight at location 20-21 | Added on Tuesday, 12 May 2026 09:15:00\n\nDo things that don't scale.\n==========\n";
    common::write(dir.path(), "My Clippings.txt", clippings.as_bytes());
    for _ in 0..2 {
        connectors::import(&drive, "kindle", &dir.path().join("My Clippings.txt"), "personal", None).unwrap();
    }
    let books = files_under(&drive, "/personal/kindle/me");
    assert_eq!(books.len(), 2, "{books:?}");
    let all = books.iter().map(|b| read(&drive, b)).collect::<String>();
    assert!(all.contains("Make something people want.") && all.contains("Do things that don't scale."), "{all}");

    let saved =
        |place: &str| format!("Title,Note,URL,Tags,Comment\n{place},,https://www.google.com/maps/place/{place},,\n");
    let (a, b) = (saved("Tartine"), saved("Zuni"));
    let maps = zip(
        dir.path(),
        "maps.zip",
        &[
            ("Takeout/archive_browser.html", b"<html></html>"),
            ("Takeout/Saved/Favorites.csv", a.as_bytes()),
            ("Takeout/Saved/favorites.csv", b.as_bytes()),
        ],
    );
    for _ in 0..2 {
        connectors::import(&drive, "google-maps", &maps, "personal", None).unwrap();
    }
    let lists = files_under(&drive, "/personal/maps/me/lists");
    assert_eq!(lists.len(), 2, "{lists:?}");
    let all = lists.iter().map(|l| read(&drive, l)).collect::<String>();
    assert!(all.contains("[Tartine]") && all.contains("[Zuni]"), "{all}");
}

#[test]
fn an_attachment_named_like_a_year_of_a_chat_doesnt_replace_it() {
    let (dir, drive) = new_drive();
    // A long chat (filed by year) with a photo called "2025.MD".
    let mut messages: Vec<String> = (0..1001)
        .map(|i| {
            format!(
                r#"{{ "sender_name": "Sarah Chen", "timestamp_ms": {}, "content": "message {i}" }}"#,
                1_740_000_000_000_u64 + i * 60_000
            )
        })
        .collect();
    messages.push(
        r#"{ "sender_name": "Sarah Chen", "timestamp_ms": 1740100000000, "content": "see this", "photos": [{ "uri": "your_facebook_activity/messages/inbox/sarahchen_10153/photos/2025.MD", "creation_timestamp": 1740100000 }] }"#
            .to_owned(),
    );
    let thread = format!(
        r#"{{ "participants": [{{ "name": "Sarah Chen" }}, {{ "name": "Alex Morgan" }}], "messages": [{}], "title": "Sarah Chen", "thread_path": "inbox/sarahchen_10153" }}"#,
        messages.join(",")
    );
    let export = zip(
        dir.path(),
        "facebook-alexmorgan.zip",
        &[
            ("your_facebook_activity/messages/inbox/sarahchen_10153/message_1.json", thread.as_bytes()),
            ("your_facebook_activity/messages/inbox/sarahchen_10153/photos/2025.MD", b"not a year of messages"),
        ],
    );
    connectors::import(&drive, "facebook", &export, "personal", None).unwrap();
    let chat = "/personal/facebook/me/messages/Sarah Chen";
    let files = files_under(&drive, chat);
    assert!(files.contains(&format!("{chat}/file 2025.MD")), "{files:?}");
    assert!(read(&drive, &format!("{chat}/2025.md")).contains("message 0"), "the year is still the chat");
}
