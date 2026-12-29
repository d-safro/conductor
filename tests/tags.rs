//! `encore.tags`: a song's details fixed by hand, suggested fixes, undo, and the list of songs whose details look
//! wrong. A server in-process (as in tests/requests.rs), an admin and a user, a library of songs tagged well and
//! badly, and stand-ins for Deezer and MusicBrainz.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
};

use conductor::{
    api::{self, AppState},
    auth::{self, Secrets},
    config::{Config, LibraryConfig},
    db, library,
};
use serde_json::{Value, json};

const USER: &str = "tester";
const PASS: &str = "s3cret pass";
const OTHER: &str = "other";
const OTHER_PASS: &str = "other pass";

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success())
}

/// A two-second file with these tags (name=value), any format ffmpeg writes.
fn tone(path: &Path, tags: &[&str]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=330:duration=2"]);
    for t in tags {
        c.args(["-metadata", t]);
    }
    assert!(c.arg(path).status().unwrap().success(), "ffmpeg failed for {}", path.display());
}

/// Deezer and MusicBrainz, as Conductor asks them about "Hey Jude" by The Beatles.
async fn fake_catalogs() -> String {
    use axum::{extract::Request, response::IntoResponse};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = axum::Router::new().fallback(|req: Request| async move {
        let path = req.uri().path().to_string();
        let query: String = form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes())
            .find(|(k, _)| k == "q" || k == "query")
            .map(|(_, v)| v.to_lowercase())
            .unwrap_or_default();
        let jude = json!({ "id": 77, "title": "Hey Jude", "duration": 2, "track_position": 7, "disk_number": 1, "isrc": "GBAYE6800011",
            "release_date": "1988-03-07", "artist": { "id": 1, "name": "The Beatles" },
            "album": { "id": 9, "title": "Past Masters", "cover_medium": "https://covers.example/pm.jpg", "release_date": "1988-03-07" } });
        let v = match path.as_str() {
            "/dz/search" if query.contains("jude") => json!({ "data": [jude, { "id": 78, "title": "Hey Jude (Live)", "duration": 300,
                "artist": { "id": 2, "name": "Someone Else" }, "album": { "id": 10, "title": "Covers" } }] }),
            "/dz/search" => json!({ "data": [] }),
            "/dz/track/77" | "/dz/track/isrc:GBAYE6800011" => jude,
            "/dz/album/9" => json!({ "id": 9, "title": "Past Masters", "artist": { "name": "The Beatles" }, "genres": { "data": [{ "name": "Rock" }, { "name": "Pop" }] } }),
            "/mb/recording" if query.contains("jude") => json!({ "recordings": [{ "id": "mb-1", "score": 100, "title": "Hey Jude", "length": 2000,
                "artist-credit": [{ "name": "The Beatles" }],
                "releases": [
                    { "id": "r2", "title": "1", "date": "2000-11-13", "status": "Official", "release-group": { "primary-type": "Album", "secondary-types": ["Compilation"] },
                      "media": [{ "position": 1, "track": [{ "number": "21" }] }] },
                    { "id": "r1", "title": "Hey Jude", "date": "1970-02-26", "status": "Official", "release-group": { "primary-type": "Album" },
                      "artist-credit": [{ "name": "The Beatles" }], "media": [{ "position": 1, "track": [{ "number": "10" }] }] }] }] }),
            "/mb/recording" => json!({ "recordings": [] }),
            _ => json!({}),
        };
        axum::Json(v).into_response()
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    base
}

struct Server {
    base: String,
    http: reqwest::Client,
    st: Arc<AppState>,
    music: PathBuf,
    _dir: tempfile::TempDir,
}

impl Server {
    async fn start() -> Self {
        Self::start_with(|_| {}).await
    }

    /// A library of: Alpha's album First (two songs, tagged well), a download with its artist and a track number in
    /// its title and "(Official Video)" on it, an untagged file in an album folder, an MP3 with only a title, and
    /// one song by "alpha" among Alpha's.
    async fn start_with(tweak: impl FnOnce(&mut Config)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        tone(&music.join("Alpha/First/01 One.flac"), &["title=One", "artist=Alpha", "album=First", "track=1", "date=2001"]);
        tone(&music.join("Alpha/First/02 Two.flac"), &["title=Two", "artist=Alpha", "album=First", "track=2", "date=2001"]);
        tone(&music.join("Alpha/Second/01 Three.flac"), &["title=Three", "artist=alpha", "album=Second", "track=1"]);
        tone(&music.join("dl/jude.flac"), &["title=07 - The Beatles - Hey Jude (Official Video)", "isrc=GBAYE6800011"]);
        tone(&music.join("Gamma/Works (1999)/03 - Nameless.flac"), &[]);
        tone(&music.join("dl/plain.mp3"), &["title=Plain Song", "artist=Delta", "album=Singles"]);
        let catalogs = fake_catalogs().await;
        let mut cfg = Config {
            data_dir: dir.path().join("data"),
            libraries: vec![LibraryConfig { name: "Music".into(), path: music.clone(), sentinel: None, scan_threads: None }],
            ..Config::default()
        };
        cfg.catalog = false;
        cfg.deezer_url = format!("{catalogs}/dz");
        cfg.musicbrainz_url = format!("{catalogs}/mb");
        cfg.lyrics_online = false;
        cfg.covers_fetch = false;
        cfg.concerts = false;
        cfg.info_online = false;
        tweak(&mut cfg);
        std::fs::create_dir_all(&cfg.data_dir).unwrap();
        let pool = db::open(&cfg.data_dir.join("conductor.db")).await.unwrap();
        let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
        auth::create_user(&pool, &secrets, USER, PASS, true).await.unwrap();
        auth::create_user(&pool, &secrets, OTHER, OTHER_PASS, false).await.unwrap();
        let libs = library::ensure_libraries(&pool, &cfg.libraries).await.unwrap();
        let st = Arc::new(AppState::new(pool, secrets, cfg, libs));
        library::scan(&st.db, &st.libs, &st.scan, false).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = api::router(st.clone());
        tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
        Server { base, http: reqwest::Client::new(), st, music, _dir: dir }
    }

    fn url(&self, user: &str, method: &str, params: &[(&str, &str)]) -> String {
        let pass = if user == OTHER { OTHER_PASS } else { PASS };
        let salt = "abc123";
        let token = format!("{:x}", md5::compute(format!("{pass}{salt}")));
        let mut q = form_urlencoded::Serializer::new(String::new());
        q.extend_pairs([("u", user), ("t", token.as_str()), ("s", salt), ("v", "1.16.1"), ("c", "test"), ("f", "json")]);
        q.extend_pairs(params.iter().copied());
        format!("{}/rest/{method}.view?{}", self.base, q.finish())
    }

    async fn call_as(&self, user: &str, method: &str, params: &[(&str, &str)]) -> Value {
        let r: Value = self.http.get(self.url(user, method, params)).send().await.unwrap().json().await.unwrap();
        let r = r["subsonic-response"].clone();
        contract::observe(method, &r);
        r
    }

    async fn ok(&self, method: &str, params: &[(&str, &str)]) -> Value {
        let r = self.call_as(USER, method, params).await;
        assert_eq!(r["status"], "ok", "{method}: {r}");
        r
    }

    /// The error (code, message) a call answers with.
    async fn fails_as(&self, user: &str, method: &str, params: &[(&str, &str)]) -> (i64, String) {
        let r = self.call_as(user, method, params).await;
        assert_eq!(r["status"], "failed", "{method} should fail: {r}");
        (r["error"]["code"].as_i64().unwrap(), r["error"]["message"].as_str().unwrap_or("").to_string())
    }

    /// The id of the song at this place in the music folder.
    async fn id(&self, rel: &str) -> String {
        sqlx::query_scalar("SELECT id FROM track WHERE rel_path = ?").bind(rel).fetch_one(&self.st.db).await.unwrap()
    }

    /// What the file's own tags say now.
    fn file(&self, rel: &str) -> library::Meta {
        library::read_meta(&self.music.join(rel))
    }

    async fn tags(&self, id: &str) -> Value {
        self.ok("getSongTags", &[("id", id)]).await["songTags"].clone()
    }
}

#[tokio::test]
async fn a_songs_details_are_shown_changed_in_its_file_and_changed_back() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let id = s.id("dl/jude.flac").await;
    s.ok("star", &[("id", &id)]).await;

    // as it is: only a title, and it holds the track number, the artist and what a download left
    let t = s.tags(&id).await;
    assert_eq!(t["tags"], json!({ "title": "07 - The Beatles - Hey Jude (Official Video)" }));
    assert_eq!(t["problems"], json!(["noArtist", "artistInTitle", "numberInTitle", "junk", "noAlbum"]));
    assert_eq!((t["path"].as_str(), t["library"].as_str(), t["suffix"].as_str()), (Some("dl/jude.flac"), Some("Music"), Some("flac")));
    assert_eq!((t["edited"].as_bool(), t["canEdit"].as_bool(), t["canUndo"].as_bool(), t["writesFiles"].as_bool()), (Some(false), Some(true), Some(false), Some(true)));
    assert!(t.get("before").is_none());

    // changed: only what was sent, written into the file; the album artist follows the artist it was
    let r = s.ok("setSongTags", &[("id", &id), ("title", " Hey  Jude "), ("artist", "The Beatles"), ("album", "Past Masters"), ("track", "7"), ("year", "1988"), ("genre", "Rock, Pop")]).await;
    let t = &r["songTags"];
    assert_eq!(t["tags"], json!({ "title": "Hey Jude", "artist": "The Beatles", "album": "Past Masters", "albumArtist": "The Beatles", "track": 7, "year": 1988, "genre": "Rock; Pop" }));
    assert_eq!((t["changed"].as_i64(), t["keptOnServer"].as_i64(), t["edited"].as_bool(), t["inFile"].as_bool(), t["canUndo"].as_bool()), (Some(1), Some(0), Some(true), Some(true), Some(true)));
    assert_eq!(t["problems"], json!([]));
    assert_eq!(t["before"], json!({ "title": "07 - The Beatles - Hey Jude (Official Video)" }), "what the file said before, to undo");
    let f = s.file("dl/jude.flac");
    assert_eq!((f.title.as_str(), f.artist.as_str(), f.album.as_str(), f.album_artist.as_str()), ("Hey Jude", "The Beatles", "Past Masters", "The Beatles"));
    assert_eq!((f.number, f.year, f.genre.as_deref(), f.isrc.as_deref()), (Some(7), Some(1988), Some("Rock; Pop"), Some("GBAYE6800011")), "the rest of the tag stays");
    // the same song: its id, its heart; the library and the search know it by its new name at once
    let song = s.ok("getSong", &[("id", &id)]).await["song"].clone();
    assert_eq!((song["title"].as_str(), song["artist"].as_str(), song["album"].as_str(), song["track"].as_i64(), song["year"].as_i64()), (Some("Hey Jude"), Some("The Beatles"), Some("Past Masters"), Some(7), Some(1988)));
    assert!(song["starred"].is_string(), "{song}");
    let found = s.ok("search3", &[("query", "hey jude")]).await;
    assert_eq!(found["searchResult3"]["song"][0]["id"], json!(id));
    assert_eq!(s.ok("search3", &[("query", "beatles")]).await["searchResult3"]["artist"][0]["name"], "The Beatles");
    // a scan leaves it alone (the file is as the library has it)
    let rep = library::scan(&s.st.db, &s.st.libs, &s.st.scan, false).await.unwrap();
    assert_eq!((rep.updated, rep.added), (0, 0), "{rep:?}");

    // once more: a field taken out, and the first "before" stays
    let r = s.ok("setSongTags", &[("id", &id), ("genre", ""), ("year", "0")]).await;
    assert_eq!(r["songTags"]["tags"], json!({ "title": "Hey Jude", "artist": "The Beatles", "album": "Past Masters", "albumArtist": "The Beatles", "track": 7 }));
    assert_eq!(r["songTags"]["before"], json!({ "title": "07 - The Beatles - Hey Jude (Official Video)" }));
    let f = s.file("dl/jude.flac");
    assert_eq!((f.year, f.genre), (None, None));
    // nothing new: nothing changes
    let r = s.ok("setSongTags", &[("id", &id), ("title", "Hey Jude")]).await;
    assert_eq!(r["songTags"]["changed"], 0);

    // what can't be: a song without a title, a year that isn't one, no field at all, no such song, anyone but an admin
    assert_eq!(s.fails_as(USER, "setSongTags", &[("id", &id), ("title", " ")]).await, (10, "a song needs a title".into()));
    assert_eq!(s.fails_as(USER, "setSongTags", &[("id", &id), ("year", "88")]).await.0, 10);
    assert_eq!(s.fails_as(USER, "setSongTags", &[("id", &id), ("track", "x")]).await.0, 10);
    assert_eq!(s.fails_as(USER, "setSongTags", &[("id", &id)]).await.0, 10);
    assert_eq!(s.fails_as(USER, "setSongTags", &[("id", "nope"), ("title", "x")]).await.0, 70);
    for (m, p) in [("getSongTags", vec![("id", id.as_str())]), ("getTagSuggestions", vec![("id", id.as_str())]), ("setSongTags", vec![("id", id.as_str()), ("title", "Mine")]),
        ("undoSongTags", vec![("id", id.as_str())]), ("getTagProblems", vec![]), ("ignoreTagProblems", vec![("id", id.as_str())])]
    {
        assert_eq!(s.fails_as(OTHER, m, &p).await.0, 50, "{m}");
    }

    // changed back: the file says what it said before
    let r = s.ok("undoSongTags", &[("id", &id)]).await;
    assert_eq!(r["songTags"]["tags"], json!({ "title": "07 - The Beatles - Hey Jude (Official Video)" }));
    assert_eq!((r["songTags"]["edited"].as_bool(), r["songTags"]["canUndo"].as_bool()), (Some(false), Some(false)));
    let f = s.file("dl/jude.flac");
    assert_eq!((f.title.as_str(), f.artist.as_str(), f.album.as_str(), f.number, f.isrc.as_deref()), ("07 - The Beatles - Hey Jude (Official Video)", "[Unknown Artist]", "[Unknown Album]", None, Some("GBAYE6800011")));
    assert_eq!(s.fails_as(USER, "undoSongTags", &[("id", &id)]).await.0, 0, "nothing more to undo");

    // an MP3's tags are written the same
    let mp3 = s.id("dl/plain.mp3").await;
    s.ok("setSongTags", &[("id", &mp3), ("title", "Plainer Song"), ("track", "4"), ("albumArtist", "Various Artists")]).await;
    let f = s.file("dl/plain.mp3");
    assert_eq!((f.title.as_str(), f.artist.as_str(), f.album.as_str(), f.album_artist.as_str(), f.number), ("Plainer Song", "Delta", "Singles", "Various Artists", Some(4)));
}

#[tokio::test]
async fn fixes_are_suggested_from_the_rules_the_file_and_the_catalogs() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let id = s.id("dl/jude.flac").await;
    let r = s.ok("getTagSuggestions", &[("id", &id)]).await["tagSuggestions"].clone();
    assert_eq!(r["sources"], json!(["tidy", "file", "library", "request", "deezer", "musicbrainz"]));
    assert_eq!(r["online"], true);
    let by = |source: &str| r["suggestion"].as_array().unwrap().iter().find(|x| x["source"] == source).cloned().unwrap_or(Value::Null);
    // Deezer, by the file's ISRC: everything, the album's artist and genres too
    let dz = by("deezer");
    assert_eq!(dz["tags"], json!({ "title": "Hey Jude", "artist": "The Beatles", "album": "Past Masters", "albumArtist": "The Beatles", "track": 7, "disc": 1, "year": 1988, "genre": "Rock; Pop" }));
    assert_eq!((dz["name"].as_str(), dz["confidence"].as_i64(), dz["coverUrl"].as_str()), (Some("Deezer"), Some(92), Some("https://covers.example/pm.jpg")));
    assert_eq!(dz["changes"], json!(["title", "artist", "album", "albumArtist", "track", "disc", "year", "genre"]));
    // MusicBrainz: the album it's on before a compilation
    let mb = by("musicbrainz");
    assert_eq!(mb["tags"], json!({ "title": "Hey Jude", "artist": "The Beatles", "album": "Hey Jude", "albumArtist": "The Beatles", "track": 10, "disc": 1, "year": 1970 }));
    // the rules, with nothing looked up
    let tidy = by("tidy");
    assert_eq!(tidy["tags"], json!({ "title": "Hey Jude", "artist": "The Beatles", "track": 7 }));
    assert_eq!(tidy["changes"], json!(["title", "artist", "track"]));
    // the likeliest first; the live cover by someone else isn't suggested
    let order: Vec<&str> = r["suggestion"].as_array().unwrap().iter().map(|x| x["source"].as_str().unwrap()).collect();
    assert_eq!(order, ["deezer", "musicbrainz", "tidy"], "{r}");

    // an untagged file in "Gamma/Works (1999)": what its place says
    let nameless = s.id("Gamma/Works (1999)/03 - Nameless.flac").await;
    let r = s.ok("getTagSuggestions", &[("id", &nameless)]).await["tagSuggestions"].clone();
    let tidy = r["suggestion"].as_array().unwrap().iter().find(|x| x["source"] == "tidy").unwrap();
    assert_eq!(tidy["tags"], json!({ "title": "Nameless", "track": 3 }));
    let file = r["suggestion"].as_array().unwrap().iter().find(|x| x["source"] == "file").unwrap();
    assert_eq!(file["tags"], json!({ "artist": "Gamma", "album": "Works", "year": 1999 }));
    // "alpha" among Alpha's songs: the library's spelling
    let three = s.id("Alpha/Second/01 Three.flac").await;
    let r = s.ok("getTagSuggestions", &[("id", &three)]).await["tagSuggestions"].clone();
    let lib = r["suggestion"].as_array().unwrap().iter().find(|x| x["source"] == "library").unwrap();
    assert_eq!((lib["tags"].clone(), lib["changes"].clone()), (json!({ "artist": "Alpha", "albumArtist": "Alpha" }), json!(["artist", "albumArtist"])));
    // a song that's fine: nothing to suggest
    let one = s.id("Alpha/First/01 One.flac").await;
    let r = s.ok("getTagSuggestions", &[("id", &one)]).await["tagSuggestions"].clone();
    assert_eq!(r["suggestion"], json!([]), "{r}");
    // looked up by your own words instead
    let r = s.ok("getTagSuggestions", &[("id", &one), ("query", "beatles hey jude")]).await["tagSuggestions"].clone();
    assert_eq!((r["query"].as_str(), r["sources"].clone()), (Some("beatles hey jude"), json!(["deezer", "musicbrainz"])));
    let titles: Vec<&str> = r["suggestion"].as_array().unwrap().iter().map(|x| x["tags"]["title"].as_str().unwrap()).collect();
    // (what the words found, as each catalog ranked it: the live cover is there to pick too)
    assert_eq!(titles, ["Hey Jude", "Hey Jude", "Hey Jude (Live)"], "{r}");

    // a song Conductor fetched: what was asked for
    sqlx::query("INSERT INTO request (key, title, artists_json, album, status, local_id, asked_at) VALUES ('dz-t-500', 'Uno', '[\"Alpha\", \"Guest\"]', 'Primero', 'done', ?, 1)")
        .bind(&one)
        .execute(&s.st.db)
        .await
        .unwrap();
    let r = s.ok("getTagSuggestions", &[("id", &one)]).await["tagSuggestions"].clone();
    assert_eq!(r["suggestion"][0]["source"], "request");
    assert_eq!(r["suggestion"][0]["tags"], json!({ "title": "Uno", "artist": "Alpha", "album": "Primero" }));
    assert_eq!(r["suggestion"][0]["changes"], json!(["title", "album"]));
}

#[tokio::test]
async fn nothing_is_looked_up_with_tags_online_off() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start_with(|c| c.tags_online = false).await;
    let id = s.id("dl/jude.flac").await;
    let r = s.ok("getTagSuggestions", &[("id", &id)]).await["tagSuggestions"].clone();
    assert_eq!((r["online"].clone(), r["sources"].clone()), (json!(false), json!(["tidy", "file", "library", "request"])));
    let order: Vec<&str> = r["suggestion"].as_array().unwrap().iter().map(|x| x["source"].as_str().unwrap()).collect();
    assert_eq!(order, ["tidy"]);
}

#[tokio::test]
async fn a_file_that_cant_be_written_keeps_its_change_on_the_server() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start_with(|c| c.read_only = true).await;
    let id = s.id("dl/jude.flac").await;
    let before = std::fs::read(s.music.join("dl/jude.flac")).unwrap();
    let r = s.ok("setSongTags", &[("id", &id), ("title", "Hey Jude"), ("artist", "The Beatles"), ("track", "7")]).await;
    let t = &r["songTags"];
    assert_eq!(t["tags"], json!({ "title": "Hey Jude", "artist": "The Beatles", "albumArtist": "The Beatles", "track": 7 }));
    assert_eq!((t["changed"].as_i64(), t["keptOnServer"].as_i64(), t["inFile"].as_bool(), t["writesFiles"].as_bool()), (Some(1), Some(1), Some(false), Some(false)));
    assert!(t["note"].as_str().unwrap().contains("read-only"), "{t}");
    assert_eq!(std::fs::read(s.music.join("dl/jude.flac")).unwrap(), before, "the file is untouched");
    // a full scan reads the file again, and the change stays over what it says
    library::scan(&s.st.db, &s.st.libs, &s.st.scan, true).await.unwrap();
    let song = s.ok("getSong", &[("id", &id)]).await["song"].clone();
    assert_eq!((song["title"].as_str(), song["artist"].as_str(), song["track"].as_i64()), (Some("Hey Jude"), Some("The Beatles"), Some(7)));
    // changed back: the file's own tags again
    let r = s.ok("undoSongTags", &[("id", &id)]).await;
    assert_eq!(r["songTags"]["tags"], json!({ "title": "07 - The Beatles - Hey Jude (Official Video)" }));
    library::scan(&s.st.db, &s.st.libs, &s.st.scan, true).await.unwrap();
    assert_eq!(s.ok("getSong", &[("id", &id)]).await["song"]["title"], "07 - The Beatles - Hey Jude (Official Video)");
}

#[tokio::test]
async fn an_albums_details_go_on_all_its_songs_and_it_stays_the_album_it_was() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let (one, two) = (s.id("Alpha/First/01 One.flac").await, s.id("Alpha/First/02 Two.flac").await);
    let album = s.ok("getSong", &[("id", &one)]).await["song"]["albumId"].as_str().unwrap().to_string();
    s.ok("star", &[("albumId", &album)]).await;
    assert_eq!(s.tags(&one).await["albumSongs"], 2);

    let r = s.ok("setSongTags", &[("id", &one), ("title", "Uno"), ("album", "The First"), ("year", "2002"), ("wholeAlbum", "true")]).await;
    assert_eq!((r["songTags"]["changed"].as_i64(), r["songTags"]["albumId"].as_str()), (Some(2), Some(album.as_str())));
    // the other song got the album's name and year, not the title
    let f = s.file("Alpha/First/02 Two.flac");
    assert_eq!((f.title.as_str(), f.album.as_str(), f.year, f.number), ("Two", "The First", Some(2002), Some(2)));
    // one album still, with its id and its heart
    let al = s.ok("getAlbum", &[("id", &album)]).await["album"].clone();
    assert_eq!((al["name"].as_str(), al["songCount"].as_i64(), al["year"].as_i64()), (Some("The First"), Some(2), Some(2002)));
    assert!(al["starred"].is_string(), "{al}");
    let titles: Vec<&str> = al["song"].as_array().unwrap().iter().map(|x| x["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["Uno", "Two"]);
    let albums = s.ok("getAlbumList2", &[("type", "alphabeticalByName")]).await;
    let names: Vec<&str> = albums["albumList2"]["album"].as_array().unwrap().iter().map(|a| a["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"The First") && !names.contains(&"First"), "{names:?}");
    // and after a full scan
    library::scan(&s.st.db, &s.st.libs, &s.st.scan, true).await.unwrap();
    assert_eq!(s.ok("getSong", &[("id", &two)]).await["song"]["albumId"], json!(album));

    // one song alone moved to another album: it leaves, the album stays
    s.ok("setSongTags", &[("id", &two), ("album", "Elsewhere")]).await;
    let al = s.ok("getAlbum", &[("id", &album)]).await["album"].clone();
    assert_eq!((al["name"].as_str(), al["songCount"].as_i64()), (Some("The First"), Some(1)));
}

/// An album was half changed (and split in two) when the app hung up while its songs were being written.
#[tokio::test]
async fn an_album_is_changed_to_the_end_when_the_app_hangs_up() {
    use tokio::io::AsyncWriteExt as _;
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let one = s.id("Alpha/First/01 One.flac").await;
    // the change waits its turn; the app is gone before it comes
    let hold = library::hold_scans(&s.st.scan).await.unwrap();
    let mut app = tokio::net::TcpStream::connect(s.base.trim_start_matches("http://")).await.unwrap();
    let url = s.url(USER, "setSongTags", &[("id", &one), ("album", "New"), ("wholeAlbum", "true")]);
    app.write_all(format!("GET {} HTTP/1.1\r\nHost: x\r\n\r\n", url.trim_start_matches(&s.base)).as_bytes()).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    drop(app);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    drop(hold);
    let changed = || ["01 One", "02 Two"].iter().all(|n| s.file(&format!("Alpha/First/{n}.flac")).album == "New");
    for _ in 0..100 {
        if changed() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the album's songs weren't changed");
}

#[tokio::test]
async fn the_songs_whose_details_look_wrong_are_listed_with_their_fix() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let r = s.ok("getTagProblems", &[]).await["tagProblems"].clone();
    let rows: Vec<(String, Value, Value)> = r["song"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["path"].as_str().unwrap().to_string(), x["problems"].clone(), x["fix"].clone()))
        .collect();
    assert_eq!(
        rows,
        [
            ("Gamma/Works (1999)/03 - Nameless.flac".to_string(), json!(["noTitle", "noArtist", "numberInTitle", "noAlbum"]),
             json!({ "title": "Nameless", "artist": "Gamma", "album": "Works", "track": 3, "year": 1999 })),
            ("dl/jude.flac".to_string(), json!(["noArtist", "artistInTitle", "numberInTitle", "junk", "noAlbum"]),
             json!({ "title": "Hey Jude", "artist": "The Beatles", "track": 7 })),
            ("Alpha/Second/01 Three.flac".to_string(), json!(["spelling"]), json!({ "artist": "Alpha", "albumArtist": "Alpha" })),
        ]
    );
    assert_eq!((r["total"].as_i64(), r["ignored"].as_i64()), (Some(3), Some(0)));
    assert_eq!(r["counts"], json!({ "noTitle": 1, "noArtist": 2, "garbled": 0, "artistInTitle": 1, "numberInTitle": 2, "junk": 1, "spelling": 1, "noAlbum": 2 }));
    assert_eq!(r["song"][1]["tags"], json!({ "title": "07 - The Beatles - Hey Jude (Official Video)" }));
    // one kind, a page
    let r = s.ok("getTagProblems", &[("kind", "spelling")]).await["tagProblems"].clone();
    assert_eq!((r["total"].as_i64(), r["song"][0]["path"].as_str()), (Some(1), Some("Alpha/Second/01 Three.flac")));
    let r = s.ok("getTagProblems", &[("offset", "1"), ("count", "1")]).await["tagProblems"].clone();
    assert_eq!((r["total"].as_i64(), r["song"].as_array().unwrap().len(), r["song"][0]["path"].as_str()), (Some(3), 1, Some("dl/jude.flac")));
    assert_eq!(s.fails_as(USER, "getTagProblems", &[("kind", "nope")]).await.0, 10);

    // the fix applied: it's off the list
    let jude = s.id("dl/jude.flac").await;
    s.ok("setSongTags", &[("id", &jude), ("title", "Hey Jude"), ("artist", "The Beatles"), ("track", "7"), ("album", "Past Masters")]).await;
    // fine as it is: set aside, and brought back
    let three = s.id("Alpha/Second/01 Three.flac").await;
    s.ok("ignoreTagProblems", &[("id", &three)]).await;
    let r = s.ok("getTagProblems", &[]).await["tagProblems"].clone();
    assert_eq!((r["total"].as_i64(), r["ignored"].as_i64(), r["song"][0]["path"].as_str()), (Some(1), Some(1), Some("Gamma/Works (1999)/03 - Nameless.flac")));
    assert_eq!(s.tags(&three).await["ignored"], true);
    let r = s.ok("getTagProblems", &[("ignored", "true")]).await["tagProblems"].clone();
    assert_eq!((r["total"].as_i64(), r["song"][0]["path"].as_str()), (Some(1), Some("Alpha/Second/01 Three.flac")));
    s.ok("ignoreTagProblems", &[("id", &three), ("ignore", "false")]).await;
    assert_eq!(s.ok("getTagProblems", &[]).await["tagProblems"]["total"], 2);
    assert_eq!(s.fails_as(USER, "ignoreTagProblems", &[("id", "nope")]).await.0, 70);
}

#[tokio::test]
async fn podium_fixes_details_too() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let http = reqwest::Client::builder().cookie_store(true).build().unwrap();
    let api = |p: &str| format!("{}/admin/api/{p}", s.base);
    // not without signing in, and no change without the header other sites can't send
    assert_eq!(http.get(api("tags")).send().await.unwrap().status(), 401);
    let login = json!({ "username": USER, "password": PASS });
    assert_eq!(http.post(api("login")).header("X-Conductor", "1").json(&login).send().await.unwrap().status(), 200);
    let jude = s.id("dl/jude.flac").await;
    let fix = json!({ "tags": { "title": "Hey Jude", "artist": "The Beatles" } });
    assert_eq!(http.post(api(&format!("tags/{jude}"))).json(&fix).send().await.unwrap().status(), 403);

    // the list, a song found by name, its details and what's suggested for it
    let list: Value = http.get(api("tags?kind=junk")).send().await.unwrap().json().await.unwrap();
    assert_eq!((list["total"].as_i64(), list["song"][0]["id"].as_str()), (Some(1), Some(jude.as_str())), "{list}");
    let found: Value = http.get(api("songs?q=plain+song")).send().await.unwrap().json().await.unwrap();
    assert_eq!(found["songs"][0]["tags"]["title"], "Plain Song", "{found}");
    let one: Value = http.get(api(&format!("tags/{jude}"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(one["path"], "dl/jude.flac");
    let sug: Value = http.get(api(&format!("tags/{jude}/suggest"))).send().await.unwrap().json().await.unwrap();
    assert_eq!(sug["suggestion"][0]["tags"]["title"], "Hey Jude", "{sug}");

    // fixed, in the file; then undone
    let r = http.post(api(&format!("tags/{jude}"))).header("X-Conductor", "1").json(&fix).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let r: Value = r.json().await.unwrap();
    assert_eq!((r["changed"].as_i64(), r["keptOnServer"].as_i64()), (Some(1), Some(0)), "{r}");
    assert_eq!(s.file("dl/jude.flac").title, "Hey Jude");
    let bad = json!({ "tags": { "title": "" } });
    assert_eq!(http.post(api(&format!("tags/{jude}"))).header("X-Conductor", "1").json(&bad).send().await.unwrap().status(), 400);
    assert_eq!(http.post(api(&format!("tags/{jude}/undo"))).header("X-Conductor", "1").send().await.unwrap().status(), 200);
    assert_eq!(s.file("dl/jude.flac").title, "07 - The Beatles - Hey Jude (Official Video)");
    assert_eq!(http.post(api(&format!("tags/{jude}/undo"))).header("X-Conductor", "1").send().await.unwrap().status(), 409, "nothing to undo");

    // fine as it is
    let on = json!({ "on": true });
    assert_eq!(http.post(api(&format!("tags/{jude}/ignore"))).header("X-Conductor", "1").json(&on).send().await.unwrap().status(), 200);
    let list: Value = http.get(api("tags")).send().await.unwrap().json().await.unwrap();
    assert_eq!((list["total"].as_i64(), list["ignored"].as_i64()), (Some(2), Some(1)), "{list}");
    assert_eq!(http.get(api("tags/nope")).send().await.unwrap().status(), 404);
}

/// The Undo beside "Changed 3 songs." took back only the song the album was changed from.
#[tokio::test]
async fn podium_undoes_an_albums_change_in_all_its_songs() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let http = reqwest::Client::builder().cookie_store(true).build().unwrap();
    let post = |p: String, b: Value| {
        let r = http.post(format!("{}/admin/api/{p}", s.base)).header("X-Conductor", "1").json(&b).send();
        async move { r.await.unwrap().json::<Value>().await.unwrap() }
    };
    post("login".into(), json!({ "username": USER, "password": PASS })).await;
    let (one, two) = (s.id("Alpha/First/01 One.flac").await, s.id("Alpha/First/02 Two.flac").await);
    let file = |n: &str| {
        let f = s.file(&format!("Alpha/First/{n}.flac"));
        (f.title, f.album, f.year)
    };
    let album = s.ok("getSong", &[("id", &one)]).await["song"]["albumId"].clone();
    // a title fixed before that change isn't part of it
    post(format!("tags/{two}"), json!({ "tags": { "title": "Second" } })).await;
    let was = (file("01 One"), file("02 Two"));

    let r = post(format!("tags/{one}"), json!({ "tags": { "title": "Uno", "album": "Wrong Name", "year": "1999" }, "wholeAlbum": true })).await;
    assert_eq!(r["changed"], 2, "{r}");
    assert_eq!((file("02 Two").1.as_str(), file("02 Two").2), ("Wrong Name", Some(1999)));
    let r = post("tags/undo".into(), json!({ "songs": r["undo"] })).await;
    assert_eq!((r["back"].as_i64(), r["songs"].as_i64()), (Some(2), Some(2)), "{r}");
    assert_eq!((file("01 One"), file("02 Two")), was);
    for id in [&one, &two] {
        assert_eq!(s.ok("getSong", &[("id", id)]).await["song"]["albumId"], album);
    }
    // that title can still be taken back by itself
    let left: Vec<String> = sqlx::query_scalar("SELECT track_id FROM tag_edit").fetch_all(&s.st.db).await.unwrap();
    assert_eq!(left, std::slice::from_ref(&two));
    post(format!("tags/{two}/undo"), json!({})).await;
    assert_eq!(file("02 Two").0, "Two");
}

/// The answers' shapes, recorded in docs/api/shapes/ and checked as tests/api.rs's `contract` module does (a field
/// may be added, never dropped or retyped). Record: CONDUCTOR_BLESS=1 cargo test --test tags.
mod contract {
    use super::*;

    type Shape = BTreeMap<String, BTreeSet<String>>;
    static SEEN: Mutex<BTreeMap<String, Shape>> = Mutex::new(BTreeMap::new());
    static COMMITTED: Mutex<BTreeMap<String, Shape>> = Mutex::new(BTreeMap::new());
    const ENVELOPE: &[&str] = &["status", "version", "type", "serverVersion", "openSubsonic", "error"];

    fn dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("docs/api/shapes")
    }

    fn walk(v: &Value, path: &str, out: &mut Shape) {
        let t = match v {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        };
        out.entry(path.to_string()).or_default().insert(t.to_string());
        match v {
            Value::Array(a) => a.iter().for_each(|x| walk(x, &format!("{path}[]"), out)),
            Value::Object(o) => o.iter().for_each(|(k, x)| walk(x, &format!("{path}.{k}"), out)),
            _ => {}
        }
    }

    /// Only this extension's calls: the others are recorded by tests/api.rs.
    const CALLS: &[&str] = &["getSongTags", "getTagSuggestions", "setSongTags", "undoSongTags", "getTagProblems", "ignoreTagProblems"];

    pub fn observe(method: &str, r: &Value) {
        if !CALLS.contains(&method) || r["status"] != "ok" {
            return;
        }
        let mut shape = Shape::new();
        for (k, v) in r.as_object().into_iter().flatten() {
            if !ENVELOPE.contains(&k.as_str()) {
                walk(v, k, &mut shape);
            }
        }
        let file = dir().join(format!("{method}.json"));
        if std::env::var_os("CONDUCTOR_BLESS").is_some() {
            let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
            let mut committed = COMMITTED.lock().unwrap_or_else(|e| e.into_inner());
            let before = committed
                .entry(method.to_string())
                .or_insert_with(|| std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default());
            let all = seen.entry(method.to_string()).or_default();
            for (p, t) in shape {
                all.entry(p).or_default().extend(t);
            }
            let mut merged = before.clone();
            for (p, t) in all.iter() {
                merged.entry(p.clone()).or_default().extend(t.iter().cloned());
            }
            std::fs::write(&file, serde_json::to_string_pretty(&merged).unwrap() + "\n").unwrap();
            return;
        }
        let Ok(text) = std::fs::read_to_string(&file) else {
            panic!("{method}: no recorded shape in docs/api/shapes/ (record it: CONDUCTOR_BLESS=1 cargo test --test tags)");
        };
        let known: Shape = serde_json::from_str(&text).unwrap();
        for (p, t) in &shape {
            match known.get(p) {
                None => panic!("{method}: the field {p} isn't recorded (a new field: CONDUCTOR_BLESS=1 cargo test --test tags, and document it)"),
                Some(k) if !t.is_subset(k) => panic!("{method}: {p} is {t:?}, recorded as {k:?}"),
                _ => {}
            }
        }
    }
}

/// What a file sounds like: its decoded sound, and how much of it ffmpeg stumbled over.
fn sound(p: &Path) -> String {
    let o = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(p).args(["-map", "0:a", "-f", "md5", "-"]).output().unwrap();
    format!("{} ({} errors)", String::from_utf8_lossy(&o.stdout).trim(), String::from_utf8_lossy(&o.stderr).lines().count())
}

/// Twenty seconds of a tone, written with these ffmpeg options.
fn long_tone(path: &Path, extra: &[&str]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=330:duration=20"]).args(extra);
    assert!(c.arg(path).status().unwrap().success(), "ffmpeg failed for {}", path.display());
}

/// Take the box for tags (udta) out of an M4A whose header comes before its sound, as programs other than ffmpeg
/// write them: the header gets shorter, so every place it points at moves with it.
fn without_a_tag_box(p: &Path) {
    let mut b = std::fs::read(p).unwrap();
    let find = |b: &[u8], n: &[u8]| b.windows(4).position(|w| w == n).unwrap() - 4;
    let be = |b: &[u8], i: usize| u32::from_be_bytes(b[i..i + 4].try_into().unwrap());
    let (moov, udta, mdat, stco) = (find(&b, b"moov"), find(&b, b"udta"), find(&b, b"mdat"), find(&b, b"stco"));
    assert!(moov < udta && udta < mdat);
    let n = be(&b, udta);
    for i in 0..be(&b, stco + 12) as usize {
        let at = stco + 16 + 4 * i;
        let v = be(&b, at) - n;
        b[at..at + 4].copy_from_slice(&v.to_be_bytes());
    }
    let len = be(&b, moov) - n;
    b[moov..moov + 4].copy_from_slice(&len.to_be_bytes());
    b.drain(udta..udta + n as usize);
    std::fs::write(p, &b).unwrap();
}

#[tokio::test]
async fn changing_a_songs_details_never_harms_its_sound() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    // (file, how it's written, whether its details can go into it): M4As in every order their parts come in, two of
    // which the tag library can't write without ruining them, and the other kinds of file
    let frag = ["-c:a", "aac", "-frag_duration", "2000000", "-movflags"];
    let kinds: Vec<(&str, Vec<&str>, bool)> = vec![
        ("plain.m4a", vec!["-c:a", "aac"], true),
        ("faststart.m4a", vec!["-c:a", "aac", "-movflags", "+faststart"], true),
        ("fragments.m4a", [&frag[..], &["frag_keyframe+empty_moov+default_base_moof"]].concat(), true),
        ("dash.m4a", [&frag[..], &["+dash"]].concat(), true),
        ("absolute.m4a", [&frag[..], &["frag_keyframe+empty_moov"]].concat(), false),
        ("bare.m4a", vec!["-c:a", "aac", "-movflags", "+faststart"], false),
        ("a.mp3", vec!["-id3v2_version", "3", "-write_id3v1", "1"], true),
        ("a.flac", vec![], true),
        ("a.ogg", vec!["-c:a", "libvorbis"], true),
        ("a.opus", vec!["-c:a", "libopus"], true),
        ("a.wav", vec![], true),
        ("a.aiff", vec![], true),
        ("a.wv", vec![], true),
        ("a.aac", vec![], true),
    ];
    for (name, how, _) in &kinds {
        long_tone(&s.music.join("k").join(name), how);
    }
    without_a_tag_box(&s.music.join("k/bare.m4a"));
    library::scan(&s.st.db, &s.st.libs, &s.st.scan, false).await.unwrap();
    for (name, _, fits) in &kinds {
        let rel = format!("k/{name}");
        let (id, path) = (s.id(&rel).await, s.music.join(&rel));
        let (heard, bytes) = (sound(&path), std::fs::read(&path).unwrap());
        assert!(heard.starts_with("MD5=") && heard.ends_with("(0 errors)"), "{name}: {heard}");
        let title = "A new and rather longer title than it had before";
        let t = s.ok("setSongTags", &[("id", &id), ("title", title), ("artist", "Somebody")]).await["songTags"].clone();
        assert_eq!(sound(&path), heard, "{name}: its sound is what it was");
        assert_eq!(t["tags"]["title"], title, "{name}: either way the library shows the change");
        assert_eq!(t["inFile"], json!(fits), "{name}: {t}");
        if *fits {
            assert_eq!(s.file(&rel).title, title, "{name}");
        } else {
            assert!(std::fs::read(&path).unwrap() == bytes, "{name}: the file is untouched");
            assert!(t["note"].as_str().unwrap().contains("sound"), "{name}: {t}");
        }
        s.ok("undoSongTags", &[("id", &id)]).await;
        assert_eq!(sound(&path), heard, "{name}: and after undoing it");
    }
    let left: Vec<_> = std::fs::read_dir(s.music.join("k")).unwrap().map(|e| e.unwrap().file_name()).filter(|n| n.to_string_lossy().starts_with('.')).collect();
    assert!(left.is_empty(), "nothing is left beside the songs: {left:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_changed_file_keeps_its_permissions_its_links_and_its_place() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let elsewhere = s.music.with_file_name("elsewhere.flac");
    tone(&elsewhere, &["title=Linked", "artist=L"]);
    std::os::unix::fs::symlink(&elsewhere, s.music.join("dl/linked.flac")).unwrap();
    let one = s.music.join("Alpha/First/01 One.flac");
    std::fs::set_permissions(&one, std::fs::Permissions::from_mode(0o664)).unwrap();
    let two = s.music.join("Alpha/First/02 Two.flac");
    let twin = s.music.with_file_name("twin.flac");
    std::fs::hard_link(&two, &twin).unwrap();
    library::scan(&s.st.db, &s.st.libs, &s.st.scan, false).await.unwrap();
    for rel in ["Alpha/First/01 One.flac", "Alpha/First/02 Two.flac", "dl/linked.flac"] {
        let t = s.ok("setSongTags", &[("id", &s.id(rel).await), ("title", "Changed")]).await["songTags"].clone();
        assert_eq!((t["inFile"].clone(), s.file(rel).title), (json!(true), "Changed".to_string()), "{rel}: {t}");
    }
    assert_eq!(std::fs::metadata(&one).unwrap().permissions().mode() & 0o777, 0o664);
    assert!(std::fs::symlink_metadata(s.music.join("dl/linked.flac")).unwrap().is_symlink(), "a link stays a link");
    assert_eq!(library::read_meta(&elsewhere).title, "Changed", "to the file it was");
    assert_eq!((std::fs::metadata(&two).unwrap().nlink(), library::read_meta(&twin).title.as_str()), (2, "Changed"), "one file in two places stays one");
}

impl Server {
    /// Every album as the list has it: "name / artist (songs)".
    async fn albums(&self) -> Vec<String> {
        let r = self.ok("getAlbumList2", &[("type", "alphabeticalByName"), ("size", "500")]).await;
        r["albumList2"]["album"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| format!("{} / {} ({})", a["name"].as_str().unwrap(), a["artist"].as_str().unwrap(), a["songCount"]))
            .collect()
    }

    async fn artists(&self) -> Vec<String> {
        let r = self.ok("getArtists", &[]).await;
        let of = |i: &Value| i["artist"].as_array().unwrap().iter().map(|a| a["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        r["artists"]["index"].as_array().unwrap().iter().flat_map(of).collect()
    }

    /// setSongTags or undoSongTags, for what it does: which details its answer has differs with the song, so it isn't
    /// held to the recorded answers.
    async fn change(&self, method: &str, params: &[(&str, &str)]) -> Value {
        let r: Value = self.http.get(self.url(USER, method, params)).send().await.unwrap().json().await.unwrap();
        assert_eq!(r["subsonic-response"]["status"], "ok", "{method}: {r}");
        r["subsonic-response"].clone()
    }

    async fn scan(&self, full: bool) {
        library::scan(&self.st.db, &self.st.libs, &self.st.scan, full).await.unwrap();
    }
}

#[tokio::test]
async fn a_name_whose_capitals_are_fixed_shows_that_way_everywhere() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    for i in 1..=3 {
        let track = format!("track={i}");
        tone(&s.music.join(format!("pf/{i}.flac")), &["title=T", "artist=pink floyd", "album=dark side’s", &track]);
    }
    s.scan(false).await;
    let id = s.id("pf/1.flac").await;
    // one song of three: the lists go by what most of the songs say
    s.change("setSongTags", &[("id", &id), ("artist", "Pink Floyd"), ("album", "Dark Side's")]).await;
    assert!(s.albums().await.contains(&"dark side’s / pink floyd (3)".to_string()), "{:?}", s.albums().await);
    assert!(s.artists().await.contains(&"pink floyd".to_string()));
    // the album's details on all of them
    let r = s.change("setSongTags", &[("id", &id), ("title", "Time"), ("albumArtist", "Pink Floyd"), ("album", "Dark Side's"), ("wholeAlbum", "true")]).await;
    assert_eq!(r["songTags"]["tags"]["albumArtist"], "Pink Floyd", "{r}");
    for full in [false, true] {
        assert!(s.albums().await.contains(&"Dark Side's / Pink Floyd (3)".to_string()), "{:?}", s.albums().await);
        s.scan(full).await;
    }
    for i in 2..=3 {
        s.change("setSongTags", &[("id", &s.id(&format!("pf/{i}.flac")).await), ("artist", "Pink Floyd")]).await;
    }
    assert!(s.artists().await.contains(&"Pink Floyd".to_string()), "{:?}", s.artists().await);

    // files put right by another program: a scan is enough
    for i in 1..=3 {
        let track = format!("track={i}");
        tone(&s.music.join(format!("pf/{i}.flac")), &["title=Again", "artist=PINK FLOYD", "album=DARK SIDE'S", &track]);
    }
    s.scan(true).await;
    assert!(s.albums().await.contains(&"DARK SIDE'S / PINK FLOYD (3)".to_string()), "{:?}", s.albums().await);
    assert!(s.artists().await.contains(&"PINK FLOYD".to_string()), "{:?}", s.artists().await);

    // names fixed before Conductor kept the album artist of each song: the next scan puts the lists right
    for q in [
        "UPDATE track SET album_artist = NULL",
        "UPDATE album SET name = 'dark side’s', artist_name = 'pink floyd' WHERE artist_name = 'PINK FLOYD'",
        "UPDATE artist SET name = 'pink floyd' WHERE name = 'PINK FLOYD'",
    ] {
        sqlx::query(q).execute(&s.st.db).await.unwrap();
    }
    s.scan(false).await;
    assert!(s.albums().await.contains(&"DARK SIDE'S / PINK FLOYD (3)".to_string()), "{:?}", s.albums().await);
    assert!(s.artists().await.contains(&"PINK FLOYD".to_string()), "{:?}", s.artists().await);
}

#[tokio::test]
async fn an_artist_spelt_two_ways_shows_as_most_songs_have_it() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    // the odd spelling was there first
    tone(&s.music.join("b/1.flac"), &["title=Uno", "artist=beta", "album=Solo", "track=1"]);
    s.scan(false).await;
    for i in 2..5 {
        tone(&s.music.join(format!("b/{i}.flac")), &[&format!("title=N{i}"), "artist=Beta", "album=Band", &format!("track={i}")]);
    }
    s.scan(false).await;
    assert!(s.artists().await.contains(&"Beta".to_string()), "{:?}", s.artists().await);
    // and the fix Conductor offers for the odd one takes
    let id = s.id("b/1.flac").await;
    let r = s.change("setSongTags", &[("id", &id), ("artist", "Beta"), ("albumArtist", "Beta")]).await;
    assert_eq!(r["songTags"]["tags"]["albumArtist"], "Beta", "{r}");
    assert!(s.albums().await.contains(&"Solo / Beta (1)".to_string()), "{:?}", s.albums().await);
}

#[tokio::test]
async fn a_renamed_albums_old_name_comes_back_and_can_be_another_albums() {
    if !have_ffmpeg() {
        return;
    }
    for by_hand in [false, true] {
        let s = Server::start().await;
        let (one, two) = (s.id("Alpha/First/01 One.flac").await, s.id("Alpha/First/02 Two.flac").await);
        let album = s.ok("getSong", &[("id", &one)]).await["song"]["albumId"].as_str().unwrap().to_string();
        s.ok("star", &[("albumId", &album)]).await;
        let mine = async || -> Vec<String> { s.albums().await.into_iter().filter(|a| a.contains("First") || a.contains("Wrong")).collect() };
        // twice, as the names' keys are taken by then
        for _ in 0..2 {
            s.change("setSongTags", &[("id", &one), ("album", "Wrong"), ("albumArtist", "Nobody"), ("wholeAlbum", "true")]).await;
            assert_eq!(mine().await, ["Wrong / Nobody (2)"]);
            if by_hand {
                s.change("setSongTags", &[("id", &one), ("album", "First"), ("albumArtist", "Alpha"), ("wholeAlbum", "true")]).await;
            } else {
                s.change("undoSongTags", &[("id", &one)]).await;
                assert_eq!(mine().await, ["First / Alpha (1)", "Wrong / Nobody (1)"], "half undone");
                s.change("undoSongTags", &[("id", &two)]).await;
            }
            for full in [false, true] {
                assert_eq!(mine().await, ["First / Alpha (2)"], "by hand: {by_hand}");
                s.scan(full).await;
            }
            let song = s.ok("getSong", &[("id", &two)]).await["song"].clone();
            assert_eq!((song["album"].as_str(), song["albumId"].as_str()), (Some("First"), Some(album.as_str())), "the album it was, with its heart");
        }

        // renamed for good, and then an album that really has the old name: two albums
        s.change("setSongTags", &[("id", &one), ("album", "Right First"), ("wholeAlbum", "true")]).await;
        tone(&s.music.join("new/9.flac"), &["title=Nine", "artist=Alpha", "album=First"]);
        for full in [false, true] {
            s.scan(full).await;
            assert_eq!(mine().await, ["First / Alpha (1)", "Right First / Alpha (2)"]);
        }
        let song = s.ok("getSong", &[("id", &one)]).await["song"].clone();
        assert_eq!(song["albumId"], json!(album));
        assert!(s.ok("getAlbum", &[("id", &album)]).await["album"]["starred"].is_string());
    }
}
