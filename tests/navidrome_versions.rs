//! Moving from each version of Navidrome: databases with what that version has, as its own migrations make them
//! (columns and kinds of values read from databases real releases made).

use conductor::{
    auth::{self, Secrets},
    config::{Config, LibraryConfig},
    db::{self, Db},
    import_nd, library,
};

struct Here {
    cfg: Config,
    db: Db,
    secrets: Secrets,
    libs: Vec<(i64, LibraryConfig)>,
    dir: tempfile::TempDir,
}

/// A new server with an empty music folder: what's checked is what came over, not the scan.
async fn here() -> Here {
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config {
        data_dir: dir.path().join("data"),
        libraries: vec![LibraryConfig { name: "Music".into(), path: dir.path().join("music"), sentinel: None, scan_threads: None }],
        ..Config::default()
    };
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    std::fs::create_dir_all(dir.path().join("music")).unwrap();
    let pool = db::open(&cfg.data_dir.join("conductor.db")).await.unwrap();
    let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
    auth::create_user(&pool, &secrets, "owner", "owner pass", true).await.unwrap();
    let libs = library::ensure_libraries(&pool, &cfg.libraries).await.unwrap();
    Here { cfg, db: pool, secrets, libs, dir }
}

/// `minor`: 53 for 0.53, and so on. One song (hearted, played once), its album and artist, a playlist, a queue.
async fn navidrome(path: &std::path::Path, minor: u32) {
    let nd = sqlx::SqlitePool::connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(path).create_if_missing(true)).await.unwrap();
    let missing = if minor >= 55 { ", missing BOOL DEFAULT 0" } else { "" };
    let mut sql = vec![
        "CREATE TABLE user (id TEXT, user_name TEXT, is_admin BOOL, created_at datetime, password TEXT)".to_string(),
        "INSERT INTO user VALUES ('u1', 'owner', 1, '2024-01-01 00:00:00', '')".into(),
        format!("CREATE TABLE media_file (id TEXT, path TEXT, album_artist TEXT, album TEXT, album_id TEXT, created_at datetime{missing})"),
        format!("INSERT INTO media_file VALUES ('m1', '{}Alpha/First/01 One.flac', 'Alpha', 'First', 'al1', '2024-01-01 00:00:00+00:00'{})",
            if minor >= 55 { "" } else { "/nd/music/" }, if minor >= 55 { ", 0" } else { "" }),
        format!("CREATE TABLE album (id TEXT, name TEXT, album_artist TEXT, song_count INTEGER, created_at datetime{missing})"),
        "INSERT INTO album (id, name, album_artist, song_count) VALUES ('al1', 'First', 'Alpha', 1)".into(),
        format!("CREATE TABLE artist (id TEXT, name TEXT{missing})"),
        "INSERT INTO artist (id, name) VALUES ('ar1', 'Alpha')".into(),
        "CREATE TABLE annotation (user_id TEXT, item_id TEXT, item_type TEXT, play_count INTEGER, play_date datetime, rating INTEGER, starred BOOL, starred_at datetime)".into(),
        // (times in the zone the server had)
        "INSERT INTO annotation VALUES ('u1', 'm1', 'media_file', 7, '2024-03-01 12:00:00.918+02:00', 4, 1, '2024-03-01T10:01:00.5Z')".into(),
        "CREATE TABLE playlist (id TEXT, name TEXT, comment TEXT, public BOOL, owner_id TEXT, rules TEXT, created_at datetime, updated_at datetime)".into(),
        "INSERT INTO playlist VALUES ('p1', 'Road', '', 0, 'u1', NULL, '2024-01-01 00:00:00+00:00', '2024-01-01 00:00:00+00:00')".into(),
        "CREATE TABLE playlist_tracks (id INTEGER, playlist_id TEXT, media_file_id TEXT)".into(),
        "INSERT INTO playlist_tracks VALUES (1, 'p1', 'm1')".into(),
        "CREATE TABLE playqueue (user_id TEXT, current TEXT, changed_by TEXT, items TEXT, position real, updated_at datetime)".into(),
        "INSERT INTO playqueue VALUES ('u1', 'm1', 't', 'm1', 1500.0, '2024-01-01 00:00:00+00:00')".into(),
        "CREATE TABLE radio (id TEXT, name TEXT, stream_url TEXT, home_page_url TEXT)".into(),
    ];
    if minor >= 53 {
        sql.push("CREATE TABLE library (id INTEGER, name TEXT, path TEXT)".into());
        sql.push("INSERT INTO library VALUES (1, 'Music Library', '/nd/music')".into());
        sql.push("ALTER TABLE media_file ADD COLUMN library_id INTEGER DEFAULT 1".into());
    }
    if minor >= 59 {
        sql.push("CREATE TABLE scrobbles (media_file_id TEXT, user_id TEXT, submission_time INTEGER)".into());
        sql.push("INSERT INTO scrobbles VALUES ('m1', 'u1', 1709287200)".into());
    }
    if minor >= 61 {
        sql.push("ALTER TABLE playlist ADD COLUMN uploaded_image TEXT".into());
    }
    for s in sql {
        sqlx::query(sqlx::AssertSqlSafe(s)).execute(&nd).await.unwrap();
    }
    nd.close().await;
}

#[tokio::test]
async fn every_version_of_navidrome_comes_over() {
    for minor in [53, 58, 60, 61] {
        let h = here().await;
        let nd = h.dir.path().join("navidrome.db");
        navidrome(&nd, minor).await;
        let rep = import_nd::run(&h.cfg, &h.db, &h.secrets, &h.libs, &nd, None, None, false).await.unwrap_or_else(|e| panic!("0.{minor}: {e:#}"));
        assert_eq!((rep.annotations, rep.playlists, rep.play_queues, rep.plays), (1, 1, 1, usize::from(minor >= 59)), "0.{minor}");
        let marks: (i64, i64, i64, i64) = sqlx::query_as("SELECT play_count, last_played, rating, starred_at FROM annotation").fetch_one(&h.db).await.unwrap();
        assert_eq!(marks, (7, 1_709_287_200, 4, 1_709_287_260), "0.{minor}");
        let song: String = sqlx::query_scalar("SELECT key FROM id_override WHERE kind = 'track' AND id = 'm1'").fetch_one(&h.db).await.unwrap();
        assert_eq!(song, format!("{}:Alpha/First/01 One.flac", h.libs[0].0), "0.{minor}: the song is found by its place in the music folder");
        assert_eq!((rep.album_ids, rep.artist_ids), (1, 1), "0.{minor}");
        let queue: (String, i64) = sqlx::query_as("SELECT current, position_ms FROM play_queue").fetch_one(&h.db).await.unwrap();
        assert_eq!(queue, ("m1".to_string(), 1500), "0.{minor}");
    }
    // before 0.53 it doesn't say which music folder its songs are in: refused, saying what to do
    let h = here().await;
    let nd = h.dir.path().join("navidrome.db");
    navidrome(&nd, 52).await;
    let e = import_nd::run(&h.cfg, &h.db, &h.secrets, &h.libs, &nd, None, None, false).await.unwrap_err();
    assert!(e.to_string().contains("start a newer Navidrome"), "{e:#}");
}
