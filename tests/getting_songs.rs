//! Getting songs you don't have when something goes wrong on the way: Deezer, slskd, Lidarr or qBittorrent answers
//! late, not at all or something else, or the song is cancelled, asked for twice or played meanwhile. A server
//! in-process with the download worker, and stand-ins for everything outside (yt-dlp as a shell script, the others
//! as local servers). (Unix only: the stand-in yt-dlp is a shell script.)
#![cfg(unix)]

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{extract::Request, http::StatusCode, response::IntoResponse};
use conductor::{
    api::{self, AppState},
    auth::{self, Secrets},
    catalog::{self, acquire, lidarr, requests},
    config::{Config, LibraryConfig},
    db, library,
};
use serde_json::{Value, json};

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success())
}

/// Two seconds of a tone, with no tags.
fn tone(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-map_metadata", "-1"]);
    assert!(c.arg(path).status().unwrap().success(), "ffmpeg failed for {}", path.display());
}

fn script(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A local server: `f` answers (method, path, body as JSON).
async fn serve(f: impl Fn(&str, &str, Value) -> (u16, Value) + Send + Sync + 'static) -> String {
    serve_after(Duration::ZERO, f).await
}

/// `serve`, each answer after `wait`.
async fn serve_after(wait: Duration, f: impl Fn(&str, &str, Value) -> (u16, Value) + Send + Sync + 'static) -> String {
    let f = Arc::new(f);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new().fallback(move |req: Request| {
        let f = f.clone();
        async move {
            let (m, p) = (req.method().to_string(), req.uri().path().to_string());
            let body = axum::body::to_bytes(req.into_body(), 1 << 22).await.unwrap();
            tokio::time::sleep(wait).await;
            let (status, v) = f(&m, &p, serde_json::from_slice(&body).unwrap_or(Value::Null));
            (StatusCode::from_u16(status).unwrap(), axum::Json(v)).into_response()
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

/// Deezer: track <n> is "Song<n>" by Beta, every album has songs 61 and 62. `down`: it answers with errors.
async fn deezer(down: Arc<Mutex<bool>>) -> String {
    let track = |n: i64| {
        json!({ "id": n, "title": format!("Song{n}"), "duration": 2, "artist": { "id": 9, "name": "Beta" },
                "album": { "id": 5, "title": "Second" }, "track_position": 1, "disk_number": 1 })
    };
    serve_after(Duration::from_millis(100), move |_, p, _| match p.strip_prefix("/track/").and_then(|n| n.parse().ok()) {
        _ if *down.lock().unwrap() => (500, json!({})),
        Some(n) => (200, track(n)),
        None if p.ends_with("/tracks") => (200, json!({ "data": [track(61), track(62)] })),
        None if p.starts_with("/album/") => (200, json!({ "id": 5, "title": "Second", "artist": { "name": "Beta" } })),
        None => (200, json!({ "data": [] })),
    })
    .await
}

/// slskd, logged in: what it was asked, and what it says of its downloads.
#[derive(Default)]
struct Slskd {
    /// every search finds the song (else none does)
    finds: bool,
    /// how long a search takes
    takes: Duration,
    began: Option<Instant>,
    /// the words of each search
    searches: Vec<String>,
    /// (the person, the file) of each download asked for
    asked: Vec<(String, String)>,
    /// (person, file's id) of each download taken off its list
    removed: Vec<String>,
    /// one person's downloads
    transfers: Value,
}

async fn slskd(s: &Arc<Mutex<Slskd>>) -> String {
    let s = s.clone();
    serve(move |m, p, b| {
        let mut s = s.lock().unwrap();
        let v = match (m, p) {
            (_, "/api/v0/application") => json!({ "server": { "isLoggedIn": true } }),
            ("POST", "/api/v0/searches") => {
                s.searches.push(b["searchText"].as_str().unwrap().to_string());
                s.began = Some(Instant::now());
                json!({})
            }
            ("GET", p) if p.ends_with("/responses") => {
                let song = s.searches.last().unwrap().split(' ').next_back().unwrap().to_string();
                let file = json!({ "filename": format!(r"Music\Beta\Second\{song}.flac"), "size": 1000, "length": 2, "extension": "flac" });
                if s.finds { json!([{ "username": "peer", "hasFreeUploadSlot": true, "uploadSpeed": 1_000_000, "files": [file] }]) } else { json!([]) }
            }
            ("GET", p) if p.starts_with("/api/v0/searches/") => json!({ "isComplete": s.began.is_none_or(|t| t.elapsed() >= s.takes) }),
            ("GET", "/api/v0/transfers/downloads") if s.transfers.is_null() => json!([]),
            ("GET", "/api/v0/transfers/downloads") => json!([{ "username": "peer", "directories": [{ "files": s.transfers }] }]),
            ("POST", p) if p.starts_with("/api/v0/transfers/downloads/") => {
                s.asked.push((p.rsplit('/').next().unwrap().to_string(), b[0]["filename"].as_str().unwrap().to_string()));
                json!({})
            }
            ("DELETE", p) if p.starts_with("/api/v0/transfers/downloads/") => {
                s.removed.push(p.trim_start_matches("/api/v0/transfers/downloads/").to_string());
                json!({})
            }
            _ => json!({}),
        };
        (200, v)
    })
    .await
}

struct Server {
    base: String,
    http: reqwest::Client,
    st: Arc<AppState>,
    music: PathBuf,
    dir: tempfile::TempDir,
}

impl Server {
    /// A library with one song and an admin; nothing outside but what `set` turns on (it's given the test's folder).
    async fn start(set: impl FnOnce(&mut Config, &Path)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        tone(&music.join("Alpha/First/01 One.flac"));
        let mut cfg = Config {
            data_dir: dir.path().join("data"),
            libraries: vec![LibraryConfig { name: "Music".into(), path: music.clone(), sentinel: None, scan_threads: None }],
            ..Config::default()
        };
        cfg.catalog = true;
        cfg.deezer_url = "http://127.0.0.1:9".into(); // (nothing answers there)
        cfg.lyrics_online = false;
        cfg.covers_fetch = false;
        cfg.concerts = false;
        cfg.info_online = false;
        cfg.upgrades = false;
        cfg.slskd_fast_test = true;
        set(&mut cfg, dir.path());
        std::fs::create_dir_all(&cfg.data_dir).unwrap();
        let pool = db::open(&cfg.data_dir.join("conductor.db")).await.unwrap();
        let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
        auth::create_user(&pool, &secrets, "tester", "s3cret pass", true).await.unwrap();
        let libs = library::ensure_libraries(&pool, &cfg.libraries).await.unwrap();
        let st = Arc::new(AppState::new(pool, secrets, cfg, libs));
        library::scan(&st.db, &st.libs, &st.scan, false).await.unwrap();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let app = api::router(st.clone());
        tokio::spawn(async move { axum::serve(l, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
        Server { base, http: reqwest::Client::new(), st, music, dir }
    }

    /// With slskd (its finished downloads in `complete`).
    async fn with_slskd(s: &Arc<Mutex<Slskd>>, set: impl FnOnce(&mut Config, &Path)) -> Self {
        let url = slskd(s).await;
        Self::start(|c, d| {
            c.slskd_url = Some(url);
            c.slskd_api_key = Some("k".into());
            c.slskd_downloads = Some(d.join("complete"));
            set(c, d);
        })
        .await
    }

    fn work(&self) {
        tokio::spawn(acquire::worker(self.st.clone()));
    }

    fn url(&self, method: &str, params: &[(&str, &str)]) -> String {
        let token = format!("{:x}", md5::compute("s3cret passabc123"));
        let mut q = form_urlencoded::Serializer::new(String::new());
        q.extend_pairs([("u", "tester"), ("t", token.as_str()), ("s", "abc123"), ("v", "1.16.1"), ("c", "test"), ("f", "json")]);
        q.extend_pairs(params.iter().copied());
        format!("{}/rest/{method}.view?{}", self.base, q.finish())
    }

    async fn call(&self, method: &str, params: &[(&str, &str)]) -> Value {
        self.http.get(self.url(method, params)).send().await.unwrap().json::<Value>().await.unwrap()["subsonic-response"].clone()
    }

    async fn ok(&self, method: &str, params: &[(&str, &str)]) -> Value {
        let r = self.call(method, params).await;
        assert_eq!(r["status"], "ok", "{method}: {r}");
        r
    }

    /// One value of the database, as text ("NULL" when there's none).
    async fn db(&self, sql: &str) -> String {
        sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(format!("SELECT CAST(({sql}) AS TEXT)")))
            .fetch_one(&self.st.db)
            .await
            .unwrap()
            .unwrap_or("NULL".into())
    }

    async fn run(&self, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string())).execute(&self.st.db).await.unwrap();
    }

    /// Song<n> by Beta, asked for at `asked`.
    async fn ask(&self, n: i64, asked: i64) {
        self.run(&format!(
            "INSERT INTO request (key, title, artists_json, album, duration_ms, asked_at) VALUES ('dz-t-{n}', 'Song{n}', '[\"Beta\"]', 'Second', 2000, {asked})"
        ))
        .await;
    }

    /// Song<n>, on its way from "peer".
    async fn queued(&self, n: i64) {
        self.ask(n, db::now()).await;
        self.run(&format!(r"UPDATE request SET status = 'queued', slsk_user = 'peer', slsk_file = 'Music\Beta\Second\Song{n}.flac', since = {}", db::now()))
            .await;
    }

    /// The files Conductor filed.
    fn filed(&self) -> Vec<String> {
        let mut v: Vec<String> = ["Songs", "Trial"]
            .iter()
            .flat_map(|d| walkdir::WalkDir::new(self.music.join(d)).into_iter().flatten())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.path().strip_prefix(&self.music).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        v.sort();
        v
    }
}

async fn until(what: &str, mut f: impl AsyncFnMut() -> bool) {
    let t = Instant::now();
    while !f().await {
        assert!(t.elapsed() < Duration::from_secs(30), "never happened: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn secs(n: u64) {
    tokio::time::sleep(Duration::from_secs(n)).await;
}

// ───────────── the order songs are looked for in ─────────────

#[tokio::test]
async fn songs_that_wait_for_another_try_dont_hold_up_the_rest() {
    if !have_ffmpeg() {
        return;
    }
    let sl: Arc<Mutex<Slskd>> = Arc::default();
    let s = Server::with_slskd(&sl, |_, _| {}).await;
    // fifty that weren't found a moment ago, and an older one nobody has looked for yet
    let t = db::now();
    for n in 1..=50 {
        s.ask(n, t - n).await;
    }
    s.run(&format!("UPDATE request SET searches = 1, last_search = {t}")).await;
    s.ask(51, t - 51).await;
    s.work();
    until("the 51st is looked for", async || sl.lock().unwrap().searches.iter().any(|q| q.contains("Song51"))).await;
    assert!(sl.lock().unwrap().searches.iter().all(|q| q.contains("Song51")), "the others wait their time");
}

// ───────────── Lidarr's albums ─────────────

/// Lidarr, that wants album 42 and knows no other album or command.
async fn fake_lidarr() -> String {
    serve(|_, p, _| match p {
        "/api/v1/wanted/missing" => (200, json!({ "records": [{ "id": 42, "title": "Wanted", "artist": { "artistName": "Gamma" } }] })),
        "/api/v1/track" => (200, json!([{ "title": "A Song" }])),
        "/api/v1/command" => (500, json!({ "message": "it's busy" })),
        _ => (404, json!({ "message": "NotFound" })),
    })
    .await
}

#[tokio::test]
async fn one_album_gone_from_lidarr_doesnt_stop_the_others() {
    if !have_ffmpeg() {
        return;
    }
    let lid = fake_lidarr().await;
    let sl: Arc<Mutex<Slskd>> = Arc::default();
    let s = Server::with_slskd(&sl, |c, _| {
        c.lidarr_url = Some(lid);
        c.lidarr_api_key = Some("k".into());
    })
    .await;
    // album 1 was deleted in Lidarr while it was being imported (and Lidarr has cleared its old commands)
    s.run("INSERT INTO lidarr_grab (album_id, title, artist, status, local_dir, command_id) VALUES (1, 'Gone', 'Gamma', 'importing', 'Gamma - Gone', 5)").await;
    // album 2 is whole, but Lidarr won't take it now
    s.run(&format!(
        r#"INSERT INTO lidarr_grab (album_id, title, artist, status, slsk_user, files_json, since) VALUES (2, 'Busy', 'Gamma', 'downloading', 'peer', '["M\\Busy\\01 Aaa.flac"]', {})"#,
        db::now()
    ))
    .await;
    sl.lock().unwrap().transfers = json!([{ "id": "a", "filename": r"M\Busy\01 Aaa.flac", "state": "Completed, Succeeded", "size": 5 }]);
    let done = s.dir.path().join("complete/Busy/01 Aaa.flac");
    std::fs::create_dir_all(done.parent().unwrap()).unwrap();
    std::fs::write(&done, "whole").unwrap();
    s.work();
    until("album 42, which Lidarr wants, is looked for", async || s.db("SELECT searches FROM lidarr_grab WHERE album_id = 42").await == "1").await;
    assert_eq!(s.db("SELECT COUNT(*) FROM lidarr_grab WHERE album_id = 1").await, "0", "nobody wants it any more");
    assert_eq!(s.db("SELECT status FROM lidarr_grab WHERE album_id = 2").await, "downloading", "handed over once Lidarr takes it");
    assert_eq!(sl.lock().unwrap().removed, Vec::<String>::new(), "until then slskd still says it's whole");
}

/// What becomes of an album two of whose files were asked for `hours` ago: (its status, the downloads removed).
async fn album_after(hours: i64, states: [&str; 2]) -> (String, usize) {
    let sl: Arc<Mutex<Slskd>> = Arc::default();
    let ended = db::iso(db::now() - hours * 3600 + 600);
    let file = |id: &str, name: &str, state: &str, size: usize| json!({ "id": id, "filename": format!(r"M\Gamma\Big\{name}"), "state": state, "size": size, "endedAt": ended });
    sl.lock().unwrap().transfers = json!([file("a", "01 Aaa.flac", states[0], 7), file("b", "02 Bbb.flac", states[1], 7)]);
    let lid = serve(|_, _, _| (200, json!({ "id": 7 }))).await;
    let s = Server::with_slskd(&sl, |c, _| {
        c.lidarr_url = Some(lid);
        c.lidarr_api_key = Some("k".into());
    })
    .await;
    // an earlier try's file of the same name, and slskd's name for the new one beside it
    let complete = s.dir.path().join("complete");
    std::fs::create_dir_all(complete.join("Big")).unwrap();
    std::fs::write(complete.join("Big/01 Aaa.flac"), "cut").unwrap();
    std::fs::write(complete.join("Big/01 Aaa_638712345678901234.flac"), "whole a").unwrap();
    std::fs::write(complete.join("Big/02 Bbb.flac"), "whole b").unwrap();
    s.run(&format!(
        r#"INSERT INTO lidarr_grab (album_id, title, artist, status, slsk_user, files_json, since)
           VALUES (42, 'Big', 'Gamma', 'downloading', 'peer', '["M\\Gamma\\Big\\01 Aaa.flac","M\\Gamma\\Big\\02 Bbb.flac"]', {})"#,
        db::now() - hours * 3600 - 60
    ))
    .await;
    let (sls, l) = (requests::slskd(&s.st).unwrap(), lidarr::configured(&s.st).unwrap());
    lidarr::tick(&s.st, &sls, &l, &mut db::now()).await.unwrap();
    let status = s.db("SELECT status FROM lidarr_grab WHERE album_id = 42").await;
    if status == "importing" {
        let mut there: Vec<String> =
            std::fs::read_dir(complete.join("Gamma - Big")).unwrap().map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap()).collect();
        there.sort();
        assert_eq!(there, ["whole a", "whole b"], "the files that came now, not an earlier try's");
    }
    assert!(complete.join("Big/01 Aaa.flac").is_file(), "nothing is deleted");
    let removed = sl.lock().unwrap().removed.len();
    (status, removed)
}

#[tokio::test]
async fn an_album_still_arriving_or_whole_isnt_given_up() {
    if !have_ffmpeg() {
        return;
    }
    let (whole, arriving, waits) = ("Completed, Succeeded", "InProgress", "Queued, Remotely");
    assert_eq!(album_after(7, [whole, arriving]).await, ("downloading".into(), 0), "still arriving after six hours");
    assert_eq!(album_after(7, [whole, whole]).await, ("importing".into(), 2), "whole, looked at late");
    assert_eq!(album_after(5, [whole, waits]).await, ("downloading".into(), 0));
    assert_eq!(album_after(7, [whole, waits]).await, ("retry".into(), 2), "nothing more came in six hours");
}

// ───────────── asking for a song ─────────────

#[tokio::test]
async fn hearted_the_moment_its_played() {
    if !have_ffmpeg() {
        return;
    }
    let dz = deezer(Arc::default()).await;
    let s = Server::start(|c, _| c.deezer_url = dz).await;
    // both ask Deezer about it at once: whoever is second finds it asked for already
    let (play, heart, again) = tokio::join!(
        s.call("lookupSongs", &[("id", "dz-t-50"), ("fetch", "true")]),
        async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            s.call("star", &[("id", "dz-t-50")]).await
        },
        s.call("star", &[("id", "dz-t-50")]),
    );
    assert_eq!((&play["status"], &heart["status"], &again["status"]), (&json!("ok"), &json!("ok"), &json!("ok")), "{play} {heart} {again}");
    assert_eq!(s.db("SELECT COUNT(*) FROM request_want WHERE star = 1").await, "1");
    assert_eq!(s.db("SELECT trial || folder FROM request").await, "0Songs", "for keeps");
}

#[tokio::test]
async fn hearted_while_deezer_doesnt_answer() {
    if !have_ffmpeg() {
        return;
    }
    let down = Arc::new(Mutex::new(true));
    let dz = deezer(down.clone()).await;
    let s = Server::start(|c, _| c.deezer_url = dz).await;
    let pid = s.ok("createPlaylist", &[("name", "Mine")]).await["playlist"]["id"].as_str().unwrap().to_string();
    // nothing of it can be kept, so it isn't "ok", and nothing is changed
    for (method, params) in [
        ("star", vec![("id", "dz-t-50")]),
        ("star", vec![("albumId", "dz-a-5")]),
        ("unstar", vec![("albumId", "dz-a-5")]),
        ("createPlaylist", vec![("name", "New"), ("songId", "dz-t-51")]),
        ("updatePlaylist", vec![("playlistId", pid.as_str()), ("name", "Renamed"), ("songIdToAdd", "dz-t-52")]),
    ] {
        let r = s.call(method, &params).await;
        assert_eq!(r["status"], "failed", "{method} {params:?}: {r}");
        assert!(r["error"]["message"].as_str().unwrap().contains("Deezer"), "{r}");
    }
    assert_eq!(s.db("SELECT group_concat(name) FROM playlist").await, "Mine");
    // a song asked for before needs no Deezer
    s.ask(53, db::now()).await;
    s.ok("star", &[("id", "dz-t-53")]).await;
    s.ok("updatePlaylist", &[("playlistId", &pid), ("songIdToAdd", "dz-t-53")]).await;
    // and one song's trouble leaves what an app hears of the others as it was
    s.ok("lookupSongs", &[("id", "dz-t-54"), ("id", "dz-t-53"), ("fetch", "true")]).await;
}

// ───────────── how they're going ─────────────

#[tokio::test]
async fn every_song_asked_about_is_answered() {
    if !have_ffmpeg() {
        return;
    }
    let dz = deezer(Arc::default()).await;
    let s = Server::start(|c, _| {
        c.deezer_url = dz;
        c.trial_per_day = 0;
    })
    .await;
    let one = s.db("SELECT id FROM track").await;
    let ids: Vec<String> = (1..=150).map(|n| format!("dz-t-{n}")).collect();
    for n in 1..=149 {
        s.ask(n, 1).await;
    }
    s.run(&format!("UPDATE request SET status = 'done', local_id = '{one}' WHERE key = 'dz-t-149'")).await;
    let params: Vec<(&str, &str)> = ids.iter().map(|k| ("id", k.as_str())).chain([("fetch", "true")]).collect();
    let r = s.ok("lookupSongs", &params).await;
    let songs = r["lookupSongs"]["song"].as_array().unwrap();
    assert_eq!(songs.len(), 150);
    assert_eq!((&songs[148]["status"], &songs[148]["songId"]), (&json!("ready"), &json!(one)));
    assert_eq!(songs[149]["status"], "limit", "one nobody asked for yet");
}

// ───────────── cancelled on the way ─────────────

/// yt-dlp: every song is there; a download (`-x`) says `fetching` and waits for `go`.
const SLOW_YTDLP: &str = r#"#!/bin/sh
dir=$(dirname "$0")
out=""; prev=""
for a in "$@"; do [ "$prev" = "-P" ] && out="${a#home:}"; prev="$a"; done
case " $* " in
  *" --flat-playlist "*) echo '{"id":"SONG0000070","title":"Song70"}' ;;
  *" --dump-json "*) echo '{"id":"SONG0000070","title":"Song70","artists":["Beta"],"duration":2,"ext":"m4a"}' ;;
  *" -x "*) touch "$dir/fetching"; while [ ! -f "$dir/go" ]; do sleep 0.05; done; cp "$dir/audio.m4a" "$out/song.m4a" ;;
esac
"#;

#[tokio::test]
async fn cancelled_or_unhearted_during_the_fetch() {
    if !have_ffmpeg() {
        return;
    }
    let mut filed = vec![];
    for how in ["neither", "cancelRequest", "unstar"] {
        let dz = deezer(Arc::default()).await;
        let s = Server::start(|c, d| {
            c.deezer_url = dz;
            c.youtube_music = true;
            c.instant_play = false;
            c.ytdlp = Some(d.join("tools/yt-dlp"));
            tone(&d.join("tools/audio.m4a"));
            script(&d.join("tools/yt-dlp"), SLOW_YTDLP);
        })
        .await;
        let tools = s.dir.path().join("tools");
        s.work();
        s.ok("star", &[("id", "dz-t-70")]).await;
        until("the fetch begins", async || tools.join("fetching").exists()).await;
        if how != "neither" {
            s.ok(how, &[("id", "dz-t-70")]).await;
        }
        std::fs::write(tools.join("go"), "").unwrap();
        let work = s.st.cfg.cache_dir().join("fetch");
        until("the fetch is over", async || std::fs::read_dir(&work).is_ok_and(|d| d.count() == 0)).await;
        filed.push(s.filed().len());
    }
    assert_eq!(filed, [1, 0, 0], "filed: (kept, cancelled, unhearted)");
}

#[tokio::test]
async fn cancelled_or_unhearted_on_its_way_from_soulseek() {
    if !have_ffmpeg() {
        return;
    }
    for how in ["cancelRequest", "unstar"] {
        let sl: Arc<Mutex<Slskd>> = Arc::default();
        sl.lock().unwrap().transfers = json!([
            { "id": "t70", "filename": r"Music\Beta\Second\Song70.flac", "state": "InProgress", "size": 9 },
            { "id": "t71", "filename": r"Music\Beta\Second\Song71.flac", "state": "InProgress", "size": 9 }]);
        let s = Server::with_slskd(&sl, |_, _| {}).await;
        s.queued(70).await;
        s.ok("star", &[("id", "dz-t-70")]).await;
        s.ok(how, &[("id", "dz-t-70")]).await;
        assert_eq!(s.db("SELECT COUNT(*) FROM request").await, "0", "{how}");
        until("slskd is told to stop", async || !sl.lock().unwrap().removed.is_empty()).await;
        assert!(sl.lock().unwrap().removed.iter().all(|r| r == "peer/t70"), "only that one");
    }
}

#[tokio::test]
async fn cancelled_before_its_turn() {
    if !have_ffmpeg() {
        return;
    }
    let sl: Arc<Mutex<Slskd>> = Arc::default();
    (sl.lock().unwrap().takes, sl.lock().unwrap().finds) = (Duration::from_millis(400), true);
    let s = Server::with_slskd(&sl, |_, _| {}).await;
    for n in 1..=3 {
        s.ask(n, 100 - n).await;
    }
    s.work();
    until("the round begins", async || !sl.lock().unwrap().searches.is_empty()).await;
    s.ok("cancelRequest", &[("id", "dz-t-2")]).await;
    until("the last is asked for", async || sl.lock().unwrap().asked.iter().any(|a| a.1.contains("Song3"))).await;
    assert!(!sl.lock().unwrap().searches.iter().any(|q| q.contains("Song2")), "nobody wants it any more");
}

#[tokio::test]
async fn retried_or_cancelled_when_its_filed_already() {
    if !have_ffmpeg() {
        return;
    }
    let sl: Arc<Mutex<Slskd>> = Arc::default();
    sl.lock().unwrap().finds = true;
    let s = Server::with_slskd(&sl, |_, _| {}).await;
    // filed, and not in the library before the scan that's running is over
    s.st.scan.scanning.store(true, std::sync::atomic::Ordering::SeqCst);
    tone(&s.music.join("Songs/Beta/Beta - Song80.flac"));
    s.ask(80, 1).await;
    s.run(&format!("UPDATE request SET status = 'done', rel = 'Songs/Beta/Beta - Song80.flac', arrived_at = {}", db::now())).await;
    let listed = s.ok("getRequests", &[]).await;
    assert_eq!(listed["requests"]["request"][0]["actions"], json!([]), "nothing to do: it has come");
    for method in ["retryRequest", "cancelRequest"] {
        assert_eq!(s.call(method, &[("id", "dz-t-80")]).await["error"]["code"], 0, "{method}");
    }
    s.work();
    secs(2).await;
    s.st.scan.scanning.store(false, std::sync::atomic::Ordering::SeqCst);
    until("it's in the library", async || s.db("SELECT local_id FROM request").await != "NULL").await;
    assert!(sl.lock().unwrap().asked.is_empty(), "not downloaded again");
}

#[tokio::test]
async fn retried_on_its_way_from_soulseek() {
    if !have_ffmpeg() {
        return;
    }
    let sl: Arc<Mutex<Slskd>> = Arc::default();
    sl.lock().unwrap().transfers = json!([{ "id": "t81", "filename": r"Music\Beta\Second\Song81.flac", "state": "Queued, Remotely", "size": 9 }]);
    let s = Server::with_slskd(&sl, |_, _| {}).await;
    s.queued(81).await;
    s.ok("retryRequest", &[("id", "dz-t-81")]).await;
    // it may come from someone else now: the first download would be a file nobody files
    until("slskd is told to stop", async || sl.lock().unwrap().removed.contains(&"peer/t81".into())).await;
    assert_eq!(s.db("SELECT status FROM request").await, "retry");
}

// ───────────── slskd's list ─────────────

#[tokio::test]
async fn failed_downloads_leave_slskds_list() {
    if !have_ffmpeg() {
        return;
    }
    let sl: Arc<Mutex<Slskd>> = Arc::default();
    let failed = ["Errored", "Rejected", "TimedOut", "Cancelled", "Aborted"];
    let file = |(i, how): (usize, &&str)| json!({ "id": format!("t{i}"), "filename": format!(r"M\Song{i}.flac"), "state": format!("Completed, {how}"), "size": 9 });
    sl.lock().unwrap().transfers = failed.iter().enumerate().map(file).collect();
    // one that waits in a queue too long is over only a moment after it's stopped
    sl.lock().unwrap().transfers.as_array_mut().unwrap().push(json!({ "id": "t9", "filename": r"M\Song9.flac", "state": "Queued, Remotely", "size": 9 }));
    // and a download of the user's own in slskd, that failed too
    sl.lock().unwrap().transfers.as_array_mut().unwrap().push(json!({ "id": "theirs", "filename": r"M\Else.flac", "state": "Completed, Errored", "size": 9 }));
    let s = Server::with_slskd(&sl, |_, _| {}).await;
    for n in [0, 1, 2, 3, 4, 9] {
        s.ask(n, 1).await;
    }
    s.run(&format!(r"UPDATE request SET status = 'queued', slsk_user = 'peer', slsk_file = 'M\' || title || '.flac', since = {}", db::now() - 7 * 3600)).await;
    s.work();
    until("they're taken off its list", async || sl.lock().unwrap().removed.len() >= 7).await;
    let mut removed = sl.lock().unwrap().removed.clone();
    removed.sort();
    assert_eq!(removed, ["peer/t0", "peer/t1", "peer/t2", "peer/t3", "peer/t4", "peer/t9", "peer/t9"]);
}

/// yt-dlp whose last step (taking the audio out) breaks off: half a song under its last name, and it says so.
const BROKEN_YTDLP: &str = r#"#!/bin/sh
dir=$(dirname "$0")
out=""; prev=""
for a in "$@"; do [ "$prev" = "-P" ] && out="${a#home:}"; prev="$a"; done
case " $* " in
  *" --flat-playlist "*) echo '{"id":"SONG0000070","title":"Song70"}' ;;
  *" --dump-json "*) echo '{"id":"SONG0000070","title":"Song70","artists":["Beta"],"duration":2,"ext":"webm"}' ;;
  *" -x "*) cp "$dir/audio.m4a" "$out/song.m4a"; echo "ERROR: Postprocessing: audio conversion failed" >&2; exit 1 ;;
esac
"#;

#[tokio::test]
async fn half_a_song_from_youtube_music_isnt_filed() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(|c, d| {
        c.youtube_music = true;
        c.instant_play = false;
        c.ytdlp = Some(d.join("tools/yt-dlp"));
        tone(&d.join("tools/audio.m4a"));
        script(&d.join("tools/yt-dlp"), BROKEN_YTDLP);
    })
    .await;
    s.ask(70, 1).await;
    s.work();
    until("it's been fetched", async || s.db("SELECT status = 'done' OR youtube_tries > 0 FROM request").await == "1").await;
    assert_eq!(s.filed(), Vec::<String>::new());
    assert_eq!(s.db("SELECT status || youtube_tries FROM request").await, "retry1", "it's asked again later");
}

/// yt-dlp: a song to keep (`-x`) and one to hear at once (`--print`); each run is a line in ytdlp.log.
const QUICK_YTDLP: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/ytdlp.log"
out=""; prev=""
for a in "$@"; do [ "$prev" = "-P" ] && out="${a#home:}"; prev="$a"; done
info='{"id":"SONG0000070","title":"Song70","artists":["Beta"],"duration":2,"ext":"m4a"}'
case " $* " in
  *" --flat-playlist "*) sleep 1; echo '{"id":"SONG0000070","title":"Song70"}' ;;
  *" --print "*) echo "$info"; cp "$dir/audio.m4a" "$out/song.m4a" ;;
  *" --dump-json "*) echo "$info" ;;
  *" -x "*) cp "$dir/audio.m4a" "$out/song.m4a" ;;
esac
"#;

#[tokio::test]
async fn hearted_then_played_is_downloaded_once() {
    if !have_ffmpeg() {
        return;
    }
    let dz = deezer(Arc::default()).await;
    let s = Server::start(|c, d| {
        c.deezer_url = dz;
        c.youtube_music = true;
        c.ytdlp = Some(d.join("tools/yt-dlp"));
        c.ytdlp_warm = false;
        tone(&d.join("tools/audio.m4a"));
        script(&d.join("tools/yt-dlp"), QUICK_YTDLP);
    })
    .await;
    s.work();
    s.ok("star", &[("id", "dz-t-70")]).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let r = s.http.get(s.url("stream", &[("id", "dz-t-70"), ("hold", "true"), ("instant", "true")])).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "audio/mp4", "heard at once");
    r.bytes().await.unwrap();
    until("it's in the library", async || s.db("SELECT local_id FROM request").await != "NULL").await;
    let log = std::fs::read_to_string(s.dir.path().join("tools/ytdlp.log")).unwrap();
    let downloads: Vec<&str> = log.lines().filter(|l| l.contains(" -x ") || l.contains(" --print ")).collect();
    assert_eq!(downloads.len(), 1, "{downloads:#?}");
}

// ───────────── a song heard as it arrives ─────────────

#[test]
fn someone_elses_file_of_the_same_name_isnt_played() {
    use conductor::catalog::instant::part_file;
    let tmp = tempfile::tempdir().unwrap();
    let put = |rel: &str| {
        let p = tmp.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "x").unwrap();
        p
    };
    // the only one of that name, but another person's (or for another album, where an older slskd puts them by folder)
    put("u2/Share/Other Album/01 - Intro.flac");
    put("Another Album/02 - Outro.flac");
    let older = put("Mine/03 - Middle.flac");
    let top = put("u1/04 - Loose.flac");
    put("u1/Music/Another Album/05 - Reprise.flac");
    let mine = put("u1/Music/Mine/05 - Reprise.flac");
    let part = |user: &str, file: &str| part_file(tmp.path(), user, file);
    assert_eq!(part("u1", r"Music\Mine\01 - Intro.flac"), None);
    assert_eq!(part("u1", r"Music\Mine\02 - Outro.flac"), None);
    assert_eq!(part("u1", r"Music\Mine\03 - Middle.flac"), Some(older));
    assert_eq!(part("u1", "04 - Loose.flac"), Some(top));
    assert_eq!(part("u1", r"Music\Mine\05 - Reprise.flac"), Some(mine));
}

// ───────────── torrents ─────────────

/// What qBittorrent has: since when the torrent is there, how often it was told to remove it.
#[derive(Default)]
struct Qbit {
    added: Option<Instant>,
    removals: usize,
    gone: bool,
}

/// Prowlarr and qBittorrent in one. `after`: a torrent shows up this long after it was added. `refuses`: the first
/// removal fails. Every torrent has song 7's file, and nobody gives any of it.
async fn torrents(q: Arc<Mutex<Qbit>>, after: Duration, refuses: bool) -> String {
    serve(move |_, p, _| {
        let mut q = q.lock().unwrap();
        let v = match p {
            "/api/v1/indexer" => json!([{ "id": 1, "privacy": "public" }]),
            "/api/v1/search" => json!([{ "guid": "g", "title": "Beta - Second (1999) [FLAC]", "indexerId": 1, "seeders": 12, "size": 300_000_000,
                                         "protocol": "torrent", "magnetUrl": "magnet:?xt=urn:btih:bbbb" }]),
            "/api/v2/torrents/add" => {
                q.added.get_or_insert(Instant::now());
                json!("Ok.")
            }
            "/api/v2/torrents/info" if !q.gone && q.added.is_some_and(|t| t.elapsed() >= after) => json!([{ "hash": "bbbb", "tags": "conductor" }, { "hash": "cccc", "tags": "mine" }]),
            "/api/v2/torrents/info" => json!([{ "hash": "cccc", "tags": "mine" }]),
            "/api/v2/torrents/files" => json!([{ "index": 0, "name": "T/01 - Song7.flac", "size": 1_000_000, "piece_range": [0, 30] }]),
            "/api/v2/torrents/properties" => json!({ "piece_size": 32768, "total_size": 1_000_000, "pieces_num": 31 }),
            "/api/v2/torrents/pieceStates" => json!(vec![0; 31]),
            "/api/v2/torrents/delete" => {
                q.removals += 1;
                if refuses && q.removals == 1 {
                    return (500, json!({}));
                }
                q.gone = true;
                json!({})
            }
            _ => json!({}),
        };
        (200, v)
    })
    .await
}

#[tokio::test]
async fn no_torrent_is_left_in_qbittorrent() {
    if !have_ffmpeg() {
        return;
    }
    // it shows up in qBittorrent later than it's waited for (2 s here), and one that isn't removed the first time
    for (after, refuses) in [(Duration::from_secs(3), false), (Duration::ZERO, true)] {
        let q: Arc<Mutex<Qbit>> = Arc::default();
        let url = torrents(q.clone(), after, refuses).await;
        let s = Server::start(|c, d| {
            c.prowlarr_url = Some(url.clone());
            c.prowlarr_api_key = Some("k".into());
            c.qbittorrent_url = Some(url);
            c.qbittorrent_downloads = Some(d.join("torrents"));
        })
        .await;
        s.ask(7, db::now()).await;
        tokio::spawn(conductor::catalog::torrent::janitor(s.st.clone()));
        conductor::catalog::instant::open(&s.st, "dz-t-7");
        until("it's added to qBittorrent", async || q.lock().unwrap().added.is_some()).await;
        until("it's removed again", async || q.lock().unwrap().gone).await;
    }
}

/// qBittorrent locks an address out after five wrong passwords, the owner's own browser there with it.
#[tokio::test]
async fn a_refused_sign_in_isnt_tried_over_and_over() {
    if !have_ffmpeg() {
        return;
    }
    let tries = Arc::new(Mutex::new(0));
    let t = tries.clone();
    let url = serve(move |_, p, _| match p {
        "/api/v2/auth/login" => {
            *t.lock().unwrap() += 1;
            (200, json!("Fails."))
        }
        p if p.starts_with("/api/v2/") => (403, json!({})),
        _ => (200, json!([])),
    })
    .await;
    let s = Server::start(|c, d| {
        c.prowlarr_url = Some(url.clone());
        c.prowlarr_api_key = Some("k".into());
        c.qbittorrent_url = Some(url);
        c.qbittorrent_username = Some("me".into());
        c.qbittorrent_password = Some("not it".into());
        c.qbittorrent_downloads = Some(d.join("torrents"));
    })
    .await;
    tokio::spawn(conductor::catalog::torrent::janitor(s.st.clone()));
    until("it tries to sign in", async || *tries.lock().unwrap() > 0).await;
    secs(2).await;
    assert!(*tries.lock().unwrap() <= 2, "tried {} times", tries.lock().unwrap());
}

// ───────────── once it's here ─────────────

#[tokio::test]
async fn a_heart_that_couldnt_be_written_is_written_later() {
    if !have_ffmpeg() {
        return;
    }
    let sl: Arc<Mutex<Slskd>> = Arc::default();
    let s = Server::with_slskd(&sl, |_, _| {}).await;
    let me = s.db("SELECT id FROM user").await;
    let pid = s.ok("createPlaylist", &[("name", "Mine")]).await["playlist"]["id"].as_str().unwrap().to_string();
    tone(&s.music.join("Songs/Beta/Beta - Song90.flac"));
    s.ask(90, 1).await;
    s.run(&format!("UPDATE request SET status = 'done', rel = 'Songs/Beta/Beta - Song90.flac', arrived_at = {}", db::now())).await;
    s.run(&format!("INSERT INTO request_want (key, user_id, star, playlist_id) VALUES ('dz-t-90', '{me}', 1, ''), ('dz-t-90', '{me}', 0, '{pid}')")).await;
    // the disk is full, say, while it's taken into the library
    s.run("CREATE TRIGGER full BEFORE INSERT ON annotation BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END").await;
    s.work();
    until("it's in the library", async || s.db("SELECT local_id FROM request").await != "NULL").await;
    secs(1).await;
    s.run("DROP TRIGGER full").await;
    until("it's hearted", async || s.db("SELECT COUNT(*) FROM annotation WHERE starred_at IS NOT NULL").await == "1").await;
    until("it's in the playlist", async || s.db("SELECT COUNT(*) FROM playlist_entry").await == "1").await;
    until("all is done", async || s.db("SELECT COUNT(*) FROM request_want WHERE done = 0").await == "0").await;
}

#[tokio::test]
async fn a_heart_taken_off_isnt_put_back() {
    if !have_ffmpeg() {
        return;
    }
    let sl: Arc<Mutex<Slskd>> = Arc::default();
    let s = Server::with_slskd(&sl, |_, _| {}).await;
    let me = s.db("SELECT id FROM user").await;
    let pid = s.ok("createPlaylist", &[("name", "Mine")]).await["playlist"]["id"].as_str().unwrap().to_string();
    tone(&s.music.join("Songs/Beta/Beta - Song90.flac"));
    s.ask(90, 1).await;
    s.run(&format!("UPDATE request SET status = 'done', rel = 'Songs/Beta/Beta - Song90.flac', arrived_at = {}", db::now())).await;
    s.run(&format!("INSERT INTO request_want (key, user_id, star, playlist_id) VALUES ('dz-t-90', '{me}', 1, '{pid}')")).await;
    // its heart can be written, and what comes after it can't
    s.run("CREATE TRIGGER full BEFORE INSERT ON playlist_entry BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END").await;
    s.work();
    until("it's in the library", async || s.db("SELECT local_id FROM request").await != "NULL").await;
    secs(1).await;
    let hearts = "SELECT COUNT(*) FROM annotation WHERE starred_at IS NOT NULL";
    if s.db(hearts).await == "1" {
        let song = s.db("SELECT local_id FROM request").await;
        s.ok("unstar", &[("id", &song)]).await;
        secs(2).await;
        assert_eq!(s.db(hearts).await, "0", "the heart is back though it was taken off");
    }
    // written later, it's all there at once
    s.run("DROP TRIGGER full").await;
    until("all is done", async || s.db("SELECT COUNT(*) FROM request_want WHERE done = 0").await == "0").await;
    assert_eq!((s.db(hearts).await, s.db("SELECT COUNT(*) FROM playlist_entry").await), ("1".into(), "1".into()));
}

/// Albums whose names differ only in brackets, or are only signs, counted as one: one of "1989" and "1989 (Taylor's
/// Version)" was never listed, your "1989" hid both, and a tap on one opened the other.
#[tokio::test]
async fn albums_named_alike_are_each_an_album_you_have_or_not() {
    if !have_ffmpeg() {
        return;
    }
    const ALL: [&str; 9] =
        ["1989 (Taylor's Version)", "1989 (Deluxe Edition)", "1989", "Weezer (Teal Album)", "Weezer (Black Album)", "÷", "=", "- (Deluxe)", "Frozen (Songs from the Film)"];
    let album = |i: usize| json!({ "id": i, "title": ALL[i], "record_type": "album", "fans": 100, "nb_tracks": 1, "release_date": format!("20{:02}-01-01", 30 - i), "artist": { "id": 9, "name": "Beta" } });
    let dz = serve(move |_, p, _| match p {
        "/artist/9/albums" => (200, json!({ "data": (0..ALL.len()).map(album).collect::<Vec<_>>() })),
        "/search/album" => (200, json!({ "data": (0..3).map(album).collect::<Vec<_>>() })),
        _ if p.ends_with("/tracks") => (200, json!({ "data": [{ "id": 1, "title": "Style", "duration": 2, "artist": { "name": "Beta" } }] })),
        _ => (200, json!({ "data": [] })),
    })
    .await;
    let s = Server::start(|c, _| c.deezer_url = dz.clone()).await;
    let missing = async |have: &[&str]| -> Vec<String> {
        let have: Vec<String> = have.iter().map(|x| x.to_string()).collect();
        catalog::missing_albums_of(&s.st, "9", &have).await.iter().map(|a| a["title"].as_str().unwrap().to_string()).collect()
    };
    let but = |out: &[&str]| -> Vec<String> { ALL.iter().filter(|a| !out.contains(a)).map(|a| a.to_string()).collect() };
    // each once, the deluxe edition with its album
    assert_eq!(missing(&[]).await, but(&["1989 (Deluxe Edition)"]));
    // yours: only the one it is, in whatever edition; "Frozen" can only be the one there is
    assert_eq!(missing(&["1989 [2014 Remaster]", "÷", "Frozen"]).await, but(&["1989", "1989 (Deluxe Edition)", "÷", "Frozen (Songs from the Film)"]));
    assert_eq!(missing(&["Weezer (Teal Album)"]).await, but(&["1989 (Deluxe Edition)", "Weezer (Teal Album)"]));
    // the album yours is, and what's known of one isn't the other's
    for (mine, id) in [("1989 (2014)", "2"), ("1989 (Taylor's Version) [Bonus]", "0"), ("1989", "2")] {
        assert_eq!(catalog::match_album(&s.st, "Beta", mine, &["Style".into()]).await.as_deref(), Some(id), "{mine}");
    }
}
