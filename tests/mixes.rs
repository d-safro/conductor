//! Things made or looked up by themselves on a day of their own (the mixes, ListenBrainz's lists, concerts, covers,
//! romanized lyrics, the play of a song that's still on its way) when the service behind them is away for a moment,
//! or when the next one comes. A server in-process, with stand-ins for everything outside.

use std::{
    collections::HashMap,
    path::Path,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use axum::{extract::Request, response::IntoResponse};
use conductor::{
    api::{self, AppState},
    auth::{self, Secrets},
    catalog::{self, trial},
    concerts,
    config::{Config, LibraryConfig},
    db::{self, now},
    library, listenbrainz, mixes, online,
};
use serde_json::{Value, json};

type Query = HashMap<String, String>;

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success())
}

fn tone(path: &Path, title: &str, artist: &str, album: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=1"]);
    for t in [format!("title={title}"), format!("artist={artist}"), format!("album={album}"), "genre=Rock".into()] {
        c.args(["-metadata", &t]);
    }
    assert!(c.arg(path).status().unwrap().success(), "ffmpeg failed for {}", path.display());
}

/// A stand-in for whatever is asked: `f` answers (path, query); None is an error page.
async fn serve(f: impl Fn(&str, &Query) -> Option<Value> + Send + Sync + 'static) -> String {
    let f = Arc::new(f);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new().fallback(move |req: Request| {
        let f = f.clone();
        async move {
            let q: Query = form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes()).into_owned().collect();
            match f(req.uri().path(), &q) {
                Some(v) => axum::Json(v).into_response(),
                None => (axum::http::StatusCode::BAD_GATEWAY, "<html>oops</html>").into_response(),
            }
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

const NOWHERE: &str = "http://127.0.0.1:9";

struct S {
    st: Arc<AppState>,
    me: String,
    web: String,
    cfg: Config,
    dir: tempfile::TempDir,
}

/// Conductor on this configuration (called again: a restart, with nothing left in memory).
async fn open(cfg: &Config) -> Arc<AppState> {
    let pool = db::open(&cfg.data_dir.join("conductor.db")).await.unwrap();
    let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
    let libs = library::ensure_libraries(&pool, &cfg.libraries).await.unwrap();
    Arc::new(AppState::new(pool, secrets, cfg.clone(), libs))
}

/// A server with these songs (file, title, artist, album), and nothing outside but what `tune` sets.
async fn start(songs: &[(String, String, String, String)], tune: impl FnOnce(&mut Config)) -> S {
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("music");
    std::fs::create_dir_all(&music).unwrap();
    for (rel, title, artist, album) in songs {
        tone(&music.join(rel), title, artist, album);
    }
    let mut cfg = Config {
        data_dir: dir.path().join("data"),
        libraries: vec![LibraryConfig { name: "Music".into(), path: music, sentinel: None, scan_threads: None }],
        deezer_url: NOWHERE.into(),
        itunes_url: NOWHERE.into(),
        musicbrainz_url: NOWHERE.into(),
        listenbrainz_url: NOWHERE.into(),
        catalog: true,
        lyrics_online: false,
        covers_fetch: false,
        concerts: false,
        info_online: false,
        audio_analysis: false,
        slskd_fast_test: true,
        ..Config::default()
    };
    tune(&mut cfg);
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    let st = open(&cfg).await;
    auth::create_user(&st.db, &st.secrets, "me", "pw", true).await.unwrap();
    library::scan(&st.db, &st.libs, &st.scan, false).await.unwrap();
    let me: String = sqlx::query_scalar("SELECT id FROM user").fetch_one(&st.db).await.unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let web = format!("http://{}", l.local_addr().unwrap());
    let app = api::router(st.clone());
    tokio::spawn(async move { axum::serve(l, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
    S { st, me, web, cfg, dir }
}

fn song(rel: &str, title: &str, artist: &str, album: &str) -> (String, String, String, String) {
    (rel.into(), title.into(), artist.into(), album.into())
}

impl S {
    async fn ok(&self, method: &str, params: &[(&str, &str)]) -> Value {
        let mut q = form_urlencoded::Serializer::new(String::new());
        q.extend_pairs([("u", "me"), ("p", "pw"), ("v", "1.16.1"), ("c", "test"), ("f", "json")]);
        q.extend_pairs(params.iter().copied());
        let r: Value = reqwest::get(format!("{}/rest/{method}.view?{}", self.web, q.finish())).await.unwrap().json().await.unwrap();
        assert_eq!(r["subsonic-response"]["status"], "ok", "{method}: {r}");
        r["subsonic-response"].clone()
    }
    async fn exec(&self, sql: &'static str) {
        sqlx::query(sql).execute(&self.st.db).await.unwrap();
    }
    async fn text(&self, sql: &'static str) -> String {
        sqlx::query_scalar(sql).fetch_one(&self.st.db).await.unwrap()
    }
    async fn number(&self, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.st.db).await.unwrap()
    }
    async fn follow(&self, artists: Value) {
        sqlx::query("INSERT INTO sync_kv (user_id, key, value_json, at) VALUES (?, 'followedArtists', ?, 1)")
            .bind(&self.me)
            .bind(artists.to_string())
            .execute(&self.st.db)
            .await
            .unwrap();
    }
    /// Only this mix is on.
    async fn only(&self, kind: &str) {
        for k in mixes::KINDS {
            sqlx::query("INSERT INTO mix_state (user_id, kind, enabled) VALUES (?, ?, ?)")
                .bind(&self.me)
                .bind(k)
                .bind(*k == kind)
                .execute(&self.st.db)
                .await
                .unwrap();
        }
    }
    async fn played(&self, title: &str, at: i64) {
        sqlx::query("INSERT INTO play (user_id, track_id, played_at) SELECT ?, id, ? FROM track WHERE title = ?")
            .bind(&self.me)
            .bind(at)
            .bind(title)
            .execute(&self.st.db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO annotation (user_id, item_kind, item_id, play_count) SELECT ?, 'track', id, 1 FROM track WHERE title = ?
             ON CONFLICT DO UPDATE SET play_count = play_count + 1",
        )
        .bind(&self.me)
        .bind(title)
        .execute(&self.st.db)
        .await
        .unwrap();
    }
    /// The songs of the mix's playlist, in order.
    async fn mix(&self, slot: &str) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT t.title FROM mix_playlist m JOIN playlist_entry e ON e.playlist_id = m.playlist_id
             JOIN track t ON t.id = e.track_id WHERE m.slot = ? AND t.missing_since IS NULL ORDER BY e.position",
        )
        .bind(slot)
        .fetch_all(&self.st.db)
        .await
        .unwrap()
    }
    /// The download of `key` is filed as `rel` and in the library, `ago` seconds ago.
    async fn arrives(&self, key: &str, rel: &str, title: &str, artist: &str, album: &str, ago: i64) {
        tone(&self.dir.path().join("music").join(rel), title, artist, album);
        library::scan(&self.st.db, &self.st.libs, &self.st.scan, false).await.unwrap();
        let id: String = sqlx::query_scalar("SELECT id FROM track WHERE rel_path = ?").bind(rel).fetch_one(&self.st.db).await.unwrap();
        let n = sqlx::query("UPDATE request SET status = 'done', rel = ?, arrived_at = ?, local_id = ? WHERE key = ?")
            .bind(rel)
            .bind(now() - ago)
            .bind(&id)
            .bind(key)
            .execute(&self.st.db)
            .await
            .unwrap();
        assert_eq!(n.rows_affected(), 1, "{key} was asked for");
        catalog::acquire::apply_wants(&self.st, key, &id).await.unwrap();
        self.st.catalog.generation.fetch_add(1, SeqCst);
    }
    fn file(&self, rel: &str) -> bool {
        self.dir.path().join("music").join(rel).is_file()
    }
}

async fn wait_for(mut f: impl AsyncFnMut() -> bool, what: &str) {
    let t = Instant::now();
    while !f().await {
        assert!(t.elapsed() < Duration::from_secs(20), "{what}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// Deezer with one artist you play (Alpha, id 8), a related one (Newband) with a new song each `week`, and a single
/// by Alpha that came out yesterday.
fn deezer(up: Arc<AtomicBool>, week: Arc<AtomicI64>) -> impl Fn(&str, &Query) -> Option<Value> + Send + Sync + 'static {
    move |path, q| {
        if !up.load(SeqCst) {
            return None;
        }
        let w = week.load(SeqCst);
        let (alpha, new) = (json!({ "id": 8, "name": "Alpha" }), json!({ "id": 7, "name": "Newband" }));
        let track = |id: i64, t: &str, a: &Value, al: &str| json!({ "id": id, "title": t, "artist": a, "album": { "id": 51, "title": al }, "duration": 1 });
        let yesterday = (chrono::Local::now() - chrono::Duration::days(1)).format("%Y-%m-%d").to_string();
        Some(match path {
            "/search/artist" if q["q"] == "Alpha" => json!({ "data": [alpha] }),
            "/artist/8/related" => json!({ "data": [new] }),
            "/artist/7/top" => json!({ "data": [track(100 * w + 1, &format!("Find {w}"), &new, "Finds")] }),
            "/artist/8/albums" => json!({ "data": [{ "id": 51, "title": "New Single", "artist": alpha, "record_type": "single", "release_date": yesterday }] }),
            "/album/51/tracks" => json!({ "data": [track(901, "Fresh", &alpha, "New Single")] }),
            "/track/901" => track(901, "Fresh", &alpha, "New Single"),
            p if p.starts_with("/track/") => track(p[7..].parse().unwrap(), &format!("Find {}", &p[7..8]), &new, "Finds"),
            _ => json!({ "data": [] }),
        })
    }
}

// ── Discover Weekly, Release Radar ──

#[tokio::test]
async fn discover_weekly_waits_for_deezer() {
    if !have_ffmpeg() {
        return;
    }
    let (up, week) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicI64::new(1)));
    let dz = serve(deezer(up.clone(), week.clone())).await;
    let s = start(&[song("Alpha/One/1.flac", "One", "Alpha", "One")], |c| c.deezer_url = dz).await;
    s.only("discover").await;
    s.played("One", now() - 100).await;
    mixes::tick(&s.st).await;
    s.arrives("dz-t-101", "Trial/Newband/Find 1.flac", "Find 1", "Newband", "Finds", 6 * 86_400).await;
    mixes::tick(&s.st).await;
    assert_eq!(s.mix("discover").await, ["Find 1"]);
    // the week after, with Deezer away: last week's stays for now
    week.store(2, SeqCst);
    up.store(false, SeqCst);
    let st = open(&s.cfg).await;
    s.exec("UPDATE mix_state SET last_at = last_at - 7 * 86400").await;
    mixes::tick(&st).await;
    trial::tick(&st).await.unwrap();
    assert_eq!(s.mix("discover").await, ["Find 1"]);
    // ten minutes later it's back
    up.store(true, SeqCst);
    let st = open(&s.cfg).await;
    mixes::tick(&st).await;
    assert_eq!(s.text("SELECT current_json FROM mix_state WHERE kind = 'discover'").await, r#"["dz-t-201"]"#);
    let at = s.number("SELECT last_at FROM mix_state WHERE kind = 'discover'").await;
    assert!(at > now() - 60, "made: the next one comes next week");
}

async fn radar_song_in_its_second_week(album: &str) {
    let dz = serve(deezer(Arc::new(AtomicBool::new(true)), Arc::new(AtomicI64::new(1)))).await;
    let s = start(&[song("Alpha/One/1.flac", "One", "Alpha", "One")], |c| c.deezer_url = dz).await;
    s.only("radar").await;
    s.follow(json!([{ "name": "Alpha" }])).await;
    mixes::tick(&s.st).await;
    let rel = "Trial/Alpha/Fresh.flac";
    s.arrives("dz-t-901", rel, "Fresh", "Alpha", album, 7 * 86_400 - 7200).await; // 2 hours after the last one
    mixes::tick(&s.st).await;
    trial::tick(&s.st).await.unwrap();
    assert_eq!(s.mix("radar").await, ["Fresh"]);
    // the next Friday: the release still counts as new
    s.exec("UPDATE mix_state SET last_at = last_at - 7 * 86400").await;
    mixes::tick(&s.st).await;
    for hours in [0, 3, 160] {
        sqlx::query("UPDATE request SET arrived_at = arrived_at - ? * 3600").bind(hours).execute(&s.st.db).await.unwrap();
        trial::tick(&s.st).await.unwrap();
        mixes::tick(&s.st).await;
        assert_eq!((s.mix("radar").await, s.file(rel)), (vec!["Fresh".to_string()], true), "{album}: {hours} hours on");
    }
    // nobody kept it, and that week is over too
    s.exec("UPDATE request SET arrived_at = arrived_at - 6 * 3600").await;
    trial::tick(&s.st).await.unwrap();
    assert!(!s.file(rel));
}

#[tokio::test]
async fn a_release_radar_song_stays_while_its_still_in_it() {
    if !have_ffmpeg() {
        return;
    }
    radar_song_in_its_second_week("New Single").await;
    radar_song_in_its_second_week("Alpha Bootlegs").await; // the downloaded file names its album otherwise
}

#[tokio::test]
async fn release_radar_changes_when_there_are_as_many_songs_as_last_week() {
    if !have_ffmpeg() {
        return;
    }
    let album: Arc<Mutex<&str>> = Arc::new(Mutex::new("Old"));
    let a = album.clone();
    let dz = serve(move |path, _| {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        Some(match path {
            "/search/artist" => json!({ "data": [{ "id": 8, "name": "Alpha" }] }),
            "/artist/8/albums" => json!({ "data": [{ "id": 77, "title": *a.lock().unwrap(), "release_date": today, "record_type": "album" }] }),
            _ => json!({ "data": [] }),
        })
    })
    .await;
    let songs = ["Old A", "Old B", "New A", "New B"].map(|t| song(&format!("Alpha/{t}.flac"), t, "Alpha", &t[..3]));
    let s = start(&songs, |c| c.deezer_url = dz).await;
    s.only("radar").await;
    s.follow(json!([{ "name": "Alpha" }])).await;
    let sorted = async || {
        let mut v = s.mix("radar").await;
        v.sort();
        v
    };
    mixes::tick(&s.st).await;
    assert_eq!(sorted().await, ["Old A", "Old B"]);
    *album.lock().unwrap() = "New";
    s.exec("UPDATE mix_state SET last_at = last_at - 7 * 86400").await;
    let st = open(&s.cfg).await;
    mixes::tick(&st).await;
    assert_eq!(sorted().await, ["New A", "New B"]);
    // a song you take out of it stays out
    s.exec("DELETE FROM playlist_entry WHERE position = 0").await;
    mixes::tick(&st).await;
    assert_eq!(s.mix("radar").await.len(), 1);
}

#[tokio::test]
async fn a_mix_switched_off_while_its_made_isnt_there() {
    if !have_ffmpeg() {
        return;
    }
    // Deezer answers once `go` says so
    let (go, asked) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
    let (g, n) = (go.clone(), asked.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dz = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new().fallback(move || {
        let (g, n) = (g.clone(), n.clone());
        async move {
            n.fetch_add(1, SeqCst);
            while !g.load(SeqCst) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            axum::Json(json!({ "data": [] }))
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let songs: Vec<_> = (0..12).map(|i| song(&format!("A{i}/{i}.flac"), &format!("S{i}"), &format!("A{i}"), "B")).collect();
    let s = start(&songs, |c| c.deezer_url = dz).await;
    for i in 0..12 {
        s.played(&format!("S{i}"), now() - i).await;
    }
    s.ok("getMixes", &[]).await; // the first ask: all four, Discover first
    wait_for(async || asked.load(SeqCst) > 0, "Discover asking Deezer").await;
    s.ok("setMix", &[("kind", "daylist"), ("enabled", "false")]).await;
    go.store(true, SeqCst);
    wait_for(async || s.number("SELECT COUNT(*) FROM mix_state WHERE last_at IS NOT NULL AND kind = 'radar'").await == 1, "the others made").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    mixes::tick(&s.st).await;
    assert_eq!(s.number("SELECT COUNT(*) FROM playlist WHERE name LIKE 'Daylist%'").await, 0);
    // on again: it's made
    s.ok("setMix", &[("kind", "daylist"), ("enabled", "true")]).await;
    wait_for(async || s.number("SELECT COUNT(*) FROM playlist WHERE name LIKE 'Daylist%'").await == 1, "the Daylist").await;
}

// ── Daily Mixes, Daylist ──

/// 6 artists with 6 songs each; the first three are played.
async fn listener(tune: impl FnOnce(&mut Config)) -> S {
    let mut songs = vec![];
    for a in 0..6 {
        for t in 0..6 {
            songs.push(song(&format!("Artist{a}/{t}.flac"), &format!("Song {a}{t}"), &format!("Artist{a}"), "Album"));
        }
    }
    let s = start(&songs, tune).await;
    for (a, n) in [(1, 5), (2, 4), (3, 3)] {
        for t in 0..6 {
            for k in 0..n {
                s.played(&format!("Song {a}{t}"), now() - 86_400 * (3 + k) - t).await;
            }
        }
    }
    s
}

#[tokio::test]
async fn daily_mixes_are_new_every_day() {
    if !have_ffmpeg() {
        return;
    }
    let s = listener(|_| {}).await;
    let day = chrono::NaiveDate::from_ymd_opt(2026, 11, 20).unwrap();
    let mut days = vec![];
    for d in [0, 0, 1, 2] {
        mixes::daily(&s.st, &s.me, day + chrono::Duration::days(d)).await;
        days.push(s.mix("daily-1").await);
    }
    assert!(days[0].len() >= 15, "{:?}", days[0]);
    assert_eq!(days[0], days[1], "the same all day");
    assert!(days[0] != days[2] && days[2] != days[3] && days[0] != days[3], "{days:?}");
    assert!(days.iter().all(|d| d[0].starts_with("Song 1")), "each starts with a song of the artist it's about");
}

#[tokio::test]
async fn the_daylist_follows_the_time_of_day_when_you_seldom_listen_then() {
    if !have_ffmpeg() {
        return;
    }
    let songs: Vec<_> = (0..12).map(|i| song(&format!("A{i}/{i}.flac"), &format!("S{i}"), &format!("A{i}"), "B")).collect();
    let s = start(&songs, |_| {}).await;
    s.only("daylist").await;
    for i in 0..12 {
        s.played(&format!("S{i}"), now() - 86_400 - 12 * 3600).await; // the other half of the day
    }
    // nothing at this time of day: no Daylist yet
    mixes::tick(&s.st).await;
    assert_eq!(s.number("SELECT COUNT(*) FROM playlist").await, 0);
    // there was one, made at another time
    s.exec("INSERT INTO playlist (id, owner_id, name, comment, created_at, updated_at) SELECT 'p', id, 'Daylist · rock someday evening', 'What you play on Someday evenings', 0, 0 FROM user").await;
    s.exec("INSERT INTO mix_playlist (user_id, slot, playlist_id, made_at) SELECT id, 'daylist', 'p', 0 FROM user").await;
    s.exec("UPDATE mix_state SET last_at = 0").await;
    mixes::tick(&s.st).await;
    let (name, note) = (s.text("SELECT name FROM playlist WHERE id = 'p'").await, s.text("SELECT comment FROM playlist").await);
    let part = mixes::daylist_name(&["Rock".into()], chrono::Local::now());
    assert_eq!(name, format!("Daylist · {part}"));
    assert!(!note.contains("Someday"), "{note}");
    assert_eq!(s.mix("daylist").await.len(), 12);
}

// ── ListenBrainz ──

/// ListenBrainz's Weekly Exploration, a new list each `week`: these songs by these artists.
fn exploration(week: i64, songs: &[(String, &str)]) -> impl Fn(&str) -> Option<Value> + use<> {
    let tracks: Vec<Value> = songs.iter().map(|(t, a)| json!({ "title": t, "creator": a })).collect();
    move |path| match path {
        "/1/user/lb/playlists/createdfor" => Some(json!({ "playlists": [{ "playlist": { "title": "Weekly Exploration for lb",
            "identifier": format!("https://listenbrainz.org/playlist/pl-{week}"), "date": format!("2026-11-1{week}T00:00:00") } }] })),
        p if p.starts_with("/1/playlist/") => Some(json!({ "playlist": { "track": tracks } })),
        _ => None,
    }
}

#[tokio::test]
async fn a_discovery_song_only_a_mix_picked_goes_with_its_list() {
    if !have_ffmpeg() {
        return;
    }
    let week = Arc::new(AtomicI64::new(1));
    let (w, dz) = (week.clone(), deezer(Arc::new(AtomicBool::new(true)), Arc::new(AtomicI64::new(1))));
    let base = serve(move |path, q| {
        let w = w.load(SeqCst);
        exploration(w, &[(format!("Song 0{w}"), "Artist0")])(path).or_else(|| dz(path, q))
    })
    .await;
    let s = listener(|c| (c.listenbrainz_url, c.listenbrainz_user, c.deezer_url) = (base.clone(), Some("lb".into()), base)).await;
    listenbrainz::refresh(&s.st, "weekly-exploration").await.unwrap();
    let pid = s.text("SELECT playlist_id FROM discovery").await;
    // three songs of the list you didn't have: one is only in a mix, one in a playlist of yours too, one hearted
    for (i, key) in ["dz-t-101", "dz-t-201", "dz-t-301"].into_iter().enumerate() {
        assert!(catalog::ask_synced(&s.st, key, &s.me, false, None, Some(&pid), Some("Discovery")).await.unwrap());
        let t = format!("Find {}", i + 1);
        s.arrives(key, &format!("Discovery/Newband/{t}.flac"), &t, "Newband", "Finds", 0).await;
    }
    s.exec("INSERT INTO playlist (id, owner_id, name, comment, created_at, updated_at) SELECT p.id, u.id, p.id, '', 0, 0 FROM (SELECT 'mix' AS id UNION SELECT 'mine') p, user u").await;
    s.exec("INSERT INTO mix_playlist (user_id, slot, playlist_id, made_at) SELECT id, 'daily-1', 'mix', 0 FROM user").await;
    s.exec("INSERT INTO playlist_entry (playlist_id, position, track_id) SELECT 'mix', rowid, id FROM track WHERE title LIKE 'Find %'").await;
    s.exec("INSERT INTO playlist_entry (playlist_id, position, track_id) SELECT 'mine', 0, id FROM track WHERE title = 'Find 2'").await;
    let hearted = s.text("SELECT id FROM track WHERE title = 'Find 3'").await;
    s.ok("star", &[("id", &hearted)]).await;
    week.store(2, SeqCst);
    listenbrainz::refresh(&s.st, "weekly-exploration").await.unwrap();
    let there = |n: i64, dir: &str| s.file(&format!("{dir}/Newband/Find {n}.flac"));
    assert!(!there(1, "Discovery") && !there(1, "Songs"), "nobody kept it");
    assert!(there(2, "Songs") && there(3, "Songs"), "in your own playlist, hearted: kept");
}

#[tokio::test]
async fn a_listenbrainz_list_gets_the_songs_deezer_couldnt_say_at_first() {
    if !have_ffmpeg() {
        return;
    }
    // Deezer: away altogether, then finding songs but not answering about "New 2", then well
    let state = Arc::new(AtomicI64::new(0));
    let up = state.clone();
    let list: Vec<(String, &str)> = std::iter::once(("One".to_string(), "Alpha")).chain((1..=3).map(|i| (format!("New {i}"), "Zed"))).collect();
    let lb = exploration(1, &list);
    let base = serve(move |path, q| {
        let up = up.load(SeqCst);
        let song = |i: &str| json!({ "id": i, "title": format!("New {i}"), "artist": { "name": "Zed" }, "album": { "title": "Z" }, "duration": 200 });
        match path {
            p if p.starts_with("/1/") => lb(p),
            _ if up == 0 => None,
            "/track/2" if up == 1 => None,
            "/search/track" | "/search" => {
                let n = q["q"].trim_end_matches('"').rsplit(' ').next().unwrap().to_string();
                let mut t = song(&n);
                t["id"] = n.parse::<i64>().unwrap().into();
                Some(json!({ "data": [t] }))
            }
            p => p.strip_prefix("/track/").map(song),
        }
    })
    .await;
    let s = start(&[song("Alpha/1.flac", "One", "Alpha", "First")], |c| {
        (c.listenbrainz_url, c.listenbrainz_user, c.deezer_url) = (base.clone(), Some("lb".into()), base)
    })
    .await;
    let mut asked = vec![];
    for up in 0..4 {
        state.store(up, SeqCst);
        let st = open(&s.cfg).await; // (an hour later: what Deezer didn't answer isn't remembered)
        listenbrainz::refresh(&st, "weekly-exploration").await.unwrap();
        asked.push(s.number("SELECT COUNT(*) FROM request r JOIN request_want w ON w.key = r.key AND w.playlist_id != ''").await);
        if up == 0 {
            // you take a song out of the list meanwhile: it stays out
            s.exec("DELETE FROM playlist_entry").await;
        }
    }
    assert_eq!(asked, [0, 2, 3, 3]);
    assert_eq!(s.number("SELECT COUNT(*) FROM playlist_entry").await, 0);
    assert_eq!(s.text("SELECT DISTINCT folder FROM request").await, "Discovery");
}

#[tokio::test]
async fn a_listenbrainz_list_isnt_asked_about_song_by_song_while_deezer_is_away() {
    let list: Vec<(String, &str)> = (1..=20).map(|i| (format!("New {i}"), "Zed")).collect();
    let (lb, asked) = (exploration(1, &list), Arc::new(AtomicUsize::new(0)));
    let n = asked.clone();
    let base = serve(move |path, _| if path.starts_with("/1/") { lb(path) } else { n.fetch_add(1, SeqCst); None }).await;
    let s = start(&[], |c| (c.listenbrainz_url, c.listenbrainz_user, c.deezer_url) = (base.clone(), Some("lb".into()), base)).await;
    for _ in 0..2 {
        asked.store(0, SeqCst);
        let st = open(&s.cfg).await;
        listenbrainz::refresh(&st, "weekly-exploration").await.unwrap();
        // three songs, looked for in two ways, each tried three times
        assert_eq!(asked.load(SeqCst), 18);
        assert_eq!(s.number("SELECT json_array_length(missed_json) FROM discovery").await, 20, "all of them later");
    }
}

// ── The play of a song that's on its way ──

#[tokio::test]
async fn the_play_of_a_song_still_on_its_way_counts_once_its_here() {
    if !have_ffmpeg() {
        return;
    }
    let heard = Arc::new(Mutex::new(vec![]));
    let h = heard.clone();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let lb = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new().fallback(move |b: axum::Json<Value>| {
        h.lock().unwrap().push(b.0);
        async { axum::Json(json!({ "status": "ok" })) }
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let dz = serve(deezer(Arc::new(AtomicBool::new(true)), Arc::new(AtomicI64::new(1)))).await;
    let s = start(&[song("Alpha/One/1.flac", "One", "Alpha", "One")], |c| {
        (c.deezer_url, c.listenbrainz_url, c.listenbrainz_token) = (dz, lb, Some("t".into()))
    })
    .await;
    let at = now() - 300;
    let ms = (at * 1000).to_string();
    s.ok("scrobble", &[("id", "dz-t-901"), ("submission", "false")]).await;
    s.ok("scrobble", &[("id", "dz-t-901"), ("submission", "true"), ("time", &ms)]).await;
    s.ok("scrobble", &[("id", "dz-t-901"), ("submission", "true"), ("time", &ms)]).await; // (apps say it twice)
    assert_eq!(s.number("SELECT COUNT(*) FROM play").await, 0);
    s.arrives("dz-t-901", "Trial/Alpha/Fresh.flac", "Fresh", "Alpha", "New Single", 0).await;
    let plays: Vec<(String, i64)> =
        sqlx::query_as("SELECT t.title, p.played_at FROM play p JOIN track t ON t.id = p.track_id").fetch_all(&s.st.db).await.unwrap();
    assert_eq!(plays, [("Fresh".to_string(), at)]);
    assert_eq!(s.number("SELECT play_count FROM annotation WHERE item_kind = 'track'").await, 1);
    conductor::scrobble::resend(&s.st).await; // (every 15 minutes)
    let sent = heard.lock().unwrap()[0].clone();
    assert_eq!((&sent["listen_type"], sent["payload"][0]["listened_at"].as_i64()), (&json!("single"), Some(at)));
    // once
    let id = s.text("SELECT local_id FROM request").await;
    catalog::acquire::apply_wants(&s.st, "dz-t-901", &id).await.unwrap();
    assert_eq!(s.number("SELECT COUNT(*) FROM play").await, 1);
}

// ── Concerts ──

#[tokio::test]
async fn concerts_that_couldnt_be_looked_up_stay_and_are_looked_up_again_soon() {
    // 0: all well; 1: Alpha isn't answered about; 2: nobody is
    let (state, looks) = (Arc::new(AtomicI64::new(0)), Arc::new(AtomicUsize::new(0)));
    let (m, n) = (state.clone(), looks.clone());
    let mb = serve(move |path, q| {
        n.fetch_add(1, SeqCst);
        let (m, about) = (m.load(SeqCst), q["query"].clone());
        if m == 2 || (m == 1 && about.contains("Alpha")) {
            return None;
        }
        match path {
            "/artist" => {
                let name = about.split('"').nth(1).unwrap();
                Some(json!({ "artists": [{ "id": name, "name": name, "score": 100 }] }))
            }
            _ => Some(json!({ "events": [{ "id": about, "name": about, "life-span": { "begin": "2099-05-01" },
                "relations": [{ "place": { "name": about } }, { "area": { "name": "Berlin" } }] }] })),
        }
    })
    .await;
    let s = start(&[], |c| (c.concerts, c.musicbrainz_url) = (true, mb)).await;
    s.follow(json!([{ "name": "Alpha" }, { "name": "Beta" }])).await;
    let town = async |city: &str| {
        sqlx::query("INSERT OR REPLACE INTO sync_kv (user_id, key, value_json, at) VALUES (?, 'showsPrefs', ?, 1)")
            .bind(&s.me)
            .bind(json!({ "city": city }).to_string())
            .execute(&s.st.db)
            .await
            .unwrap();
    };
    let shows = async || {
        let r = s.ok("getConcerts", &[]).await;
        let mut v: Vec<String> = r["concerts"]["show"].as_array().unwrap().iter().map(|x| x["artist"].as_str().unwrap().into()).collect();
        v.sort();
        v
    };
    let look = || concerts::run(s.st.clone(), s.me.clone());
    // when the next look is due by itself, in hours from now
    let next = async || (s.number("SELECT at FROM concerts").await + 7 * 86_400 - now()) as f64 / 3600.0;
    town("berlin").await;
    look().await;
    assert_eq!((shows().await, next().await.round()), (vec!["Alpha".to_string(), "Beta".into()], 168.0));
    for (m, hours) in [(1, 24.0), (2, 1.0)] {
        state.store(m, SeqCst);
        look().await;
        assert_eq!((shows().await, next().await.round()), (vec!["Alpha".to_string(), "Beta".into()], hours), "{m}");
    }
    let before = looks.load(SeqCst);
    shows().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(looks.load(SeqCst), before, "not again each time the app opens");
    // nobody answers: not all of the artists are asked about, hour after hour
    let many: Vec<Value> = (0..40).map(|i| json!({ "name": format!("Artist {i}") })).collect();
    s.exec("DELETE FROM sync_kv WHERE key = 'followedArtists'").await;
    s.follow(json!(many)).await;
    look().await;
    assert_eq!((looks.load(SeqCst) - before, next().await.round()), (10, 1.0));
    // another town: the old one's aren't kept
    town("paris").await;
    look().await;
    assert!(shows().await.is_empty());
}

// ── Covers ──

#[tokio::test]
async fn a_cover_is_looked_for_again_soon_when_a_service_was_away() {
    if !have_ffmpeg() {
        return;
    }
    let (has, asked) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicUsize::new(0)));
    let (h, n) = (has.clone(), asked.clone());
    let up = serve(move |path, _| {
        n.fetch_add(1, SeqCst);
        let hit = json!({ "title": "Third", "artist": { "name": "Gamma" }, "cover_xl": "http://127.0.0.1:9/x.jpg" });
        Some(if path == "/search/album" && h.load(SeqCst) { json!({ "data": [hit] }) } else { json!({ "data": [], "results": [] }) })
    })
    .await;
    let s = start(&[song("Albums/Gamma/Third/01.flac", "G", "Gamma", "Third")], |_| {}).await;
    let with = |itunes: &str, deezer: &str| Config { itunes_url: itunes.into(), deezer_url: deezer.into(), ..s.cfg.clone() };
    let missed = async || s.number("SELECT COUNT(*) FROM catalog_cache WHERE kind = 'cover-miss'").await;
    // iTunes away: Deezer is still asked
    let st = open(&with(NOWHERE, &up)).await;
    assert!(online::find_cover(&st, "Gamma", "Third").await.is_some());
    // nobody answers: nothing is remembered
    let st = open(&with(NOWHERE, NOWHERE)).await;
    online::covers_once(&st).await.unwrap();
    assert_eq!(missed().await, 0);
    // Deezer has none and iTunes is away: again a day later, not at every round
    has.store(false, SeqCst);
    let st = open(&with(NOWHERE, &up)).await;
    online::covers_once(&st).await.unwrap();
    let round = async |hours: i64| {
        sqlx::query("UPDATE catalog_cache SET at = at - ? * 3600").bind(hours).execute(&s.st.db).await.unwrap();
        let before = asked.load(SeqCst);
        let st = open(&with(&up, &up)).await;
        online::covers_once(&st).await.unwrap();
        asked.load(SeqCst) - before
    };
    assert_eq!(round(6).await, 0);
    assert_eq!(round(19).await, 2, "both asked");
    // both said they have none: for two weeks
    assert_eq!(round(13 * 24).await, 0);
    assert_eq!(round(25).await, 2);
}

// ── Romanized lyrics ──

#[tokio::test]
async fn lyrics_in_any_other_alphabet_are_romanized() {
    let source = Arc::new(Mutex::new("bg"));
    let (said, asked) = (source.clone(), Arc::new(AtomicUsize::new(0)));
    let n = asked.clone();
    let ai = serve(move |_, _| {
        n.fetch_add(1, SeqCst);
        let content = json!({ "source": *said.lock().unwrap(), "lines": ["Az obicham", "teb"] });
        Some(json!({ "message": { "content": content.to_string() } }))
    })
    .await;
    let s = start(&[], |c| c.ollama_url = Some(ai)).await;
    let ask = async |id: &str, a: &str, b: &str| {
        let q = [("id", id), ("lang", "en"), ("mode", "romanize"), ("line", a), ("line", b)];
        let r = s.ok("translateLyrics", &q).await["lyricsTranslation"].clone();
        (r["same"].as_bool().unwrap(), r["lines"].as_array().unwrap().len())
    };
    for l in ["bg", "sr", "fa", "ka", "", "en"] {
        *source.lock().unwrap() = l;
        assert_eq!(ask(l, "Аз обичам", "теб").await, (false, 2), "{l:?}");
    }
    *source.lock().unwrap() = "es";
    assert_eq!(ask("es", "¿Dónde está?", "¡Señor!").await, (true, 0), "Latin letters already");
    // an answer from before, when these were called Latin, isn't believed
    s.exec("UPDATE translation_cache SET json = '{\"lang\":\"en\",\"source\":\"bg\",\"same\":true,\"lines\":[]}'").await;
    *source.lock().unwrap() = "bg";
    assert_eq!(ask("bg", "Аз обичам", "теб").await, (false, 2));
    let before = asked.load(SeqCst);
    assert_eq!((ask("bg", "Аз обичам", "теб").await, ask("es", "¿Dónde está?", "¡Señor!").await), ((false, 2), (true, 0)));
    assert_eq!(asked.load(SeqCst), before, "remembered");
}
