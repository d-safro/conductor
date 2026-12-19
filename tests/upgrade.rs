//! Upgrades: databases made by older releases (tests/fixtures/upgrade/<tag>, made with tools/upgrade_fixture.py) are
//! opened by this version the way it starts (an old maestro.db renamed, the migrations run) and must answer as the
//! old release did: the same songs and ids, playlists in order (the smart one too), stars, ratings, plays, the play
//! queue, radio stations, bookmarks and both users' passwords. The music drive isn't there (its folders were
//! temporary), which an upgrade must also survive: nothing is marked missing. And what came later leaves them as
//! they were: with personal libraries (1.10), every account that was there still has the whole library.

use std::{path::Path, sync::Arc};

use conductor::{
    api::{self, AppState},
    auth::Secrets,
    config::{Config, LibraryConfig},
    db,
};
use serde_json::Value;

const USER: &str = "tester";
const PASS: &str = "s3cret pass";

struct Old {
    base: String,
    http: reqwest::Client,
    expected: Value,
    st: Arc<AppState>,
    _dir: tempfile::TempDir,
}

impl Old {
    async fn open(fixture: &Path) -> Old {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        for e in std::fs::read_dir(fixture).unwrap() {
            let e = e.unwrap();
            std::fs::copy(e.path(), data.join(e.file_name())).unwrap();
        }
        let expected: Value = serde_json::from_str(&std::fs::read_to_string(data.join("expected.json")).unwrap()).unwrap();
        let cfg = Config { data_dir: data.clone(), catalog: false, lyrics_online: false, covers_fetch: false, concerts: false, info_online: false, ..Config::default() };
        // as at start: an old maestro.db gets the new name, then the migrations run
        conductor::config::move_old_names(&cfg);
        let pool = db::open(&data.join("conductor.db")).await.unwrap();
        let secrets = Secrets::load_or_create(&data.join("secret.key")).unwrap();
        // the libraries as the old release had them (their folders are gone: the drive isn't connected)
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT name, root_path FROM library").fetch_all(&pool).await.unwrap();
        let libs: Vec<LibraryConfig> =
            rows.into_iter().map(|(name, root)| LibraryConfig { name, path: root.into(), sentinel: None, scan_threads: None }).collect();
        let cfg = Config { libraries: libs.clone(), ..cfg };
        let libs = conductor::library::ensure_libraries(&pool, &libs).await.unwrap();
        let st = Arc::new(AppState::new(pool, secrets, cfg, libs));
        let rep = conductor::library::scan(&st.db, &st.libs, &st.scan, false).await.unwrap();
        assert_eq!(rep.missing, 0, "a drive that isn't there marks nothing missing");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = api::router(st.clone());
        tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
        Old { base, http: reqwest::Client::new(), expected, st, _dir: dir }
    }

    async fn call_as(&self, user: &str, pass: &str, method: &str, params: &[(&str, &str)]) -> Value {
        let mut q = form_urlencoded::Serializer::new(String::new());
        let tok = format!("{:x}", md5::compute(format!("{pass}salt1")));
        q.extend_pairs([("u", user), ("t", tok.as_str()), ("s", "salt1"), ("v", "1.16.1"), ("c", "upgrade"), ("f", "json")]);
        q.extend_pairs(params.iter().copied());
        let r: Value = self.http.get(format!("{}/rest/{method}?{}", self.base, q.finish())).send().await.unwrap().json().await.unwrap();
        r["subsonic-response"].clone()
    }

    async fn ok(&self, method: &str, params: &[(&str, &str)]) -> Value {
        let r = self.call_as(USER, PASS, method, params).await;
        assert_eq!(r["status"], "ok", "{method}: {r}");
        r
    }
}

fn ids(v: &Value) -> Vec<String> {
    v.as_array().cloned().unwrap_or_default().iter().map(|x| x["id"].as_str().unwrap_or("").to_string()).collect()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().cloned().unwrap_or_default().iter().map(|x| x.as_str().unwrap_or("").to_string()).collect()
}

async fn check(fixture: &Path) {
    let o = Old::open(fixture).await;
    let e = &o.expected;
    let from = e["made_by"].as_str().unwrap();

    // the same songs, with the same ids
    let mut songs: Vec<(String, String)> = o.ok("search3", &[("query", ""), ("songCount", "50")]).await["searchResult3"]["song"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["title"].as_str().unwrap().to_string(), s["id"].as_str().unwrap().to_string()))
        .collect();
    songs.sort();
    let mut want: Vec<(String, String)> = e["songs"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect();
    want.sort();
    assert_eq!(songs, want, "{from}: songs and ids");

    // playlists, in order; the smart one still fills itself
    let pls = o.ok("getPlaylists", &[]).await["playlists"]["playlist"].clone();
    for (name, p) in e["playlists"].as_object().unwrap() {
        let id = pls.as_array().unwrap().iter().find(|x| x["name"] == name.as_str()).unwrap_or_else(|| panic!("{from}: playlist {name}"))["id"]
            .as_str()
            .unwrap()
            .to_string();
        let got = o.ok("getPlaylist", &[("id", &id)]).await;
        assert_eq!(ids(&got["playlist"]["entry"]), strings(&p["songs"]), "{from}: playlist {name}'s songs");
    }

    let st = o.ok("getStarred2", &[]).await;
    assert_eq!(ids(&st["starred2"]["song"]), strings(&e["starred_songs"]), "{from}: starred songs");
    assert_eq!(ids(&st["starred2"]["album"]), strings(&e["starred_albums"]), "{from}: starred albums");
    let two = e["songs"]["Two"].as_str().unwrap();
    let one = e["songs"]["One"].as_str().unwrap();
    assert_eq!(o.ok("getSong", &[("id", two)]).await["song"]["userRating"], e["rating_two"], "{from}: rating");
    assert_eq!(o.ok("getSong", &[("id", one)]).await["song"]["playCount"], e["plays_one"], "{from}: plays");

    let q = o.ok("getPlayQueue", &[]).await;
    assert_eq!(q["playQueue"]["current"], e["queue"]["current"], "{from}: queue's current song");
    assert_eq!(q["playQueue"]["position"], e["queue"]["position"], "{from}: queue's position");
    assert_eq!(ids(&q["playQueue"]["entry"]), strings(&e["queue_songs"]), "{from}: queue's songs");
    // and the newer index-based view of it works on the old queue
    assert_eq!(o.ok("getPlayQueueByIndex", &[]).await["playQueueByIndex"]["currentIndex"], 1, "{from}: queue by index");

    let radio: Vec<String> = o.ok("getInternetRadioStations", &[]).await["internetRadioStations"]["internetRadioStation"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(radio, strings(&e["radio"]), "{from}: radio stations");
    let bm = o.ok("getBookmarks", &[]).await;
    let bm: Vec<Value> =
        bm["bookmarks"]["bookmark"].as_array().unwrap().iter().map(|b| serde_json::json!([b["entry"]["id"], b["position"]])).collect();
    assert_eq!(Value::Array(bm), e["bookmarks"], "{from}: bookmarks");

    // both users still sign in with their passwords (the old key decrypts them)
    assert_eq!(o.call_as("second", "second pass", "ping", &[]).await["status"], "ok", "{from}: the second user");
    assert_eq!(o.call_as(USER, "wrong", "ping", &[]).await["error"]["code"], 40);

    // what's new works on the old data: a backup of it, users over the API
    let out = o._dir.path().join("b.zip");
    conductor::backup::make(&o.st.cfg, &o.st.db, &out).await.unwrap();
    let users = o.ok("getUsers", &[]).await["users"]["user"].as_array().unwrap().clone();
    assert_eq!(users.len(), 2, "{from}: users");
    // no one had chosen a name or a picture before 1.15 (encore.account): none, and the drawn picture
    for u in &users {
        assert_eq!((u["displayName"].as_str(), u["avatar"].as_str()), (Some(""), Some("")), "{from}: {u}");
    }

    personal_libraries(&o, &want).await;
}

/// Personal libraries (1.10) change nothing for the accounts that were there: each still shares the server's
/// library, with every song, album, heart and playlist it had, whatever anyone with their own library does.
async fn personal_libraries(o: &Old, want: &[(String, String)]) {
    let e = &o.expected;
    let from = e["made_by"].as_str().unwrap();
    let everything = async |user: &str, pass: &str, when: &str| {
        let lib = o.call_as(user, pass, "getLibrary", &[]).await["library"].clone();
        assert_eq!(lib["own"], false, "{from}, {user} {when}: shares the library");
        assert_eq!(lib["songCount"], want.len(), "{from}, {user} {when}: {lib}");
        assert_eq!(lib["serverSongCount"], want.len(), "{from}, {user} {when}: {lib}");
        let r = o.call_as(user, pass, "search3", &[("query", ""), ("songCount", "50"), ("albumCount", "50"), ("artistCount", "50")]).await;
        let found = r["searchResult3"]["song"].as_array().unwrap();
        let mut songs: Vec<(String, String)> =
            found.iter().map(|s| (s["title"].as_str().unwrap().to_string(), s["id"].as_str().unwrap().to_string())).collect();
        songs.sort();
        assert_eq!(songs, want, "{from}, {user} {when}: songs and ids");
        for kind in ["song", "album", "artist"] {
            let list = r["searchResult3"][kind].as_array().unwrap();
            assert!(!list.is_empty() && list.iter().all(|x| x.get("inLibrary").is_none()), "{from}, {user} {when}: every {kind} is in the library: {list:?}");
        }
        let albums = o.call_as(user, pass, "getAlbumList2", &[("type", "alphabeticalByName"), ("size", "50")]).await["albumList2"]["album"].clone();
        let in_albums: i64 = albums.as_array().unwrap().iter().map(|a| a["songCount"].as_i64().unwrap()).sum();
        assert_eq!(in_albums as usize, want.len(), "{from}, {user} {when}: albums hold every song: {albums}");
        for a in albums.as_array().unwrap() {
            let al = o.call_as(user, pass, "getAlbum", &[("id", a["id"].as_str().unwrap())]).await;
            assert_eq!(al["album"]["song"].as_array().unwrap().len() as i64, a["songCount"].as_i64().unwrap(), "{from}, {user} {when}: {al}");
        }
    };
    let hearts_and_playlists = async |when: &str| {
        let st = o.ok("getStarred2", &[]).await;
        assert_eq!(ids(&st["starred2"]["song"]), strings(&e["starred_songs"]), "{from} {when}: starred songs");
        assert_eq!(ids(&st["starred2"]["album"]), strings(&e["starred_albums"]), "{from} {when}: starred albums");
        let pls = o.ok("getPlaylists", &[]).await["playlists"]["playlist"].clone();
        for (name, p) in e["playlists"].as_object().unwrap() {
            let id = pls.as_array().unwrap().iter().find(|x| x["name"] == name.as_str()).unwrap()["id"].as_str().unwrap().to_string();
            let got = o.ok("getPlaylist", &[("id", &id)]).await;
            assert_eq!(ids(&got["playlist"]["entry"]), strings(&p["songs"]), "{from} {when}: playlist {name}'s songs");
        }
    };
    for u in o.ok("getUsers", &[]).await["users"]["user"].as_array().unwrap() {
        assert_eq!(u["ownLibrary"], false, "{from}: {u}");
    }
    everything(USER, PASS, "after the upgrade").await;
    everything("second", "second pass", "after the upgrade").await;

    // someone new, with their own library: empty to begin with; what they add is theirs alone
    o.ok("createUser", &[("username", "newcomer"), ("password", "newcomer pass"), ("ownLibrary", "true")]).await;
    let new = async |m: &str, p: &[(&str, &str)]| {
        let r = o.call_as("newcomer", "newcomer pass", m, p).await;
        assert_eq!(r["status"], "ok", "{from}, {m} as the newcomer: {r}");
        r
    };
    assert_eq!(new("getLibrary", &[]).await["library"]["songCount"], 0, "{from}");
    let three = e["songs"]["Three"].as_str().unwrap();
    new("star", &[("id", three)]).await;
    new("createPlaylist", &[("name", "Theirs"), ("songId", e["songs"]["Two"].as_str().unwrap())]).await;
    assert_eq!(new("getLibrary", &[]).await["library"]["songCount"], 2, "{from}");
    new("removeFromLibrary", &[("id", three)]).await;
    everything(USER, PASS, "with a newcomer").await;
    everything("second", "second pass", "with a newcomer").await;
    hearts_and_playlists("with a newcomer").await;

    // and the admin's own account given its own library keeps all of it, and gets the shared one back as it was
    let r = o.ok("setLibrary", &[("own", "true")]).await;
    assert_eq!((r["library"]["own"].as_bool(), r["library"]["songCount"].as_u64()), (Some(true), Some(want.len() as u64)), "{from}: {r}");
    hearts_and_playlists("with its own library").await;
    o.ok("setLibrary", &[("own", "false")]).await;
    everything(USER, PASS, "sharing again").await;
    hearts_and_playlists("sharing again").await;
}

#[tokio::test]
async fn every_older_release_upgrades() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/upgrade");
    let mut n = 0;
    for e in std::fs::read_dir(&root).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            check(&p).await;
            n += 1;
        }
    }
    assert!(n >= 2, "fixtures in {}", root.display());
    assert!(root.join("v1.9.0").is_dir(), "the last release before personal libraries is one of them");
}

#[tokio::test]
async fn a_database_from_a_windows_build_opens() {
    use sha2::{Digest, Sha384};
    // the 0.2.1 database, as a build from a Windows checkout (migrations with CRLF) would have fingerprinted it
    let dir = tempfile::tempdir().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/upgrade/v0.2.1");
    let db_path = dir.path().join("conductor.db");
    std::fs::copy(fixture.join("conductor.db"), &db_path).unwrap();
    {
        let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(&db_path);
        let raw = sqlx::SqlitePool::connect_with(opts).await.unwrap();
        let mut changed = 0;
        for e in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations")).unwrap() {
            let p = e.unwrap().path();
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            let Some(version) = name.split('_').next().and_then(|v| v.parse::<i64>().ok()) else { continue };
            let sql = std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n").replace('\n', "\r\n");
            let r = sqlx::query("UPDATE _sqlx_migrations SET checksum = ? WHERE version = ?")
                .bind(Sha384::digest(sql.as_bytes()).to_vec())
                .bind(version)
                .execute(&raw)
                .await
                .unwrap();
            changed += r.rows_affected();
        }
        assert!(changed >= 18, "{changed}");
        raw.close().await;
    }
    // it opens (no "migration was modified"), and its fingerprints are this build's now
    let pool = db::open(&db_path).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM track").fetch_one(&pool).await.unwrap();
    assert_eq!(n, 3);
    pool.close().await;
    db::open(&db_path).await.unwrap();
}
