#![allow(clippy::unwrap_used)]

//! YouTube and Spotify exports, end to end: the zip a person downloads, through
//! `connectors::import`, to files an AI app can search. A template for every connector's tests.

mod common;

use common::{files_under, new_drive, read, zip};
use savant_core::connectors;
use savant_core::tools::{self, GrepOptions};

const WATCHED: &str = r#"[
  { "header": "YouTube", "title": "Watched How to raise a seed round", "titleUrl": "https://www.youtube.com/watch?v=abc123DEF45",
    "subtitles": [{ "name": "Y Combinator", "url": "https://www.youtube.com/channel/UC1" }], "time": "2026-05-12T16:14:00.000Z", "products": ["YouTube"] },
  { "header": "YouTube", "title": "Watched Buy now!", "titleUrl": "https://www.youtube.com/watch?v=adadadadada", "time": "2026-05-12T16:20:00Z",
    "details": [{ "name": "From Google Ads" }] },
  { "header": "YouTube Music", "title": "Watched Motion Sickness", "titleUrl": "https://music.youtube.com/watch?v=mmmmmmmmmmm",
    "subtitles": [{ "name": "Phoebe Bridgers - Topic" }], "time": "2026-06-15T12:00:00Z" }
]"#;

#[test]
fn a_youtube_takeout_becomes_monthly_history_playlists_and_subscriptions() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "takeout-20260601.zip",
        &[
            ("Takeout/YouTube and YouTube Music/history/watch-history.json", WATCHED.as_bytes()),
            (
                "Takeout/YouTube and YouTube Music/history/search-history.json",
                br#"[{ "title": "Searched for seed round dilution", "titleUrl": "https://www.youtube.com/results?search_query=seed+round+dilution", "time": "2026-05-12T16:10:00Z" }]"#,
            ),
            (
                "Takeout/YouTube and YouTube Music/subscriptions/subscriptions.csv",
                b"Channel Id,Channel Url,Channel Title\nUC1,http://www.youtube.com/channel/UC1,Y Combinator\n",
            ),
            (
                "Takeout/YouTube and YouTube Music/playlists/Founders-videos.csv",
                b"Video ID,Playlist Video Creation Timestamp\nabc123DEF45,2026-05-12T16:30:00+00:00\n",
            ),
        ],
    );
    let report = connectors::import(&drive, "youtube", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    assert_eq!(
        files_under(&drive, "/personal/youtube/me"),
        [
            "/personal/youtube/me/playlists/Founders.md",
            "/personal/youtube/me/search history/2026-05.md",
            "/personal/youtube/me/subscriptions.md",
            "/personal/youtube/me/watch history/2026-05.md",
            "/personal/youtube/me/watch history/2026-06.md",
        ]
    );
    let may = read(&drive, "/personal/youtube/me/watch history/2026-05.md");
    assert!(
        may.contains("[How to raise a seed round](https://www.youtube.com/watch?v=abc123DEF45) — [Y Combinator]"),
        "{may}"
    );
    assert!(!may.contains("Buy now"), "ads aren't things you watched");
    assert!(read(&drive, "/personal/youtube/me/watch history/2026-06.md").contains("· YouTube Music"));

    // Searchable, and importing it again changes nothing.
    let hits = tools::grep(&drive, &savant_core::Access::Owner, &GrepOptions::new("seed round")).unwrap();
    assert_eq!(hits.files_matched, 2, "watch and search history: {:?}", hits.files());
    let again = connectors::import(&drive, "youtube", &export, "personal", None).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_spotify_export_files_plays_library_and_playlists_under_the_account() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "my_spotify_data.zip",
        &[
            ("Spotify Account Data/Userdata.json", br#"{ "username": "alexm", "email": "alex@gmail.com" }"#),
            (
                "Spotify Account Data/StreamingHistory_music_0.json",
                br#"[{ "endTime": "2026-05-12 16:14", "artistName": "Phoebe Bridgers", "trackName": "Motion Sickness", "msPlayed": 230000 }]"#,
            ),
            (
                "Spotify Account Data/YourLibrary.json",
                br#"{ "tracks": [{ "artist": "Phoebe Bridgers", "album": "Stranger in the Alps", "track": "Motion Sickness", "uri": "spotify:track:1" }] }"#,
            ),
            (
                "Spotify Account Data/Playlist1.json",
                br#"{ "playlists": [{ "name": "Road trip", "lastModifiedDate": "2026-05-01", "items": [
                    { "track": { "trackName": "Motion Sickness", "artistName": "Phoebe Bridgers", "albumName": "Stranger in the Alps", "trackUri": "spotify:track:1" }, "addedDate": "2026-05-01" }
                ] }] }"#,
            ),
        ],
    );
    connectors::import(&drive, "spotify", &export, "personal", None).unwrap();
    let base = "/personal/spotify/alex@gmail.com";
    assert_eq!(
        files_under(&drive, base),
        [
            format!("{base}/library.md"),
            format!("{base}/listening/2026-05.md"),
            format!("{base}/playlists/Road trip.md")
        ]
    );
    assert!(read(&drive, &format!("{base}/playlists/Road trip.md")).contains("**Motion Sickness** — Phoebe Bridgers"));

    // The extended history of the same months: the play that's in both isn't doubled.
    let extended = zip(
        dir.path(),
        "my_spotify_data (extended).zip",
        &[(
            "Spotify Extended Streaming History/Streaming_History_Audio_2026.json",
            br#"[{ "ts": "2026-05-12T16:14:31Z", "ms_played": 230000, "master_metadata_track_name": "Motion Sickness",
                  "master_metadata_album_artist_name": "Phoebe Bridgers", "master_metadata_album_album_name": "Stranger in the Alps" },
                { "ts": "2026-05-13T09:00:00Z", "ms_played": 200000, "master_metadata_track_name": "Kyoto",
                  "master_metadata_album_artist_name": "Phoebe Bridgers" }]"#,
        )],
    );
    connectors::import(&drive, "spotify", &extended, "personal", Some("alex@gmail.com")).unwrap();
    let month = read(&drive, &format!("{base}/listening/2026-05.md"));
    assert!(month.contains("entries: 2") && month.contains("Kyoto"), "{month}");
}

#[test]
fn older_extended_history_keeps_its_fuller_lines_when_account_data_comes_after() {
    let (dir, drive) = new_drive();
    // Older downloads name extended history endsong_N.json.
    let extended = zip(
        dir.path(),
        "my_spotify_data.zip",
        &[(
            "MyData/endsong_0.json",
            br#"[{ "ts": "2026-05-12T16:14:59Z", "ms_played": 230000, "master_metadata_track_name": "Motion Sickness",
                  "master_metadata_album_artist_name": "Phoebe Bridgers", "master_metadata_album_album_name": "Stranger in the Alps" }]"#,
        )],
    );
    connectors::import(&drive, "spotify", &extended, "personal", Some("alex@gmail.com")).unwrap();

    // Account data afterwards: the same play, its minute off by one, doesn't replace the line with
    // the album or add a second one; an audiobook chapter is filed.
    let account = zip(
        dir.path(),
        "account.zip",
        &[
            (
                "Spotify Account Data/StreamingHistory_music_0.json",
                br#"[{ "endTime": "2026-05-12 16:15", "artistName": "Phoebe Bridgers", "trackName": "Motion Sickness", "msPlayed": 230000 }]"#,
            ),
            (
                "Spotify Account Data/StreamingHistory_audiobook_0.json",
                br#"[{ "endTime": "2026-05-13 21:00", "audiobookName": "Dune", "chapterName": "Chapter 1", "authorName": "Frank Herbert", "msPlayed": 600000 }]"#,
            ),
        ],
    );
    connectors::import(&drive, "spotify", &account, "personal", Some("alex@gmail.com")).unwrap();
    let month = read(&drive, "/personal/spotify/alex@gmail.com/listening/2026-05.md");
    assert!(month.contains("**Motion Sickness** — Phoebe Bridgers · Stranger in the Alps (3:50)"), "{month}");
    assert_eq!(month.matches("Motion Sickness").count(), 1, "{month}");
    assert!(month.contains("**Chapter 1** — Dune (audiobook) (10:00)") && month.contains("entries: 2"), "{month}");
    let again = connectors::import(&drive, "spotify", &account, "personal", Some("alex@gmail.com")).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

/// One play in account data's shape (the minute it ended) and in extended history's (to the
/// second, with the album) — a second apart, so a minute apart in their keys.
const ACCOUNT_PLAY: &str = r#"{ "endTime": "2026-05-12 16:15", "artistName": "Phoebe Bridgers", "trackName": "Motion Sickness", "msPlayed": 230000 }"#;
const EXTENDED_PLAY: &str = r#"{ "ts": "2026-05-12T16:14:59Z", "ms_played": 230000, "master_metadata_track_name": "Motion Sickness",
    "master_metadata_album_artist_name": "Phoebe Bridgers", "master_metadata_album_album_name": "Stranger in the Alps" }"#;

#[test]
fn a_play_in_account_data_and_extended_history_is_one_line_in_any_order_and_the_fuller_one() {
    let account_data = |plays: &str| ("Spotify Account Data/StreamingHistory_music_0.json", format!("[{plays}]"));
    let extended =
        |plays: &str| ("Spotify Extended Streaming History/Streaming_History_Audio_2026.json", format!("[{plays}]"));
    // A song on a compilation: account data names its own artist, extended history the album's.
    let compilation =
        r#"{ "endTime": "2026-05-12 18:00", "artistName": "Bon Iver", "trackName": "Holocene", "msPlayed": 330000 }"#;
    let compilation_long = r#"{ "ts": "2026-05-12T18:00:20Z", "ms_played": 330000, "master_metadata_track_name": "Holocene",
        "master_metadata_album_artist_name": "Various Artists", "master_metadata_album_album_name": "Indie Classics" }"#;
    let check = |drive: &savant_core::Drive| {
        let month = read(drive, "/personal/spotify/alex@gmail.com/listening/2026-05.md");
        assert_eq!(month.matches("Motion Sickness").count(), 1, "one play, two lines: {month}");
        assert!(month.contains("**Motion Sickness** — Phoebe Bridgers · Stranger in the Alps (3:50)"), "{month}");
        assert_eq!(month.matches("Holocene").count(), 1, "{month}");
        assert!(month.contains("**Holocene** — Various Artists · Indie Classics (5:30)"), "{month}");
    };

    // Account data first, extended history later.
    let (dir, drive) = new_drive();
    let (name, body) = account_data(&format!("{ACCOUNT_PLAY}, {compilation}"));
    let first = zip(dir.path(), "account.zip", &[(name, body.as_bytes())]);
    connectors::import(&drive, "spotify", &first, "personal", Some("alex@gmail.com")).unwrap();
    let (name, body) = extended(&format!("{EXTENDED_PLAY}, {compilation_long}"));
    let second = zip(dir.path(), "extended.zip", &[(name, body.as_bytes())]);
    connectors::import(&drive, "spotify", &second, "personal", Some("alex@gmail.com")).unwrap();
    check(&drive);

    // Both in one import (one folder holding both downloads).
    let (dir, drive) = new_drive();
    let (a, a_body) = account_data(&format!("{ACCOUNT_PLAY}, {compilation}"));
    let (e, e_body) = extended(&format!("{EXTENDED_PLAY}, {compilation_long}"));
    let both = zip(dir.path(), "both.zip", &[(a, a_body.as_bytes()), (e, e_body.as_bytes())]);
    connectors::import(&drive, "spotify", &both, "personal", Some("alex@gmail.com")).unwrap();
    check(&drive);
    let again = connectors::import(&drive, "spotify", &both, "personal", Some("alex@gmail.com")).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn a_short_song_played_again_in_the_next_minute_is_two_plays() {
    let (dir, drive) = new_drive();
    // A 61-second song played twice in a row: an older extended-history download has the first
    // play, account data has both.
    let extended = zip(
        dir.path(),
        "extended.zip",
        &[(
            "Spotify Extended Streaming History/Streaming_History_Audio_2026.json",
            br#"[{ "ts": "2026-05-12T16:14:01Z", "ms_played": 61000, "master_metadata_track_name": "Intro", "master_metadata_album_artist_name": "The xx" }]"#,
        )],
    );
    connectors::import(&drive, "spotify", &extended, "personal", Some("alex")).unwrap();
    let account = zip(
        dir.path(),
        "account.zip",
        &[(
            "Spotify Account Data/StreamingHistory_music_0.json",
            br#"[{ "endTime": "2026-05-12 16:14", "artistName": "The xx", "trackName": "Intro", "msPlayed": 61000 },
                { "endTime": "2026-05-12 16:15", "artistName": "The xx", "trackName": "Intro", "msPlayed": 61000 }]"#,
        )],
    );
    connectors::import(&drive, "spotify", &account, "personal", Some("alex")).unwrap();
    let month = read(&drive, "/personal/spotify/alex/listening/2026-05.md");
    assert_eq!(month.matches("**Intro**").count(), 2, "the replay is dropped: {month}");
    assert!(month.contains("entries: 2"), "{month}");
}

#[test]
fn extended_history_without_an_account_joins_the_vaults_one_spotify_account() {
    let (dir, drive) = new_drive();
    let account = zip(
        dir.path(),
        "my_spotify_data.zip",
        &[
            ("Spotify Account Data/Userdata.json", br#"{ "username": "alexm", "email": "alex@gmail.com" }"#),
            ("Spotify Account Data/StreamingHistory_music_0.json", format!("[{ACCOUNT_PLAY}]").as_bytes()),
        ],
    );
    connectors::import(&drive, "spotify", &account, "personal", None).unwrap();
    // The extended-history download has no Userdata.json, and the account is left empty.
    let extended = zip(
        dir.path(),
        "my_spotify_data (extended).zip",
        &[(
            "Spotify Extended Streaming History/Streaming_History_Audio_2026.json",
            format!("[{EXTENDED_PLAY}]").as_bytes(),
        )],
    );
    let report = connectors::import(&drive, "spotify", &extended, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{report:?}");
    assert!(!drive.root().join("personal/spotify/me").exists(), "filed a second time under spotify/me");
    let month = read(&drive, "/personal/spotify/alex@gmail.com/listening/2026-05.md");
    assert_eq!(month.matches("Motion Sickness").count(), 1, "{month}");

    // With two Spotify accounts there it can't tell: "me", saying which there are.
    let other = zip(
        dir.path(),
        "jordan.zip",
        &[
            ("Spotify Account Data/Userdata.json", br#"{ "username": "jordanp", "email": "jordan@example.com" }"#),
            ("Spotify Account Data/StreamingHistory_music_0.json", format!("[{ACCOUNT_PLAY}]").as_bytes()),
        ],
    );
    connectors::import(&drive, "spotify", &other, "personal", None).unwrap();
    let report = connectors::import(&drive, "spotify", &extended, "personal", None).unwrap();
    assert!(drive.root().join("personal/spotify/me/listening/2026-05.md").is_file());
    assert!(report.warnings.iter().any(|w| w.contains("alex@gmail.com, jordan@example.com")), "{:?}", report.warnings);

    // An export whose username is known files with that user's folder, whatever its name.
    let (dir, drive) = new_drive();
    let named = zip(
        dir.path(),
        "older.zip",
        &[
            ("Spotify Account Data/Userdata.json", br#"{ "username": "alexm" }"#),
            ("Spotify Account Data/StreamingHistory_music_0.json", format!("[{ACCOUNT_PLAY}]").as_bytes()),
        ],
    );
    connectors::import(&drive, "spotify", &named, "personal", None).unwrap();
    let newer = zip(
        dir.path(),
        "newer.zip",
        &[
            ("Spotify Account Data/Userdata.json", br#"{ "username": "alexm", "email": "alex@gmail.com" }"#),
            ("Spotify Account Data/StreamingHistory_music_0.json", format!("[{ACCOUNT_PLAY}]").as_bytes()),
        ],
    );
    connectors::import(&drive, "spotify", &newer, "personal", None).unwrap();
    assert_eq!(files_under(&drive, "/personal/spotify"), ["/personal/spotify/alexm/listening/2026-05.md"]);
}

#[test]
fn same_named_spotify_playlists_each_get_a_file_that_stays_put() {
    let (dir, drive) = new_drive();
    let playlist = |name: &str, song: &str| {
        format!(
            r#"{{ "name": "{name}", "items": [{{ "track": {{ "trackName": "{song}", "artistName": "Phoebe Bridgers" }} }}] }}"#
        )
    };
    let first = format!(r#"{{ "playlists": [{}, {}] }}"#, playlist("Chill", "Kyoto"), playlist("Chill", "Garden Song"));
    let second = format!(
        r#"{{ "playlists": [{}, {}] }}"#,
        playlist("chill", "Motion Sickness"),
        playlist("Chill (2)", "Punisher")
    );
    let export = zip(
        dir.path(),
        "my_spotify_data.zip",
        &[
            // Playlist10 comes after Playlist2, as Spotify numbers them.
            ("Spotify Account Data/Playlist10.json", second.as_bytes()),
            ("Spotify Account Data/Playlist2.json", first.as_bytes()),
        ],
    );
    let report = connectors::import(&drive, "spotify", &export, "personal", Some("alex")).unwrap();
    assert_eq!(report.added, 4, "{report:?}");
    let base = "/personal/spotify/alex/playlists";
    let expected = [
        ("Chill", "Kyoto"),
        ("Chill (2)", "Garden Song"),
        ("chill (3)", "Motion Sickness"),
        ("Chill (2) (2)", "Punisher"),
    ];
    for (file, song) in expected {
        assert!(read(&drive, &format!("{base}/{file}.md")).contains(song), "{file}");
    }
    let again = connectors::import(&drive, "spotify", &export, "personal", Some("alex")).unwrap();
    assert_eq!((again.added, again.updated), (0, 0), "{again:?}");
}

#[test]
fn the_wrong_export_says_so() {
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "something.zip", &[("notes.txt", b"hello")]);
    let err = connectors::import(&drive, "spotify", &export, "personal", None).unwrap_err();
    assert!(err.to_string().contains("doesn't look like a Spotify export"), "{err}");
    assert!(connectors::import(&drive, "spotify", &export, "nowhere", None).is_err());
}

#[test]
fn older_extended_history_naming_another_user_never_joins_someone_elses_folder() {
    let (dir, drive) = new_drive();
    let alex = dir.path().join("alex/Spotify Account Data");
    std::fs::create_dir_all(&alex).unwrap();
    std::fs::write(alex.join("Userdata.json"), r#"{ "username": "alexm", "email": "alex@example.com" }"#).unwrap();
    std::fs::write(
        alex.join("StreamingHistory_music_0.json"),
        r#"[{ "endTime": "2026-05-13 09:00", "artistName": "Phoebe Bridgers", "trackName": "Kyoto", "msPlayed": 200000 }]"#,
    )
    .unwrap();
    connectors::import(&drive, "spotify", &dir.path().join("alex"), "personal", None).unwrap();

    // Jordan's endsong_0.json says whose plays they are on every play.
    let jordan = dir.path().join("jordan/MyData");
    std::fs::create_dir_all(&jordan).unwrap();
    std::fs::write(
        jordan.join("endsong_0.json"),
        r#"[{ "ts": "2026-05-14T10:00:00Z", "username": "jordanp", "ms_played": 200000, "master_metadata_track_name": "Anti-Hero",
             "master_metadata_album_artist_name": "Taylor Swift", "master_metadata_album_album_name": "Midnights" }]"#,
    )
    .unwrap();
    connectors::import(&drive, "spotify", &dir.path().join("jordan"), "personal", None).unwrap();
    let alex_month = read(&drive, "/personal/spotify/alex@example.com/listening/2026-05.md");
    assert!(!alex_month.contains("Anti-Hero"), "{alex_month}");
    assert!(read(&drive, "/personal/spotify/jordanp/listening/2026-05.md").contains("Anti-Hero"));
}

#[test]
fn a_song_whose_name_has_a_bar_in_it_is_not_another_play_of_the_shorter_name() {
    use savant_core::ingest::spotify::{play_key, plays_ledger, same_play, write_plays};
    let (_dir, drive) = new_drive();
    let base = savant_core::VPath::parse("/personal/spotify/me").unwrap();
    let at = chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 5, 12, 16, 14, 10).single().unwrap();
    let mut first = plays_ledger("personal", "me");
    first.add(at, play_key(at, "Ep 5|Bonus", Some("Show")), "**Ep 5|Bonus** — Show (podcast)");
    write_plays(&drive, &base, first, &mut savant_core::ingest::Report::default()).unwrap();
    let later = at + chrono::Duration::seconds(30);
    let mut live = plays_ledger("personal", "me");
    live.add_if_new(
        later,
        play_key(later, "Ep 5", Some("Show")),
        "**Ep 5** — Show (podcast)",
        same_play(later, "Ep 5", 0),
    );
    let added = write_plays(&drive, &base, live, &mut savant_core::ingest::Report::default()).unwrap();
    assert_eq!(added, 1);
}
