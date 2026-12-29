//! Podcasts: what's saved on the server and for how long, episodes heard again, and feeds written loosely. A server
//! in-process, with a podcast's own server standing in.

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use axum::{extract::Request, response::IntoResponse};
use conductor::{
    api::{
        self, AppState,
        podcasts::{self, parse_feed},
    },
    auth::{self, Secrets},
    config::{Config, LibraryConfig},
    db, library,
};
use serde_json::Value;

struct Server {
    base: String,
    st: Arc<AppState>,
    _dir: tempfile::TempDir,
}

impl Server {
    async fn start(tune: impl FnOnce(&mut Config)) -> Server {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("music");
        std::fs::create_dir_all(&music).unwrap();
        let mut cfg = Config {
            data_dir: dir.path().join("data"),
            libraries: vec![LibraryConfig { name: "Music".into(), path: music, sentinel: None, scan_threads: None }],
            catalog: false,
            lyrics_online: false,
            covers_fetch: false,
            concerts: false,
            info_online: false,
            podcast_local: true,
            ..Config::default()
        };
        tune(&mut cfg);
        std::fs::create_dir_all(&cfg.data_dir).unwrap();
        let pool = db::open(&cfg.data_dir.join("conductor.db")).await.unwrap();
        let secrets = Secrets::load_or_create(&cfg.data_dir.join("secret.key")).unwrap();
        auth::create_user(&pool, &secrets, "me", "pw", true).await.unwrap();
        let libs = library::ensure_libraries(&pool, &cfg.libraries).await.unwrap();
        let st = Arc::new(AppState::new(pool, secrets, cfg, libs));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let app = api::router(st.clone());
        tokio::spawn(async move { axum::serve(l, app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap() });
        Server { base, st, _dir: dir }
    }
    async fn ok(&self, method: &str, params: &[(&str, &str)]) -> Value {
        let mut q = form_urlencoded::Serializer::new(String::new());
        q.extend_pairs([("u", "me"), ("p", "pw"), ("v", "1.16.1"), ("c", "test"), ("f", "json")]);
        q.extend_pairs(params.iter().copied());
        let r: Value = reqwest::get(format!("{}/rest/{method}.view?{}", self.base, q.finish())).await.unwrap().json().await.unwrap();
        assert_eq!(r["subsonic-response"]["status"], "ok", "{method}: {r}");
        r["subsonic-response"].clone()
    }
    async fn episodes(&self) -> Vec<Value> {
        self.ok("getPodcasts", &[]).await["podcasts"]["channel"][0]["episode"].as_array().unwrap().clone()
    }
    async fn episode(&self, id: &str) -> Value {
        self.ok("getPodcastEpisode", &[("id", id)]).await["podcastEpisode"].clone()
    }
    /// Finished (or heard) `days` ago.
    async fn days_ago(&self, id: &str, days: i64) {
        sqlx::query("UPDATE podcast_progress SET at = at - ? WHERE episode_id = ?")
            .bind(days * 86_400)
            .bind(id)
            .execute(&self.st.db)
            .await
            .unwrap();
    }
    async fn finished(&self, id: &str, days: i64) {
        self.ok("setPodcastProgress", &[("id", id), ("played", "true")]).await;
        self.days_ago(id, days).await;
    }
    /// The worker's round (every 10 minutes), now; done when every episode it had to fetch or delete is.
    async fn round(&self) {
        self.st.podcast_wake.notify_one();
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    fn folder(&self) -> PathBuf {
        podcasts::folder(&self.st)
    }
}

async fn wait_for(mut f: impl AsyncFnMut() -> bool, what: &str) {
    let t = Instant::now();
    while !f().await {
        assert!(t.elapsed() < Duration::from_secs(20), "{what}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// A feed: (title, pubDate) of each episode, an hour long, at `base`/<title>.mp3.
fn feed(base: &str, eps: &[(&str, &str)]) -> String {
    let items: String = eps
        .iter()
        .map(|(t, d)| {
            format!(
                r#"<item><title>{t}</title><guid>{t}</guid><pubDate>{d}</pubDate><itunes:duration>3600</itunes:duration><enclosure url="{base}/{t}.mp3" type="audio/mpeg"/></item>"#
            )
        })
        .collect();
    format!(
        r#"<?xml version="1.0"?><rss xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd"><channel><title>Show</title>{items}</channel></rss>"#
    )
}

/// A podcast's own server: the feed can be changed, episodes counted, and held back after their first bytes.
struct Host {
    base: String,
    feed: Arc<Mutex<String>>,
    fetched: Arc<AtomicUsize>,
    gate: Arc<tokio::sync::Semaphore>,
}

async fn host(eps: &[(&str, &str)], held: bool) -> Host {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let feed = Arc::new(Mutex::new(feed(&base, eps)));
    let fetched = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(tokio::sync::Semaphore::new(if held { 0 } else { 1000 }));
    let (f, n, g) = (feed.clone(), fetched.clone(), gate.clone());
    let app = axum::Router::new().fallback(move |req: Request| {
        let (f, n, g) = (f.clone(), n.clone(), g.clone());
        async move {
            if req.uri().path() == "/feed.xml" {
                return f.lock().unwrap().clone().into_response();
            }
            n.fetch_add(1, SeqCst);
            let body = futures_util::stream::unfold((0, g), |(i, g)| async move {
                if i == 3 {
                    return None;
                }
                if i == 1 {
                    let _p = g.acquire().await.unwrap();
                }
                Some((Ok::<_, std::io::Error>(vec![7u8; 20_000]), (i + 1, g)))
            });
            axum::body::Body::from_stream(body).into_response()
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    Host { base, feed, fetched, gate }
}

/// Three weekly episodes, the newest from yesterday, followed, with the worker going. Their ids, newest first.
async fn weekly(tune: impl FnOnce(&mut Config)) -> (Server, Host, Vec<String>) {
    let day = |n| (chrono::Utc::now() - chrono::Duration::days(n)).to_rfc2822();
    let h = host(&[("a", &day(1)), ("b", &day(8)), ("c", &day(15))], false).await;
    let s = Server::start(tune).await;
    tokio::spawn(podcasts::worker(s.st.clone()));
    s.ok("createPodcastChannel", &[("url", &format!("{}/feed.xml", h.base))]).await;
    let ids = s.episodes().await.iter().map(|e| e["id"].as_str().unwrap().to_string()).collect();
    (s, h, ids)
}

#[tokio::test]
async fn an_episode_saved_after_it_was_finished_stays() {
    let (s, h, ids) = weekly(|_| {}).await;
    let id = ids[2].as_str();
    s.finished(id, 8).await;
    s.ok("downloadPodcastEpisode", &[("id", id)]).await;
    wait_for(async || h.fetched.load(SeqCst) == 1, "fetched").await;
    for _ in 0..3 {
        s.round().await;
    }
    assert_eq!((s.episode(id).await["downloaded"].as_bool(), h.fetched.load(SeqCst)), (Some(true), 1));
    // heard since it was saved, over a week ago: it goes, as documented
    s.ok("setPodcastProgress", &[("id", id), ("played", "true")]).await;
    sqlx::query("UPDATE episode SET pinned_at = pinned_at - 9 * 86400").execute(&s.st.db).await.unwrap();
    s.days_ago(id, 8).await;
    s.round().await;
    assert_eq!(s.episode(id).await["downloaded"], false);
}

#[tokio::test]
async fn a_finished_episode_among_the_newest_isnt_fetched_over_and_over() {
    let (s, h, ids) = weekly(|c| c.podcast_keep = 3).await;
    wait_for(async || s.episodes().await.iter().all(|e| e["downloaded"] == true), "the newest three saved").await;
    s.finished(&ids[2], 8).await;
    for _ in 0..4 {
        s.round().await;
    }
    assert_eq!(h.fetched.load(SeqCst), 3, "each once");
    assert_eq!(s.episode(&ids[2]).await["downloaded"], false, "played over a week ago: gone");
    assert_eq!(s.episode(&ids[1]).await["downloaded"], true);
}

#[tokio::test]
async fn an_episode_heard_again_goes_on_where_you_stopped() {
    let (s, _h, ids) = weekly(|_| {}).await;
    for (id, how) in [(&ids[0], "setPodcastProgress"), (&ids[1], "createBookmark")] {
        s.finished(id, 3).await;
        // tapped by mistake: still played
        s.ok(how, &[("id", id), ("position", "8000")]).await;
        assert_eq!(s.episode(id).await["played"], true);
        // twenty minutes of it
        s.ok(how, &[("id", id), ("position", "1200000")]).await;
        let e = s.episode(id).await;
        assert_eq!((e["position"].as_i64(), e["played"].as_bool()), (Some(1_200_000), Some(false)), "{how}");
    }
    assert_eq!(s.ok("getBookmarks", &[]).await["bookmarks"]["bookmark"].as_array().unwrap().len(), 2);
    // marked played while it plays: the app goes on sending its place, and it stays played
    let id = ids[2].as_str();
    s.ok("setPodcastProgress", &[("id", id), ("position", "600000")]).await;
    s.ok("setPodcastProgress", &[("id", id), ("played", "true")]).await;
    s.ok("setPodcastProgress", &[("id", id), ("position", "615000")]).await;
    assert_eq!(s.episode(id).await["played"], true);
}

#[test]
fn loosely_written_feeds_are_read() {
    let good = feed("http://x", &[("a", "Tue, 10 Nov 2026 08:00:00 +0000")]);
    let decl = r#"<?xml version="1.0"?>"#;
    let with = |doctype: &str| good.replace(decl, &format!("{decl}{doctype}"));
    for (what, xml) in [
        ("a byte-order mark", format!("\u{feff}{good}")),
        ("an empty line first", format!("\r\n{good}")),
        ("a doctype", with("<!DOCTYPE rss>")),
        ("a doctype with names of its own", with("\n<!-- made by -->\n<!DOCTYPE rss [<!ENTITY nbsp \"&#160;\">]>")),
        ("Netscape's doctype", with(r#"<!DOCTYPE rss PUBLIC "-//Netscape Communications//DTD RSS 0.91//EN" "http://my.netscape.com/publish/formats/rss-0.91.dtd">"#)),
    ] {
        assert_eq!(parse_feed("http://x/f", &xml).map(|f| f.episodes.len()).ok(), Some(1), "{what}");
    }
    let title = |t: &str| parse_feed("http://x/f", &good.replace("<title>Show", &format!("<title>{t}"))).unwrap().title;
    assert_eq!(title("Caf&eacute;&nbsp;&mdash; Q & A &amp; more"), "Café\u{a0}— Q & A & more");
    assert_eq!(title("<![CDATA[Q & A &nbsp;]]>"), "Q & A &nbsp;");
    assert!(parse_feed("http://x/f", "<html><body>Not found & gone</body></html>").is_err());
    // made to end the server (each tag inside another takes some of its stack), as it is or once it's put right
    let deep = format!("{}{}", "<a>".repeat(100_000), "</a>".repeat(100_000));
    for d in [deep.clone(), format!("&nbsp;{deep}")] {
        assert!(parse_feed("http://x/f", &good.replace("<title>Show", &format!("{d}<title>Show"))).is_err());
    }
}

#[test]
fn episode_dates_are_read_however_they_are_written() {
    let at = |d: &str| parse_feed("http://x/f", &feed("http://x", &[("a", d)])).unwrap().episodes[0].published;
    let eight = 1_794_297_600; // 10 Nov 2026 08:00 UTC
    for (d, want) in [
        ("Tue, 10 Nov 2026 08:00:00 +0000", eight),
        ("Tue, 10 Nov 2026 08:00:00 GMT", eight),
        ("Tue, 10 Nov 2026 08:00:00 UTC", eight),
        ("Tue, 10 Nov 2026 08:00:00 EST", eight + 5 * 3600),
        ("Tue, 10 Nov 2026 09:00:00 CET", eight),
        ("Tue, 10 Nov 2026 09:00:00 BST", eight),
        ("Tue, 10 Nov 2026 10:00:00 CEST", eight),
        ("Tue, 10 November 2026 08:00:00 +0000", eight),
        ("Tuesday, 10 Nov 2026 08:00:00 +0000", eight),
        ("Tue, 10 Nov 2026 13:30:00 +05:30", eight),
        ("Tue, 10 Nov 2026 05:00:00 GMT-3", eight),
        ("Wed, 10 Nov 2026 08:00:00 +0000", eight), // it was a Tuesday
        ("Tue, 10 Nov 2026 08:00:00", eight),
        ("10 Nov 2026 08:00", eight),
        ("10 Nov 2026", eight - 8 * 3600),
        ("2026-11-10T08:00:00Z", eight),
        ("2026-11-10T09:00:00+01:00", eight),
        ("2026-11-10 08:00:00", eight),
        ("2026-11-10", eight - 8 * 3600),
        ("Tue, 10 Nov 2026 08:00:00 +9223372036854775807:00", eight),
        ("soon", 0),
        ("99 Nov 2026 08:00:00 +0000", 0),
    ] {
        assert_eq!(at(d), want, "{d}");
    }
    assert_eq!(at("Tue, 08 Sept 2026 08:00:00 +0000"), at("Tue, 08 Sep 2026 08:00:00 +0000"));
}

#[tokio::test]
async fn an_episode_whose_date_couldnt_be_read_gets_its_place_back() {
    let h = host(&[("new", "a while ago"), ("old", "Fri, 09 Jan 2026 08:00:00 GMT")], false).await;
    let s = Server::start(|_| {}).await;
    s.ok("createPodcastChannel", &[("url", &format!("{}/feed.xml", h.base))]).await;
    let titles = async || s.episodes().await.iter().map(|e| e["title"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(titles().await, ["old", "new"]);
    // the show puts its feed right: the date follows
    *h.feed.lock().unwrap() = feed(&h.base, &[("new", "Wed, 08 Jul 2026 07:00:00 GMT"), ("old", "Fri, 09 Jan 2026 08:00:00 GMT")]);
    podcasts::refresh(&s.st, None).await;
    assert_eq!(titles().await, ["new", "old"]);
    // one that comes out later without a date is dated when it was first seen, and stays there
    let eps = [("newest", ""), ("new", "Wed, 08 Jul 2026 07:00:00 GMT"), ("old", "Fri, 09 Jan 2026 08:00:00 GMT")];
    *h.feed.lock().unwrap() = feed(&h.base, &eps);
    podcasts::refresh(&s.st, None).await;
    assert_eq!(titles().await, ["newest", "new", "old"]);
    sqlx::query("UPDATE episode SET published_at = published_at - 86400 WHERE title = 'newest'").execute(&s.st.db).await.unwrap();
    let was = s.episodes().await[0]["publishDate"].clone();
    podcasts::refresh(&s.st, None).await;
    assert_eq!(s.episodes().await[0]["publishDate"], was);
}

#[tokio::test]
async fn a_show_removed_while_its_episodes_are_saved_leaves_nothing_behind() {
    let days = ["Fri, 13 Nov 2026 08:00:00 GMT", "Thu, 12 Nov 2026 08:00:00 GMT", "Wed, 11 Nov 2026 08:00:00 GMT"];
    let h = host(&[("a", days[0]), ("b", days[1]), ("c", days[2])], true).await;
    let s = Server::start(|_| {}).await;
    let r = s.ok("createPodcastChannel", &[("url", &format!("{}/feed.xml", h.base))]).await;
    let show = r["podcastChannel"]["id"].as_str().unwrap().to_string();
    for e in s.episodes().await {
        s.ok("downloadPodcastEpisode", &[("id", e["id"].as_str().unwrap())]).await;
    }
    tokio::spawn(podcasts::worker(s.st.clone()));
    let dir = s.folder().join("Show");
    wait_for(async || dir.join("2026-11-13 a.part").is_file(), "the first download under way").await;
    s.ok("deletePodcastChannel", &[("id", &show)]).await;
    h.gate.add_permits(1000);
    wait_for(async || !dir.join("2026-11-13 a.part").is_file(), "the download over").await;
    for _ in 0..2 {
        s.round().await;
    }
    assert!(!dir.exists(), "left behind: {:?}", std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect::<Vec<_>>());
    assert_eq!(h.fetched.load(SeqCst), 1, "the others aren't fetched any more");
}
