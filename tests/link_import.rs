//! Playlists and albums by their link, read from stand-ins for each service: Spotify's embed page, Apple Music's
//! playlist page and the iTunes lookup, TIDAL's API (with its key), and the worker that keeps linked playlists up
//! to date. A server's state in-process (no HTTP of its own); `tests/api.rs` has the calls an app makes, with
//! Deezer's stand-in.

use std::{
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use conductor::{
    api::AppState,
    auth::{self, Secrets},
    config::{Config, LibraryConfig},
    db,
    import::{apply::Options, jobs, link},
    library,
};
use serde_json::{Value, json};

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success())
}

fn tone(path: &std::path::Path, title: &str, artist: &str, album: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=2"])
        .args(["-metadata", &format!("title={title}"), "-metadata", &format!("artist={artist}"), "-metadata", &format!("album={album}")])
        .arg(path)
        .status()
        .unwrap()
        .success();
    assert!(ok, "ffmpeg failed for {}", path.display());
}

/// What a stand-in answers: a page, or JSON.
enum Answer {
    Html(String),
    Json(Value),
}

/// The services on a local port: `answer(path, query, the Authorization header)`; 404 when None.
async fn stand_in(answer: impl Fn(&str, &str, &str) -> Option<Answer> + Clone + Send + Sync + 'static) -> String {
    use axum::{extract::Request, response::IntoResponse};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new().fallback(move |req: Request| {
        let answer = answer.clone();
        async move {
            let auth = req.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            let query = form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes()).map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
            match answer(req.uri().path(), &query, &auth) {
                Some(Answer::Html(h)) => axum::response::Html(h).into_response(),
                Some(Answer::Json(v)) => axum::Json(v).into_response(),
                None => (axum::http::StatusCode::NOT_FOUND, "not here").into_response(),
            }
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

struct State {
    st: Arc<AppState>,
    user: String,
    _dir: tempfile::TempDir,
}

/// One account and a library of One and Two by Alpha (First Album) and Three by The Beta Band.
async fn state(tweak: impl FnOnce(&mut Config)) -> State {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    tone(&music.join("Alpha/First Album/01 One.flac"), "One", "Alpha", "First Album");
    tone(&music.join("Alpha/First Album/02 Two.flac"), "Two", "Alpha", "First Album");
    tone(&music.join("The Beta Band/Second/01 Three.flac"), "Three", "The Beta Band", "Second");
    let mut cfg = Config {
        data_dir: dir.path().join("data"),
        libraries: vec![LibraryConfig { name: "Music".into(), path: music, sentinel: None, scan_threads: None }],
        ..Config::default()
    };
    // nothing online but the stand-ins
    cfg.catalog = false;
    for url in [&mut cfg.deezer_url, &mut cfg.spotify_web_url, &mut cfg.apple_music_url, &mut cfg.itunes_url, &mut cfg.tidal_api_url, &mut cfg.tidal_auth_url] {
        *url = "http://127.0.0.1:9".into();
    }
    cfg.lyrics_online = false;
    cfg.covers_fetch = false;
    cfg.concerts = false;
    cfg.info_online = false;
    cfg.slskd_fast_test = true;
    tweak(&mut cfg);
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    let pool = db::open(&cfg.data_dir.join("conductor.db")).await.unwrap();
    let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
    auth::create_user(&pool, &secrets, "owner", "owner pass", true).await.unwrap();
    let libs = library::ensure_libraries(&pool, &cfg.libraries).await.unwrap();
    let st = Arc::new(AppState::new(pool, secrets, cfg, libs));
    library::scan(&st.db, &st.libs, &st.scan, false).await.unwrap();
    let user = sqlx::query_scalar("SELECT id FROM user WHERE name = 'owner'").fetch_one(&st.db).await.unwrap();
    State { st, user, _dir: dir }
}

impl State {
    async fn track(&self, title: &str) -> String {
        sqlx::query_scalar("SELECT id FROM track WHERE title = ?").bind(title).fetch_one(&self.st.db).await.unwrap()
    }

    async fn songs_of(&self, pid: &str) -> Vec<String> {
        sqlx::query_scalar("SELECT track_id FROM playlist_entry WHERE playlist_id = ? ORDER BY position").bind(pid).fetch_all(&self.st.db).await.unwrap()
    }

    /// Bring a link in now (no preview): the import's report.
    async fn bring(&self, url: &str, opts: Options) -> anyhow::Result<Value> {
        let id = db::random_id()[..16].to_string();
        let input = json!({ "link": url });
        sqlx::query("INSERT INTO import_batch (id, user_id, input_json, status, created_at) VALUES (?, ?, ?, 'running', 1)")
            .bind(&id)
            .bind(&self.user)
            .bind(input.to_string())
            .execute(&self.st.db)
            .await?;
        jobs::run(&self.st, &id, &self.user, &input, &opts).await
    }

    async fn playlists(&self) -> Vec<(String, String)> {
        sqlx::query_as("SELECT id, name FROM playlist WHERE owner_id = ? ORDER BY created_at, name").bind(&self.user).fetch_all(&self.st.db).await.unwrap()
    }
}

fn embed(entity: Value) -> Answer {
    let next = json!({ "props": { "pageProps": { "state": { "data": { "entity": entity } } } } });
    Answer::Html(format!(r#"<!DOCTYPE html><html><body><div id="__next"></div><script id="__NEXT_DATA__" type="application/json">{next}</script></body></html>"#))
}

fn sp_row(title: &str, by: &str, n: u8) -> Value {
    json!({ "entityType": "track", "title": title, "subtitle": by, "duration": 2000, "uri": format!("spotify:track:{}", n.to_string().repeat(22)), "isPlayable": true })
}

#[tokio::test]
async fn a_spotify_playlist_from_its_public_page() {
    if !have_ffmpeg() {
        return;
    }
    let base = stand_in(|path, _, _| match path {
        "/embed/playlist/37i9dQZF1DXcBWIGoYBM5M" => Some(embed(json!({
            "type": "playlist", "name": "Road trip", "subtitle": "someone",
            "trackList": [sp_row("Three", "The Beta Band, Someone Else", 3), sp_row("Nowhere To Be Found", "Nobody", 9), sp_row("One", "Alpha", 1)],
        }))),
        "/embed/album/6N9PS4QXF1D0OWPk0Sxtb4" => Some(embed(json!({ "type": "album", "name": "First Album", "subtitle": "Alpha", "trackList": [sp_row("One", "Alpha", 1), sp_row("Two", "Alpha", 2)] }))),
        // a private playlist: Spotify's page has nothing for it
        "/embed/playlist/0000000000000000000000" => Some(Answer::Html(r#"<script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"status":404}}}</script>"#.into())),
        _ => None,
    })
    .await;
    let s = state(|c| c.spotify_web_url = base.clone()).await;
    let (one, three) = (s.track("One").await, s.track("Three").await);

    let r = s.bring("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M?si=abc", Options::only("playlists")).await.unwrap();
    assert_eq!(r["sources"], json!(["Spotify"]));
    assert_eq!((r["found"]["playlistSongs"].as_i64(), r["matched"]["playlistSongs"].as_i64(), r["missingTotal"].as_i64()), (Some(3), Some(2), Some(1)), "{r}");
    assert_eq!(r["missing"][0]["title"], "Nowhere To Be Found");
    let lists = s.playlists().await;
    assert_eq!(lists.len(), 1);
    assert_eq!(lists[0].1, "Road trip");
    assert_eq!(s.songs_of(&lists[0].0).await, [three.clone(), one.clone()], "in Spotify's order");
    let src = jobs::source(&s.st, &lists[0].0).await.unwrap().unwrap();
    assert_eq!((src.service.as_str(), src.url.as_str(), src.songs, src.here, src.ask, src.keep_synced), ("spotify", "https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M", 3, 2, false, false));
    let comment: String = sqlx::query_scalar("SELECT comment FROM playlist WHERE id = ?").bind(&lists[0].0).fetch_one(&s.st.db).await.unwrap();
    assert!(comment.starts_with("Imported from Spotify on "), "{comment}");

    // Spotify's own way of writing it names the same playlist: updated, not made twice
    let r = s.bring("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M", Options::only("playlists")).await.unwrap();
    assert_eq!((r["changes"]["playlistsNew"].as_i64(), r["changes"]["playlistsUpdated"].as_i64()), (Some(0), Some(1)));
    assert_eq!(s.playlists().await.len(), 1);

    // an album: its songs are in the library, and it's hearted
    let r = s.bring("https://open.spotify.com/album/6N9PS4QXF1D0OWPk0Sxtb4", Options::only("albums")).await.unwrap();
    assert_eq!((r["found"]["albumSongs"].as_i64(), r["matched"]["albumSongs"].as_i64(), r["changes"]["albums"].as_i64()), (Some(2), Some(2), Some(1)), "{r}");
    assert_eq!(s.playlists().await.len(), 1, "an album makes no playlist");

    // what Spotify doesn't show says so, and what isn't there too
    let e = s.bring("https://open.spotify.com/playlist/0000000000000000000000", Options::only("playlists")).await.unwrap_err();
    assert!(format!("{e:#}").contains("private"), "{e:#}");
    let e = s.bring("https://open.spotify.com/playlist/1111111111111111111111", Options::only("playlists")).await.unwrap_err();
    assert!(format!("{e:#}").contains("Spotify doesn't show that playlist"), "{e:#}");
}

#[tokio::test]
async fn an_apple_music_playlist_and_album() {
    if !have_ffmpeg() {
        return;
    }
    let base = stand_in(|path, q, _| {
        let lockup = |id: &str, title: &str, by: &str| {
            json!({ "title": title, "artistName": by, "duration": 2000, "contentDescriptor": { "kind": "song", "identifiers": { "storeAdamID": id } } })
        };
        let it = |id: i64, title: &str, by: &str, n: i64| {
            json!({ "wrapperType": "track", "kind": "song", "trackId": id, "trackName": title, "artistName": by, "collectionName": "First Album", "trackTimeMillis": 2000, "discNumber": 1, "trackNumber": n })
        };
        match path {
            "/am/gb/playlist/road-trip/pl.u-abc123" => {
                // the page names the songs loosely ("1" as the catalog won't); the lookup gives their catalog names
                let data = json!([{ "data": { "sections": [{ "itemKind": "trackLockup", "items": [lockup("11", "1", "alpha"), lockup("99", "Gone From The Store", "Nobody"), lockup("13", "Three", "The Beta Band")] }] } }]);
                let ld = json!({ "@type": "MusicPlaylist", "name": "Road trip", "numTracks": 120 });
                Some(Answer::Html(format!(
                    r#"<html><head><script type="application/ld+json">{ld}</script></head><body><script type="application/json" id="serialized-server-data">{data}</script></body></html>"#
                )))
            }
            "/it/lookup" if q.contains("id=11,99,13") && q.contains("country=gb") => Some(Answer::Json(json!({ "results": [it(11, "One", "Alpha", 1), it(13, "Three", "The Beta Band", 1)] }))),
            "/it/lookup" if q.contains("id=555") && q.contains("entity=song") => Some(Answer::Json(json!({ "results": [
                { "wrapperType": "collection", "collectionId": 555, "collectionName": "First Album", "artistName": "Alpha" },
                it(12, "Two", "Alpha", 2), it(11, "One", "Alpha", 1), it(14, "A Bonus Song", "Alpha", 3),
            ] }))),
            "/it/lookup" => Some(Answer::Json(json!({ "results": [] }))),
            _ => None,
        }
    })
    .await;
    let s = state(|c| {
        c.apple_music_url = format!("{base}/am");
        c.itunes_url = format!("{base}/it");
    })
    .await;
    let (one, three) = (s.track("One").await, s.track("Three").await);
    let r = s.bring("https://music.apple.com/gb/playlist/road-trip/pl.u-abc123?l=en", Options::only("playlists")).await.unwrap();
    assert_eq!(r["sources"], json!(["Apple Music"]));
    assert_eq!((r["matched"]["playlistSongs"].as_i64(), r["missingTotal"].as_i64()), (Some(2), Some(1)), "{r}");
    assert_eq!(r["missing"][0]["title"], "Gone From The Store", "a song the lookup doesn't know keeps the page's names");
    assert!(r["notes"][0].as_str().unwrap().contains("3 of this playlist's 120 songs"), "{r}");
    let lists = s.playlists().await;
    assert_eq!(s.songs_of(&lists[0].0).await, [one, three]);

    let r = s.bring("https://music.apple.com/us/album/first-album/555", Options::only("albums")).await.unwrap();
    assert_eq!((r["found"]["albumSongs"].as_i64(), r["matched"]["albumSongs"].as_i64(), r["missingTotal"].as_i64(), r["changes"]["albums"].as_i64()), (Some(3), Some(2), Some(1), Some(1)), "{r}");
    assert_eq!((r["missing"][0]["title"].as_str(), r["missing"][0]["ofAlbum"].as_bool()), (Some("A Bonus Song"), Some(true)));

    // a playlist whose page lists nothing readable says so, rather than making an empty playlist
    let e = s.bring("https://music.apple.com/us/playlist/pl.nothing", Options::only("playlists")).await.unwrap_err();
    assert!(format!("{e:#}").contains("Apple Music doesn't show that playlist"), "{e:#}");
}

#[tokio::test]
async fn a_tidal_playlist_needs_its_key_and_reads_page_by_page() {
    if !have_ffmpeg() {
        return;
    }
    let tokens = Arc::new(AtomicUsize::new(0));
    let t2 = tokens.clone();
    let base = stand_in(move |path, q, auth| {
        let track = |id: &str, title: &str, version: Option<&str>| json!({ "id": id, "type": "tracks", "attributes": { "title": title, "version": version, "isrc": format!("ZZTST00000{id}"), "duration": "PT2S" } });
        if path == "/auth/token" {
            t2.fetch_add(1, Ordering::SeqCst);
            // client id and secret, as Basic: "the id:the secret"
            return (auth == "Basic dGhlIGlkOnRoZSBzZWNyZXQ=").then(|| Answer::Json(json!({ "access_token": "tok", "expires_in": 3600 })));
        }
        if auth != "Bearer tok" || !q.contains("countryCode=DE") {
            return None;
        }
        let pl = "/v2/playlists/1b418bb8-90a7-4f87-901d-707993838346";
        Some(Answer::Json(match path {
            p if p == pl => json!({ "data": { "id": "x", "type": "playlists", "attributes": { "name": "Road trip", "description": "For the road" } } }),
            p if p == format!("{pl}/relationships/items") && q.contains("page[cursor]=two") => json!({
                "data": [{ "id": "3", "type": "tracks" }], "included": [track("3", "Three", None)], "links": { "self": "x" },
            }),
            p if p == format!("{pl}/relationships/items") => json!({
                "data": [{ "id": "1", "type": "tracks" }, { "id": "v", "type": "videos" }, { "id": "9", "type": "tracks" }],
                "included": [track("1", "One", None), track("9", "Lost", Some("Live"))],
                "links": { "self": "x", "next": "/playlists/x/relationships/items?page[cursor]=two", "meta": { "nextCursor": "two" } },
            }),
            "/v2/tracks" if q.contains("filter[id]=1,9,3") => json!({
                "data": [
                    { "id": "1", "type": "tracks", "relationships": { "artists": { "data": [{ "id": "a1", "type": "artists" }] }, "albums": { "data": [{ "id": "al1", "type": "albums" }] } } },
                    { "id": "9", "type": "tracks", "relationships": { "artists": { "data": [{ "id": "a9", "type": "artists" }] } } },
                    { "id": "3", "type": "tracks", "relationships": { "artists": { "data": [{ "id": "a3", "type": "artists" }] } } },
                ],
                "included": [
                    { "id": "a1", "type": "artists", "attributes": { "name": "Alpha" } }, { "id": "a9", "type": "artists", "attributes": { "name": "Nobody" } },
                    { "id": "a3", "type": "artists", "attributes": { "name": "The Beta Band" } }, { "id": "al1", "type": "albums", "attributes": { "title": "First Album" } },
                ],
            }),
            _ => return None,
        }))
    })
    .await;
    let url = "https://tidal.com/browse/playlist/1b418bb8-90a7-4f87-901d-707993838346";
    // without TIDAL's key it says what's needed, before asking TIDAL anything
    let off = state(|c| {
        c.tidal_api_url = format!("{base}/v2");
        c.tidal_auth_url = format!("{base}/auth/token");
    })
    .await;
    let e = off.bring(url, Options::only("playlists")).await.unwrap_err();
    assert!(format!("{e:#}").contains("tidal_client_id"), "{e:#}");
    assert_eq!(tokens.load(Ordering::SeqCst), 0);

    let s = state(|c| {
        c.tidal_api_url = format!("{base}/v2");
        c.tidal_auth_url = format!("{base}/auth/token");
        c.tidal_client_id = Some("the id".into());
        c.tidal_client_secret = Some("the secret".into());
        c.tidal_country = "de".into();
    })
    .await;
    let r = s.bring(url, Options::only("playlists")).await.unwrap();
    assert_eq!(r["sources"], json!(["TIDAL"]));
    assert_eq!((r["found"]["playlistSongs"].as_i64(), r["matched"]["playlistSongs"].as_i64()), (Some(3), Some(2)), "both pages, the video left out: {r}");
    let m = &r["missing"][0];
    assert_eq!((m["title"].as_str(), m["artist"].as_str(), m["isrc"].as_str(), m["duration_ms"].as_i64()), (Some("Lost (Live)"), Some("Nobody"), Some("ZZTST000009"), Some(2000)), "{m}");
    let lists = s.playlists().await;
    assert_eq!(s.songs_of(&lists[0].0).await, [s.track("One").await, s.track("Three").await]);

    // a key TIDAL doesn't take says so
    let bad = state(|c| {
        c.tidal_api_url = format!("{base}/v2");
        c.tidal_auth_url = format!("{base}/auth/token");
        c.tidal_client_id = Some("the id".into());
        c.tidal_client_secret = Some("wrong".into());
    })
    .await;
    let e = bad.bring(url, Options::only("playlists")).await.unwrap_err();
    assert!(format!("{e:#}").contains("didn't take the API key"), "{e:#}");
}

#[tokio::test]
async fn linked_playlists_kept_up_to_date() {
    if !have_ffmpeg() {
        return;
    }
    // the playlist on Spotify grows between reads; the second one is gone the second time
    let reads = Arc::new(AtomicUsize::new(0));
    let r2 = reads.clone();
    let base = stand_in(move |path, _, _| match path {
        "/embed/playlist/37i9dQZF1DXcBWIGoYBM5M" => {
            let n = r2.fetch_add(1, Ordering::SeqCst);
            let mut rows = vec![sp_row("One", "Alpha", 1)];
            if n > 0 {
                rows.insert(0, sp_row("Two", "Alpha", 2));
            }
            Some(embed(json!({ "type": "playlist", "name": "Growing", "trackList": rows })))
        }
        "/embed/playlist/2222222222222222222222" if r2.load(Ordering::SeqCst) < 2 => Some(embed(json!({ "type": "playlist", "name": "Going", "trackList": [sp_row("Three", "The Beta Band", 3)] }))),
        _ => None,
    })
    .await;
    let s = state(|c| {
        c.spotify_web_url = base.clone();
        c.link_sync_hours = 24;
    })
    .await;
    let (one, two, three) = (s.track("One").await, s.track("Two").await, s.track("Three").await);
    let mut keep = Options::only("playlists");
    keep.keep_synced = Some(true);
    s.bring("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M", keep.clone()).await.unwrap();
    s.bring("https://open.spotify.com/playlist/2222222222222222222222", keep).await.unwrap();
    let lists = s.playlists().await;
    let growing = lists.iter().find(|l| l.1 == "Growing").unwrap().0.clone();
    let going = lists.iter().find(|l| l.1 == "Going").unwrap().0.clone();
    assert_eq!(s.songs_of(&growing).await, [one.as_str()]);

    // not due yet: nothing is read
    assert_eq!(jobs::update_due(&s.st).await.unwrap(), 0);
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    // a day later both are due: one is updated; the other can't be read any more, keeps its songs and says why
    sqlx::query("UPDATE playlist_source SET synced_at = synced_at - 25 * 3600").execute(&s.st.db).await.unwrap();
    assert_eq!(jobs::update_due(&s.st).await.unwrap(), 1);
    assert_eq!(s.songs_of(&growing).await, [two.clone(), one.clone()]);
    assert_eq!(s.songs_of(&going).await, [three.as_str()], "a playlist that can't be read is left as it is");
    let gone = jobs::source(&s.st, &going).await.unwrap().unwrap();
    assert!(gone.error.as_deref().is_some_and(|e| e.contains("Spotify doesn't show that playlist")), "{:?}", gone.error);
    assert!(jobs::source(&s.st, &growing).await.unwrap().unwrap().error.is_none());
    // tried once, not again until it's due again
    assert_eq!(jobs::update_due(&s.st).await.unwrap(), 0);

    // each update by itself leaves only its latest import in the list
    sqlx::query("UPDATE playlist_source SET synced_at = synced_at - 25 * 3600 WHERE playlist_id = ?").bind(&growing).execute(&s.st.db).await.unwrap();
    assert_eq!(jobs::update_due(&s.st).await.unwrap(), 1);
    let auto: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM import_batch WHERE json_extract(input_json, '$.auto') = 1 AND json_extract(input_json, '$.playlist') = ?")
        .bind(&growing)
        .fetch_one(&s.st.db)
        .await
        .unwrap();
    assert_eq!(auto, 1);

    // turned off: never by itself; "update now" still does
    jobs::keep_synced(&s.st, &growing, false).await.unwrap();
    sqlx::query("UPDATE playlist_source SET synced_at = 1").execute(&s.st.db).await.unwrap();
    jobs::keep_synced(&s.st, &going, false).await.unwrap();
    assert_eq!(jobs::update_due(&s.st).await.unwrap(), 0);
    let before = reads.load(Ordering::SeqCst);
    let id = jobs::update_source(&s.st, &growing).await.unwrap();
    for _ in 0..200 {
        let b = jobs::get(&s.st, &id).await.unwrap().unwrap();
        if b.status == "done" {
            break;
        }
        assert_ne!(b.status, "failed", "{:?}", b.error);
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(reads.load(Ordering::SeqCst), before + 1);

    // deleting the playlist forgets where it came from: the link makes a new one
    sqlx::query("DELETE FROM playlist WHERE id = ?").bind(&growing).execute(&s.st.db).await.unwrap();
    assert!(jobs::source(&s.st, &growing).await.unwrap().is_none());
    assert_eq!(link::Service::ALL.len(), 4);
}

/// Another version of a song isn't the song: both parts of one come in, and an acoustic version you don't have is
/// missing (and that one is asked for), not the plain song you have.
#[tokio::test]
async fn another_version_of_a_song_isnt_it() {
    if !have_ffmpeg() {
        return;
    }
    let base = stand_in(|path, _, _| {
        let t = |id: i64, title: &str| json!({ "id": id, "title": title, "artist": { "name": "The Beta Band" }, "album": { "title": "Second" }, "duration": 2 });
        match path {
            "/embed/playlist/37i9dQZF1DXcBWIGoYBM5M" => Some(embed(json!({
                "type": "playlist", "name": "Versions", "subtitle": "someone",
                "trackList": [sp_row("Suite - Pts. 3 & 4", "Alpha", 1), sp_row("Suite - Pts. 1 & 2", "Alpha", 2), sp_row("Three - Acoustic", "The Beta Band", 3)],
            }))),
            "/search/track" => Some(Answer::Json(json!({ "data": [t(1, "Three"), t(2, "Three (Acoustic Version)")] }))),
            "/track/1" => Some(Answer::Json(t(1, "Three"))),
            "/track/2" => Some(Answer::Json(t(2, "Three (Acoustic Version)"))),
            _ => None,
        }
    })
    .await;
    let s = state(|c| {
        c.spotify_web_url = base.clone();
        c.deezer_url = base.clone();
        c.catalog = true;
    })
    .await;
    let (one, two, three) = (s.track("One").await, s.track("Two").await, s.track("Three").await);
    for (id, title) in [(&one, "Suite (Parts I-II)"), (&two, "Suite (Parts III-IV)")] {
        sqlx::query("UPDATE track SET title = ? WHERE id = ?").bind(title).bind(id).execute(&s.st.db).await.unwrap();
    }
    // an older Spotify sync took the plain one for it
    sqlx::query("INSERT INTO spotify_map (spotify_id, track_id) VALUES (?, ?)").bind("3".repeat(22)).bind(&three).execute(&s.st.db).await.unwrap();

    let opts = Options { ask_missing: 10, ..Options::only("playlists") };
    let r = s.bring("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M", opts).await.unwrap();
    assert_eq!(s.songs_of(&s.playlists().await[0].0).await, [two, one], "each part, and not the plain Three");
    assert_eq!((r["missingTotal"].as_i64(), r["missing"][0]["title"].as_str()), (Some(1), Some("Three - Acoustic")), "{r}");
    let asked: Vec<String> = sqlx::query_scalar("SELECT title FROM request").fetch_all(&s.st.db).await.unwrap();
    assert_eq!(asked, ["Three (Acoustic Version)"]);

    // the same for whatever looks a song up in your library (Spotify sync, ⬇ songs, albums)
    let find = async |title, album| conductor::catalog::find(&s.st, title, "The Beta Band", album, Some(2)).await.map(|x| x.id);
    assert_eq!(find("Three - Live", "").await, None);
    assert_eq!(find("Three - 2009 Remaster", "").await, Some(three.clone()));
    assert_eq!(find("Three - Live", "Second").await, Some(three.clone()), "the same album and length: a live album's song by its name alone");
}
