//! Remote control, Ensemble and Chorus end to end: a server in-process (as in tests/api.rs, with its own small harness
//! here), the apps' calls, and friends on the guest pages.

use std::{process::Command, sync::Arc};

use conductor::{
    api::{self, AppState},
    auth::{self, Secrets},
    config::{Config, LibraryConfig},
    db, library,
};
use serde_json::{Value, json};

const USER: &str = "tester";
const PASS: &str = "s3cret pass";
const PHONE: &str = "phone-aaaa1111";
const DESKTOP: &str = "desktop-bbbb2222";

fn have_ffmpeg() -> bool {
    let have = Command::new("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success());
    if !have {
        eprintln!("skipping: ffmpeg not found");
    }
    have
}

fn tone(path: &std::path::Path, title: &str, track: u32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("sine=frequency={}:duration=2", 220 * track)])
        .args(["-metadata", &format!("title={title}"), "-metadata", "artist=Alpha", "-metadata", "album=First"])
        .args(["-metadata", &format!("track={track}")])
        .arg(path)
        .status()
        .unwrap()
        .success();
    assert!(ok, "ffmpeg failed for {}", path.display());
}

struct Server {
    base: String,
    /// the guest pages' listener
    guests: String,
    http: reqwest::Client,
    st: Arc<AppState>,
    _dir: tempfile::TempDir,
}

impl Server {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        tone(&music.join("Alpha/First/01 One.flac"), "One", 1);
        tone(&music.join("Alpha/First/02 Two.flac"), "Two", 2);
        tone(&music.join("Alpha/First/03 Koi.flac"), "恋", 3);
        let mut cfg = Config {
            data_dir: dir.path().join("data"),
            libraries: vec![LibraryConfig { name: "Music".into(), path: music, sentinel: None, scan_threads: None }],
            jam_public_url: Some("https://jam.example.test".into()),
            ..Config::default()
        };
        // nothing online: these tests never reach another server
        cfg.catalog = false;
        cfg.deezer_url = "http://127.0.0.1:9".into();
        cfg.lyrics_online = false;
        cfg.covers_fetch = false;
        cfg.concerts = false;
        cfg.info_online = false;
        std::fs::create_dir_all(&cfg.data_dir).unwrap();
        let pool = db::open(&cfg.data_dir.join("conductor.db")).await.unwrap();
        let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
        auth::create_user(&pool, &secrets, USER, PASS, true).await.unwrap();
        let libs = library::ensure_libraries(&pool, &cfg.libraries).await.unwrap();
        let st = Arc::new(AppState::new(pool, secrets, cfg, libs));
        library::scan(&st.db, &st.libs, &st.scan, false).await.unwrap();
        let (app, pages) = (api::router(st.clone()), conductor::jam::router(st.clone()));
        let listen = async |r: axum::Router| {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", l.local_addr().unwrap());
            let r = r.into_make_service_with_connect_info::<std::net::SocketAddr>();
            tokio::spawn(async move { axum::serve(l, r).await.unwrap() });
            base
        };
        Server { base: listen(app).await, guests: listen(pages).await, http: reqwest::Client::new(), st, _dir: dir }
    }

    async fn call(&self, method: &str, params: &[(&str, &str)]) -> Value {
        let mut q = form_urlencoded::Serializer::new(String::new());
        q.extend_pairs([("u", USER), ("p", PASS), ("v", "1.16.1"), ("c", "test"), ("f", "json")]);
        q.extend_pairs(params.iter().copied());
        let r = self.http.get(format!("{}/rest/{method}.view?{}", self.base, q.finish())).send().await.unwrap();
        r.json::<Value>().await.unwrap()["subsonic-response"].clone()
    }

    async fn ok(&self, method: &str, params: &[(&str, &str)]) -> Value {
        let r = self.call(method, params).await;
        assert_eq!(r["status"], "ok", "{method}: {r}");
        r
    }

    async fn song(&self, title: &str) -> String {
        self.ok("search3", &[("query", title)]).await["searchResult3"]["song"][0]["id"].as_str().unwrap().to_string()
    }

    /// A guest page's GET: its status and answer.
    async fn guest(&self, path: &str) -> (u16, Value) {
        let r = self.http.get(format!("{}/jam/{path}", self.guests)).send().await.unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }

    async fn guest_does(&self, path: &str, body: Value) -> (u16, Value) {
        let r = self.http.post(format!("{}/jam/{path}", self.guests)).json(&body).send().await.unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }

    /// Starts an Ensemble that friends may listen to; its token.
    async fn ensemble(&self) -> String {
        let r = self.ok("jamStart", &[("name", "Host"), ("listen", "true")]).await;
        r["jam"]["token"].as_str().unwrap().to_string()
    }

    async fn says(&self, tok: &str, state: Value) {
        self.ok("jamState", &[("token", tok), ("state", &state.to_string())]).await;
    }
}

#[tokio::test]
async fn where_a_device_says_it_is_when_it_says_hello_again_has_its_time() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let before = db::now_ms();
    let state = json!({"songId": "s1", "position": 60_000, "playing": true}).to_string();
    let at = async || {
        let r = s.ok("deviceList", &[]).await;
        r["devices"]["device"][0]["state"]["at"].as_i64().unwrap_or(0)
    };
    s.ok("deviceHello", &[("id", PHONE), ("name", "Phone"), ("state", &state)]).await;
    assert!(at().await >= before, "the position a device says hello with has no time to count on from");
    s.ok("deviceState", &[("id", PHONE), ("state", &state)]).await;
    let said = at().await;
    // its connection dropped for a moment: it says hello again
    s.ok("deviceHello", &[("id", PHONE), ("name", "Phone"), ("state", &state)]).await;
    assert!(at().await >= said);
}

#[tokio::test]
async fn many_friends_behind_one_address_can_search_and_add() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let one = s.song("One").await;
    let list = s.ok("createPlaylist", &[("name", "Party")]).await["playlist"]["id"].as_str().unwrap().to_string();
    let share = s.ok("playlistShareStart", &[("id", &list)]).await["playlistShare"]["token"].as_str().unwrap().to_string();
    // (Conductor in Docker, a proxy on another computer, or one Wi-Fi: every friend has the same address)
    for link in [s.ensemble().await, format!("pl/{share}")] {
        for friend in 1..=8 {
            for _ in 0..12 {
                assert_eq!(s.guest(&format!("{link}/search?q=tw&g=friend{friend}")).await.0, 200, "{link}: friend {friend}'s search");
            }
        }
        let add = json!({"id": one, "by": "Bob", "g": "friend9", "guest": "friend9"});
        assert_eq!(s.guest_does(&format!("{link}/add"), add).await.0, 200, "{link}: a song after the others' searches");
        // one of them alone still can't ask without end, and neither can someone who says they're new each time
        let mut n = 0;
        while s.guest(&format!("{link}/search?q=tw&g=friend1")).await.0 == 200 {
            n += 1;
            assert!(n < 40, "{link}: no limit on one friend's searches");
        }
        let mut n = 0;
        while s.guest(&format!("{link}/search?q=tw&g=new{n}")).await.0 == 200 {
            n += 1;
            assert!(n < 300, "{link}: no limit on one address's searches");
        }
    }
}

#[tokio::test]
async fn an_ensemble_its_host_forgot_closes_after_12_hours() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let one = s.song("One").await;
    let tok = s.ensemble().await;
    s.says(&tok, json!({"now": {"id": one}, "queue": [], "listen": true})).await;
    let quiet_for = |hours: i64| s.st.live.lock().jams.get_mut(&tok).unwrap().seen_ms -= hours * 3600 * 1000;
    quiet_for(11);
    assert_eq!(s.guest(&format!("{tok}/stream/{one}")).await.0, 200);
    quiet_for(2);
    assert_eq!(s.guest(&format!("{tok}/stream/{one}")).await.0, 410);
    assert_eq!(s.guest(&tok).await.0, 410);
    assert_eq!(s.guest(&format!("{tok}/search?q=one")).await.0, 410);
    assert_eq!(s.guest_does(&format!("{tok}/add"), json!({"id": one})).await.0, 410);
    assert_ne!(s.ensemble().await, tok, "the next Ensemble has a link of its own");
}

#[tokio::test]
async fn what_the_host_said_before_doesnt_undo_what_they_said_after() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let one = s.song("One").await;
    let tok = s.ensemble().await;
    let start = db::now_ms() - 60_000;
    let playhead = |n: i64, after: i64, playing: bool| {
        json!({"now": {"id": one}, "queue": [], "play": {"id": one, "positionMs": after, "at": start + after, "playing": playing, "n": n}})
    };
    let playing = async || s.guest(&format!("{tok}/state?g=g1")).await.1["state"]["play"]["playing"].clone();
    s.says(&tok, playhead(8, 0, true)).await;
    s.says(&tok, playhead(10, 5000, false)).await; // paused, and what was sent just before it comes only now:
    s.says(&tok, playhead(9, 4990, true)).await;
    assert_eq!(playing().await, false, "the host is paused, and friends are told it plays");
    // the host's app was opened again (it counts from 1 again): that is news
    s.says(&tok, playhead(1, 20_000, true)).await;
    assert_eq!(playing().await, true);
    // its idea of the server's clock got a little better meanwhile: news too
    s.says(&tok, playhead(2, 19_980, false)).await;
    assert_eq!(playing().await, false);
}

#[tokio::test]
async fn friends_can_add_to_a_long_playlist() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let (one, two, koi) = (s.song("One").await, s.song("Two").await, s.song("恋").await);
    let list = s.ok("createPlaylist", &[("name", "Long"), ("songId", &one)]).await["playlist"]["id"].as_str().unwrap().to_string();
    for i in 1..600 {
        let q = sqlx::query("INSERT INTO playlist_entry (playlist_id, position, track_id) VALUES (?, ?, ?)");
        q.bind(&list).bind(i).bind(&one).execute(&s.st.db).await.unwrap();
    }
    let tok = s.ok("playlistShareStart", &[("id", &list)]).await["playlistShare"]["token"].as_str().unwrap().to_string();
    let add = async |id: &str| s.guest_does(&format!("pl/{tok}/add"), json!({"id": id, "by": "Bob", "guest": "g1"})).await;
    let (code, body) = add(&two).await;
    assert_eq!(code, 200, "{body}");
    // what friends themselves put in has a limit: 500 songs of theirs in the list (not those taken out since)
    for i in 0..499 {
        let q = sqlx::query("INSERT INTO playlist_share_add (token, track_id, by_name, guest, added_at) VALUES (?, ?, 'x', 'g2', 0)");
        q.bind(&tok).bind(format!("theirs{i}")).execute(&s.st.db).await.unwrap();
    }
    assert_eq!(add(&koi).await.0, 200);
    s.ok("updatePlaylist", &[("playlistId", &list), ("songIndexToRemove", "601")]).await;
    for i in 0..499 {
        let q = sqlx::query("INSERT INTO playlist_entry (playlist_id, position, track_id) VALUES (?, ?, ?)");
        q.bind(&list).bind(1000 + i).bind(format!("theirs{i}")).execute(&s.st.db).await.unwrap();
    }
    assert_eq!(add(&koi).await.0, 409);
}

#[tokio::test]
async fn friends_may_still_listen_after_the_server_restarts() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let tok = s.ensemble().await;
    let restart = async || {
        s.st.live.lock().jams.clear();
        conductor::jam::load(&s.st).await;
    };
    restart().await;
    let (_, st) = s.guest(&format!("{tok}/state?g=g1")).await;
    assert_eq!((&st["listen"], &st["state"]), (&json!(true), &json!({})), "friends are told the host turned listening off");
    // the host turned it off, said with the queue only (the call that says it didn't get through)
    s.says(&tok, json!({"listen": false, "queue": []})).await;
    restart().await;
    assert_eq!(s.guest(&format!("{tok}/state?g=g1")).await.1["listen"], false);
}

#[tokio::test]
async fn an_ensemble_on_since_yesterday_is_still_there_after_a_restart() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let tok = s.ensemble().await;
    let hours = 13 * 3600 * 1000;
    sqlx::query("UPDATE jam SET seen_at = seen_at - ?").bind(hours).execute(&s.st.db).await.unwrap();
    s.st.live.lock().jams.get_mut(&tok).unwrap().saved_ms -= hours;
    s.says(&tok, json!({"listen": true, "queue": []})).await; // its host is there all the time
    s.st.live.lock().jams.clear();
    conductor::jam::load(&s.st).await;
    assert_eq!(s.guest(&format!("{tok}/state?g=g1")).await.0, 200, "the server forgot an Ensemble that was going on");
}

#[tokio::test]
async fn an_ensemble_started_on_another_device_goes_on_there_only() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let (one, two) = (s.song("One").await, s.song("Two").await);
    let start = async |more: &[(&str, &str)]| s.call("jamStart", &[&[("listen", "true")], more].concat()).await;
    let poll = async |id: &str| {
        let who: &[(&str, &str)] = if id.is_empty() { &[] } else { &[("id", id)] };
        let tok = s.st.live.lock().jams.keys().next().cloned().unwrap();
        s.call("jamPoll", &[&[("token", tok.as_str()), ("ack", "0"), ("wait", "0")], who].concat()).await
    };
    let songs = |r: &Value| r["jam"]["commands"].as_array().map(|c| c.len());
    let says = async |tok: &str, id: &str, song: &str| {
        let state = json!({"now": {"id": song}, "queue": []}).to_string();
        s.call("jamState", &[("token", tok), ("id", id), ("state", &state)]).await["status"].clone()
    };

    let tok = start(&[("id", PHONE)]).await["jam"]["token"].as_str().unwrap().to_string();
    assert_eq!(says(&tok, PHONE, &one).await, "ok");
    assert_eq!(s.guest_does(&format!("{tok}/add"), json!({"id": two, "by": "Early"})).await.0, 200);
    assert_eq!(songs(&poll(PHONE).await), Some(1));
    // the desktop starts one: friends keep their link, and it's the desktop's music from now on
    assert_eq!(start(&[("id", DESKTOP)]).await["jam"]["token"], tok.as_str());
    assert_eq!(songs(&poll(DESKTOP).await), Some(0), "songs added to the phone's queue went into the desktop's too");
    assert_eq!(says(&tok, DESKTOP, &two).await, "ok");
    assert_eq!(poll(PHONE).await["error"]["code"], 70, "the phone isn't told its Ensemble is over");
    assert_eq!(says(&tok, PHONE, &one).await, "failed");
    assert_eq!(s.guest(&format!("{tok}/state")).await.1["state"]["now"]["id"], two.as_str(), "friends are back at the phone's music");
    s.guest_does(&format!("{tok}/add"), json!({"id": one, "by": "Bob"})).await;
    assert_eq!((songs(&poll(PHONE).await), songs(&poll(DESKTOP).await)), (None, Some(1)));
    // the phone asks about its Ensemble again (an app that opens again does), or ends it: the desktop's goes on
    assert_eq!(start(&[("id", PHONE), ("token", &tok)]).await["error"]["code"], 70);
    s.ok("jamEnd", &[("token", &tok), ("id", PHONE)]).await;
    assert_eq!(songs(&poll(DESKTOP).await), Some(1));
    // a server that restarts still knows whose it is
    s.st.live.lock().jams.clear();
    conductor::jam::load(&s.st).await;
    assert_eq!(poll(PHONE).await["error"]["code"], 70);
    assert_eq!(start(&[("id", DESKTOP), ("token", &tok)]).await["jam"]["token"], tok.as_str());

    // an app from before they said which device they are asks the same when it's only opened again as when it starts
    // one: it doesn't take one that's going on elsewhere
    let r = start(&[]).await;
    assert!(r["error"]["message"].as_str().is_some_and(|m| m.contains("another of your devices")), "{r}");
    assert_eq!(poll("").await["error"]["code"], 70);
    assert_eq!(songs(&poll(DESKTOP).await), Some(0), "opening an old app ended the desktop's Ensemble");
    // one whose app is gone it takes over like any other, and it can be taken over from
    s.st.live.lock().jams.values_mut().for_each(|j| j.seen_ms -= 61_000);
    assert_eq!(start(&[]).await["jam"]["token"], tok.as_str());
    assert_eq!((songs(&poll(DESKTOP).await), songs(&poll("").await)), (None, Some(0)));
    assert_eq!(start(&[("id", DESKTOP)]).await["jam"]["token"], tok.as_str());
    assert_eq!((songs(&poll("").await), songs(&poll(DESKTOP).await)), (None, Some(0)));
    // and one that was updated while its Ensemble was on goes on with it
    s.st.live.lock().jams.values_mut().for_each(|j| j.host_device.clear());
    assert_eq!(songs(&poll(PHONE).await), Some(0));
    s.ok("jamEnd", &[("token", &tok), ("id", PHONE)]).await;
    assert_eq!(s.guest(&tok).await.0, 410);
}

#[tokio::test]
async fn friends_find_a_song_whose_name_is_one_character() {
    if !have_ffmpeg() {
        return;
    }
    let s = Server::start().await;
    let koi = s.song("恋").await;
    let list = s.ok("createPlaylist", &[("name", "Party")]).await["playlist"]["id"].as_str().unwrap().to_string();
    let share = s.ok("playlistShareStart", &[("id", &list)]).await["playlistShare"]["token"].as_str().unwrap().to_string();
    for link in [s.ensemble().await, format!("pl/{share}")] {
        assert_eq!(s.guest(&format!("{link}/search?q=%E6%81%8B")).await.1["songs"][0]["id"], koi.as_str(), "{link}");
        assert_eq!(s.guest(&format!("{link}/search?q=%20")).await.1["songs"], json!([]));
    }
}
