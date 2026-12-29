//! What a scan makes of the files: drives that give errors, kinds of files, folders for deleted songs.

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
use serde_json::Value;

const USER: &str = "tester";
const PASS: &str = "s3cret pass";

fn have_ffmpeg() -> bool {
    let there = Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success());
    if !there {
        eprintln!("ffmpeg not found; skipping");
    }
    there
}

fn tone(path: &Path, tags: &[&str], how: &[&str]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=330:duration=2"]);
    for t in tags {
        c.args(["-metadata", t]);
    }
    assert!(c.args(how).arg(path).status().unwrap().success(), "ffmpeg failed for {}", path.display());
}

struct Server {
    base: String,
    http: reqwest::Client,
    st: Arc<AppState>,
    music: PathBuf,
    _dir: tempfile::TempDir,
}

impl Server {
    async fn start(make: impl FnOnce(&Path)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        make(&music);
        let cfg = Config {
            data_dir: dir.path().join("data"),
            libraries: vec![LibraryConfig { name: "Music".into(), path: music.clone(), sentinel: None, scan_threads: None }],
            catalog: false,
            lyrics_online: false,
            covers_fetch: false,
            concerts: false,
            info_online: false,
            tags_online: false,
            ..Config::default()
        };
        std::fs::create_dir_all(&cfg.data_dir).unwrap();
        let pool = db::open(&cfg.data_dir.join("conductor.db")).await.unwrap();
        let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
        auth::create_user(&pool, &secrets, USER, PASS, true).await.unwrap();
        let libs = library::ensure_libraries(&pool, &cfg.libraries).await.unwrap();
        let st = Arc::new(AppState::new(pool, secrets, cfg, libs));
        library::scan(&st.db, &st.libs, &st.scan, false).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = api::router(st.clone());
        tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
        Server { base, http: reqwest::Client::new(), st, music, _dir: dir }
    }

    fn url(&self, method: &str, params: &[(&str, &str)]) -> String {
        let token = format!("{:x}", md5::compute(format!("{PASS}salt1")));
        let mut q = form_urlencoded::Serializer::new(String::new());
        q.extend_pairs([("u", USER), ("t", token.as_str()), ("s", "salt1"), ("v", "1.16.1"), ("c", "test"), ("f", "json")]);
        q.extend_pairs(params.iter().copied());
        format!("{}/rest/{method}.view?{}", self.base, q.finish())
    }

    async fn ok(&self, method: &str, params: &[(&str, &str)]) -> Value {
        let r: Value = self.http.get(self.url(method, params)).send().await.unwrap().json().await.unwrap();
        let r = r["subsonic-response"].clone();
        assert_eq!(r["status"], "ok", "{method}: {r}");
        r
    }

    async fn scan(&self, full: bool) -> library::ScanReport {
        library::scan(&self.st.db, &self.st.libs, &self.st.scan, full).await.unwrap()
    }

    async fn songs(&self) -> Vec<Value> {
        self.ok("search3", &[("query", ""), ("songCount", "500")]).await["searchResult3"]["song"].as_array().cloned().unwrap_or_default()
    }

    /// "file: title / artist / album, seconds" of every song, by file
    async fn list(&self) -> Vec<String> {
        let text = |x: &Value, k: &str| x[k].as_str().unwrap_or("").to_string();
        let mut l: Vec<String> = self
            .songs()
            .await
            .iter()
            .map(|x| format!("{}: {} / {} / {}, {}", text(x, "path"), text(x, "title"), text(x, "artist"), text(x, "album"), x["duration"]))
            .collect();
        l.sort();
        l
    }
}

/// A file that's there and gives an error when it's read, as one on a failing or just disconnected drive does.
#[cfg(target_os = "linux")]
fn breaks(path: &Path) {
    let _ = std::fs::remove_file(path);
    std::os::unix::fs::symlink("/proc/self/mem", path).unwrap();
    assert!(path.is_file() && std::fs::read(path).is_err());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn songs_that_cant_be_read_keep_their_details() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(|m| {
        tone(&m.join("a/1.flac"), &["title=One", "artist=Alpha", "album=First"], &[]);
        tone(&m.join("a/2.flac"), &["title=Two", "artist=Alpha", "album=First"], &[]);
    })
    .await;
    let was = s.list().await;
    assert_eq!(was, ["a/1.flac: One / Alpha / First, 2", "a/2.flac: Two / Alpha / First, 2"]);

    // the drive gives errors while the files are read: what's known of a song stays, a new one waits
    let good = std::fs::read(s.music.join("a/1.flac")).unwrap();
    breaks(&s.music.join("a/1.flac"));
    breaks(&s.music.join("a/3.flac"));
    let rep = s.scan(true).await;
    assert_eq!((rep.added, rep.updated, rep.missing, rep.unreadable), (0, 1, 0, 2), "{rep:?}");
    assert_eq!(s.list().await, was);

    // and once they can be read again, an ordinary scan does
    for f in ["a/1.flac", "a/3.flac"] {
        std::fs::remove_file(s.music.join(f)).unwrap();
        std::fs::write(s.music.join(f), &good).unwrap();
    }
    let rep = s.scan(false).await;
    assert_eq!((rep.added, rep.unreadable), (1, 0), "{rep:?}");
    assert_eq!(s.list().await.len(), 3);
}
