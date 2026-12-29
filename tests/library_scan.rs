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

/// A song that's a link to another drive, which gives an error when it's asked what's there.
#[cfg(unix)]
#[tokio::test]
async fn a_song_that_cant_be_looked_at_isnt_gone() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(|m| {
        tone(&m.join("1.flac"), &["title=One", "artist=Alpha"], &[]);
        tone(&m.with_file_name("drive").join("2.flac"), &["title=Two", "artist=Alpha"], &[]);
        std::os::unix::fs::symlink(m.with_file_name("drive").join("2.flac"), m.join("2.flac")).unwrap();
    })
    .await;
    assert_eq!(s.list().await.len(), 2);
    // (a file where its folder was: what's behind the link can't be asked, though it isn't said to be gone)
    let drive = s.music.with_file_name("drive");
    std::fs::rename(&drive, s.music.with_file_name("away")).unwrap();
    std::fs::write(&drive, "").unwrap();
    let rep = s.scan(false).await;
    assert_eq!((rep.missing, s.list().await.len()), (0, 2), "{rep:?}");
    // one that isn't there any more is gone
    std::fs::remove_file(&drive).unwrap();
    assert_eq!(s.scan(false).await.missing, 1);
}

#[tokio::test]
async fn a_song_is_read_as_what_it_is_whatever_its_ending_says() {
    if !have_ffmpeg() {
        return;
    }
    let tags = ["title=Tïtle", "artist=Artist", "album=Album", "track=3", "genre=Rock"];
    let kinds: &[(&str, &[&str])] = &[
        ("a.oga", &["-c:a", "libvorbis", "-f", "ogg"]),
        ("b.ogg", &["-c:a", "libopus", "-f", "ogg"]),
        ("c.alac", &["-c:a", "alac", "-f", "ipod"]),
        ("d.mp3", &["-c:a", "aac", "-f", "ipod"]),
        ("e.mp3", &["-c:a", "flac", "-f", "flac"]),
        ("f.flac", &["-c:a", "libmp3lame", "-f", "mp3"]),
        ("g.m4a", &["-c:a", "libmp3lame", "-f", "mp3"]),
        ("h.wma", &["-c:a", "wmav2"]),
        ("i.flac", &[]),
    ];
    let s = Server::start(|m| {
        for (name, how) in kinds {
            tone(&m.join(name), &tags, how);
        }
        // a DSF: made here (ffmpeg only reads them), with the ID3 tag of an MP3
        let mp3 = std::fs::read(m.join("f.flac")).unwrap();
        let tag = &mp3[..10 + mp3[6..10].iter().fold(0, |n, b| n << 7 | *b as usize)];
        let sound = vec![0x69u8; 2 * 2822400 / 8 * 2];
        let mut b = [b"DSD ".as_slice(), &28u64.to_le_bytes(), &0u64.to_le_bytes(), &((28 + 52 + 12 + sound.len()) as u64).to_le_bytes()].concat();
        b.extend([b"fmt ".as_slice(), &52u64.to_le_bytes()].concat());
        b.extend([1u32, 0, 2, 2, 2822400, 1].iter().flat_map(|n| n.to_le_bytes()));
        b.extend([5644800u64.to_le_bytes().as_slice(), &4096u32.to_le_bytes(), &[0; 4]].concat());
        b.extend([b"data".as_slice(), &(12 + sound.len() as u64).to_le_bytes(), &sound, tag].concat());
        std::fs::write(m.join("j.dsf"), b).unwrap();
        std::fs::write(m.join("k.mp3"), "not a song").unwrap();
    })
    .await;
    // (WMA counts 1.999 s, or 2 with another build of ffmpeg)
    let wma = s.songs().await.iter().find(|x| x["path"] == "h.wma").unwrap()["duration"].as_i64().unwrap();
    assert!((1..=2).contains(&wma), "{wma}");
    let mut want: Vec<String> = kinds.iter().map(|k| format!("{}: Tïtle / Artist / Album, {}", k.0, if k.0 == "h.wma" { wma } else { 2 })).collect();
    want.push("j.dsf: Tïtle / Artist / Album, 2".into());
    want.push("k.mp3: k / [Unknown Artist] / [Unknown Album], 0".into());
    assert_eq!(s.list().await, want);
    for x in s.songs().await.iter().filter(|x| x["path"] != "k.mp3") {
        let (rate, channels) = if x["path"] == "j.dsf" { (2822400, 2) } else if x["path"] == "b.ogg" { (48000, 1) } else { (44100, 1) };
        assert_eq!((x["samplingRate"].as_i64(), x["channelCount"].as_i64(), x["track"].as_i64()), (Some(rate), Some(channels), Some(3)), "{x}");
        assert!(x["bitRate"].as_i64().unwrap() > 0 && x["genre"] == "Rock", "{x}");
    }

    // one listed without a name or length by an earlier version is read again at the next scan
    sqlx::query("UPDATE track SET artist_name = '', duration_ms = 0, reread = 1 WHERE rel_path = 'h.wma'").execute(&s.st.db).await.unwrap();
    let rep = s.scan(false).await;
    assert_eq!((rep.updated, rep.unchanged), (1, 10), "{rep:?}");
    assert_eq!(s.list().await, want);

    // its details can be changed too: in the file where that can be, and its sound is what it was
    let sound = |name: &str| Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(s.music.join(name)).args(["-f", "md5", "-"]).output().unwrap().stdout;
    for (name, _) in kinds {
        let id: String = sqlx::query_scalar("SELECT id FROM track WHERE rel_path = ?").bind(name).fetch_one(&s.st.db).await.unwrap();
        let heard = sound(name);
        let t = s.ok("setSongTags", &[("id", &id), ("title", "Another")]).await["songTags"].clone();
        assert_eq!(t["inFile"], *name != "h.wma", "{name}: {t}");
        assert_eq!((sound(name), t["tags"]["title"].as_str(), t["duration"].as_i64().unwrap() > 0), (heard, Some("Another"), true), "{name}");
        assert_eq!(library::read_meta(&s.music.join(name)).title, if *name == "h.wma" { "Tïtle" } else { "Another" }, "{name}");
    }
}

#[tokio::test]
async fn a_scan_asked_for_while_one_runs_comes_after_it() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(|m| tone(&m.join("1.flac"), &["title=One", "artist=Alpha"], &[])).await;
    // scans are held off, as while a song's details are written; a song is copied in, and "Scan now" pressed twice
    let hold = library::hold_scans(&s.st.scan).await.unwrap();
    std::fs::copy(s.music.join("1.flac"), s.music.join("2.flac")).unwrap();
    for _ in 0..2 {
        assert_eq!(s.ok("startScan", &[]).await["scanStatus"]["scanning"], true);
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(s.songs().await.len(), 1);
    drop(hold);
    for _ in 0..100 {
        if s.songs().await.len() == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(s.songs().await.len(), 2, "the scan that was asked for ran");
}

#[tokio::test]
async fn most_of_the_songs_deleted_go_once_an_admin_says_so() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(|m| {
        tone(&m.join("x/0.flac"), &["title=Same", "artist=Alpha", "album=First"], &[]);
        for i in 1..30 {
            std::fs::copy(m.join("x/0.flac"), m.join(format!("x/{i}.flac"))).unwrap();
        }
    })
    .await;
    let http = reqwest::Client::builder().cookie_store(true).build().unwrap();
    let post = |path: String, body: Value| {
        let r = http.post(format!("{}/admin/api/{path}", s.base)).header("X-Conductor", "1").json(&body);
        async move { r.send().await.unwrap().status().as_u16() }
    };
    let seem_gone = || async {
        let st: Value = http.get(format!("{}/admin/api/status", s.base)).send().await.unwrap().json().await.unwrap();
        st["libraries"][0]["seemGone"].clone()
    };
    let lib = s.st.libs[0].0;
    let gone = |i: usize| std::fs::rename(s.music.join(format!("x/{i}.flac")), s.music.with_file_name(format!("{i}.flac"))).unwrap();
    assert_eq!(post("login".into(), serde_json::json!({ "username": USER, "password": PASS })).await, 200);
    assert_eq!((seem_gone().await, post(format!("libraries/{lib}/gone"), serde_json::json!({ "songs": 0 })).await), (Value::Null, 409));

    // sixteen of thirty: left alone, scan after scan, and Podium says so
    (0..16).for_each(gone);
    for full in [false, true] {
        let rep = s.scan(full).await;
        assert_eq!((rep.missing, rep.skipped_missing_guard), (0, true), "{rep:?}");
    }
    assert_eq!(seem_gone().await, serde_json::json!({ "songs": 16, "of": 30 }));

    // it's said of those sixteen: when more are gone by the time of the scan (the drive drops), none goes
    assert_eq!(post(format!("libraries/{lib}/gone"), serde_json::json!({ "songs": 30 })).await, 409, "another number than the one shown");
    assert!(s.st.scan.say_gone(lib, 16));
    (16..18).for_each(gone);
    let rep = s.scan(false).await;
    assert_eq!((rep.missing, rep.skipped_missing_guard), (0, true), "{rep:?}");
    assert_eq!(seem_gone().await["songs"], 18);
    // (nor is it remembered for later)
    assert!(s.scan(false).await.skipped_missing_guard);

    assert_eq!(post(format!("libraries/{lib}/gone"), serde_json::json!({ "songs": 18 })).await, 200);
    for _ in 0..100 {
        if s.songs().await.len() == 12 && seem_gone().await.is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!((s.songs().await.len(), seem_gone().await), (12, Value::Null));
}

#[tokio::test]
async fn deleted_songs_and_old_versions_stay_out_of_the_library() {
    if !have_ffmpeg() {
        return;
    }
    let one = ["title=One", "artist=Alpha", "album=First"];
    let s = Server::start(|m| {
        tone(&m.join("a/1.flac"), &one, &[]);
        tone(&m.join("a/2.flac"), &["title=Two", "artist=Alpha", "album=First"], &[]);
        tone(&m.join(".mine/3.flac"), &["title=Three", "artist=Alpha", "album=First"], &[]);
    })
    .await;
    let files = || async { s.songs().await.iter().map(|x| x["path"].as_str().unwrap().to_string()).collect::<std::collections::BTreeSet<_>>() };
    let id: String = sqlx::query_scalar("SELECT id FROM track WHERE rel_path = 'a/1.flac'").fetch_one(&s.st.db).await.unwrap();
    s.ok("star", &[("id", &id)]).await;

    // one deleted in a file manager, an old version of another kept by Syncthing
    for d in [".Trash-1000/files", ".stversions/a", "NAS/#recycle"] {
        std::fs::create_dir_all(s.music.join(d)).unwrap();
    }
    std::fs::rename(s.music.join("a/1.flac"), s.music.join(".Trash-1000/files/1.flac")).unwrap();
    std::fs::copy(s.music.join("a/2.flac"), s.music.join(".stversions/a/2~20261227-101010.flac")).unwrap();
    std::fs::copy(s.music.join("a/2.flac"), s.music.join("NAS/#recycle/2.flac")).unwrap();
    let mut rep = s.scan(false).await;
    rep.trash_folders.sort();
    assert_eq!((rep.added, rep.moved, rep.missing), (0, 0, 1), "{rep:?}");
    assert_eq!(rep.trash_folders, [".Trash-1000", ".stversions", "NAS/#recycle"]);
    assert_eq!(files().await, [".mine/3.flac", "a/2.flac"].map(String::from).into());

    // taken out of the trash, it's the song it was
    std::fs::rename(s.music.join(".Trash-1000/files/1.flac"), s.music.join("a/1.flac")).unwrap();
    s.scan(false).await;
    assert!(s.ok("getSong", &[("id", &id)]).await["song"]["starred"].is_string());
    assert_eq!(files().await.len(), 3);
}

#[tokio::test]
async fn every_artist_of_a_song_is_shown_and_found() {
    use lofty::{config::WriteOptions, file::TaggedFileExt as _, prelude::*, tag::ItemValue, tag::TagItem};
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start(|m| {
        tone(&m.join("alone.flac"), &["title=Alone", "artist=Annabel", "album=D"], &[]);
        for f in ["duet.flac", "duet.mp3"] {
            tone(&m.join(f), &["title=Duet", "artist=Annabel", "album=D"], &[]);
            let mut tf = lofty::read_from_path(m.join(f)).unwrap();
            let t = tf.primary_tag_mut().unwrap();
            t.push(TagItem::new(ItemKey::TrackArtist, ItemValue::Text("Robertson".into())));
            t.save_to_path(m.join(f), WriteOptions::default()).unwrap();
        }
    })
    .await;
    let found = |q: &'static str| async {
        let r = s.ok("search3", &[("query", q)]).await["searchResult3"]["song"].clone();
        let mut l: Vec<String> = r.as_array().into_iter().flatten().map(|x| x["path"].as_str().unwrap().to_string()).collect();
        l.sort();
        l
    };
    assert_eq!(found("robertson").await, ["duet.flac", "duet.mp3"]);
    let duet = s.songs().await.into_iter().find(|x| x["path"] == "duet.flac").unwrap();
    let alone = s.songs().await.into_iter().find(|x| x["path"] == "alone.flac").unwrap();
    assert_eq!((duet["artist"].as_str(), duet["displayArtist"].as_str()), (Some("Annabel • Robertson"), Some("Annabel • Robertson")));
    let names: Vec<_> = duet["artists"].as_array().unwrap().iter().map(|a| a["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Annabel", "Robertson"]);
    let id = duet["artists"][1]["id"].as_str().unwrap();
    assert_eq!(s.ok("getArtist", &[("id", id)]).await["artist"]["name"], "Robertson");
    assert_eq!(alone["artists"], serde_json::json!([{ "id": alone["artistId"], "name": "Annabel" }]));
    // it's still a song of the first one, on the one album it was on
    assert_eq!((&duet["artistId"], &duet["albumId"]), (&alone["artistId"], &alone["albumId"]));

    // one scanned by an earlier version is read again by an ordinary scan, and found then
    sqlx::query("UPDATE track SET artists = NULL, reread = 2").execute(&s.st.db).await.unwrap();
    let id = duet["id"].as_str().unwrap();
    assert_eq!(s.ok("getSong", &[("id", id)]).await["song"]["artist"], "Annabel");
    let rep = s.scan(false).await;
    assert_eq!((rep.updated, rep.added), (3, 0), "{rep:?}");
    assert_eq!(s.ok("getSong", &[("id", id)]).await["song"]["artist"], "Annabel • Robertson");
    assert_eq!(s.scan(false).await.updated, 0);
}
