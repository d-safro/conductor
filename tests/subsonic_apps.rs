//! What Subsonic apps rely on, call by call: changes to one playlist that overlap, the answers read as XML, what's
//! answered before a login, an AudioMuse-AI that hangs or knows more than your library, a queue whose song is
//! removed, plays handed in together, what others see as "now playing". A server in-process, one short song from
//! ffmpeg, and the other songs copied from it in the database.

use std::{
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use conductor::{
    api::{self, AppState},
    auth::{self, Secrets},
    config::{Config, LibraryConfig},
    db, library,
};
use serde_json::{Value, json};

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success())
}

struct Server {
    base: String,
    http: reqwest::Client,
    st: Arc<AppState>,
    dir: tempfile::TempDir,
}

impl Server {
    /// "One" by Alpha, the admin "boss", and "ann" (with a library of her own when `own`). `tweak`: other settings.
    async fn start(own: bool, tweak: impl FnOnce(&mut Config)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        let file = music.join("Alpha/First/01 One.flac");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let ok = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=2"])
            .args(["-metadata", "title=One", "-metadata", "artist=Alpha", "-metadata", "album=First"])
            .arg(&file)
            .status()
            .unwrap()
            .success();
        assert!(ok, "ffmpeg failed");
        let mut cfg = Config {
            data_dir: dir.path().join("data"),
            libraries: vec![LibraryConfig { name: "Music".into(), path: music, sentinel: None, scan_threads: None }],
            ..Config::default()
        };
        // nothing online
        cfg.catalog = false;
        cfg.deezer_url = "http://127.0.0.1:9".into();
        cfg.lyrics_online = false;
        cfg.covers_fetch = false;
        cfg.concerts = false;
        cfg.info_online = false;
        tweak(&mut cfg);
        std::fs::create_dir_all(&cfg.data_dir).unwrap();
        let pool = db::open(&cfg.data_dir.join("conductor.db")).await.unwrap();
        let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
        auth::create_user(&pool, &secrets, "boss", "boss pass", true).await.unwrap();
        auth::create_user_with(&pool, &secrets, "ann", "ann pass", false, own).await.unwrap();
        let libs = library::ensure_libraries(&pool, &cfg.libraries).await.unwrap();
        let st = Arc::new(AppState::new(pool, secrets, cfg, libs));
        library::scan(&st.db, &st.libs, &st.scan, false).await.unwrap();
        let base = serve(api::router(st.clone())).await;
        Server { base, http: reqwest::Client::builder().no_proxy().build().unwrap(), st, dir }
    }

    /// A call without a login of its own: the answer's text.
    async fn text(&self, method: &str, params: &[(&str, &str)]) -> String {
        let mut q = form_urlencoded::Serializer::new(String::new());
        q.extend_pairs([("v", "1.16.1"), ("c", "test")]);
        q.extend_pairs(params.iter().copied());
        self.http.get(format!("{}/rest/{method}?{}", self.base, q.finish())).send().await.unwrap().text().await.unwrap()
    }

    async fn raw(&self, method: &str, params: &[(&str, &str)]) -> Value {
        let text = self.text(method, &[params, &[("f", "json")]].concat()).await;
        serde_json::from_str::<Value>(&text).unwrap()["subsonic-response"].clone()
    }

    async fn ok(&self, user: &str, method: &str, params: &[(&str, &str)]) -> Value {
        let pass = format!("{user} pass");
        let r = self.raw(method, &[&[("u", user), ("p", pass.as_str())], params].concat()).await;
        assert_eq!(r["status"], "ok", "{method} as {user}: {r}");
        r
    }

    async fn uid(&self, name: &str) -> String {
        sqlx::query_scalar("SELECT id FROM user WHERE name = ?").bind(name).fetch_one(&self.st.db).await.unwrap()
    }

    /// Songs like the scanned one, under these ids (their titles too).
    async fn songs(&self, ids: &[&str]) {
        for id in ids {
            self.song(id, id, "Alpha").await;
        }
    }

    async fn song(&self, id: &str, title: &str, artist: &str) {
        let cols: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('track')").fetch_all(&self.st.db).await.unwrap();
        let from: Vec<&str> = cols
            .iter()
            .map(|c| match c.as_str() {
                "id" => "?1",
                "rel_path" => "?1 || '.flac'",
                "title" | "sort_title" => "?2",
                "artist_name" => "?3",
                other => other,
            })
            .collect();
        let sql = format!("INSERT INTO track ({}) SELECT {} FROM track WHERE title = 'One' LIMIT 1", cols.join(","), from.join(","));
        sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id).bind(title).bind(artist).execute(&self.st.db).await.unwrap();
    }

    /// A playlist of boss's with these songs; its id.
    async fn playlist(&self, ids: &[&str]) -> String {
        let songs: Vec<(&str, &str)> = [("name", "P")].into_iter().chain(ids.iter().map(|i| ("songId", *i))).collect();
        self.ok("boss", "createPlaylist", &songs).await["playlist"]["id"].as_str().unwrap().to_string()
    }

    async fn entries(&self, pid: &str) -> Vec<String> {
        sqlx::query_scalar("SELECT track_id FROM playlist_entry WHERE playlist_id = ? ORDER BY position").bind(pid).fetch_all(&self.st.db).await.unwrap()
    }

    /// Something else (a scan, an import) is writing to the database for half a second: what's asked meanwhile overlaps.
    async fn busy(&self) {
        let mut tx = self.st.db.begin_with("BEGIN IMMEDIATE").await.unwrap();
        sqlx::query("UPDATE user SET name = name").execute(&mut *tx).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        tx.commit().await.unwrap();
    }
}

/// A server on a free port of this computer; its address.
async fn serve(app: axum::Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
    base
}

fn len(v: &Value) -> usize {
    v.as_array().map_or(0, Vec::len)
}

#[tokio::test(flavor = "multi_thread")]
async fn overlapping_changes_to_a_playlist_all_stay() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |_| {}).await;
    s.songs(&["a", "b", "c", "d", "x", "y"]).await;
    let soon = || tokio::time::sleep(Duration::from_millis(100));
    let p = s.playlist(&["a", "b", "c"]).await;
    let change = async |k: &str, v: &str| {
        soon().await;
        s.ok("boss", "updatePlaylist", &[("playlistId", &p), (k, v)]).await;
    };
    tokio::join!(s.busy(), change("songIdToAdd", "x"), change("songIdToAdd", "y"), change("songIndexToRemove", "0"));
    let mut got = s.entries(&p).await;
    got.sort();
    assert_eq!(got, ["b", "c", "x", "y"], "every change answered ok");

    // a friend takes out their song (Chorus) while the owner adds one
    let friends = serve(conductor::jam::router(s.st.clone())).await;
    let p = s.playlist(&["a"]).await;
    let share = s.ok("boss", "playlistShareStart", &[("id", &p)]).await;
    let token = share["playlistShare"]["token"].as_str().unwrap_or_else(|| panic!("{share}")).to_string();
    let friend = async |kind: &str, body: Value| {
        let r = s.http.post(format!("{friends}/jam/pl/{token}/{kind}")).json(&body).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200, "{kind}");
    };
    friend("add", json!({ "id": "b", "guest": "g1" })).await;
    assert_eq!(s.entries(&p).await, ["a", "b"]);
    tokio::join!(
        s.busy(),
        async {
            soon().await;
            friend("remove", json!({ "id": "b", "index": 1, "guest": "g1" })).await;
        },
        async {
            soon().await;
            s.ok("boss", "updatePlaylist", &[("playlistId", &p), ("songIdToAdd", "d")]).await;
        }
    );
    assert_eq!(s.entries(&p).await, ["a", "d"]);
}

#[tokio::test]
async fn a_hung_audiomuse_doesnt_hold_up_the_radio() {
    if !have_ffmpeg() {
        return;
    }
    // it takes the connection and never answers
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        let mut held = vec![];
        loop {
            held.push(l.accept().await.unwrap());
        }
    });
    let s = Server::start(false, |c| c.audiomuse_url = Some(addr)).await;
    s.songs(&["a", "b", "c"]).await;
    // as Encore starts a radio: one call, then the other when that has nothing. An app gives up after 20-30 s.
    let radio = async {
        s.raw("getSonicSimilarTracks", &[("u", "boss"), ("p", "boss pass"), ("id", "a")]).await;
        s.ok("boss", "getSimilarSongs2", &[("id", "a")]).await
    };
    let r = tokio::time::timeout(Duration::from_secs(18), radio).await.expect("no answer in 18 s");
    assert_eq!(len(&r["similarSongs2"]["song"]), 3);
    // the next ones don't wait for it again
    let t = Instant::now();
    s.ok("boss", "getSimilarSongs2", &[("id", "b")]).await;
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
}

#[tokio::test]
async fn smart_rules_match_in_any_case_in_any_alphabet() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |_| {}).await;
    s.song("kino", "Группа крови (100%)", "Кино").await;
    s.song("odos", "ΟΔΟΣ", "Κάποιος").await;
    sqlx::query("UPDATE track SET genre = 'Pop; Русский рок' WHERE id = 'kino'").execute(&s.st.db).await.unwrap();
    let boss = s.uid("boss").await;
    let found = async |op: &str, field: &str, v: &str| {
        let mut ids = api::smart::evaluate(&s.st, &boss, &json!({ "all": [{ op: { field: v } }] })).await.unwrap();
        ids.retain(|i| i == "kino" || i == "odos");
        ids.sort();
        ids.join(" ")
    };
    for (op, field, v, want) in [
        ("contains", "artist", "Кино", "kino"),
        ("contains", "artist", "кино", "kino"),
        ("is", "artist", "КИНО", "kino"),
        ("is", "artist", "кин", ""),
        ("startsWith", "title", "группа", "kino"),
        ("startsWith", "title", "крови", ""),
        ("endsWith", "title", "КРОВИ (100%)", "kino"),
        ("contains", "title", "крови.(", ""), // signs are themselves
        ("notContains", "artist", "кино", "odos"),
        ("isNot", "artist", "кино", "odos"),
        ("contains", "title", "οδος", "odos"),
        ("is", "genre", "русский РОК ", "kino"),
        ("is", "genre", "рок", ""),
        ("isNot", "genre", "русский рок", "odos"),
    ] {
        assert_eq!(found(op, field, v).await, want, "{op} {field} {v}");
    }
}

#[tokio::test]
async fn artist_and_album_info_as_xml_apps_read_it() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |c| {
        c.info_online = true;
        c.info_lang = "en".into();
        for u in [&mut c.musicbrainz_url, &mut c.wikidata_url, &mut c.wikipedia_url, &mut c.coverart_url] {
            *u = "http://127.0.0.1:9".into();
        }
    })
    .await;
    // what was looked up before
    for (kind, key, v) in [
        ("wiki_artist", "en|alpha", json!({ "text": "Rock & roll.", "url": "http://w/a", "image": "http://pics/a.jpg", "mbid": "mb1" })),
        ("wiki_album", "en|alpha|first", json!({ "text": "An album.", "url": "http://w/b", "mbid": "rg1", "images": { "small": "http://pics/s.jpg" } })),
    ] {
        sqlx::query("INSERT INTO catalog_cache (kind, key, value, at) VALUES (?, ?, ?, ?)")
            .bind(kind)
            .bind(key)
            .bind(v.to_string())
            .bind(db::now())
            .execute(&s.st.db)
            .await
            .unwrap();
    }
    let (artist, album): (String, String) = sqlx::query_as("SELECT artist_id, album_id FROM track").fetch_one(&s.st.db).await.unwrap();
    for (method, id, want) in [
        ("getArtistInfo2", &artist, vec!["<biography>Rock &amp;", "<musicBrainzId>mb1</musicBrainzId>", "<largeImageUrl>http://pics/a.jpg</largeImageUrl>"]),
        ("getArtistInfo", &artist, vec!["<artistInfo>", "<biography>Rock &amp;"]),
        ("getAlbumInfo2", &album, vec!["<notes>An album.", "<smallImageUrl>http://pics/s.jpg</smallImageUrl>"]),
    ] {
        let xml = s.text(method, &[("u", "boss"), ("p", "boss pass"), ("id", id)]).await;
        for w in want {
            assert!(xml.contains(w), "{method}: no {w} in {xml}");
        }
    }
}

#[tokio::test]
async fn a_smart_playlists_changed_time_moves_with_its_songs() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |_| {}).await;
    s.songs(&["a", "b"]).await;
    let boss = s.uid("boss").await;
    for (id, sort) in [("never", "title"), ("mixed", "random")] {
        sqlx::query("INSERT INTO playlist (id, owner_id, name, created_at, updated_at, image_path, rules_json) VALUES (?, ?, ?, 1000, 1000, 'x.jpg', ?)")
            .bind(id)
            .bind(&boss)
            .bind(id)
            .bind(json!({ "all": [{ "is": { "playcount": 0 } }], "sort": sort }).to_string())
            .execute(&s.st.db)
            .await
            .unwrap();
    }
    // (read again a minute later: re-filled)
    let read = async |id: &str| {
        sqlx::query("UPDATE playlist SET evaluated_at = evaluated_at - 61").execute(&s.st.db).await.unwrap();
        s.ok("boss", "getPlaylist", &[("id", id)]).await["playlist"].clone()
    };
    for id in ["never", "mixed"] {
        let first = read(id).await;
        assert_eq!(first["songCount"], 3);
        sqlx::query("UPDATE playlist SET songs_changed_at = 2000 WHERE id = ?").bind(id).execute(&s.st.db).await.unwrap();
        for _ in 0..3 {
            assert_eq!(read(id).await["changed"], "1970-01-01T00:33:20Z", "{id}: the same songs");
        }
    }
    s.ok("boss", "scrobble", &[("id", "a")]).await;
    for id in ["never", "mixed"] {
        let after = read(id).await;
        assert_eq!(after["songCount"], 2);
        assert!(after["changed"].as_str().unwrap() > "2026", "{id}: {}", after["changed"]);
        assert_eq!(after["coverArt"], format!("pl-{id}_3e8"), "its picture didn't change");
        let listed = s.ok("boss", "getPlaylists", &[]).await;
        let listed = listed["playlists"]["playlist"].as_array().unwrap().iter().find(|p| p["id"] == id).unwrap().clone();
        assert_eq!(listed["changed"], after["changed"]);
    }
}

#[tokio::test]
async fn extensions_are_told_before_a_login() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |c| c.catalog = true).await;
    // no login, and a made-up one (Aonsoku asks as dummy / dummy)
    for login in [&[][..], &[("u", "dummy"), ("p", "dummy")]] {
        let r = s.raw("getOpenSubsonicExtensions", login).await;
        let names: Vec<&str> = r["openSubsonicExtensions"].as_array().unwrap_or_else(|| panic!("{r}")).iter().filter_map(|e| e["name"].as_str()).collect();
        assert!(names.contains(&"songLyrics"), "{names:?}");
        assert!(names.contains(&"encore.catalog"), "{names:?}");
    }
    assert_eq!(s.raw("ping", &[]).await["error"]["code"], 10, "the rest still needs one");
    // songs you don't have aren't offered: neither is their extension
    let s = Server::start(false, |_| {}).await;
    let r = s.raw("getOpenSubsonicExtensions", &[]).await;
    assert!(!r["openSubsonicExtensions"].as_array().unwrap().iter().any(|e| e["name"] == "encore.catalog"), "{r}");
}

#[tokio::test]
async fn an_api_key_says_whose_it_is() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |_| {}).await;
    let key = auth::create_api_key(&s.st.db, "ann", "an app").await.unwrap();
    let r = s.raw("tokenInfo", &[("apiKey", &key)]).await;
    assert_eq!(r["tokenInfo"], json!({ "username": "ann" }), "{r}");
    assert_eq!(s.raw("tokenInfo", &[("apiKey", "nope")]).await["error"]["code"], 44);
    assert_eq!(s.raw("tokenInfo", &[("u", "ann"), ("p", "ann pass")]).await["error"]["code"], 10, "no key to tell of");
}

#[tokio::test]
async fn sounds_like_fills_up_from_your_own_library() {
    if !have_ffmpeg() {
        return;
    }
    use axum::extract::Request;
    // like AudioMuse: the n nearest songs of the whole server
    let known: Arc<Mutex<Vec<String>>> = Arc::default();
    let k = known.clone();
    let am = serve(axum::Router::new().fallback(move |req: Request| {
        let known = k.clone();
        async move {
            let q: std::collections::HashMap<String, String> =
                form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes()).into_owned().collect();
            let n: usize = q["n"].parse().unwrap();
            let near: Vec<Value> = known.lock().unwrap().iter().filter(|i| **i != q["item_id"]).take(n).map(|i| json!({ "item_id": i, "distance": 0.1 })).collect();
            axum::Json(near)
        }
    }))
    .await;
    let s = Server::start(true, |c| c.audiomuse_url = Some(am)).await;
    let ids: Vec<String> = (0..40).map(|i| format!("s{i:02}")).collect();
    s.songs(&ids.iter().map(String::as_str).collect::<Vec<_>>()).await;
    known.lock().unwrap().extend(ids.iter().cloned());
    // every 5th is ann's: 8 of 40
    let mine: Vec<(&str, &str)> = ids.iter().step_by(5).map(|i| ("id", i.as_str())).collect();
    s.ok("ann", "addToLibrary", &mine).await;
    for (user, count, want) in [("boss", "5", 5), ("ann", "5", 5), ("ann", "20", 7)] {
        let r = s.ok(user, "getSonicSimilarTracks", &[("id", "s00"), ("count", count)]).await;
        assert_eq!(len(&r["sonicMatch"]), want, "{user}, {count} asked for");
    }
}

#[tokio::test]
async fn a_saved_queue_keeps_its_place_when_a_song_is_removed() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |_| {}).await;
    // (place saved, songs removed, the song the place names afterwards)
    for (n, (place, remove, want)) in [("3", vec![4], Some(3)), ("3", vec![0], Some(3)), ("4", vec![0, 2], Some(4)), ("3", vec![3], None), ("4", vec![4], None)].into_iter().enumerate() {
        let ids: Vec<String> = (0..5).map(|i| format!("q{n}-{i}")).collect();
        s.songs(&ids.iter().map(String::as_str).collect::<Vec<_>>()).await;
        let mut q: Vec<(&str, &str)> = ids.iter().map(|i| ("id", i.as_str())).collect();
        q.push(("currentIndex", place));
        s.ok("ann", "savePlayQueueByIndex", &q).await;
        let mut gone: Vec<(&str, &str)> = remove.iter().map(|i| ("id", ids[*i].as_str())).collect();
        gone.push(("confirm", "permanently"));
        assert_eq!(len(&s.ok("boss", "removeSongs", &gone).await["songsRemoved"]["removed"]), remove.len());
        let r = s.ok("ann", "getPlayQueueByIndex", &[]).await["playQueueByIndex"].clone();
        assert_eq!(len(&r["entry"]), 5 - remove.len());
        let at = r["currentIndex"].as_u64().map(|i| r["entry"][i as usize]["id"].clone());
        assert_eq!(at, want.map(|i: usize| json!(ids[i])), "at {place}, {remove:?} removed: {r}");
    }
}

#[tokio::test]
async fn plays_handed_in_together_keep_their_own_times() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |c| c.catalog = true).await;
    s.songs(&["a", "b", "c"]).await;
    // the first and third are ⬇ songs: one isn't here, the other has arrived (as "c") since the app saw it
    sqlx::query("INSERT INTO request (key, title, artists_json, status, asked_at, local_id) VALUES ('dz-t-2', 'c', '[\"Alpha\"]', 'done', 1, 'c')")
        .execute(&s.st.db)
        .await
        .unwrap();
    let ids = [("id", "dz-t-1"), ("id", "a"), ("id", "dz-t-2"), ("id", "b")];
    let times = [("time", "1700000000000"), ("time", "1700000300000"), ("time", "1700000600000"), ("time", "1700000900000")];
    s.ok("boss", "scrobble", &[ids, times].concat()).await;
    let plays: Vec<(String, i64)> = sqlx::query_as("SELECT track_id, played_at FROM play ORDER BY track_id").fetch_all(&s.st.db).await.unwrap();
    assert_eq!(plays, [("a".to_string(), 1700000300), ("b".to_string(), 1700000900), ("c".to_string(), 1700000600)]);
}

#[tokio::test]
async fn a_linked_playlist_says_when_it_was_updated() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |_| {}).await;
    let p = s.playlist(&[]).await;
    sqlx::query("INSERT INTO playlist_source (playlist_id, user_id, link, url, service, title, synced_at) VALUES (?, ?, 'deezer:playlist:1', 'https://x', 'deezer', 'L', 1798396797)")
        .bind(&p)
        .bind(s.uid("boss").await)
        .execute(&s.st.db)
        .await
        .unwrap();
    // in milliseconds, as every time in Conductor's own calls (and as Encore reads it)
    let r = s.ok("boss", "getLinkedPlaylists", &[]).await;
    assert_eq!(r["linkedPlaylists"]["playlist"][0]["synced"], 1798396797000_i64);
}

#[tokio::test]
async fn lyrics_while_the_music_drive_is_off() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |c| c.lyrics_online = true).await;
    s.songs(&["a", "b"]).await;
    sqlx::query("UPDATE track SET has_lyrics = 1 WHERE id = 'b'").execute(&s.st.db).await.unwrap();
    sqlx::query("INSERT INTO lyrics_cache (track_id, body, synced, fetched_at) VALUES ('a', '[00:01.00]found before', 1, ?)")
        .bind(db::now())
        .execute(&s.st.db)
        .await
        .unwrap();
    std::fs::rename(s.dir.path().join("music"), s.dir.path().join("away")).unwrap();
    let login = [("u", "boss"), ("p", "boss pass")];
    // none in its file: what was found online is as good as ever
    let r = s.raw("getLyricsBySongId", &[&login[..], &[("id", "a")]].concat()).await;
    assert_eq!(r["lyricsList"]["structuredLyrics"][0]["line"][0]["value"], "found before", "{r}");
    // its own are on the drive: said, and never "it has none"
    let r = s.raw("getLyricsBySongId", &[&login[..], &[("id", "b")]].concat()).await;
    assert!(r["error"]["message"].as_str().is_some_and(|m| m.contains("drive")), "{r}");
}

#[tokio::test]
async fn a_paused_song_isnt_now_playing() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |_| {}).await;
    s.songs(&["a"]).await;
    let report = async |state: &str| {
        s.ok("ann", "reportPlayback", &[("mediaId", "a"), ("mediaType", "song"), ("positionMs", "0"), ("state", state)]).await;
        len(&s.ok("boss", "getNowPlaying", &[]).await["nowPlaying"]["entry"])
    };
    for (state, seen) in [("starting", 1), ("playing", 1), ("paused", 0), ("playing", 1), ("stopped", 0)] {
        assert_eq!(report(state).await, seen, "{state}");
    }
}

#[tokio::test]
async fn now_playing_says_where_in_the_song_it_is() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |_| {}).await;
    s.songs(&["a"]).await;
    let at = async || s.ok("boss", "getNowPlaying", &[]).await["nowPlaying"]["entry"][0].clone();
    let report = async |ms: &str| s.ok("ann", "reportPlayback", &[("mediaId", "a"), ("mediaType", "song"), ("positionMs", ms), ("state", "playing")]).await;
    // an app that only says what it's playing: no position is made up
    s.ok("ann", "scrobble", &[("id", "a"), ("submission", "false")]).await;
    assert!(at().await["positionMs"].is_null());
    report("50000").await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let e = at().await;
    assert_eq!(e["state"], "playing");
    let ms = e["positionMs"].as_i64().unwrap();
    assert!((50300..55000).contains(&ms), "it moves on: {ms}");
    // and the same app's "playing now" for the song doesn't lose it; a repeat starts over
    s.ok("ann", "scrobble", &[("id", "a"), ("submission", "false")]).await;
    assert!(at().await["positionMs"].as_i64().unwrap() >= 50300);
    report("0").await;
    assert!(at().await["positionMs"].as_i64().unwrap() < 5000);
}

#[tokio::test]
async fn arrived_songs_come_newest_arrival_first() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(false, |c| c.catalog = true).await;
    // "late" was asked for first and arrived last; "new" is still looked for
    for (key, status, asked, arrived) in [("dz-t-1", "done", 100, Some(900)), ("dz-t-2", "done", 200, Some(250)), ("dz-t-3", "done", 300, Some(350)), ("dz-t-4", "retry", 400, None)] {
        sqlx::query("INSERT INTO request (key, title, artists_json, status, asked_at, arrived_at) VALUES (?, ?, '[\"Beta\"]', ?, ?, ?)")
            .bind(key)
            .bind(key)
            .bind(status)
            .bind(asked)
            .bind(arrived)
            .execute(&s.st.db)
            .await
            .unwrap();
    }
    let list = async |p: &[(&str, &str)]| {
        let r = s.ok("boss", "getRequests", p).await;
        r["requests"]["request"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap()[5..].to_string()).collect::<Vec<_>>().join(" ")
    };
    assert_eq!(list(&[("state", "done"), ("count", "2")]).await, "1 3");
    assert_eq!(list(&[]).await, "4 3 2 1", "all of them: by when they were asked for");
}
