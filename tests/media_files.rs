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
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("anoisesrc=d={secs}:a=0.3:r=48000:s=7")])
        .args(how)
        .args(["-ac", "2", "-metadata", "artist=Tester", "-metadata", "album=Files", "-metadata", &title])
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

fn picture(path: &Path, rgb: [u8; 3]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image::RgbImage::from_pixel(400, 400, image::Rgb(rgb)).save(path).unwrap();
}

/// What colour the cover in an answer is.
fn colour(g: &Got) -> &'static str {
    let Ok(i) = image::load_from_memory(g.body.as_deref().unwrap_or(b"")) else { return "no picture" };
    let [r, _, b] = i.to_rgb8().get_pixel(5, 5).0;
    if r > 200 && b < 60 {
        "red"
    } else if b > 200 && r < 60 {
        "blue"
    } else {
        "other"
    }
}

#[tokio::test]
async fn a_replaced_cover_is_shown_after_a_scan() {
    if !have_ffmpeg() {
        return;
    }
    let make = |m: &Path| {
        noise(&m.join("a/Song.flac"), 1, &[]);
        picture(&m.join("a/cover.jpg"), [255, 0, 0]);
    };
    let s = Server::start(make, |_| {}).await;
    let (song, album) = s.song("Song").await;
    let artist: String = sqlx::query_scalar("SELECT artist_id FROM album WHERE id = ?").bind(&album).fetch_one(&s.st.db).await.unwrap();
    let ids = [song.as_str(), &album, &artist];
    let colours = async |s: &Server| {
        let mut all = vec![];
        for id in ids {
            all.push(colour(&s.get("getCoverArt", &[("id", id), ("size", "200")], &[]).await));
        }
        all
    };
    assert_eq!(colours(&s).await, ["red"; 3]);
    std::fs::write(s.music.join("a/cover.jpg"), {
        picture(&s.music.join("a/new.png"), [0, 0, 255]);
        std::fs::read(s.music.join("a/new.png")).unwrap()
    })
    .unwrap();
    s.scan().await;
    assert_eq!(colours(&s).await, ["blue"; 3]);
    // it's kept: sent also while the drive isn't connected, as is one made before the last change
    picture(&s.music.join("a/folder.jpg"), [0, 0, 255]);
    s.scan().await;
    let away = s.music.with_extension("away");
    std::fs::rename(&s.music, &away).unwrap();
    assert_eq!(colours(&s).await, ["blue"; 3]);
    std::fs::rename(&away, &s.music).unwrap();
    // taken away: the song's own picture, here none (the stand-in)
    for n in ["cover.jpg", "folder.jpg"] {
        std::fs::remove_file(s.music.join("a").join(n)).unwrap();
    }
    s.scan().await;
    assert_eq!(colours(&s).await, ["other"; 3]);
}

/// With the data disk full, a cover's copy was kept as an empty file, and that was sent from then on.
#[tokio::test]
async fn an_empty_cover_in_the_cache_isnt_sent() {
    if !have_ffmpeg() {
        return;
    }
    let make = |m: &Path| {
        noise(&m.join("a/Song.flac"), 1, &[]);
        picture(&m.join("a/cover.jpg"), [255, 0, 0]);
    };
    let s = Server::start(make, |_| {}).await;
    let (song, _) = s.song("Song").await;
    let ask = [("id", song.as_str()), ("size", "200")];
    assert_eq!(colour(&s.get("getCoverArt", &ask, &[]).await), "red");
    let kept = s.st.cfg.cache_dir().join("covers").join(format!("{song}_200.jpg"));
    let time = std::fs::metadata(&kept).unwrap().modified().unwrap();
    std::fs::File::create(&kept).unwrap().set_modified(time).unwrap();
    assert_eq!(colour(&s.get("getCoverArt", &ask, &[]).await), "red");
    // whole again, and nothing half written beside it
    assert_eq!(image::load_from_memory(&std::fs::read(&kept).unwrap()).unwrap().width(), 200);
    assert_eq!(std::fs::read_dir(kept.parent().unwrap()).unwrap().count(), 1);
}

#[tokio::test]
async fn a_cover_file_that_isnt_a_picture_doesnt_hide_the_songs_own() {
    if !have_ffmpeg() {
        return;
    }
    let make = |m: &Path| {
        let blue = m.join("blue.png");
        picture(&blue, [0, 0, 255]);
        let inside = ["-i", blue.to_str().unwrap(), "-map", "0:a", "-map", "1:v", "-c:v", "copy", "-disposition:v", "attached_pic"];
        for (dir, bad) in [("empty", ""), ("page", "<html>not found</html>")] {
            noise(&m.join(format!("{dir}/{dir}.mp3")), 1, &inside);
            std::fs::write(m.join(dir).join("cover.jpg"), bad).unwrap();
        }
        noise(&m.join("none/none.mp3"), 1, &[]);
        std::fs::write(m.join("none/cover.jpg"), "").unwrap();
    };
    let s = Server::start(make, |_| {}).await;
    for title in ["empty", "page"] {
        let (song, _) = s.song(title).await;
        assert_eq!(colour(&s.get("getCoverArt", &[("id", &song), ("size", "200")], &[]).await), "blue", "{title}");
        assert_eq!(colour(&s.get("getCoverArt", &[("id", &song)], &[]).await), "blue", "{title}, as it is");
    }
    // no picture at all: the stand-in, not an error
    let (song, _) = s.song("none").await;
    assert_eq!(colour(&s.get("getCoverArt", &[("id", &song), ("size", "200")], &[]).await), "other");
}

/// Half a song downloaded, the song's file changed, and the download goes on: the old file's start was joined to the new
/// one's end.
#[tokio::test]
async fn a_download_that_goes_on_after_its_file_changed_starts_again() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(|m| noise(&m.join("Song.flac"), 2, &[]), |_| {}).await;
    let (id, _) = s.song("Song").await;
    let file = s.music.join("Song.flac");
    let aged = |days: u64| {
        let t = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86_400);
        std::fs::File::options().append(true).open(&file).unwrap().set_modified(t).unwrap();
    };
    aged(2);
    let ask = [("id", id.as_str())];
    let first = s.get("download", &ask, &[]).await;
    let had = first.header("last-modified").to_string();
    let rest = [("range", "bytes=1000-"), ("if-range", had.as_str())];
    let more = s.get("download", &ask, &rest).await;
    assert_eq!(more.status, 206);
    assert!(more.body.unwrap() == first.body.unwrap()[1000..]);
    noise(&file, 3, &[]);
    aged(1);
    let again = s.get("download", &ask, &rest).await;
    assert_eq!(again.status, 200);
    assert!(again.body.unwrap() == std::fs::read(&file).unwrap());
    // just a part (seeking) is still just a part
    assert_eq!(s.get("download", &ask, &[("range", "bytes=0-99")]).await.body.unwrap().len(), 100);

    // a converted copy: the same version however often it's sent, another one at another quality
    let at = |kbps: &'static str| [("id", id.as_str()), ("format", "mp3"), ("maxBitRate", kbps)];
    s.get("stream", &at("96"), &[]).await;
    let kept = s.get("stream", &at("96"), &[]).await;
    let tag = kept.header("etag").to_string();
    assert!(tag.len() > 2 && kept.header("last-modified").is_empty(), "{:?}", kept.headers);
    let rest = [("range", "bytes=1000-"), ("if-range", tag.as_str())];
    assert_eq!(s.get("stream", &at("96"), &rest).await.status, 206);
    s.get("stream", &at("128"), &[]).await;
    assert_eq!(s.get("stream", &at("128"), &rest).await.status, 200);
}

/// A download that broke off goes on with the rest of another conversion, so they have to be the same.
#[tokio::test]
async fn a_song_converts_to_the_same_bytes_each_time() {
    if !have_ffmpeg() {
        return;
    }
    // (nothing kept: each time it's converted)
    let s = Server::start(|m| noise(&m.join("Song.flac"), 3, &[]), |c| c.transcode_cache_mb = 0).await;
    let (id, _) = s.song("Song").await;
    for format in ["opus", "ogg", "mp3", "aac"] {
        let ask = [("id", id.as_str()), ("format", format), ("maxBitRate", "96")];
        let first = s.get("stream", &ask, &[]).await.body.unwrap();
        // (the first is over a moment after its last byte is sent)
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let again = s.get("stream", &ask, &[]).await.body.unwrap();
        // An MP3 begins with a frame that holds no sound, only how long the song is. ffmpeg fills it in at the very end, so
        // an app that's sent the start before that gets it still empty. What another conversion goes on with is after it.
        let from = if format == "mp3" { 1000 } else { 0 };
        assert!(first.len() > from && first.len() == again.len(), "{format}: {} and {} bytes", first.len(), again.len());
        let differ = (from..first.len()).find(|&i| first[i] != again[i]);
        assert_eq!(differ, None, "{format}: not the same, from this byte on");
    }
    assert_eq!(s.st.transcode_slots.started(), 8);
}
