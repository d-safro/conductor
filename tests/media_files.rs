//! What's sent for a song: converted copies, covers, lyrics files, and downloads that go on where they broke off.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

use conductor::{
    api::{self, AppState},
    auth::{self, Secrets},
    config::{Config, LibraryConfig},
    db, library,
};

const USER: &str = "tester";
const PASS: &str = "s3cret pass";

fn have_ffmpeg() -> bool {
    let there = Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success());
    if !there {
        eprintln!("ffmpeg not found; skipping");
    }
    there
}

/// A few seconds of noise (which needs many bits), titled as its file is named.
fn noise(path: &Path, secs: u32, how: &[&str]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let title = format!("title={}", path.file_stem().unwrap().to_string_lossy());
    let made = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("anoisesrc=d={secs}:a=0.3:r=48000:s=7"), "-ac", "2"])
        .args(["-metadata", "artist=Tester", "-metadata", "album=Files", "-metadata", &title])
        .args(how)
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success(), "ffmpeg failed for {}", path.display());
}

struct Server {
    base: String,
    http: reqwest::Client,
    st: Arc<AppState>,
    music: PathBuf,
    _dir: tempfile::TempDir,
}

struct Got {
    status: u16,
    headers: reqwest::header::HeaderMap,
    /// (none: it broke off)
    body: Option<Vec<u8>>,
}

impl Got {
    fn header(&self, k: &str) -> &str {
        self.headers.get(k).and_then(|v| v.to_str().ok()).unwrap_or("")
    }
}

impl Server {
    async fn start(make: impl FnOnce(&Path), tune: impl FnOnce(&mut Config)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        make(&music);
        let mut cfg = Config {
            data_dir: dir.path().join("data"),
            libraries: vec![LibraryConfig { name: "Music".into(), path: music.clone(), sentinel: None, scan_threads: None }],
            catalog: false,
            lyrics_online: false,
            covers_fetch: false,
            concerts: false,
            info_online: false,
            ..Config::default()
        };
        tune(&mut cfg);
        std::fs::create_dir_all(&cfg.data_dir).unwrap();
        let pool = db::open(&cfg.data_dir.join("conductor.db")).await.unwrap();
        let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
        auth::create_user(&pool, &secrets, USER, PASS, true).await.unwrap();
        let libs = library::ensure_libraries(&pool, &cfg.libraries).await.unwrap();
        let st = Arc::new(AppState::new(pool, secrets, cfg, libs));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = api::router(st.clone());
        tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
        let s = Server { base, http: reqwest::Client::new(), st, music, _dir: dir };
        s.scan().await;
        s
    }

    async fn scan(&self) {
        library::scan(&self.st.db, &self.st.libs, &self.st.scan, false).await.unwrap();
    }

    async fn get(&self, method: &str, params: &[(&str, &str)], headers: &[(&str, &str)]) -> Got {
        let token = format!("{:x}", md5::compute(format!("{PASS}salt1")));
        let mut q = form_urlencoded::Serializer::new(String::new());
        q.extend_pairs([("u", USER), ("t", token.as_str()), ("s", "salt1"), ("v", "1.16.1"), ("c", "test"), ("f", "json")]);
        q.extend_pairs(params.iter().copied());
        let mut r = self.http.get(format!("{}/rest/{method}.view?{}", self.base, q.finish()));
        for (k, v) in headers {
            r = r.header(*k, *v);
        }
        let r = r.send().await.unwrap();
        Got { status: r.status().as_u16(), headers: r.headers().clone(), body: r.bytes().await.ok().map(|b| b.to_vec()) }
    }

    /// A song's id and its album's.
    async fn song(&self, title: &str) -> (String, String) {
        sqlx::query_as("SELECT id, album_id FROM track WHERE title = ?").bind(title).fetch_one(&self.st.db).await.unwrap()
    }
}

#[tokio::test]
async fn a_song_over_the_bitrate_stays_in_the_format_asked_for() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(|m| noise(&m.join("High.opus"), 5, &["-c:a", "libopus", "-b:a", "224k"]), |_| {}).await;
    let (id, _) = s.song("High").await;
    let opus = s.get("stream", &[("id", &id), ("format", "opus"), ("maxBitRate", "96")], &[]).await;
    assert_eq!((opus.header("x-transcoded"), opus.header("content-type")), ("opus@96k", "audio/ogg"));
    // under the limit it's the file itself; with no format asked for, mp3 as ever
    let own = s.get("stream", &[("id", &id), ("format", "opus"), ("maxBitRate", "320")], &[]).await;
    assert_eq!(own.header("x-transcoded"), "");
    let any = s.get("stream", &[("id", &id), ("maxBitRate", "96")], &[]).await;
    assert_eq!(any.header("x-transcoded"), "mp3@96k");
}

/// ffmpeg ends as if all were well when the drive gives an error part way through a song: the song's first part was kept
/// as all of it, and the song ended early at that quality from then on.
#[cfg(unix)]
#[tokio::test]
async fn a_conversion_cut_short_by_the_drive_isnt_kept() {
    use std::os::unix::fs::PermissionsExt;
    if !have_ffmpeg() {
        return;
    }
    // an ffmpeg that, while there's a file named "bad" beside it, does and says what ffmpeg does then
    let dir = tempfile::tempdir().unwrap();
    let (stub, bad) = (dir.path().join("ffmpeg"), dir.path().join("bad"));
    let script = r#"#!/bin/sh
[ -e "$(dirname "$0")/bad" ] || exec ffmpeg "$@"
for out; do :; done
printf 'the first part' > "$out"
sleep 1
echo '[in#0/flac @ 0x5581] Error during demuxing: Input/output error' >&2
exit 0
"#;
    std::fs::write(&stub, script).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let s = Server::start(|m| noise(&m.join("Song.flac"), 5, &[]), |c| c.ffmpeg = Some(stub)).await;
    let (id, _) = s.song("Song").await;
    let ask = [("id", id.as_str()), ("format", "opus"), ("maxBitRate", "96")];
    std::fs::write(&bad, "").unwrap();
    assert!(s.get("stream", &ask, &[]).await.body.is_none(), "the answer breaks off, not a song that ends early");
    // the drive is back
    std::fs::remove_file(&bad).unwrap();
    let whole = s.get("stream", &ask, &[]).await;
    assert_eq!(whole.header("x-transcode-cache"), "miss");
    assert!(whole.body.unwrap().starts_with(b"OggS"));
    // a file without its end (ffmpeg says the same of some) isn't refused for ever: what there is of it is its copy
    std::fs::write(&bad, "").unwrap();
    let ask = [("id", id.as_str()), ("format", "opus"), ("maxBitRate", "64")];
    assert!(s.get("stream", &ask, &[]).await.body.is_none());
    assert!(s.get("stream", &ask, &[]).await.body.is_some());
    assert_eq!(s.get("stream", &ask, &[]).await.header("x-transcode-cache"), "hit");
}
