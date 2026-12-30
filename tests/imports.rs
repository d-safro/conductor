//! What an import leaves behind: the playlists, hearts, ratings and plays of an export, an account or a link, once, a
//! second time, stopped part way and undone; and the same for Spotify sync. A server's state in-process, with
//! stand-ins for Deezer and Spotify.

use std::{
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use conductor::{
    api::AppState,
    auth::{self, Secrets},
    catalog::acquire,
    config::{Config, LibraryConfig},
    db,
    import::{
        apply::{self, Options, Plan},
        jobs,
    },
    library, spotify,
};
use serde_json::{Value, json};

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success())
}

fn tone(path: &Path, title: &str, artist: &str, album: &str) {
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

/// A service on a local port: `answer(path, query)` is the status and the JSON.
async fn stand_in<F: Future<Output = (u16, Value)> + Send>(answer: impl Fn(String, String) -> F + Clone + Send + Sync + 'static) -> String {
    use axum::{extract::Request, http::StatusCode, response::IntoResponse};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new().fallback(move |req: Request| {
        let answer = answer.clone();
        async move {
            let (status, v) = answer(req.uri().path().to_string(), req.uri().query().unwrap_or("").to_string()).await;
            match v.as_str() {
                Some(html) => (StatusCode::from_u16(status).unwrap(), axum::response::Html(html.to_string())).into_response(),
                None => (StatusCode::from_u16(status).unwrap(), axum::Json(v)).into_response(),
            }
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

/// (title, artist, album, seconds)
type T = (&'static str, &'static str, &'static str, i64);
const AB: &[T] = &[("One", "Alpha", "A", 100), ("Two", "Alpha", "A", 100)];

struct State {
    st: Arc<AppState>,
    user: String,
    _dir: tempfile::TempDir,
}

/// One account ("owner", an admin) and a library of these songs.
async fn state(songs: &[T], tweak: impl FnOnce(&mut Config)) -> State {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    for (i, (t, a, al, _)) in songs.iter().enumerate() {
        tone(&music.join(format!("{a}/{al}/{:02} {t}.flac", i + 1)), t, a, al);
    }
    let mut cfg = Config {
        data_dir: dir.path().join("data"),
        libraries: vec![LibraryConfig { name: "Music".into(), path: music, sentinel: None, scan_threads: None }],
        ..Config::default()
    };
    cfg.catalog = false;
    for url in [&mut cfg.deezer_url, &mut cfg.spotify_web_url, &mut cfg.spotify_api_url, &mut cfg.spotify_accounts_url, &mut cfg.itunes_url] {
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
    for (t, _, al, d) in songs {
        sqlx::query("UPDATE track SET duration_ms = ? WHERE title = ? AND album_name = ?").bind(d * 1000).bind(t).bind(al).execute(&st.db).await.unwrap();
    }
    let user = sqlx::query_scalar("SELECT id FROM user WHERE name = 'owner'").fetch_one(&st.db).await.unwrap();
    State { st, user, _dir: dir }
}

impl State {
    async fn track(&self, title: &str) -> String {
        sqlx::query_scalar("SELECT id FROM track WHERE title = ?").bind(title).fetch_one(&self.st.db).await.unwrap()
    }

    async fn batch(&self, input: &Value) -> String {
        let id = db::random_id()[..16].to_string();
        sqlx::query("INSERT INTO import_batch (id, user_id, input_json, status, created_at) VALUES (?, ?, ?, 'running', 1)")
            .bind(&id)
            .bind(&self.user)
            .bind(input.to_string())
            .execute(&self.st.db)
            .await
            .unwrap();
        id
    }

    /// Import this now: the batch and its report.
    async fn import(&self, input: Value, opts: Options) -> anyhow::Result<(String, Value)> {
        let id = self.batch(&input).await;
        Ok((id.clone(), jobs::run(&self.st, &id, &self.user, &input, &opts).await?))
    }

    /// An export of these files, imported.
    async fn export(&self, files: &[(&str, &str)], opts: Options) -> Value {
        let d = tempfile::tempdir().unwrap();
        for (n, b) in files {
            let p = d.path().join(n);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        }
        self.import(json!({ "path": d.path().to_string_lossy() }), opts).await.unwrap().1
    }

    /// The playlists, in the order they were made, each with its songs ("title" of `songs`).
    async fn lists(&self) -> Vec<(String, Vec<String>)> {
        let all: Vec<(String, String)> = sqlx::query_as("SELECT id, name FROM playlist ORDER BY rowid").fetch_all(&self.st.db).await.unwrap();
        let mut out = vec![];
        for (id, name) in all {
            let songs = sqlx::query_scalar("SELECT t.title FROM playlist_entry e JOIN track t ON t.id = e.track_id WHERE e.playlist_id = ? ORDER BY e.position");
            out.push((name, songs.bind(id).fetch_all(&self.st.db).await.unwrap()));
        }
        out
    }

    async fn songs_of(&self, playlist: &str) -> Vec<String> {
        self.lists().await.into_iter().find(|l| l.0 == playlist).unwrap_or_else(|| panic!("no playlist {playlist}")).1
    }

    /// "title / album" → (play count, rating)
    async fn marks(&self) -> Vec<(String, i64, i64)> {
        sqlx::query_as("SELECT t.title || ' / ' || t.album_name, a.play_count, a.rating FROM annotation a JOIN track t ON t.id = a.item_id ORDER BY 1")
            .fetch_all(&self.st.db)
            .await
            .unwrap()
    }

    /// How often this was played, and when last: a song, an album or an artist.
    async fn played(&self, kind: &str, id: &str) -> (i64, Option<i64>) {
        sqlx::query_as("SELECT play_count, last_played FROM annotation WHERE user_id = ? AND item_kind = ? AND item_id = ?")
            .bind(&self.user)
            .bind(kind)
            .bind(id)
            .fetch_one(&self.st.db)
            .await
            .unwrap()
    }

    async fn starred(&self, title: &str) -> Option<i64> {
        sqlx::query_scalar::<_, Option<i64>>("SELECT starred_at FROM annotation WHERE user_id = ? AND item_kind = 'track' AND item_id = ?")
            .bind(&self.user)
            .bind(self.track(title).await)
            .fetch_optional(&self.st.db)
            .await
            .unwrap()
            .flatten()
    }

    /// The song asked for as `key` has arrived: it's this one of the library (what `adopt` does after its scan).
    async fn arrives(&self, key: &str, title: &str) {
        let local = self.track(title).await;
        let r = sqlx::query("UPDATE request SET local_id = ?, status = 'done' WHERE key = ?").bind(&local).bind(key).execute(&self.st.db).await.unwrap();
        assert_eq!(r.rows_affected(), 1, "{key} was asked for");
        acquire::apply_wants(&self.st, key, &local).await.unwrap();
    }
}

/// A song as Spotify's account data lists it in a playlist.
fn item(title: &str, artist: &str, album: &str, n: u32) -> Value {
    json!({ "track": { "trackName": title, "artistName": artist, "albumName": album, "trackUri": format!("spotify:track:{n:0>22}") }, "episode": null })
}

/// Spotify's Playlist1.json: (name, description, songs).
fn spotify_lists(l: &[(&str, &str, Vec<Value>)]) -> String {
    json!({ "playlists": l.iter().map(|(n, d, i)| json!({ "name": n, "description": d, "items": i })).collect::<Vec<_>>() }).to_string()
}

fn names(l: &[(String, Vec<String>)]) -> Vec<&str> {
    l.iter().map(|x| x.0.as_str()).collect()
}

/// Deezer knowing one song, "Wanted" by Nobody (its id is 7).
async fn deezer_with_wanted() -> String {
    stand_in(async |path: String, _| {
        let t = json!({ "id": 7, "title": "Wanted", "artist": { "name": "Nobody" }, "album": { "title": "Y" }, "duration": 100 });
        match path.as_str() {
            "/search/track" => (200, json!({ "data": [t] })),
            "/track/7" => (200, t),
            _ => (200, json!({})),
        }
    })
    .await
}

#[tokio::test]
async fn a_song_asked_for_joins_every_playlist_it_is_in() {
    if !have_ffmpeg() {
        return;
    }
    let dz = deezer_with_wanted().await;
    let s = state(&[AB[0], AB[1], ("The file that came", "Nobody", "Y", 100)], |c| {
        c.deezer_url = dz;
        c.catalog = true;
    })
    .await;
    let (one, two, wanted) = (|| item("One", "Alpha", "A", 1), || item("Two", "Alpha", "A", 2), || item("Wanted", "Nobody", "Y", 9));
    let export = spotify_lists(&[("Road", "", vec![one(), wanted(), two()]), ("Summer", "", vec![wanted(), one()]), ("Without", "", vec![two()])]);
    s.export(&[("Playlist1.json", &export)], Options { ask_missing: 10, ..Options::default() }).await;
    s.arrives("dz-t-7", "The file that came").await;
    let has = |l: Vec<String>| l.iter().any(|t| t == "The file that came");
    assert!(has(s.songs_of("Road").await), "Road");
    assert!(has(s.songs_of("Summer").await), "Summer");
    assert!(!has(s.songs_of("Without").await));
}

#[tokio::test]
async fn importing_the_export_again_updates_its_playlists() {
    if !have_ffmpeg() {
        return;
    }
    let export = |name: &str, about: &str, song: Value| spotify_lists(&[(name, about, vec![song])]);
    let (one, two) = (|| item("One", "Alpha", "A", 1), || item("Two", "Alpha", "A", 2));
    // one with a description
    let s = state(AB, |_| {}).await;
    s.export(&[("Playlist1.json", &export("Road", "for driving", one()))], Options::default()).await;
    let r = s.export(&[("Playlist1.json", &export("Road", "for driving", two()))], Options::default()).await;
    assert_eq!(r["changes"]["playlistsUpdated"], 1);
    assert_eq!(s.lists().await, [("Road".to_string(), vec!["Two".to_string()])]);
    // the same name from somewhere else isn't that playlist: it doesn't lose its songs to it
    s.export(&[("Road.m3u", "#EXTINF:100,Alpha - One\nx/One.flac\n")], Options::default()).await;
    assert_eq!(s.lists().await, [("Road".to_string(), vec!["Two".to_string()]), ("Road (imported)".to_string(), vec!["One".to_string()])]);
    s.export(&[("Playlist1.json", &export("Road", "for driving", one()))], Options::default()).await;
    assert_eq!(names(&s.lists().await), ["Road", "Road (imported)"]);
    assert_eq!(s.songs_of("Road").await, ["One"]);
    // one whose name you already had here
    let s = state(AB, |_| {}).await;
    sqlx::query("INSERT INTO playlist (id, owner_id, name, comment, created_at, updated_at) VALUES ('mine', ?, 'Road', '', 1, 1)").bind(&s.user).execute(&s.st.db).await.unwrap();
    for _ in 0..3 {
        s.export(&[("Playlist1.json", &export("Road", "", one()))], Options::default()).await;
    }
    assert_eq!(s.lists().await, [("Road".to_string(), vec![]), ("Road (imported)".to_string(), vec!["One".to_string()])], "yours is as it was");
}

#[tokio::test]
async fn two_playlists_of_one_name_stay_two() {
    if !have_ffmpeg() {
        return;
    }
    let s = state(AB, |_| {}).await;
    let export = spotify_lists(&[("Mix", "", vec![item("One", "Alpha", "A", 1)]), ("Mix", "", vec![item("Two", "Alpha", "A", 2)])]);
    let both = [("Mix".to_string(), vec!["One".to_string()]), ("Mix (imported)".to_string(), vec!["Two".to_string()])];
    let r = s.export(&[("Playlist1.json", &export)], Options::default()).await;
    assert_eq!((&r["changes"]["playlistsNew"], &r["changes"]["playlistsUpdated"]), (&json!(2), &json!(0)));
    assert_eq!(s.lists().await, both);
    // and again: each is updated
    let r = s.export(&[("Playlist1.json", &export)], Options::default()).await;
    assert_eq!((&r["changes"]["playlistsNew"], &r["changes"]["playlistsUpdated"]), (&json!(0), &json!(2)));
    assert_eq!(s.lists().await, both);
    // two files of one name in two folders
    let s = state(AB, |_| {}).await;
    s.export(&[("a/Mix.m3u", "#EXTINF:100,Alpha - One\nx/One.flac\n"), ("b/Mix.m3u", "#EXTINF:100,Alpha - Two\nx/Two.flac\n")], Options::default()).await;
    assert_eq!(s.lists().await.len(), 2);
}

#[tokio::test]
async fn a_song_on_two_albums_keeps_two_sets_of_marks() {
    if !have_ffmpeg() {
        return;
    }
    let heads: &[T] = &[("Once in a Lifetime", "Talking Heads", "Remain in Light", 259), ("Once in a Lifetime", "Talking Heads", "Stop Making Sense", 325)];
    let t = |id: i64, album: &str, ms: i64, plays: i64, rating: i64| {
        format!(
            "<key>{id}</key><dict><key>Track ID</key><integer>{id}</integer><key>Name</key><string>Once in a Lifetime</string><key>Artist</key><string>Talking Heads</string>\
             <key>Album</key><string>{album}</string><key>Total Time</key><integer>{ms}</integer><key>Play Count</key><integer>{plays}</integer><key>Rating</key><integer>{rating}</integer>\
             <key>Loved</key><true/></dict>"
        )
    };
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>Tracks</key><dict>{}{}</dict><key>Playlists</key><array><dict><key>Name</key><string>Both</string>
           <key>Playlist Items</key><array><dict><key>Track ID</key><integer>1</integer></dict><dict><key>Track ID</key><integer>2</integer></dict></array></dict></array></dict></plist>"#,
        t(1, "Remain in Light", 259_000, 3, 100),
        t(2, "Stop Making Sense", 325_000, 40, 40)
    );
    let s = state(heads, |_| {}).await;
    let r = s.export(&[("Library.xml", &xml)], Options::default()).await;
    assert_eq!(s.marks().await, [("Once in a Lifetime / Remain in Light".to_string(), 3, 5), ("Once in a Lifetime / Stop Making Sense".to_string(), 40, 2)]);
    assert_eq!(s.songs_of("Both").await.len(), 2);
    assert_eq!(r["changes"]["hearts"], 2, "both loved");
    // the exact files
    let s = state(heads, |_| {}).await;
    s.export(&[("Both.m3u", "Talking Heads/Remain in Light/01 Once in a Lifetime.flac\nTalking Heads/Stop Making Sense/02 Once in a Lifetime.flac\n")], Options::default()).await;
    assert_eq!(s.songs_of("Both").await.len(), 2);
}

#[tokio::test]
async fn a_liked_song_that_was_downloaded_keeps_the_date_it_was_liked() {
    if !have_ffmpeg() {
        return;
    }
    let dz = deezer_with_wanted().await;
    let s = state(&[AB[0], ("The file that came", "Nobody", "Y", 100)], |c| {
        c.deezer_url = dz;
        c.catalog = true;
    })
    .await;
    let csv = "\"Track URI\",\"Track Name\",\"Artist Name(s)\",\"Album Name\",\"Added At\"\n\
        \"spotify:track:4uLU6hMCjMI75M1A2tKUQC\",\"One\",\"Alpha\",\"A\",\"2016-02-03T00:00:00Z\"\n\
        \"spotify:track:4uLU6hMCjMI75M1A2tKUQD\",\"Wanted\",\"Nobody\",\"Y\",\"2015-02-03T00:00:00Z\"\n";
    s.export(&[("Liked_Songs.csv", csv)], Options { ask_missing: 10, ..Options::default() }).await;
    assert_eq!(s.starred("One").await, db::parse_iso("2016-02-03T00:00:00Z"));
    s.arrives("dz-t-7", "The file that came").await;
    assert_eq!(s.starred("The file that came").await, db::parse_iso("2015-02-03T00:00:00Z"));
}

/// A play count that came without the plays behind it (from Navidrome, or iTunes), for a song and its album.
async fn counted(s: &State, title: &str, n: i64, last: i64) -> (String, String) {
    let id = s.track(title).await;
    let album: String = sqlx::query_scalar("SELECT album_id FROM track WHERE id = ?").bind(&id).fetch_one(&s.st.db).await.unwrap();
    for (kind, id) in [("track", &id), ("album", &album)] {
        sqlx::query("INSERT INTO annotation (user_id, item_kind, item_id, play_count, last_played) VALUES (?, ?, ?, ?, ?)")
            .bind(&s.user).bind(kind).bind(id).bind(n).bind(last).execute(&s.st.db).await.unwrap();
    }
    (id, album)
}

#[tokio::test]
async fn an_undone_import_leaves_the_play_numbers_as_they_were() {
    if !have_ffmpeg() {
        return;
    }
    let of = |s: &State, id: &str, album: &str| [(id.to_string(), (album.to_string(), s.user.clone()))].into();
    // the import's play is older than your last one; then newer; then you play it once more before undoing
    for (at, since) in [(1_600_000_000, None), (1_750_000_000, None), (1_750_000_000, Some(1_760_000_000))] {
        // with a play count (iTunes) as well, or the play only
        for more in [0, 5] {
            let what = format!("{at}, {since:?}, {more}");
            let s = state(AB, |_| {}).await;
            let (one, album) = counted(&s, "One", 10, 1_700_000_000).await;
            let b = s.batch(&json!({})).await;
            let counts = if more > 0 { vec![(one.clone(), more, Some(at + 5))] } else { vec![] };
            let plan = Plan { plays: vec![(one.clone(), at)], counts, of: of(&s, &one, &album), ..Plan::default() };
            apply::apply(&s.st, &b, &s.user, &plan, &Options::default()).await.unwrap();
            assert_eq!(s.played("track", &one).await.0, 11 + more, "{what}");
            if let Some(t) = since {
                sqlx::query("INSERT INTO play (user_id, track_id, played_at, client) VALUES (?, ?, ?, 'app')").bind(&s.user).bind(&one).bind(t).execute(&s.st.db).await.unwrap();
                sqlx::query("UPDATE annotation SET play_count = play_count + 1, last_played = ?").bind(t).execute(&s.st.db).await.unwrap();
            }
            apply::undo(&s.st, &b).await.unwrap();
            let want = (10 + i64::from(since.is_some()), Some(since.unwrap_or(1_700_000_000)));
            assert_eq!(s.played("track", &one).await, want, "the song: {what}");
            assert_eq!(s.played("album", &album).await, want, "its album: {what}");
        }
    }
}

#[tokio::test]
async fn an_import_that_stopped_part_way_can_be_undone_or_done_again() {
    if !have_ffmpeg() {
        return;
    }
    for again in [false, true] {
        let s = state(AB, |_| {}).await;
        let (one, _) = counted(&s, "One", 10, 1_700_000_000).await;
        let two = s.track("Two").await;
        let mut plays: Vec<(String, i64)> = (0..8).map(|i| (one.clone(), 1_600_000_000 + i * 1000)).collect();
        plays.extend((0..2100).map(|i| (two.clone(), 1_500_000_000 + i * 1000)));
        let plan = Plan { plays, ..Plan::default() };
        // the disk is full after the first 2000 plays
        sqlx::raw_sql("CREATE TRIGGER full BEFORE INSERT ON play WHEN (SELECT COUNT(*) FROM play) >= 2050 BEGIN SELECT RAISE(ABORT, 'disk full'); END").execute(&s.st.db).await.unwrap();
        let b = s.batch(&json!({})).await;
        assert!(apply::apply(&s.st, &b, &s.user, &plan, &Options::default()).await.is_err());
        sqlx::raw_sql("DROP TRIGGER full; UPDATE import_batch SET status = 'failed'").execute(&s.st.db).await.unwrap();
        if again {
            let b = s.batch(&json!({})).await;
            let c = apply::apply(&s.st, &b, &s.user, &plan, &Options::default()).await.unwrap();
            assert_eq!(c.plays_already_there, 2000);
            assert_eq!((s.played("track", &one).await.0, s.played("track", &two).await.0), (18, 2100));
        } else {
            jobs::undo(&s.st, &b).await.unwrap();
            assert_eq!(s.played("track", &one).await, (10, Some(1_700_000_000)), "as before the import");
        }
    }
}

const LONG: &str = "37i9dQZF1DXcBWIGoYBM5M";

/// A signed-in Spotify with a playlist of 250 songs, whose public page shows the first 100. `bad`: the paths that
/// fail, once `failing` is set.
async fn long_spotify_playlist(bad: &'static [&'static str], failing: Arc<AtomicBool>) -> String {
    stand_in(move |path: String, query: String| {
        let failing = failing.load(Ordering::SeqCst);
        async move {
            let path = path.replace(LONG, "LONG");
            if failing && bad.contains(&path.as_str()) {
                return (if path.contains("token") { 400 } else { 503 }, json!({}));
            }
            let id = |i: usize| format!("{i:0>22}");
            match path.as_str() {
                "/acc/api/token" => (200, json!({ "access_token": "tok" })),
                "/api/playlists/LONG" => (200, json!({ "name": "Long", "description": "" })),
                "/api/playlists/LONG/items" => {
                    let from: usize = query.split('&').find_map(|x| x.strip_prefix("offset=")).and_then(|x| x.parse().ok()).unwrap_or(0);
                    let items: Vec<Value> = (from..(from + 100).min(250))
                        .map(|i| json!({ "track": { "type": "track", "id": id(i), "name": format!("Song {i}"), "artists": [{ "name": "Alpha" }], "duration_ms": 100_000 } }))
                        .collect();
                    (200, json!({ "items": items, "next": (from + 100 < 250).then(|| format!("/playlists/{LONG}/items?limit=100&offset={}", from + 100)) }))
                }
                "/embed/playlist/LONG" => {
                    let rows: Vec<Value> = (0..100)
                        .map(|i| json!({ "entityType": "track", "title": format!("Song {i}"), "subtitle": "Alpha", "duration": 100_000, "uri": format!("spotify:track:{}", id(i)) }))
                        .collect();
                    let next = json!({ "props": { "pageProps": { "state": { "data": { "entity": { "type": "playlist", "name": "Long", "trackList": rows } } } } } });
                    (200, json!(format!(r#"<script id="__NEXT_DATA__" type="application/json">{next}</script>"#)))
                }
                _ => (404, json!({})),
            }
        }
    })
    .await
}

#[tokio::test]
async fn a_linked_playlist_isnt_cut_when_its_service_fails() {
    if !have_ffmpeg() {
        return;
    }
    for bad in [&["/api/playlists/LONG"][..], &["/acc/api/token"], &["/api/playlists/LONG/items", "/api/playlists/LONG/tracks"]] {
        let failing = Arc::new(AtomicBool::new(false));
        let base = long_spotify_playlist(bad, failing.clone()).await;
        let s = state(&[("Song 0", "Alpha", "A", 100)], |c| {
            c.spotify_web_url = base.clone();
            c.spotify_api_url = format!("{base}/api");
            c.spotify_accounts_url = format!("{base}/acc");
        })
        .await;
        sqlx::query("INSERT INTO setting (key, value) VALUES ('spotify_token', '{\"client_id\":\"c\",\"refresh_token\":\"r\"}')").execute(&s.st.db).await.unwrap();
        let input = json!({ "link": format!("https://open.spotify.com/playlist/{LONG}"), "login": true });
        let keep = Options { keep_synced: Some(true), ..Options::only("playlists") };
        // brought in while it fails: the public page's first 100 are better than nothing
        failing.store(true, Ordering::SeqCst);
        s.import(input.clone(), keep.clone()).await.unwrap();
        let songs = async || -> (i64, Option<String>) { sqlx::query_as("SELECT songs, error FROM playlist_source").fetch_one(&s.st.db).await.unwrap() };
        assert_eq!(songs().await, (100, None), "{bad:?}");
        failing.store(false, Ordering::SeqCst);
        let due = async || {
            sqlx::query("UPDATE playlist_source SET synced_at = 1").execute(&s.st.db).await.unwrap();
            jobs::update_due(&s.st).await.unwrap()
        };
        assert_eq!(due().await, 1);
        assert_eq!(songs().await, (250, None), "{bad:?}: all of them once the sign-in works");
        // then it fails: the playlist stays, and says why
        failing.store(true, Ordering::SeqCst);
        assert_eq!(due().await, 0);
        let (n, why) = songs().await;
        assert_eq!(n, 250, "{bad:?}");
        assert!(why.as_deref().is_some_and(|w| w.contains("first 100") && w.contains("sign-in")), "{why:?}");
        // the same when the link is pasted again
        assert!(s.import(input, keep).await.is_err());
        assert_eq!(songs().await.0, 250);
        failing.store(false, Ordering::SeqCst);
        assert_eq!(due().await, 1);
        assert_eq!(songs().await, (250, None));
    }
}

#[tokio::test]
async fn a_linked_deezer_playlist_isnt_cut_when_a_page_fails() {
    if !have_ffmpeg() {
        return;
    }
    let busy = json!({ "error": { "type": "Exception", "message": "Service busy", "code": 700 } });
    for (status, answer) in [(200, busy), (403, json!({}))] {
        let failing = Arc::new(AtomicBool::new(false));
        let f = failing.clone();
        let base = stand_in(move |path: String, query: String| {
            let failure = f.load(Ordering::SeqCst).then(|| (status, answer.clone()));
            async move {
                let from: usize = query.split('&').find_map(|x| x.strip_prefix("index=")).and_then(|x| x.parse().ok()).unwrap_or(0);
                match (path.as_str(), failure) {
                    ("/playlist/5", _) => (200, json!({ "id": 5, "title": "Long" })),
                    ("/playlist/5/tracks", Some(f)) if from == 100 => f,
                    ("/playlist/5/tracks", _) => {
                        let songs: Vec<Value> = (from..(from + 100).min(150)).map(|i| json!({ "id": 1000 + i, "title": format!("Song {i}"), "artist": { "name": "Alpha" }, "duration": 100 })).collect();
                        (200, json!({ "data": songs, "next": (from == 0).then_some("more") }))
                    }
                    _ => (404, json!({})),
                }
            }
        })
        .await;
        let s = state(&[("Song 0", "Alpha", "A", 100)], |c| c.deezer_url = base).await;
        s.import(json!({ "link": "https://www.deezer.com/playlist/5" }), Options { keep_synced: Some(true), ..Options::only("playlists") }).await.unwrap();
        failing.store(true, Ordering::SeqCst);
        sqlx::query("UPDATE playlist_source SET synced_at = 1").execute(&s.st.db).await.unwrap();
        jobs::update_due(&s.st).await.unwrap();
        let (n, why): (i64, Option<String>) = sqlx::query_as("SELECT songs, error FROM playlist_source").fetch_one(&s.st.db).await.unwrap();
        assert_eq!(n, 150, "{status}");
        assert!(why.is_some_and(|w| w.contains("Deezer")), "{status}: it says why");
    }
}

// ───── Spotify sync ─────

/// Spotify with these Liked Songs, and Deezer: it knows "Wanted" (by ISRC), and its answer about the song whose ISRC is
/// SLOW waits until `gate` opens (`asked`: it's being asked).
async fn synced(liked: Arc<std::sync::Mutex<Vec<Value>>>, songs: &[T], gate: Arc<tokio::sync::Semaphore>, asked: Arc<AtomicBool>) -> State {
    let base = stand_in(move |path: String, _| {
        let (liked, gate, asked) = (liked.lock().unwrap().clone(), gate.clone(), asked.clone());
        async move {
            let wanted = json!({ "id": 7, "title": "Wanted", "artist": { "name": "Nobody" }, "album": { "title": "Y" }, "duration": 100 });
            match path.as_str() {
                "/api/token" => (200, json!({ "access_token": "acc" })),
                "/me/tracks" => (200, json!({ "items": liked, "total": liked.len(), "next": null })),
                "/track/isrc:WANTED" | "/track/7" => (200, wanted),
                "/track/isrc:SLOW" => {
                    asked.store(true, Ordering::SeqCst);
                    let _p = gate.acquire().await.unwrap();
                    (200, json!({}))
                }
                _ => (200, json!({ "items": [], "data": [], "next": null })),
            }
        }
    })
    .await;
    let s = state(songs, |c| {
        c.catalog = true;
        c.deezer_url = base.clone();
        c.spotify_api_url = base.clone();
        c.spotify_accounts_url = base;
    })
    .await;
    sqlx::query("INSERT INTO setting (key, value) VALUES ('spotify_token', '{\"client_id\":\"c\",\"refresh_token\":\"r\"}')").execute(&s.st.db).await.unwrap();
    s
}

fn liked(title: &str, artist: &str, isrc: Option<&str>, at: &str) -> Value {
    json!({ "added_at": at, "track": { "id": format!("sp-{title}"), "name": title, "type": "track", "artists": [{ "name": artist }], "duration_ms": 100_000, "external_ids": { "isrc": isrc } } })
}

/// The heart taken off, as `unstar` does it.
async fn unheart(s: &State, title: &str) {
    sqlx::query("UPDATE annotation SET starred_at = NULL WHERE item_kind = 'track' AND item_id = ?").bind(s.track(title).await).execute(&s.st.db).await.unwrap();
}

#[tokio::test]
async fn a_song_unhearted_here_stays_so_after_the_next_sync() {
    if !have_ffmpeg() {
        return;
    }
    let (one, wanted) = (liked("One", "Alpha", None, "2015-01-01T00:00:00Z"), liked("Wanted", "Nobody", Some("WANTED"), "2014-01-01T00:00:00Z"));
    let songs = Arc::new(std::sync::Mutex::new(vec![one.clone(), wanted.clone()]));
    let s = synced(songs.clone(), &[AB[0], ("The file that came", "Nobody", "Y", 100)], Arc::new(tokio::sync::Semaphore::new(9)), Default::default()).await;
    spotify::sync_once(&s.st).await.unwrap();
    assert_eq!(s.starred("One").await, db::parse_iso("2015-01-01T00:00:00Z"));
    s.arrives("dz-t-7", "The file that came").await;
    assert!(s.starred("The file that came").await.is_some());
    // one that was here, and one that has just arrived
    unheart(&s, "One").await;
    unheart(&s, "The file that came").await;
    for _ in 0..2 {
        spotify::sync_once(&s.st).await.unwrap();
        assert_eq!((s.starred("One").await, s.starred("The file that came").await), (None, None));
        assert_eq!(s.songs_of("Liked Songs").await, ["One", "The file that came"], "the playlist is Spotify's");
    }
    // hearted here again: it gets Spotify's date, as before
    sqlx::query("UPDATE annotation SET starred_at = 5 WHERE item_kind = 'track' AND item_id = ?").bind(s.track("One").await).execute(&s.st.db).await.unwrap();
    spotify::sync_once(&s.st).await.unwrap();
    assert_eq!(s.starred("One").await, db::parse_iso("2015-01-01T00:00:00Z"));
    // taken off on Spotify and liked there anew: that's a new heart
    unheart(&s, "One").await;
    *songs.lock().unwrap() = vec![wanted.clone()];
    spotify::sync_once(&s.st).await.unwrap();
    *songs.lock().unwrap() = vec![liked("One", "Alpha", None, "2020-01-01T00:00:00Z"), wanted];
    spotify::sync_once(&s.st).await.unwrap();
    assert_eq!(s.starred("One").await, db::parse_iso("2020-01-01T00:00:00Z"));
    assert_eq!(s.starred("The file that came").await, None);
}

#[tokio::test]
async fn a_song_unliked_on_spotify_loses_the_heart_sync_gave_it() {
    if !have_ffmpeg() {
        return;
    }
    let one = liked("One", "Alpha", None, "2015-01-01T00:00:00Z");
    let two = liked("Two", "Beta", None, "2016-01-01T00:00:00Z");
    let songs = Arc::new(std::sync::Mutex::new(vec![two.clone(), one.clone()]));
    let mine = ("Only here", "Gamma", "Z", 100);
    let s = synced(songs.clone(), &[AB[0], ("Two", "Beta", "Y", 100), mine], Arc::new(tokio::sync::Semaphore::new(9)), Default::default()).await;
    sqlx::query("INSERT INTO annotation (user_id, item_kind, item_id, starred_at) SELECT id, 'track', ?, 5 FROM user")
        .bind(s.track("Only here").await)
        .execute(&s.st.db)
        .await
        .unwrap();
    let hearts = async || (s.starred("One").await.is_some(), s.starred("Two").await.is_some(), s.starred("Only here").await.is_some());
    spotify::sync_once(&s.st).await.unwrap();
    assert_eq!(hearts().await, (true, true, true));
    // answers that don't say it was unliked: nothing at all, and a song Spotify can't show now
    for odd in [vec![], vec![two.clone(), json!({ "added_at": "2015-01-01T00:00:00Z", "track": null })]] {
        *songs.lock().unwrap() = odd;
        spotify::sync_once(&s.st).await.unwrap();
        assert_eq!(hearts().await, (true, true, true));
    }
    // still liked, under another id and with a length that's no longer this file's: it isn't found, but may be it
    let mut other = one.clone();
    other["track"]["id"] = json!("sp-other");
    other["track"]["artists"][0]["name"] = json!("Someone else");
    *songs.lock().unwrap() = vec![two.clone(), other];
    spotify::sync_once(&s.st).await.unwrap();
    assert_eq!(s.songs_of("Liked Songs").await, ["Two"]);
    assert_eq!(hearts().await, (true, true, true));
    // unliked there
    *songs.lock().unwrap() = vec![two];
    spotify::sync_once(&s.st).await.unwrap();
    assert_eq!(hearts().await, (false, true, true), "the one hearted only here stays");
    // hearted here since: that's yours
    sqlx::query("UPDATE annotation SET starred_at = 9 WHERE item_kind = 'track' AND item_id = ?").bind(s.track("One").await).execute(&s.st.db).await.unwrap();
    spotify::sync_once(&s.st).await.unwrap();
    assert_eq!(s.starred("One").await, Some(9));
}

#[tokio::test]
async fn a_liked_song_arrives_in_its_place_in_spotifys_order() {
    if !have_ffmpeg() {
        return;
    }
    // liked in the same second as the one above it
    let at = "2015-01-01T00:00:00Z";
    let songs = Arc::new(std::sync::Mutex::new(vec![liked("One", "Alpha", None, at), liked("Wanted", "Nobody", Some("WANTED"), at)]));
    let s = synced(songs, &[AB[0], ("The file that came", "Nobody", "Y", 100)], Arc::new(tokio::sync::Semaphore::new(9)), Default::default()).await;
    spotify::sync_once(&s.st).await.unwrap();
    s.arrives("dz-t-7", "The file that came").await;
    let place = db::parse_iso(at).map(|t| t - 1);
    assert_eq!(s.starred("The file that came").await, place, "at once");
    spotify::sync_once(&s.st).await.unwrap();
    assert_eq!((s.starred("One").await, s.starred("The file that came").await), (db::parse_iso(at), place), "and after the next sync");
}

#[tokio::test]
async fn liked_songs_an_older_version_put_at_the_top_go_back_to_their_place() {
    if !have_ffmpeg() {
        return;
    }
    let songs = Arc::new(std::sync::Mutex::new(vec![
        liked("Two", "Alpha", None, "2016-01-01T00:00:00Z"),
        liked("Wanted", "Nobody", Some("WANTED"), "2015-01-01T00:00:00Z"),
        liked("One", "Alpha", None, "2014-01-01T00:00:00Z"),
    ]));
    let s = synced(songs, &[AB[0], AB[1], ("The file that came", "Nobody", "Y", 100)], Arc::new(tokio::sync::Semaphore::new(9)), Default::default()).await;
    let order = async || -> Vec<String> {
        sqlx::query_scalar("SELECT t.title FROM annotation a JOIN track t ON t.id = a.item_id WHERE a.item_kind = 'track' AND a.starred_at IS NOT NULL ORDER BY a.starred_at DESC")
            .fetch_all(&s.st.db)
            .await
            .unwrap()
    };
    spotify::sync_once(&s.st).await.unwrap();
    // asked for by a version that didn't note when it was liked, and here before the next sync
    sqlx::query("UPDATE request_want SET starred_at = NULL").execute(&s.st.db).await.unwrap();
    s.arrives("dz-t-7", "The file that came").await;
    // (which also left it out of the playlist, as its file is called something else)
    sqlx::query("DELETE FROM playlist_entry WHERE track_id = ?").bind(s.track("The file that came").await).execute(&s.st.db).await.unwrap();
    assert_eq!(order().await, ["The file that came", "Two", "One"], "at the top");
    spotify::sync_once(&s.st).await.unwrap();
    assert_eq!(order().await, ["Two", "The file that came", "One"]);
    assert_eq!(s.songs_of("Liked Songs").await, order().await);
}

#[tokio::test]
async fn a_song_asked_for_by_an_older_version_still_arrives_in_its_place() {
    if !have_ffmpeg() {
        return;
    }
    let songs = Arc::new(std::sync::Mutex::new(vec![liked("Wanted", "Nobody", Some("WANTED"), "2015-01-01T00:00:00Z")]));
    let s = synced(songs, &[AB[0], ("The file that came", "Nobody", "Y", 100)], Arc::new(tokio::sync::Semaphore::new(9)), Default::default()).await;
    spotify::sync_once(&s.st).await.unwrap();
    sqlx::query("UPDATE request_want SET starred_at = NULL").execute(&s.st.db).await.unwrap();
    spotify::sync_once(&s.st).await.unwrap();
    s.arrives("dz-t-7", "The file that came").await;
    assert_eq!(s.starred("The file that came").await, db::parse_iso("2015-01-01T00:00:00Z"));
}

#[tokio::test]
async fn liked_songs_are_synced_again_once_they_change_on_spotify() {
    if !have_ffmpeg() {
        return;
    }
    let one = liked("One", "Alpha", None, "2015-01-01T00:00:00Z");
    let songs = Arc::new(std::sync::Mutex::new(vec![one.clone()]));
    let s = synced(songs.clone(), AB, Arc::new(tokio::sync::Semaphore::new(9)), Default::default()).await;
    let mut r = spotify::Rounds::default();
    assert_eq!(spotify::round(&s.st, &mut r).await.unwrap(), Some((1, 1, 0)), "the first round syncs");
    assert_eq!(spotify::round(&s.st, &mut r).await.unwrap(), None, "nothing changed");
    songs.lock().unwrap().insert(0, liked("Two", "Alpha", None, "2016-01-01T00:00:00Z"));
    assert_eq!(spotify::round(&s.st, &mut r).await.unwrap(), Some((1, 2, 0)), "one was liked");
    assert_eq!(s.songs_of("Liked Songs").await, ["Two", "One"]);
    assert_eq!(spotify::round(&s.st, &mut r).await.unwrap(), None);
    *songs.lock().unwrap() = vec![one];
    assert!(spotify::round(&s.st, &mut r).await.unwrap().is_some(), "one was unliked");
    assert_eq!(s.starred("Two").await, None);
}

#[tokio::test]
async fn a_heart_taken_off_stays_off_after_a_sync_that_couldnt_find_its_song() {
    if !have_ffmpeg() {
        return;
    }
    let songs = Arc::new(std::sync::Mutex::new(vec![liked("Wanted", "Nobody", Some("WANTED"), "2014-01-01T00:00:00Z")]));
    let s = synced(songs, &[AB[0], ("The file that came", "Nobody", "Y", 100)], Arc::new(tokio::sync::Semaphore::new(9)), Default::default()).await;
    spotify::sync_once(&s.st).await.unwrap();
    s.arrives("dz-t-7", "The file that came").await;
    let list = || s.songs_of("Liked Songs");
    unheart(&s, "The file that came").await;
    // restarted while Deezer, which is what told this file is that song, is away, and then well
    let start = async |deezer: Option<&str>| {
        let mut cfg = s.st.cfg.clone();
        if let Some(d) = deezer {
            cfg.deezer_url = d.into();
        }
        let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
        AppState::new(s.st.db.clone(), secrets, cfg, s.st.libs.clone())
    };
    let away = Some("http://127.0.0.1:9");
    for (deezer, listed) in [(away, 0), (None, 1), (away, 1)] {
        spotify::sync_once(&start(deezer).await).await.unwrap();
        assert_eq!((list().await.len(), s.starred("The file that came").await), (listed, None), "{deezer:?}");
    }
    // its file is away for a moment
    for away in [Some(1), None] {
        sqlx::query("UPDATE track SET missing_since = ? WHERE title = 'The file that came'").bind(away).execute(&s.st.db).await.unwrap();
        spotify::sync_once(&s.st).await.unwrap();
        assert_eq!(s.starred("The file that came").await, None, "{away:?}");
    }
    assert_eq!(list().await, ["The file that came"]);
}

#[tokio::test]
async fn a_song_that_arrives_during_a_sync_stays_in_its_playlist() {
    if !have_ffmpeg() {
        return;
    }
    let songs = vec![
        liked("Wanted", "Nobody", Some("WANTED"), "2020-01-03T00:00:00Z"),
        liked("One", "Alpha", None, "2020-01-02T00:00:00Z"),
        liked("Not on Deezer", "Who", Some("SLOW"), "2020-01-01T00:00:00Z"),
    ];
    let (gate, asked) = (Arc::new(tokio::sync::Semaphore::new(0)), Arc::new(AtomicBool::new(false)));
    let s = synced(Arc::new(std::sync::Mutex::new(songs)), &[AB[0], ("The file that came", "Nobody", "Y", 100)], gate.clone(), asked.clone()).await;
    let st = s.st.clone();
    let sync = tokio::spawn(async move { spotify::sync_once(&st).await.unwrap() });
    for _ in 0..200 {
        if asked.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    s.arrives("dz-t-7", "The file that came").await;
    gate.add_permits(9);
    sync.await.unwrap();
    assert_eq!(s.songs_of("Liked Songs").await, ["The file that came", "One"], "in Spotify's order");
    assert_eq!(s.starred("The file that came").await, db::parse_iso("2020-01-03T00:00:00Z"));
}

// ───── podcasts ─────

#[tokio::test]
async fn only_an_admins_import_adds_podcasts() {
    if !have_ffmpeg() {
        return;
    }
    let base = stand_in(async |path: String, _| match path.as_str() {
        "/feed" => (200, json!(r#"<?xml version="1.0"?><rss><channel><title>Show</title></channel></rss>"#)),
        _ => (404, json!({})),
    })
    .await;
    let s = state(AB, |c| c.podcast_local = true).await;
    auth::create_user(&s.st.db, &s.st.secrets, "guest", "guest pass", false).await.unwrap();
    let guest: String = sqlx::query_scalar("SELECT id FROM user WHERE name = 'guest'").fetch_one(&s.st.db).await.unwrap();
    let show = conductor::import::Podcast { title: "Show".into(), publisher: String::new(), feed: Some(format!("{base}/feed")) };
    let plan = Plan { podcasts: vec![show], ..Plan::default() };
    for (user, added) in [(&guest, 0), (&s.user, 1)] {
        let b = s.batch(&json!({})).await;
        assert_eq!(apply::preview(&s.st.db, user, &plan).await.unwrap().podcasts, added);
        let c = apply::apply(&s.st, &b, user, &plan, &Options::default()).await.unwrap();
        let here: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM podcast").fetch_one(&s.st.db).await.unwrap();
        assert_eq!((c.podcasts, here), (added, added as i64));
        assert_eq!(apply::podcast_note(&s.st.db, user, &plan).await.unwrap().is_some(), added == 0, "and the report says why");
    }
}
