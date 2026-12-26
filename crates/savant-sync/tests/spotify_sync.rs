#![allow(clippy::unwrap_used)]

//! Spotify live sync against a fake Spotify (wiremock): PKCE sign-in, first sync, changes, a sync
//! that changes nothing, an expired sign-in, one service failing while the others go on, and plays
//! that merge with the Spotify export's. Nothing here talks to the real Spotify.

use std::io::{Read, Write};

use savant_core::{Connection, Drive, GoogleApp, SpotifyApp};
use savant_sync::secrets::{MemoryStore, SecretStore, google_key, secret_key};
use savant_sync::{Endpoints, Syncer};
use serde_json::{Value, json};
use wiremock::matchers::{body_string_contains, header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CLIENT_ID: &str = "spotifycid";

fn drive_with_spotify(dir: &std::path::Path, account: &str, services: &[&str]) -> Drive {
    let drive = Drive::init(&dir.join("Savant")).unwrap();
    let mut config = drive.config().unwrap();
    config.spotify = Some(SpotifyApp { client_id: CLIENT_ID.into() });
    if !services.is_empty() {
        config.connections.push(Connection {
            provider: "spotify".into(),
            account: account.into(),
            vault: "personal".into(),
            services: services.iter().map(|s| (*s).to_owned()).collect(),
            since: None,
            last_sync: None,
            live: Vec::new(),
            recent_days: None,
        });
    }
    drive.save_config(&config).unwrap();
    drive
}

fn signed_in(account: &str) -> MemoryStore {
    let secrets = MemoryStore::default();
    secrets.set(&secret_key("spotify", account), "rt").unwrap();
    secrets
}

async fn mock_refresh(server: &MockServer, refresh_token: &str, rotate_to: Option<&str>) {
    let mut body = json!({ "access_token": "sat", "token_type": "Bearer", "expires_in": 3600 });
    if let Some(new) = rotate_to {
        body["refresh_token"] = json!(new);
    }
    Mock::given(method("POST"))
        .and(path("/api/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .and(body_string_contains(format!("refresh_token={refresh_token}")))
        .and(body_string_contains(format!("client_id={CLIENT_ID}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn get(server_path: &str) -> wiremock::MockBuilder {
    Mock::given(method("GET")).and(path(server_path)).and(header("authorization", "Bearer sat"))
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

fn track(name: &str, artist: &str, album: &str) -> Value {
    json!({ "type": "track", "name": name, "uri": format!("spotify:track:{name}"), "duration_ms": 230_000,
            "artists": [{ "name": artist }], "album": { "name": album } })
}

fn play(name: &str, artist: &str, album: &str, played_at: &str) -> Value {
    json!({ "track": track(name, artist, album), "played_at": played_at })
}

async fn mock_recently_played(server: &MockServer, plays: Vec<Value>) {
    get("/v1/me/player/recently-played")
        .and(query_param("limit", "50"))
        .respond_with(ok(json!({ "items": plays, "next": null })))
        .mount(server)
        .await;
}

async fn mock_library(server: &MockServer) {
    let base = server.uri();
    get("/v1/me/tracks")
        .and(query_param_is_missing("offset"))
        .respond_with(ok(json!({
            "items": [{ "added_at": "2026-05-01T10:00:00Z", "track": track("Motion Sickness", "Phoebe Bridgers", "Stranger in the Alps") }],
            "next": format!("{base}/v1/me/tracks?offset=50&limit=50")
        })))
        .mount(server)
        .await;
    get("/v1/me/tracks")
        .and(query_param("offset", "50"))
        .respond_with(ok(json!({ "items": [{ "added_at": "2026-04-01T10:00:00Z", "track": track("Kyoto", "Phoebe Bridgers", "Punisher") }], "next": null })))
        .mount(server)
        .await;
    get("/v1/me/albums")
        .respond_with(ok(json!({ "items": [{ "album": { "name": "Punisher", "artists": [{ "name": "Phoebe Bridgers" }] } }], "next": null })))
        .mount(server)
        .await;
    get("/v1/me/following")
        .and(query_param("type", "artist"))
        .respond_with(ok(json!({ "artists": { "items": [{ "name": "boygenius" }], "next": null } })))
        .mount(server)
        .await;
    get("/v1/me/shows")
        .respond_with(ok(json!({ "items": [{ "show": { "name": "Acquired" } }], "next": null })))
        .mount(server)
        .await;
}

async fn mock_playlists(server: &MockServer, snapshot: &str, songs: Vec<Value>, expected_reads: u64) {
    get("/v1/me").respond_with(ok(json!({ "id": "alexm", "display_name": "Alex" }))).mount(server).await;
    get("/v1/me/playlists")
        .respond_with(ok(json!({ "items": [
            { "id": "pl1", "name": "Road trip", "owner": { "id": "alexm" }, "collaborative": false, "snapshot_id": snapshot,
              "description": "Songs for the drive &amp; more", "items": { "total": songs.len() } },
            { "id": "pl2", "name": "Today's Top Hits", "owner": { "id": "spotify" }, "snapshot_id": "x", "items": { "total": 50 } }
        ], "next": null })))
        .mount(server)
        .await;
    get("/v1/playlists/pl1/items")
        .respond_with(ok(json!({ "items": songs, "next": null })))
        .expect(expected_reads)
        .mount(server)
        .await;
}

async fn mock_top(server: &MockServer) {
    get("/v1/me/top/artists")
        .respond_with(ok(json!({ "items": [{ "name": "Phoebe Bridgers" }, { "name": "boygenius" }] })))
        .mount(server)
        .await;
    get("/v1/me/top/tracks")
        .respond_with(ok(json!({ "items": [track("Kyoto", "Phoebe Bridgers", "Punisher")] })))
        .mount(server)
        .await;
}

fn read(drive: &Drive, path: &str) -> String {
    std::fs::read_to_string(drive.root().join(path.trim_start_matches('/'))).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn ignore_progress(_: savant_sync::Progress) {}

fn song(name: &str, added: &str) -> Value {
    json!({ "added_at": added, "item": track(name, "Phoebe Bridgers", "Punisher") })
}

#[tokio::test]
async fn spotify_first_sync_files_plays_library_playlists_and_top_lists_like_the_export() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", Some("rt-rotated")).await;
    mock_refresh(&server, "rt-rotated", None).await;
    mock_recently_played(
        &server,
        vec![
            play("Motion Sickness", "Phoebe Bridgers", "Stranger in the Alps", "2026-05-12T16:14:31.000Z"),
            play("Kyoto", "Phoebe Bridgers", "Punisher", "2026-05-13T09:00:05.123Z"),
        ],
    )
    .await;
    mock_library(&server).await;
    // The playlist's songs are read once: the second sync sees the same snapshot.
    mock_playlists(&server, "s1", vec![song("Kyoto", "2026-05-01T10:00:00Z")], 1).await;
    mock_top(&server).await;

    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "alex", &["listening", "library", "playlists", "top"]);
    let secrets = signed_in("alex");
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));

    let report = syncer.sync_account("alex", &ignore_progress).await.unwrap();
    let outcome = |s: &str| report.outcome(s).unwrap().report.clone().unwrap_or_else(|| panic!("{s}: {report:?}"));
    assert_eq!(outcome("listening").added, 2);
    assert_eq!(outcome("library").added, 1);
    assert_eq!(outcome("playlists").added, 2);
    assert_eq!(outcome("top").added, 1);
    // Spotify handed out a new refresh token: it replaces the old one in the keychain.
    assert_eq!(secrets.get(&secret_key("spotify", "alex")).unwrap().as_deref(), Some("rt-rotated"));

    let base = "personal/spotify/alex";
    let may = read(&drive, &format!("{base}/listening/2026-05.md"));
    assert!(may.contains("# Listening — May 2026") && may.contains("entries: 2"), "{may}");
    assert!(may.contains(" · **Motion Sickness** — Phoebe Bridgers · Stranger in the Alps\n"), "{may}");
    let library = read(&drive, &format!("{base}/library.md"));
    assert!(library.contains("# Spotify library") && library.contains("saved_songs: 2"), "{library}");
    assert!(
        library.contains(
            "## Saved songs (2)\n\n- **Motion Sickness** — Phoebe Bridgers · Stranger in the Alps\n- **Kyoto**"
        ),
        "{library}"
    );
    assert!(
        library.contains("## Albums (1)\n\n- **Punisher** — Phoebe Bridgers")
            && library.contains("## Artists (1)\n\n- boygenius"),
        "{library}"
    );
    assert!(library.contains("## Podcasts (1)\n\n- **Acquired**\n"), "{library}");
    let road = read(&drive, &format!("{base}/playlists/Road trip.md"));
    assert!(
        road.contains("Songs for the drive & more")
            && road.contains("- **Kyoto** — Phoebe Bridgers · Punisher · added 2026-05-01"),
        "{road}"
    );
    let hits = read(&drive, &format!("{base}/playlists/Today's Top Hits.md"));
    assert!(hits.contains("only shares the songs of playlists you own or collaborate on (this one has 50)"), "{hits}");
    let top = read(&drive, &format!("{base}/top.md"));
    assert!(top.contains("## Top artists — last 4 weeks\n\n1. Phoebe Bridgers\n2. boygenius"), "{top}");
    assert!(top.contains("## Top songs — last year\n\n1. **Kyoto** — Phoebe Bridgers"), "{top}");

    // The same answers again: nothing is rewritten.
    let report = syncer.sync_account("spotify:alex", &ignore_progress).await.unwrap();
    for service in ["listening", "library", "playlists", "top"] {
        let r = report.outcome(service).unwrap().report.clone().unwrap();
        assert_eq!((r.added, r.updated), (0, 0), "{service}: {r:?}");
    }
    assert_eq!(read(&drive, &format!("{base}/listening/2026-05.md")), may);
}

#[tokio::test]
async fn new_plays_and_a_changed_playlist_arrive_on_the_next_sync() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", None).await;
    mock_recently_played(&server, vec![play("Kyoto", "Phoebe Bridgers", "Punisher", "2026-05-13T09:00:05Z")]).await;
    mock_playlists(&server, "s1", vec![song("Kyoto", "2026-05-01T10:00:00Z")], 1).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "alex", &["listening", "playlists"]);
    let secrets = signed_in("alex");
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account("alex", &ignore_progress).await.unwrap();

    server.reset().await;
    mock_refresh(&server, "rt", None).await;
    mock_recently_played(
        &server,
        vec![
            play("Garden Song", "Phoebe Bridgers", "Punisher", "2026-06-01T08:00:00Z"),
            play("Kyoto", "Phoebe Bridgers", "Punisher", "2026-05-13T09:00:05Z"),
        ],
    )
    .await;
    mock_playlists(
        &server,
        "s2",
        vec![song("Kyoto", "2026-05-01T10:00:00Z"), song("Garden Song", "2026-06-01T10:00:00Z")],
        1,
    )
    .await;
    let report = syncer.sync_account("alex", &ignore_progress).await.unwrap();
    let listening = report.outcome("listening").unwrap().report.clone().unwrap();
    assert_eq!((listening.added, listening.unchanged), (1, 1), "{listening:?}");
    let playlists = report.outcome("playlists").unwrap().report.clone().unwrap();
    assert_eq!((playlists.updated, playlists.unchanged), (1, 1), "{playlists:?}");
    assert!(read(&drive, "personal/spotify/alex/listening/2026-06.md").contains("**Garden Song**"));
    assert!(read(&drive, "personal/spotify/alex/playlists/Road trip.md").contains("**Garden Song**"));
}

#[tokio::test]
async fn a_play_seen_live_and_in_the_spotify_export_is_one_line() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", None).await;
    mock_recently_played(
        &server,
        vec![
            play("Motion Sickness", "Phoebe Bridgers", "Stranger in the Alps", "2026-05-12T16:14:31.000Z"),
            play("Kyoto", "Phoebe Bridgers", "Punisher", "2026-05-13T09:00:05Z"),
        ],
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let account = "alex@gmail.com";
    let drive = drive_with_spotify(dir.path(), account, &["listening"]);

    // The export (account data: the minute each play ended), imported first…
    let export = dir.path().join("my_spotify_data/Spotify Account Data");
    std::fs::create_dir_all(&export).unwrap();
    std::fs::write(export.join("Userdata.json"), r#"{ "username": "alexm", "email": "alex@gmail.com" }"#).unwrap();
    std::fs::write(
        export.join("StreamingHistory_music_0.json"),
        r#"[{ "endTime": "2026-05-12 16:14", "artistName": "Phoebe Bridgers", "trackName": "Motion Sickness", "msPlayed": 230000 }]"#,
    )
    .unwrap();
    savant_core::connectors::import(&drive, "spotify", &dir.path().join("my_spotify_data"), "personal", None).unwrap();
    let month = "personal/spotify/alex@gmail.com/listening/2026-05.md";
    assert!(read(&drive, month).contains("entries: 1"));

    // …then the same play from the API: still one line, next to the new one.
    let secrets = signed_in(account);
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(account, &ignore_progress).await.unwrap();
    let text = read(&drive, month);
    assert!(text.contains("entries: 2"), "{text}");
    assert_eq!(text.matches("Motion Sickness").count(), 1, "{text}");

    // And the export again afterwards (it has the minutes played): still one line.
    savant_core::connectors::import(&drive, "spotify", &dir.path().join("my_spotify_data"), "personal", None).unwrap();
    let text = read(&drive, month);
    assert!(text.contains("entries: 2") && text.contains("**Motion Sickness** — Phoebe Bridgers (3:50)"), "{text}");
    assert_eq!(text.matches("Motion Sickness").count(), 1, "{text}");
}

#[tokio::test]
async fn an_expired_spotify_sign_in_says_so() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/token"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_json(json!({ "error": "invalid_grant", "error_description": "Refresh token revoked" })),
        )
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "alex", &["listening", "top"]);
    let secrets = signed_in("alex");
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let err = syncer.sync_account("alex", &ignore_progress).await.unwrap_err();
    assert!(matches!(err, savant_sync::Error::Expired("Spotify")), "{err}");
    assert_eq!(err.to_string(), "the Spotify sign-in has expired or was revoked — connect the account again");

    // No sign-in in the keychain at all says the same.
    secrets.delete(&secret_key("spotify", "alex")).unwrap();
    let err = syncer.sync_account("alex", &ignore_progress).await.unwrap_err();
    assert!(err.is_expired(), "{err}");
}

#[tokio::test]
async fn one_spotify_service_failing_does_not_stop_the_others() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", None).await;
    mock_recently_played(&server, vec![play("Kyoto", "Phoebe Bridgers", "Punisher", "2026-05-13T09:00:05Z")]).await;
    get("/v1/me/top/artists")
        .respond_with(
            ResponseTemplate::new(403)
                .set_body_json(json!({ "error": { "status": 403, "message": "Insufficient client scope" } })),
        )
        .mount(&server)
        .await;
    mock_library(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "alex", &["top", "listening", "library"]);
    let secrets = signed_in("alex");
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let report = syncer.sync_account("alex", &ignore_progress).await.unwrap();
    let top = report.outcome("top").unwrap();
    assert!(top.error.as_deref().unwrap().contains("Insufficient client scope"), "{top:?}");
    assert_eq!(report.outcome("listening").unwrap().report.as_ref().unwrap().added, 1);
    assert_eq!(report.outcome("library").unwrap().report.as_ref().unwrap().added, 1);
    let summary = report.summary();
    assert!(
        summary.contains("Spotify top lists: Spotify didn't allow it") && summary.contains("Spotify plays: 1 new play"),
        "{summary}"
    );
}

#[tokio::test]
async fn connecting_spotify_uses_pkce_and_the_callback_and_joins_an_export_already_there() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .and(body_string_contains("code=the-code"))
        .and(body_string_contains("code_verifier="))
        .and(body_string_contains(format!("client_id={CLIENT_ID}")))
        .respond_with(ok(
            json!({ "access_token": "sat", "token_type": "Bearer", "expires_in": 3600, "refresh_token": "rt-new",
            "scope": "user-read-recently-played user-top-read" }),
        ))
        .expect(2)
        .mount(&server)
        .await;
    get("/v1/me").respond_with(ok(json!({ "id": "alexm", "display_name": "Alex" }))).mount(&server).await;

    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "", &[]);
    // A Spotify export was imported before, under the email in it.
    std::fs::create_dir_all(drive.root().join("personal/spotify/alex@gmail.com/listening")).unwrap();
    let secrets = MemoryStore::default();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let play_browser = |url: &str| {
        let url = url::Url::parse(url).unwrap();
        let param = |k: &str| url.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned()).unwrap();
        let redirect = url::Url::parse(&param("redirect_uri")).unwrap();
        let state = param("state");
        std::thread::spawn(move || {
            let mut stream = std::net::TcpStream::connect(redirect.socket_addrs(|| None).unwrap()[0]).unwrap();
            write!(stream, "GET /callback?code=the-code&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
        });
        Ok(())
    };
    let connection = syncer
        .connect_spotify("personal", &[], None, |url| {
            let url = url::Url::parse(url).unwrap();
            assert_eq!(url.path(), "/authorize");
            let param = |k: &str| url.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned()).unwrap();
            assert_eq!(param("client_id"), CLIENT_ID);
            assert_eq!(param("code_challenge_method"), "S256");
            assert_eq!(param("response_type"), "code");
            assert_eq!(
                param("scope"),
                "user-read-recently-played user-library-read user-follow-read playlist-read-private playlist-read-collaborative user-top-read user-read-email"
            );
            let redirect = url::Url::parse(&param("redirect_uri")).unwrap();
            assert_eq!((redirect.host_str(), redirect.path()), (Some("127.0.0.1"), "/callback"));
            let state = param("state");
            std::thread::spawn(move || {
                // Something at the wrong path is ignored; then the real answer arrives.
                for target in [format!("/?code=nope&state={state}"), format!("/callback?code=the-code&state={state}")] {
                    let mut stream = std::net::TcpStream::connect(redirect.socket_addrs(|| None).unwrap()[0]).unwrap();
                    write!(stream, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
                    let mut response = String::new();
                    stream.read_to_string(&mut response).unwrap();
                }
            });
            Ok(())
        })
        .await
        .unwrap();

    assert_eq!(connection.provider, "spotify");
    assert_eq!(connection.account, "alex@gmail.com", "joins the export's folder");
    // Library and playlists weren't allowed.
    assert_eq!(connection.services, ["listening", "top"]);
    assert_eq!(secrets.get(&secret_key("spotify", "alex@gmail.com")).unwrap().as_deref(), Some("rt-new"));
    let requests = server.received_requests().await.unwrap();
    assert!(requests.iter().all(|r| !String::from_utf8_lossy(&r.body).contains("client_secret")), "PKCE: no secret");
    assert!(!read(&drive, ".savant/config.toml").contains("rt-new"));

    // Connecting again later (say the sign-in expired) keeps the same account, even with another
    // Spotify folder around now.
    std::fs::create_dir_all(drive.root().join("personal/spotify/Jordan")).unwrap();
    let again = syncer.connect_spotify("personal", &[], None, play_browser).await.unwrap();
    assert_eq!(again.account, "alex@gmail.com");
    assert_eq!(drive.config().unwrap().connections.len(), 1);

    // Without an export there, the Spotify name is the account.
    let other = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(other.path(), "", &[]);
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let err = syncer.connect_spotify("personal", &["podcasts".into()], None, |_| Ok(())).await.unwrap_err();
    assert!(err.to_string().contains("listening, library, playlists, top"), "{err}");
}

#[tokio::test]
async fn spotify_needs_its_app_set_up_first() {
    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::init(&dir.path().join("Savant")).unwrap();
    let secrets = MemoryStore::default();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at("http://127.0.0.1:9"));
    let err = syncer.connect_spotify("personal", &[], None, |_| Ok(())).await.unwrap_err();
    assert!(matches!(err, savant_sync::Error::NoSpotifyApp), "{err}");
    assert!(err.to_string().contains("savant spotify setup --client-id"), "{err}");
}

#[tokio::test]
async fn one_name_on_google_and_spotify_syncs_both_and_disconnects_one_at_a_time() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", None).await;
    mock_recently_played(&server, vec![play("Kyoto", "Phoebe Bridgers", "Punisher", "2026-05-13T09:00:05Z")]).await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains("grant_type=refresh_token"))
        .respond_with(ok(json!({ "access_token": "at", "expires_in": 3600 })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/people/me/connections"))
        .and(header("authorization", "Bearer at"))
        .respond_with(ok(json!({ "connections": [{ "resourceName": "people/c1", "etag": "a", "names": [{ "displayName": "Sarah Chen" }] }],
            "nextSyncToken": "ct" })))
        .mount(&server)
        .await;

    let account = "alex@gmail.com";
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), account, &["listening"]);
    let mut config = drive.config().unwrap();
    config.google = Some(GoogleApp { client_id: "cid".into(), client_secret: "secret".into() });
    config.connections.push(Connection {
        provider: "google".into(),
        account: account.into(),
        vault: "personal".into(),
        services: vec!["contacts".into()],
        since: None,
        last_sync: None,
        live: Vec::new(),
        recent_days: None,
    });
    drive.save_config(&config).unwrap();
    let secrets = signed_in(account);
    secrets.set(&google_key(account), "rt").unwrap();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));

    // The bare name syncs both.
    let report = syncer.sync_account(account, &ignore_progress).await.unwrap();
    assert_eq!(report.outcome("listening").unwrap().report.as_ref().unwrap().added, 1);
    assert_eq!(report.outcome("contacts").unwrap().report.as_ref().unwrap().added, 1);
    let all = syncer.sync_all(&ignore_progress).await.unwrap();
    let keys: Vec<&str> = all.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(keys, ["spotify:alex@gmail.com", "google:alex@gmail.com"]);
    assert!(all.iter().all(|(_, r)| r.is_ok()));

    // Disconnecting needs to know which.
    let err = syncer.disconnect(account).unwrap_err();
    assert!(
        err.to_string().contains("google:alex@gmail.com or spotify:alex@gmail.com")
            || err.to_string().contains("spotify:alex@gmail.com or google:alex@gmail.com"),
        "{err}"
    );
    syncer.disconnect("spotify:Alex@Gmail.com").unwrap();
    let config = drive.config().unwrap();
    assert_eq!(config.connections.len(), 1);
    assert_eq!(config.connections[0].provider, "google");
    assert!(secrets.get(&secret_key("spotify", account)).unwrap().is_none());
    assert!(secrets.get(&google_key(account)).unwrap().is_some());
    assert!(drive.root().join("personal/spotify/alex@gmail.com/listening").is_dir(), "files stay");
}

/// Plays the browser's part of Spotify's sign-in: back to Savant with a code.
fn sign_in_in_browser(url: &str) -> std::io::Result<()> {
    let url = url::Url::parse(url).unwrap();
    let param = |k: &str| url.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned()).unwrap();
    let redirect = url::Url::parse(&param("redirect_uri")).unwrap();
    let state = param("state");
    std::thread::spawn(move || {
        let mut stream = std::net::TcpStream::connect(redirect.socket_addrs(|| None).unwrap()[0]).unwrap();
        write!(stream, "GET /callback?code=the-code&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
    });
    Ok(())
}

/// What Spotify says when `me` signs in (no email: development mode doesn't share it).
async fn mock_sign_in(server: &MockServer, refresh_token: &str, me: Value) {
    server.reset().await;
    Mock::given(method("POST"))
        .and(path("/api/token"))
        .and(body_string_contains("grant_type=authorization_code"))
        .respond_with(ok(json!({ "access_token": "sat", "token_type": "Bearer", "expires_in": 3600,
            "refresh_token": refresh_token })))
        .mount(server)
        .await;
    get("/v1/me").respond_with(ok(me)).mount(server).await;
}

#[tokio::test]
async fn a_new_spotify_user_never_takes_over_a_folder_another_user_synced() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "", &[]);
    let secrets = MemoryStore::default();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));

    // Alex connects and syncs, then disconnects: the folder stays.
    mock_sign_in(&server, "rt-alex", json!({ "id": "alexm", "display_name": "Alex" })).await;
    let alex = syncer.connect_spotify("personal", &[], None, sign_in_in_browser).await.unwrap();
    assert_eq!(alex.account, "alexm", "without an email, the Spotify user id");
    std::fs::create_dir_all(drive.root().join("personal/spotify/alexm/listening")).unwrap();
    syncer.disconnect("spotify:alexm").unwrap();

    // Jordan, connecting next, gets a folder of their own.
    mock_sign_in(&server, "rt-jordan", json!({ "id": "jordanp", "display_name": "Jordan" })).await;
    let jordan = syncer.connect_spotify("personal", &[], None, sign_in_in_browser).await.unwrap();
    assert_eq!(jordan.account, "jordanp", "Alex's folder isn't an export for anyone to take");

    // Alex coming back finds their folder again.
    mock_sign_in(&server, "rt-alex-2", json!({ "id": "alexm", "display_name": "Alex" })).await;
    let back = syncer.connect_spotify("personal", &[], None, sign_in_in_browser).await.unwrap();
    assert_eq!(back.account, "alexm");
    assert_eq!(secrets.get(&secret_key("spotify", "jordanp")).unwrap().as_deref(), Some("rt-jordan"));
}

#[tokio::test]
async fn two_spotify_users_with_the_same_display_name_keep_their_own_sign_ins() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "", &[]);
    let secrets = MemoryStore::default();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    mock_sign_in(&server, "rt-first", json!({ "id": "alex1", "display_name": "Alex" })).await;
    let first = syncer.connect_spotify("personal", &[], None, sign_in_in_browser).await.unwrap();
    mock_sign_in(&server, "rt-second", json!({ "id": "alex2", "display_name": "Alex" })).await;
    let second = syncer.connect_spotify("personal", &[], None, sign_in_in_browser).await.unwrap();
    assert_eq!((first.account.as_str(), second.account.as_str()), ("alex1", "alex2"));
    assert_eq!(drive.config().unwrap().connections.len(), 2);
    assert_eq!(secrets.get(&secret_key("spotify", "alex1")).unwrap().as_deref(), Some("rt-first"));
    assert_eq!(secrets.get(&secret_key("spotify", "alex2")).unwrap().as_deref(), Some("rt-second"));

    // Each connecting again keeps their own.
    mock_sign_in(&server, "rt-second-2", json!({ "id": "alex2", "display_name": "Alex" })).await;
    let again = syncer.connect_spotify("personal", &[], None, sign_in_in_browser).await.unwrap();
    assert_eq!(again.account, "alex2");
    assert_eq!(secrets.get(&secret_key("spotify", "alex1")).unwrap().as_deref(), Some("rt-first"));

    // A name another Spotify user already has gets the user id added.
    mock_sign_in(&server, "rt-third", json!({ "id": "alex1-new", "email": "alex1" })).await;
    let third = syncer.connect_spotify("personal", &[], None, sign_in_in_browser).await.unwrap();
    assert_eq!(third.account, "alex1 (alex1-new)");
}

#[tokio::test]
async fn live_library_sync_keeps_the_saved_episodes_only_the_export_has() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", None).await;
    mock_library(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let account = "alex@gmail.com";
    let drive = drive_with_spotify(dir.path(), account, &["library"]);
    let export = dir.path().join("my_spotify_data/Spotify Account Data");
    std::fs::create_dir_all(&export).unwrap();
    std::fs::write(export.join("Userdata.json"), r#"{ "username": "alexm", "email": "alex@gmail.com" }"#).unwrap();
    std::fs::write(
        export.join("YourLibrary.json"),
        r#"{ "tracks": [{ "track": "Kyoto", "artist": "Phoebe Bridgers", "album": "Punisher" }],
             "episodes": [{ "name": "Seed rounds", "show": "Acquired" }] }"#,
    )
    .unwrap();
    savant_core::connectors::import(&drive, "spotify", &dir.path().join("my_spotify_data"), "personal", None).unwrap();

    let secrets = signed_in(account);
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(account, &ignore_progress).await.unwrap();
    let library = read(&drive, "personal/spotify/alex@gmail.com/library.md");
    assert!(library.contains("## Saved songs (2)") && library.contains("## Podcasts (1)"), "{library}");
    assert!(library.ends_with("## Saved episodes (1)\n\n- **Seed rounds** — Acquired\n"), "{library}");

    // The same again changes nothing.
    let report = syncer.sync_account(account, &ignore_progress).await.unwrap();
    let r = report.outcome("library").unwrap().report.clone().unwrap();
    assert_eq!((r.updated, r.unchanged), (0, 1), "{r:?}");
}

#[tokio::test]
async fn spotify_asking_to_wait_a_long_time_ends_this_run_instead_of_retrying() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", None).await;
    get("/v1/me/player/recently-played")
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "7200"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET")).respond_with(ok(json!({}))).with_priority(10).expect(0).mount(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "alex", &["listening", "library", "top"]);
    let secrets = signed_in("alex");
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    let started = std::time::Instant::now();
    let report = syncer.sync_account("alex", &ignore_progress).await.unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "no waiting");
    for service in ["listening", "library", "top"] {
        let error = report.outcome(service).unwrap().error.clone().unwrap_or_default();
        assert_eq!(error, "Spotify asked to wait 120 minutes — it'll sync next time", "{service}");
    }
}

/// A disconnect that happens while Spotify is handing out a new refresh token.
struct DisconnectMeanwhile {
    root: std::path::PathBuf,
    secrets: std::sync::Arc<MemoryStore>,
}

impl wiremock::Respond for DisconnectMeanwhile {
    fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
        let drive = Drive::open(&self.root).unwrap();
        Syncer::new(&drive, &*self.secrets).disconnect("spotify:alex").unwrap();
        ok(json!({ "access_token": "sat", "token_type": "Bearer", "expires_in": 3600, "refresh_token": "rt-rotated" }))
    }
}

#[tokio::test]
async fn a_sign_in_refreshed_after_a_disconnect_is_not_kept() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "alex", &["listening"]);
    let secrets = std::sync::Arc::new(signed_in("alex"));
    Mock::given(method("POST"))
        .and(path("/api/token"))
        .respond_with(DisconnectMeanwhile { root: drive.root().to_path_buf(), secrets: secrets.clone() })
        .mount(&server)
        .await;
    mock_recently_played(&server, vec![play("Kyoto", "Phoebe Bridgers", "Punisher", "2026-05-13T09:00:05Z")]).await;
    let syncer = Syncer::with_endpoints(&drive, &*secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account("alex", &ignore_progress).await.unwrap();
    assert!(drive.config().unwrap().connections.is_empty());
    assert!(secrets.get(&secret_key("spotify", "alex")).unwrap().is_none(), "the new sign-in isn't put back");
}

#[tokio::test]
async fn spotify_playlists_whose_names_clean_up_the_same_each_keep_their_own_file() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", None).await;
    let mount = |lists: Vec<(&'static str, &'static str)>| {
        let server = &server;
        async move {
            get("/v1/me").respond_with(ok(json!({ "id": "alexm" }))).mount(server).await;
            let items: Vec<Value> = lists
                .iter()
                .map(|(id, name)| {
                    json!({ "id": id, "name": name, "owner": { "id": "spotify" }, "snapshot_id": "s1",
                    "description": format!("Playlist {id}"), "items": { "total": 1 } })
                })
                .collect();
            get("/v1/me/playlists").respond_with(ok(json!({ "items": items, "next": null }))).mount(server).await;
        }
    };
    mount(vec![("p1", "Road/trip"), ("p2", "Road:trip"), ("p3", "Road trip (2)")]).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "alex", &["playlists"]);
    let secrets = signed_in("alex");
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account("alex", &ignore_progress).await.unwrap();
    let base = "personal/spotify/alex/playlists";
    let files = [("Road trip", "p1"), ("Road trip (2)", "p2"), ("Road trip (2) (2)", "p3")];
    for (file, id) in files {
        assert!(read(&drive, &format!("{base}/{file}.md")).contains(&format!("Playlist {id}")), "{file}");
    }

    // The first is deleted on Spotify and the others renamed a little: they stay where they are.
    server.reset().await;
    mock_refresh(&server, "rt", None).await;
    mount(vec![("p3", "Road trip (2)!"), ("p2", "Road:trip")]).await;
    syncer.sync_account("alex", &ignore_progress).await.unwrap();
    for (file, id) in &files[1..] {
        assert!(read(&drive, &format!("{base}/{file}.md")).contains(&format!("Playlist {id}")), "{file}");
    }
    assert!(read(&drive, &format!("{base}/Road trip.md")).contains("Playlist p1"));
}

#[tokio::test]
async fn spotify_pages_are_only_followed_on_spotifys_own_address() {
    let server = MockServer::start().await;
    let elsewhere = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ok(json!({ "items": [] }))).mount(&elsewhere).await;
    mock_refresh(&server, "rt", None).await;
    mock_library(&server).await;
    // A "next" page that starts like Spotify's address but goes somewhere else.
    let sneaky = format!("{}@{}/v1/me/albums?offset=50", server.uri(), elsewhere.address());
    get("/v1/me/albums")
        .respond_with(ok(
            json!({ "items": [{ "album": { "name": "Punisher", "artists": [{ "name": "Phoebe Bridgers" }] } }],
            "next": sneaky }),
        ))
        .with_priority(1)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "alex", &["library"]);
    let secrets = signed_in("alex");
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account("alex", &ignore_progress).await.unwrap();
    assert!(elsewhere.received_requests().await.unwrap().is_empty(), "nothing (and no token) went elsewhere");
}

fn extended_play(ts: &str, track: &str, album_artist: &str, album: &str, ms: u64) -> Value {
    json!({ "ts": ts, "ms_played": ms, "master_metadata_track_name": track,
            "master_metadata_album_artist_name": album_artist, "master_metadata_album_album_name": album })
}

fn write_extended_export(dir: &std::path::Path, plays: &[Value]) -> std::path::PathBuf {
    let export = dir.join("my_spotify_data/Spotify Extended Streaming History");
    std::fs::create_dir_all(&export).unwrap();
    std::fs::write(export.join("Streaming_History_Audio_2026.json"), serde_json::to_vec(plays).unwrap()).unwrap();
    dir.join("my_spotify_data")
}

/// A play from the API of a song on a compilation: its own artist, and the album's.
fn compilation_play(name: &str, artist: &str, played_at: &str) -> Value {
    json!({ "played_at": played_at, "track": { "type": "track", "name": name, "artists": [{ "name": artist }],
            "album": { "name": "Indie Mix", "artists": [{ "name": "Various Artists" }] } } })
}

#[tokio::test]
async fn a_live_play_keeps_the_exports_fuller_line_a_minute_apart_and_by_the_albums_artist() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", None).await;
    mock_recently_played(
        &server,
        vec![
            // A second later than the export says: the next minute.
            play("Motion Sickness", "Phoebe Bridgers", "Stranger in the Alps", "2026-05-12T16:15:00.400Z"),
            compilation_play("Emily I'm Sorry", "boygenius", "2026-05-13T09:00:05Z"),
            play("Kyoto", "Phoebe Bridgers", "Punisher", "2026-05-14T09:00:05Z"),
        ],
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "alex", &["listening"]);
    let export = write_extended_export(
        dir.path(),
        &[
            extended_play(
                "2026-05-12T16:14:59Z",
                "Motion Sickness",
                "Phoebe Bridgers",
                "Stranger in the Alps",
                230_000,
            ),
            extended_play("2026-05-13T09:00:05Z", "Emily I'm Sorry", "Various Artists", "Indie Mix", 180_000),
        ],
    );
    savant_core::connectors::import(&drive, "spotify", &export, "personal", Some("alex")).unwrap();
    let secrets = signed_in("alex");
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account("alex", &ignore_progress).await.unwrap();
    let month = "personal/spotify/alex/listening/2026-05.md";
    let text = read(&drive, month);
    assert!(text.contains("entries: 3") && text.contains("**Kyoto**"), "{text}");
    assert_eq!(text.matches("Motion Sickness").count(), 1, "{text}");
    assert!(
        text.contains("**Motion Sickness** — Phoebe Bridgers · Stranger in the Alps (3:50)"),
        "the export's line: {text}"
    );
    assert_eq!(text.matches("Emily I'm Sorry").count(), 1, "{text}");
    assert!(text.contains("**Emily I'm Sorry** — Various Artists · Indie Mix (3:00)"), "{text}");

    // Live first, then the export: still one line each, the export's.
    let other = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(other.path(), "alex", &["listening"]);
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account("alex", &ignore_progress).await.unwrap();
    let export = write_extended_export(
        other.path(),
        &[extended_play("2026-05-13T09:00:05Z", "Emily I'm Sorry", "Various Artists", "Indie Mix", 180_000)],
    );
    savant_core::connectors::import(&drive, "spotify", &export, "personal", Some("alex")).unwrap();
    let text = read(&drive, month);
    assert_eq!(text.matches("Emily I'm Sorry").count(), 1, "{text}");
    assert!(text.contains("**Emily I'm Sorry** — Various Artists · Indie Mix (3:00)"), "{text}");
}

fn account_data_export(dir: &std::path::Path, name: &str, userdata: Option<&str>, plays: &str) -> std::path::PathBuf {
    let export = dir.join(name).join("Spotify Account Data");
    std::fs::create_dir_all(&export).unwrap();
    if let Some(userdata) = userdata {
        std::fs::write(export.join("Userdata.json"), userdata).unwrap();
    }
    std::fs::write(export.join("StreamingHistory_music_0.json"), plays).unwrap();
    dir.join(name)
}

#[tokio::test]
async fn a_play_seen_live_then_in_extended_history_a_second_earlier_is_one_line_the_exports() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", None).await;
    // Live says it ended at 16:15:00.4; the export says 16:14:59 — the minute before.
    mock_recently_played(
        &server,
        vec![play("Motion Sickness", "Phoebe Bridgers", "Stranger in the Alps", "2026-05-12T16:15:00.400Z")],
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let account = "alex@gmail.com";
    let drive = drive_with_spotify(dir.path(), account, &["listening"]);
    let secrets = signed_in(account);
    Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()))
        .sync_account(account, &ignore_progress)
        .await
        .unwrap();
    let export = write_extended_export(
        dir.path(),
        &[extended_play("2026-05-12T16:14:59Z", "Motion Sickness", "Phoebe Bridgers", "Stranger in the Alps", 230_000)],
    );
    savant_core::connectors::import(&drive, "spotify", &export, "personal", Some(account)).unwrap();
    let month = read(&drive, &format!("personal/spotify/{account}/listening/2026-05.md"));
    assert_eq!(month.matches("Motion Sickness").count(), 1, "one play, two lines: {month}");
    assert!(month.contains("**Motion Sickness** — Phoebe Bridgers · Stranger in the Alps (3:50)"), "{month}");
}

#[tokio::test]
async fn a_compilation_play_seen_live_then_in_account_data_is_one_line() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", None).await;
    // Live keys it by the album's artist ("Various Artists"); account data names the song's own.
    mock_recently_played(&server, vec![compilation_play("Holocene", "Bon Iver", "2026-05-12T16:14:31.000Z")]).await;
    let dir = tempfile::tempdir().unwrap();
    let account = "alex@gmail.com";
    let drive = drive_with_spotify(dir.path(), account, &["listening"]);
    let secrets = signed_in(account);
    Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()))
        .sync_account(account, &ignore_progress)
        .await
        .unwrap();
    let export = account_data_export(
        dir.path(),
        "account",
        None,
        r#"[{ "endTime": "2026-05-12 16:14", "artistName": "Bon Iver", "trackName": "Holocene", "msPlayed": 330000 }]"#,
    );
    savant_core::connectors::import(&drive, "spotify", &export, "personal", Some(account)).unwrap();
    let month = read(&drive, &format!("personal/spotify/{account}/listening/2026-05.md"));
    assert_eq!(month.matches("Holocene").count(), 1, "one play, two lines: {month}");
}

#[tokio::test]
async fn a_short_song_played_again_in_the_next_minute_is_kept_and_counted_as_filed() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", None).await;
    // A 61-second song, played twice in a row, with a sync between the plays.
    let intro = |played_at: &str| {
        json!({ "played_at": played_at, "track": { "type": "track", "name": "Intro", "duration_ms": 61_000,
                "artists": [{ "name": "The xx" }], "album": { "name": "xx", "artists": [{ "name": "The xx" }] } } })
    };
    mock_recently_played(&server, vec![intro("2026-05-12T16:14:01.000Z")]).await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "alex", &["listening"]);
    let secrets = signed_in("alex");
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account("alex", &ignore_progress).await.unwrap();

    server.reset().await;
    mock_refresh(&server, "rt", None).await;
    mock_recently_played(&server, vec![intro("2026-05-12T16:15:02.000Z"), intro("2026-05-12T16:14:01.000Z")]).await;
    let report = syncer.sync_account("alex", &ignore_progress).await.unwrap();
    let month = read(&drive, "personal/spotify/alex/listening/2026-05.md");
    assert_eq!(month.matches("**Intro**").count(), 2, "{month}");
    let listening = report.outcome("listening").unwrap().report.clone().unwrap();
    assert_eq!((listening.added, listening.unchanged), (1, 1), "{listening:?}");

    // A play that's already filed by the export (a minute apart) isn't counted as new either.
    server.reset().await;
    mock_refresh(&server, "rt", None).await;
    mock_recently_played(&server, vec![play("Kyoto", "Phoebe Bridgers", "Punisher", "2026-05-13T09:00:05Z")]).await;
    let export = write_extended_export(
        dir.path(),
        &[extended_play("2026-05-13T08:59:58Z", "Kyoto", "Phoebe Bridgers", "Punisher", 230_000)],
    );
    savant_core::connectors::import(&drive, "spotify", &export, "personal", Some("alex")).unwrap();
    let report = syncer.sync_account("alex", &ignore_progress).await.unwrap();
    let listening = report.outcome("listening").unwrap().report.clone().unwrap();
    assert_eq!((listening.added, listening.unchanged), (0, 1), "{listening:?}");
}

#[tokio::test]
async fn connections_are_named_by_the_email_and_an_export_of_the_same_user_joins_them() {
    let server = MockServer::start().await;
    let kyoto = || play("Kyoto", "Phoebe Bridgers", "Punisher", "2026-05-13T09:00:05Z");
    let export_plays = r#"[{ "endTime": "2026-05-13 09:00", "artistName": "Phoebe Bridgers", "trackName": "Kyoto", "msPlayed": 200000 }]"#;
    let userdata = r#"{ "username": "alexm", "email": "alex@gmail.com" }"#;
    let folders = |drive: &Drive| -> Vec<String> {
        let spotify = drive.root().join("personal/spotify");
        let mut names: Vec<String> =
            std::fs::read_dir(spotify).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        names.sort();
        names
    };

    // Spotify shares the email: the connection is named by it, as the export is.
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "", &[]);
    let secrets = MemoryStore::default();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    mock_sign_in(&server, "rt-1", json!({ "id": "alexm", "display_name": "Alex", "email": "alex@gmail.com" })).await;
    let connection = syncer.connect_spotify("personal", &["listening".into()], None, sign_in_in_browser).await.unwrap();
    assert_eq!(connection.account, "alex@gmail.com");
    mock_refresh(&server, "rt-1", None).await;
    mock_recently_played(&server, vec![kyoto()]).await;
    syncer.sync_account(&connection.key(), &ignore_progress).await.unwrap();
    let export = account_data_export(dir.path(), "export", Some(userdata), export_plays);
    savant_core::connectors::import(&drive, "spotify", &export, "personal", None).unwrap();
    assert_eq!(folders(&drive), ["alex@gmail.com"]);

    // It doesn't (older connections didn't ask): the export's username is the connection's user.
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "", &[]);
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    mock_sign_in(&server, "rt-2", json!({ "id": "alexm", "display_name": "Alex" })).await;
    let connection = syncer.connect_spotify("personal", &["listening".into()], None, sign_in_in_browser).await.unwrap();
    assert_eq!(connection.account, "alexm");
    mock_refresh(&server, "rt-2", None).await;
    mock_recently_played(&server, vec![kyoto()]).await;
    syncer.sync_account(&connection.key(), &ignore_progress).await.unwrap();
    let export = account_data_export(dir.path(), "export", Some(userdata), export_plays);
    savant_core::connectors::import(&drive, "spotify", &export, "personal", None).unwrap();
    assert_eq!(folders(&drive), ["alexm"], "the same Spotify user's plays in two folders");
    let month = read(&drive, "personal/spotify/alexm/listening/2026-05.md");
    assert_eq!(month.matches("Kyoto").count(), 1, "{month}");
}

#[tokio::test]
async fn connecting_spotify_never_takes_over_another_users_export() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let drive = drive_with_spotify(dir.path(), "", &[]);
    // Jordan's export is the only Spotify folder.
    let export = account_data_export(
        dir.path(),
        "jordan",
        Some(r#"{ "username": "jordanp", "email": "jordan@example.com" }"#),
        r#"[{ "endTime": "2026-05-13 09:00", "artistName": "Taylor Swift", "trackName": "Anti-Hero", "msPlayed": 200000 }]"#,
    );
    savant_core::connectors::import(&drive, "spotify", &export, "personal", None).unwrap();
    let secrets = MemoryStore::default();
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));

    // Alex connects: a folder of their own.
    mock_sign_in(&server, "rt-alex", json!({ "id": "alexm", "display_name": "Alex" })).await;
    let alex = syncer.connect_spotify("personal", &[], None, sign_in_in_browser).await.unwrap();
    assert_eq!(alex.account, "alexm", "Alex's live plays would go into Jordan's export folder");
    syncer.disconnect("spotify:alexm").unwrap();

    // Jordan connects (without sharing the email): their export's folder.
    mock_sign_in(&server, "rt-jordan", json!({ "id": "jordanp", "display_name": "Jordan" })).await;
    let jordan = syncer.connect_spotify("personal", &[], None, sign_in_in_browser).await.unwrap();
    assert_eq!(jordan.account, "jordan@example.com");
}

#[tokio::test]
async fn an_export_joining_a_connections_folder_shares_its_history_whatever_the_folders_name() {
    let server = MockServer::start().await;
    mock_refresh(&server, "rt", None).await;
    mock_recently_played(&server, vec![play("Kyoto", "Phoebe Bridgers", "Punisher", "2026-05-13T09:00:05Z")]).await;
    let dir = tempfile::tempdir().unwrap();
    // An older connection, named by its display name, which files into "Kai D".
    let account = "Kai D.";
    let drive = drive_with_spotify(dir.path(), account, &["listening"]);
    let secrets = signed_in(account);
    let syncer = Syncer::with_endpoints(&drive, &secrets, Endpoints::all_at(&server.uri()));
    syncer.sync_account(&format!("spotify:{account}"), &ignore_progress).await.unwrap();

    // Extended history, no account given, joins it: the import and the next sync both keep both plays.
    let export = write_extended_export(
        dir.path(),
        &[extended_play("2026-05-12T16:14:59Z", "Motion Sickness", "Phoebe Bridgers", "Stranger in the Alps", 230_000)],
    );
    savant_core::connectors::import(&drive, "spotify", &export, "personal", None).unwrap();
    let month = || read(&drive, "personal/spotify/Kai D/listening/2026-05.md");
    assert!(month().contains("Kyoto") && month().contains("Motion Sickness"), "{}", month());
    syncer.sync_account(&format!("spotify:{account}"), &ignore_progress).await.unwrap();
    assert!(month().contains("Kyoto") && month().contains("Motion Sickness"), "{}", month());
    let folders: Vec<String> = std::fs::read_dir(dir.path().join("Savant/personal/spotify"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    assert_eq!(folders, ["Kai D"]);
}
