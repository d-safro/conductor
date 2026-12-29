//! Songs from YouTube Music and TIDAL (src/catalog/sources.rs), from the request to the filed, tagged, hearted song:
//! a server in-process, the download worker, and stand-ins for everything outside: yt-dlp and tiddl as shell scripts
//! that write down what they're asked and hand over a file made here, TIDAL's API and slskd as local servers.
//! Nothing is read from YouTube or TIDAL. (Unix only: the stand-ins are shell scripts.)
#![cfg(unix)]

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex, Once,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use conductor::{
    api::AppState,
    auth::{self, Secrets},
    catalog::{acquire, requests, sources},
    config::{Config, LibraryConfig},
    db, library,
};
use serde_json::{Value, json};

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success())
}

/// Two seconds of a tone with no tags at all (what YouTube gives), or with tags (what tiddl leaves).
fn tone(path: &Path, tags: &[(&str, &str)]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-map_metadata", "-1"]);
    for (k, v) in tags {
        c.args(["-metadata", &format!("{k}={v}")]);
    }
    assert!(c.arg(path).status().unwrap().success(), "ffmpeg failed for {}", path.display());
}

fn script(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// yt-dlp: a search answers search.jsonl, a look at a video info-<id>.json (none: "Video unavailable"), a download
/// copies audio.m4a to where it was told. Every run is a line in ytdlp.log.
const YTDLP: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/ytdlp.log"
out=""; prev=""; last=""
for a in "$@"; do
  [ "$prev" = "-P" ] && out="${a#home:}"
  prev="$a"; last="$a"
done
id=${last##*v=}
case " $* " in
  *" --version "*) echo "2026.12.12" ;;
  *" --flat-playlist "*) cat "$dir/search.jsonl" 2>/dev/null ;;
  *" --dump-json "*)
    if [ -f "$dir/info-$id.json" ]; then cat "$dir/info-$id.json"; else echo "ERROR: [youtube] $id: Video unavailable" >&2; exit 1; fi ;;
  *" -x "*) cp "$dir/audio.m4a" "$out/song.m4a" ;;
  *) echo "ERROR: not understood: $*" >&2; exit 2 ;;
esac
"#;

/// tiddl: `download … -p <folder> … -o {item.id} url track/<id>` copies song.flac to <folder>/<id>.flac (a track
/// named in `gone` isn't to be had: nothing is written). Every run is a line in tiddl.log.
const TIDDL: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/tiddl.log"
case " $* " in *" --help "*) echo "Usage: tiddl [OPTIONS] COMMAND [ARGS]..."; exit 0 ;; esac
out=""; prev=""; last=""
for a in "$@"; do
  [ "$prev" = "-p" ] && out="$a"
  prev="$a"; last="$a"
done
id=${last##*/}
if grep -qx "$id" "$dir/gone" 2>/dev/null; then echo "Error: track $id is not available in your country"; exit 0; fi
cp "$dir/song.flac" "$out/$id.flac"
"#;

/// tiddl's folder, signed in: the same for every test here (the environment is the whole program's).
fn signed_in_tiddl() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let home = std::env::temp_dir().join(format!("conductor-test-tiddl-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("auth.json"), r#"{"token":"t","refresh_token":"r","expires_at":1}"#).unwrap();
        unsafe { std::env::set_var("TIDDL_PATH", &home) };
    });
}

/// TIDAL's API: the key exchanged for access, a song by its ISRC (USAAA0000001 → track 222), the search ("Beta
/// Three" finds 331, a live version, and 333) and songs by their ids. Every path asked is kept.
async fn fake_tidal() -> (String, Arc<Mutex<Vec<String>>>) {
    use axum::{extract::Request, response::IntoResponse};
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let a2 = asked.clone();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let track = |id: &str, title: &str, version: Option<&str>, artist: &str, album: &str| {
        json!({ "id": id, "type": "tracks", "attributes": { "title": title, "version": version, "isrc": "USAAA0000001", "duration": "PT2S" },
                "relationships": { "artists": { "data": [{ "id": artist, "type": "artists" }] }, "albums": { "data": [{ "id": album, "type": "albums" }] } } })
    };
    let included = json!([
        { "id": "9", "type": "artists", "attributes": { "name": "Beta" } },
        { "id": "70", "type": "albums", "attributes": { "title": "Greatest Hits" } },
        { "id": "71", "type": "albums", "attributes": { "title": "Second" } },
    ]);
    let app = axum::Router::new().fallback(move |req: Request| {
        let (asked, included) = (a2.clone(), included.clone());
        async move {
            let (path, q) = (req.uri().path().to_string(), req.uri().query().unwrap_or("").to_string());
            let q: Vec<(String, String)> = form_urlencoded::parse(q.as_bytes()).into_owned().collect();
            let arg = |k: &str| q.iter().find(|x| x.0 == k).map(|x| x.1.clone());
            asked.lock().unwrap().push(format!("{path}?{}", q.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")));
            let v = match path.as_str() {
                "/token" => json!({ "access_token": "access" }),
                "/v2/tracks" if arg("filter[isrc]").as_deref() == Some("USAAA0000001") => json!({
                    "data": [track("221", "Two", None, "9", "70"), track("222", "Two", None, "9", "71")], "included": included }),
                "/v2/tracks" if arg("filter[isrc]").is_some() => json!({ "data": [] }),
                "/v2/tracks" => {
                    // in another order than they were asked for, as TIDAL may
                    let ids = arg("filter[id]").unwrap_or_default();
                    let mut data = vec![];
                    if ids.contains("333") {
                        data.push(track("333", "Three", None, "9", "71"));
                    }
                    if ids.contains("331") {
                        data.push(track("331", "Three", Some("Live"), "9", "70"));
                    }
                    json!({ "data": data, "included": included })
                }
                p if p.starts_with("/v2/searchResults/") && p.contains("Three") => {
                    json!({ "data": [{ "id": "331", "type": "tracks" }, { "id": "333", "type": "tracks" }] })
                }
                p if p.starts_with("/v2/searchResults/") => json!({ "data": [] }),
                _ => return axum::http::StatusCode::NOT_FOUND.into_response(),
            };
            axum::Json(v).into_response()
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (base, asked)
}

/// slskd, logged in, that never finds anything; its searches counted.
async fn fake_slskd() -> (String, Arc<AtomicUsize>) {
    use axum::{extract::Request, response::IntoResponse};
    let searches = Arc::new(AtomicUsize::new(0));
    let s2 = searches.clone();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new().fallback(move |req: Request| {
        let searches = s2.clone();
        async move {
            let v = match (req.method().as_str(), req.uri().path()) {
                (_, "/api/v0/application") => json!({ "server": { "isLoggedIn": true } }),
                ("POST", "/api/v0/searches") => {
                    searches.fetch_add(1, Ordering::SeqCst);
                    json!({})
                }
                ("GET", p) if p.ends_with("/responses") => json!([]),
                ("GET", p) if p.starts_with("/api/v0/searches/") => json!({ "isComplete": true }),
                ("GET", "/api/v0/transfers/downloads") => json!([]),
                _ => json!({}),
            };
            axum::Json(v).into_response()
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (base, searches)
}

struct Server {
    st: Arc<AppState>,
    music: PathBuf,
    /// where the stand-in programs and what they hand over are
    tools: PathBuf,
    me: String,
    _dir: tempfile::TempDir,
}

impl Server {
    /// A library with one song, an admin, the stand-in programs in place (used only by what `set` turns on), and
    /// the download worker running.
    async fn start(set: impl FnOnce(&mut Config, &Path)) -> Self {
        signed_in_tiddl();
        let dir = tempfile::tempdir().unwrap();
        let (music, tools) = (dir.path().join("music"), dir.path().join("tools"));
        tone(&music.join("Alpha/First/01 One.flac"), &[("title", "One"), ("artist", "Alpha"), ("album", "First")]);
        tone(&tools.join("audio.m4a"), &[]);
        tone(&tools.join("song.flac"), &[("title", "From TIDAL"), ("artist", "Beta"), ("album", "Second")]);
        script(&tools.join("yt-dlp"), YTDLP);
        script(&tools.join("tiddl"), TIDDL);
        let mut cfg = Config {
            data_dir: dir.path().join("data"),
            libraries: vec![LibraryConfig { name: "Music".into(), path: music.clone(), sentinel: None, scan_threads: None }],
            ..Config::default()
        };
        // nothing online: these tests never reach another server
        cfg.catalog = false;
        cfg.deezer_url = "http://127.0.0.1:9".into();
        cfg.lyrics_online = false;
        cfg.covers_fetch = false;
        cfg.concerts = false;
        cfg.info_online = false;
        cfg.upgrades = false;
        cfg.slskd_fast_test = true;
        cfg.ytdlp = Some(tools.join("yt-dlp"));
        cfg.tiddl = Some(tools.join("tiddl"));
        set(&mut cfg, &tools);
        std::fs::create_dir_all(&cfg.data_dir).unwrap();
        let pool = db::open(&cfg.data_dir.join("conductor.db")).await.unwrap();
        let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
        auth::create_user(&pool, &secrets, "tester", "s3cret pass", true).await.unwrap();
        let libs = library::ensure_libraries(&pool, &cfg.libraries).await.unwrap();
        let st = Arc::new(AppState::new(pool, secrets, cfg, libs));
        library::scan(&st.db, &st.libs, &st.scan, false).await.unwrap();
        let me: String = sqlx::query_scalar("SELECT id FROM user WHERE name = 'tester'").fetch_one(&st.db).await.unwrap();
        tokio::spawn(acquire::worker(st.clone()));
        Server { st, music, tools, me, _dir: dir }
    }

    /// A song asked for (hearted by the admin), as the catalog would have written it down.
    async fn ask(&self, key: &str, title: &str, artist: &str, album: &str, isrc: Option<&str>) {
        sqlx::query("INSERT INTO request (key, title, artists_json, album, duration_ms, isrc, asked_at) VALUES (?, ?, ?, ?, 2000, ?, ?)")
            .bind(key)
            .bind(title)
            .bind(serde_json::to_string(&[artist]).unwrap())
            .bind(album)
            .bind(isrc)
            .bind(db::now())
            .execute(&self.st.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO request_want (key, user_id, star) VALUES (?, ?, 1)").bind(key).bind(&self.me).execute(&self.st.db).await.unwrap();
        self.st.acquire_wake.notify_one();
    }

    async fn field<T: for<'r> sqlx::Decode<'r, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite> + Send + Unpin>(&self, key: &str, column: &str) -> T {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT {column} FROM request WHERE key = ?"))).bind(key).fetch_one(&self.st.db).await.unwrap()
    }

    /// Wait (at most 30 s) until `column` of the request is `want`.
    async fn until(&self, key: &str, column: &str, want: &str) {
        for _ in 0..300 {
            if self.field::<Option<String>>(key, &format!("CAST({column} AS TEXT)")).await.as_deref() == Some(want) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let row: (String, Option<String>, i64, i64) =
            sqlx::query_as("SELECT status, rel, youtube_tries, tidal_tries FROM request WHERE key = ?").bind(key).fetch_one(&self.st.db).await.unwrap();
        panic!("{key}: {column} never became {want}: {row:?}\nyt-dlp: {}\ntiddl: {}", self.log("ytdlp.log"), self.log("tiddl.log"));
    }

    /// Wait until the song is in the library (filed, scanned, hearted); its library id.
    async fn arrived(&self, key: &str) -> String {
        for _ in 0..300 {
            if let Some(id) = self.field::<Option<String>>(key, "local_id").await {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let row: (String, Option<String>, i64, i64) =
            sqlx::query_as("SELECT status, rel, youtube_tries, tidal_tries FROM request WHERE key = ?").bind(key).fetch_one(&self.st.db).await.unwrap();
        panic!("{key} never arrived: {row:?}\nyt-dlp: {}\ntiddl: {}", self.log("ytdlp.log"), self.log("tiddl.log"));
    }

    /// What a stand-in program was asked, a run a line.
    fn log(&self, name: &str) -> String {
        std::fs::read_to_string(self.tools.join(name)).unwrap_or_default()
    }

    /// The request as `encore.requests` lists it for the admin.
    async fn listed(&self, key: &str) -> Value {
        let viewer = auth::User { id: self.me.clone(), name: "tester".into(), password_enc: String::new(), is_admin: true, own_library: false };
        let all = requests::list(&self.st, &viewer, &requests::Filter { id: Some(key), ..Default::default() }, 0, 10).await.unwrap();
        all["request"][0].clone()
    }

    fn no_work_left(&self) {
        let left: Vec<_> = std::fs::read_dir(self.st.cfg.cache_dir().join("fetch")).map(|d| d.flatten().collect()).unwrap_or_default();
        assert!(left.is_empty(), "a download's folder was left behind: {left:?}");
    }
}

fn search_lines(tools: &Path, lines: &[Value]) {
    std::fs::write(tools.join("search.jsonl"), lines.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
}

#[tokio::test]
async fn from_youtube_music_alone() {
    if !have_ffmpeg() {
        eprintln!("skipping: ffmpeg not found");
        return;
    }
    let s = Server::start(|c, tools| {
        c.youtube_music = true;
        c.ytdlp_args = vec!["--cookies".into(), "cookies.txt".into()];
        // a live version (never looked at), a karaoke channel's (looked at, not it), one that's gone, the song
        search_lines(
            tools,
            &[
                json!({ "id": "LIVE0000001", "title": "Four (Live)" }),
                json!({ "id": "KARAOKE0001", "title": "Four" }),
                json!({ "id": "GONE0000001", "title": "Four" }),
                json!({ "id": "SONG0000001", "title": "Four" }),
            ],
        );
        let info = |by: &str, secs: i64| json!({ "title": "Four", "track": "Four", "artists": [by], "channel": format!("{by} - Topic"), "album": "Second (Deluxe)", "duration": secs, "release_year": 1999 });
        std::fs::write(tools.join("info-KARAOKE0001.json"), info("Karaoke Kings", 2).to_string()).unwrap();
        std::fs::write(tools.join("info-SONG0000001.json"), info("Alpha", 2).to_string()).unwrap();
    })
    .await;
    assert_eq!(sources::order(&s.st.cfg), [sources::Source::YouTube]);
    s.ask("dz-t-4", "Four", "Alpha", "Second", None).await;
    let id = s.arrived("dz-t-4").await;

    // filed where downloads go, tagged with what was asked for (its file came with no tags)
    let rel: String = s.field("dz-t-4", "rel").await;
    assert_eq!(rel, "Songs/Alpha/Alpha - Four.m4a");
    let m = library::read_meta(&s.music.join(&rel));
    assert_eq!((m.title.as_str(), m.artist.as_str(), m.album.as_str(), m.album_artist.as_str(), m.year), ("Four", "Alpha", "Second", "Alpha", Some(1999)));
    let row: (String, String, String, String, Option<bool>) =
        sqlx::query_as("SELECT status, source, slsk_user, slsk_file, same_album FROM request WHERE key = 'dz-t-4'").fetch_one(&s.st.db).await.unwrap();
    assert_eq!(row, ("done".into(), "youtube".into(), "YouTube Music".into(), "SONG0000001".into(), Some(true)));
    // hearted for who asked, as any download
    let starred: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM annotation WHERE item_kind = 'track' AND item_id = ? AND starred_at IS NOT NULL")
        .bind(&id)
        .fetch_one(&s.st.db)
        .await
        .unwrap();
    assert_eq!(starred, 1);
    let listed = s.listed("dz-t-4").await;
    assert_eq!((listed["state"].as_str(), listed["source"].as_str(), listed["from"].as_str()), (Some("done"), Some("youtube"), Some("YouTube Music")), "{listed}");

    // what yt-dlp was asked: the song search, a look at each likely one in turn, then the one download
    let log = s.log("ytdlp.log");
    let runs: Vec<&str> = log.lines().collect();
    assert_eq!(runs.len(), 5, "{log}");
    assert!(runs[0].contains("--flat-playlist") && runs[0].ends_with("https://music.youtube.com/search?q=Alpha+Four#songs"), "{log}");
    assert!(runs[1].contains("--dump-json") && runs[1].ends_with("watch?v=KARAOKE0001"), "{log}");
    assert!(runs[2].ends_with("watch?v=GONE0000001") && runs[3].ends_with("watch?v=SONG0000001"), "{log}");
    assert!(runs[4].contains(" -x ") && runs[4].contains("-f bestaudio/best") && runs[4].ends_with("watch?v=SONG0000001"), "{log}");
    assert!(!log.contains("LIVE0000001"), "the live version isn't looked at: {log}");
    assert!(runs.iter().all(|r| r.contains("--cookies cookies.txt")), "ytdlp_args go to every run: {log}");
    assert!(!log.contains("--proxy"), "no proxy is set");
    s.no_work_left();
}

#[tokio::test]
async fn from_tidal_by_isrc_and_by_name() {
    if !have_ffmpeg() {
        return;
    }
    let (api, asked) = fake_tidal().await;
    let s = Server::start(|c, tools| {
        c.tidal_downloads = true;
        c.tidal_quality = "max".into();
        c.tidal_api_url = format!("{api}/v2");
        c.tidal_auth_url = format!("{api}/token");
        c.tidal_client_id = Some("id".into());
        c.tidal_client_secret = Some("secret".into());
        c.proxy = None;
        std::fs::write(tools.join("gone"), "404\n").unwrap();
    })
    .await;
    // the same recording (its ISRC), from the album asked for of the two TIDAL has it on
    s.ask("dz-t-2", "Two", "Beta", "Second", Some("USAAA0000001")).await;
    s.arrived("dz-t-2").await;
    let row: (String, String, String, String, Option<bool>) =
        sqlx::query_as("SELECT rel, source, slsk_user, slsk_file, same_album FROM request WHERE key = 'dz-t-2'").fetch_one(&s.st.db).await.unwrap();
    assert_eq!(row, ("Songs/Beta/Beta - Two.flac".into(), "tidal".into(), "TIDAL".into(), "222".into(), Some(true)));
    // tiddl's own tags stay
    assert_eq!(library::read_meta(&s.music.join(&row.0)).title, "From TIDAL");
    let log = s.log("tiddl.log");
    let run = log.lines().last().unwrap();
    assert!(run.starts_with("download -q max --no-skip -o {item.id} -p ") && run.ends_with(" url track/222"), "{log}");
    assert!(run.contains(" --scan-path "), "{log}");

    // no ISRC: by name. The search's live version isn't it; the songs came back in another order than asked
    s.ask("dz-t-3", "Three", "Beta", "", None).await;
    s.arrived("dz-t-3").await;
    assert_eq!(s.field::<String>("dz-t-3", "slsk_file").await, "333");
    let paths = asked.lock().unwrap().clone();
    assert!(paths.iter().any(|p| p.starts_with("/v2/searchResults/Beta%20Three/relationships/tracks?countryCode=US")), "{paths:?}");
    assert!(paths.iter().any(|p| p.contains("filter[id]=331,333")), "{paths:?}");

    // TIDAL doesn't have it: asked once, answered (twice counted), and without another place it's not found…
    s.ask("dz-t-5", "Nowhere", "Beta", "", Some("USZZZ0000009")).await;
    s.until("dz-t-5", "tidal_tries", "2").await;
    assert_eq!(s.field::<String>("dz-t-5", "status").await, "retry", "asked again later, once more");
    sqlx::query("UPDATE request SET tidal_at = 0 WHERE key = 'dz-t-5'").execute(&s.st.db).await.unwrap();
    s.until("dz-t-5", "status", "notfound").await;
    assert_eq!(s.field::<i64>("dz-t-5", "tidal_tries").await, acquire::DIRECT_TRIES);
    let before = s.log("tiddl.log").lines().count();
    assert_eq!(before, 2, "tiddl is only run for a song TIDAL has");
    // …until an admin has it looked for again
    assert!(requests::retry(&s.st, "dz-t-5").await);
    assert_eq!(s.field::<i64>("dz-t-5", "tidal_tries").await, 0);
    s.no_work_left();
}

#[tokio::test]
async fn each_place_in_its_turn() {
    if !have_ffmpeg() {
        return;
    }
    let (api, _) = fake_tidal().await;
    let (slskd, searches) = fake_slskd().await;
    let s = Server::start(|c, tools| {
        c.slskd_url = Some(slskd.clone());
        c.slskd_api_key = Some("k".into());
        c.youtube_music = true;
        c.tidal_downloads = true;
        c.tidal_api_url = format!("{api}/v2");
        c.tidal_auth_url = format!("{api}/token");
        c.tidal_client_id = Some("id".into());
        c.tidal_client_secret = Some("secret".into());
        search_lines(tools, &[json!({ "id": "SONG0000001", "title": "Four" })]);
        std::fs::write(tools.join("info-SONG0000001.json"), json!({ "title": "Four", "artists": ["Alpha"], "duration": 2 }).to_string()).unwrap();
    })
    .await;
    assert_eq!(sources::order(&s.st.cfg), [sources::Source::Tidal, sources::Source::Soulseek, sources::Source::YouTube]);
    // TIDAL doesn't have it, Soulseek finds nobody, YouTube Music has it: all in the same round
    s.ask("dz-t-4", "Four", "Alpha", "", None).await;
    s.arrived("dz-t-4").await;
    assert_eq!(s.field::<String>("dz-t-4", "source").await, "youtube");
    assert_eq!(s.field::<i64>("dz-t-4", "tidal_tries").await, 2, "TIDAL was asked first and said no");
    assert!(searches.load(Ordering::SeqCst) >= 1, "Soulseek was searched before YouTube Music");
    assert!(s.log("tiddl.log").is_empty(), "nothing to download from TIDAL");

    // a song Soulseek gave up on long ago is looked for at the new places (TIDAL has this one)
    let before = searches.load(Ordering::SeqCst);
    sqlx::query(
        "INSERT INTO request (key, title, artists_json, album, duration_ms, isrc, status, searches, last_search, asked_at)
         VALUES ('dz-t-2', 'Two', '[\"Beta\"]', 'Second', 2000, 'USAAA0000001', 'notfound', 4, 5, 5)",
    )
    .execute(&s.st.db)
    .await
    .unwrap();
    s.st.acquire_wake.notify_one();
    s.arrived("dz-t-2").await;
    assert_eq!(s.field::<String>("dz-t-2", "source").await, "tidal");
    assert_eq!(searches.load(Ordering::SeqCst), before, "Soulseek isn't searched again for a song it gave up on");
}

#[tokio::test]
async fn the_kill_switch_holds_them_too() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(|c, tools| {
        c.youtube_music = true;
        c.downloads_require_vpn = true;
        search_lines(tools, &[json!({ "id": "SONG0000001", "title": "Four" })]);
        std::fs::write(tools.join("info-SONG0000001.json"), json!({ "title": "Four", "artists": ["Alpha"], "duration": 2 }).to_string()).unwrap();
    })
    .await;
    // no proxy for them to go through: never over the open connection
    assert!(sources::held(&s.st).unwrap().contains("no proxy"));
    s.ask("dz-t-4", "Four", "Alpha", "", None).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(s.log("ytdlp.log"), "", "yt-dlp isn't run while downloads are held");
    assert_eq!((s.field::<String>("dz-t-4", "status").await, s.field::<i64>("dz-t-4", "youtube_tries").await), ("retry".into(), 0));
}

#[tokio::test]
async fn through_the_proxy_when_there_is_one() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(|c, tools| {
        c.youtube_music = true;
        c.proxy = Some("http://127.0.0.1:9".into());
        search_lines(tools, &[json!({ "id": "SONG0000001", "title": "Four" })]);
        std::fs::write(tools.join("info-SONG0000001.json"), json!({ "title": "Four", "artists": ["Alpha"], "duration": 2 }).to_string()).unwrap();
    })
    .await;
    assert_eq!(sources::held(&s.st), None, "no kill switch: nothing is held");
    s.ask("dz-t-4", "Four", "Alpha", "", None).await;
    s.arrived("dz-t-4").await;
    let log = s.log("ytdlp.log");
    assert!(log.lines().count() == 3 && log.lines().all(|r| r.contains("--proxy http://127.0.0.1:9")), "{log}");
}

/// slskd, logged in, that has nothing: what it's searched for, in order, a search taking `ms`; and its downloads.
#[derive(Default)]
struct Soulseek {
    ms: AtomicUsize,
    searches: Mutex<Vec<String>>,
    transfers: Mutex<Vec<Value>>,
}

impl Soulseek {
    async fn start(self: &Arc<Self>) -> String {
        use axum::{extract::Request, response::IntoResponse};
        let me = self.clone();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let app = axum::Router::new().fallback(move |req: Request| {
            let me = me.clone();
            async move {
                let (m, path) = (req.method().clone(), req.uri().path().to_string());
                let body = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap();
                let v = match (m.as_str(), path.as_str()) {
                    (_, "/api/v0/application") => json!({ "server": { "isLoggedIn": true } }),
                    ("POST", "/api/v0/searches") => {
                        let asked: Value = serde_json::from_slice(&body).unwrap();
                        me.searches.lock().unwrap().push(asked["searchText"].as_str().unwrap().to_string());
                        tokio::time::sleep(Duration::from_millis(me.ms.load(Ordering::SeqCst) as u64)).await;
                        json!({})
                    }
                    ("GET", p) if p.ends_with("/responses") => json!([]),
                    ("GET", p) if p.starts_with("/api/v0/searches/") => json!({ "isComplete": true }),
                    ("GET", "/api/v0/transfers/downloads") => json!([{ "username": "peer", "directories": [{ "files": *me.transfers.lock().unwrap() }] }]),
                    ("DELETE", p) if p.starts_with("/api/v0/transfers/") => {
                        me.transfers.lock().unwrap().retain(|t| !p.ends_with(&format!("/{}", t["id"].as_str().unwrap())));
                        json!({})
                    }
                    _ => json!({}),
                };
                axum::Json(v).into_response()
            }
        });
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        base
    }

    /// The songs looked for (the last word of each search), each once, in order.
    fn order(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for q in self.searches.lock().unwrap().iter() {
            let song = q.split(' ').next_back().unwrap().to_string();
            if out.last() != Some(&song) {
                out.push(song);
            }
        }
        out
    }
}

#[tokio::test]
async fn a_song_asked_for_during_a_round_comes_next() {
    if !have_ffmpeg() {
        return;
    }
    let slskd = Arc::new(Soulseek::default());
    slskd.ms.store(300, Ordering::SeqCst);
    let base = slskd.start().await;
    let s = Server::start(|c, tools| {
        c.slskd_url = Some(base.clone());
        c.slskd_api_key = Some("k".into());
        c.slskd_downloads = Some(tools.join("complete"));
    })
    .await;
    // an album's worth of songs, asked for a moment ago; and one whose download is under way
    let mut tx = s.st.db.begin().await.unwrap();
    for n in 1..=6 {
        sqlx::query("INSERT INTO request (key, title, artists_json, duration_ms, asked_at) VALUES (?, ?, '[\"Beta\"]', 2000, ?)")
            .bind(format!("dz-t-{n}"))
            .bind(format!("Song{n}x"))
            .bind(db::now() - 60)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO request (key, title, artists_json, duration_ms, asked_at, status, slsk_user, slsk_file, since)
         VALUES ('dz-t-50', 'Coming', '[\"Beta\"]', 2000, 5, 'queued', 'peer', 'Beta\\Second\\Coming.flac', ?)",
    )
    .bind(db::now())
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    s.st.acquire_wake.notify_one();
    for _ in 0..100 {
        if !slskd.searches.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // the round is at its first song: another is asked for, and the download is over
    tone(&s.tools.join("complete/Second/Coming.flac"), &[("title", "Coming"), ("artist", "Beta")]);
    slskd.transfers.lock().unwrap().push(json!({ "id": "t50", "filename": r"Beta\Second\Coming.flac", "state": "Completed, Succeeded" }));
    s.ask("dz-t-99", "Song99x", "Beta", "", None).await;
    s.arrived("dz-t-50").await;
    let looked = slskd.order().len();
    assert!(looked < 6, "the finished download waited for the whole round ({looked} songs looked for)");
    for _ in 0..200 {
        if slskd.order().contains(&"Song99x".to_string()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(slskd.order().iter().position(|x| x == "Song99x"), Some(1), "{:?}", slskd.order());
}

#[tokio::test]
async fn a_finished_download_that_isnt_in_slskds_folder() {
    if !have_ffmpeg() {
        return;
    }
    // slskd has downloaded forty songs, to a folder Conductor doesn't look in; and one it had to name otherwise
    let slskd = Arc::new(Soulseek::default());
    let done = |id: &str, title: &str, size: u64| json!({ "id": id, "filename": format!(r"Beta\Second\{title}.flac"), "state": "Completed, Succeeded", "percentComplete": 100.0, "size": size });
    let base = slskd.start().await;
    let s = Server::start(|c, tools| {
        c.slskd_url = Some(base.clone());
        c.slskd_api_key = Some("k".into());
        c.slskd_downloads = Some(tools.join("mapped"));
        tone(&tools.join("complete/Second/Lost.flac"), &[("title", "Lost"), ("artist", "Beta")]);
        tone(&tools.join("mapped/Second/Twice_638712345678901234.flac"), &[("title", "Twice"), ("artist", "Beta")]);
        std::fs::write(tools.join("mapped/Second/Twice.flac"), "an old one").unwrap();
    })
    .await;
    let size = s.tools.join("mapped/Second/Twice_638712345678901234.flac").metadata().unwrap().len();
    {
        let mut t = slskd.transfers.lock().unwrap();
        t.push(done("t0", "Twice", size));
        t.extend((1..=40).map(|n| done(&format!("t{n}"), if n == 1 { "Lost".to_string() } else { format!("Lost{n}") }.as_str(), 0)));
    }
    let queued = async |key: String, title: String| {
        sqlx::query(
            "INSERT INTO request (key, title, artists_json, duration_ms, asked_at, status, slsk_user, slsk_file, since)
             VALUES (?, ?, '[\"Beta\"]', 2000, 5, 'queued', 'peer', ?, ?)",
        )
        .bind(key)
        .bind(&title)
        .bind(format!(r"Beta\Second\{title}.flac"))
        .bind(db::now())
        .execute(&s.st.db)
        .await
        .unwrap();
    };
    for n in 1..=40 {
        queued(format!("dz-t-{n}"), if n == 1 { "Lost".into() } else { format!("Lost{n}") }).await;
    }
    queued("dz-t-100".into(), "Twice".into()).await;
    s.st.acquire_wake.notify_one();
    // the one slskd renamed arrives; the others don't hold up the songs asked for after them, and say what's wrong
    s.arrived("dz-t-100").await;
    s.ask("dz-t-99", "Song99x", "Beta", "", None).await;
    s.until("dz-t-1", "status", "notfound").await;
    for _ in 0..100 {
        if slskd.order().contains(&"Song99x".to_string()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(slskd.order().contains(&"Song99x".to_string()), "Soulseek is still searched");
    let r = s.listed("dz-t-1").await;
    assert!(r["note"].as_str().unwrap().contains("slskd_downloads"), "{r}");
    // (each is given up when its own time is over, in whole seconds: those asked for a second later, a round later)
    let mut status = sources::status(&s.st).await;
    for _ in 0..100 {
        if status[0]["problem"].as_str().is_some_and(|p| p.contains("40 songs")) {
            break;
        }
        s.st.acquire_wake.notify_one();
        tokio::time::sleep(Duration::from_millis(100)).await;
        status = sources::status(&s.st).await;
    }
    assert_eq!(status[0]["ready"], false, "{status}");
    assert!(status[0]["problem"].as_str().unwrap().contains("40 songs slskd has downloaded can't be found"), "{status}");

    // once its files are where Conductor looks, they're filed as they would have been
    std::fs::rename(s.tools.join("complete/Second/Lost.flac"), s.tools.join("mapped/Second/Lost.flac")).unwrap();
    s.st.acquire_wake.notify_one();
    s.arrived("dz-t-1").await;
    assert!(s.music.join("Songs/Beta/Beta - Lost.flac").is_file());
}

/// With no folder to take downloads from, Soulseek stops at forty: more would only fill slskd's disk.
#[tokio::test]
async fn without_slskds_folder_downloads_stop_at_forty() {
    let slskd = Arc::new(Soulseek::default());
    let base = slskd.start().await;
    let s = Server::start(|c, tools| {
        c.slskd_url = Some(base.clone());
        c.slskd_api_key = Some("k".into());
        c.slskd_downloads = Some(tools.join("not-there"));
    })
    .await;
    slskd.transfers.lock().unwrap().extend((1..=40).map(|n| {
        json!({ "id": format!("t{n}"), "filename": format!(r"Beta\Second\Lost{n}.flac"), "state": "Completed, Succeeded", "percentComplete": 100.0, "size": 9 })
    }));
    for n in 1..=40 {
        sqlx::query(
            "INSERT INTO request (key, title, artists_json, duration_ms, asked_at, status, slsk_user, slsk_file, since)
             VALUES (?, ?, '[\"Beta\"]', 2000, 5, 'queued', 'peer', ?, ?)",
        )
        .bind(format!("dz-t-{n}"))
        .bind(format!("Lost{n}"))
        .bind(format!(r"Beta\Second\Lost{n}.flac"))
        .bind(db::now())
        .execute(&s.st.db)
        .await
        .unwrap();
    }
    s.st.acquire_wake.notify_one();
    s.until("dz-t-40", "status", "notfound").await;
    s.ask("dz-t-99", "Song99x", "Beta", "", None).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!slskd.order().contains(&"Song99x".to_string()), "Soulseek waits for the folder");
    assert!(sources::status(&s.st).await[0]["problem"].as_str().unwrap().contains("that isn't a folder here"));
}
