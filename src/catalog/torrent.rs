//! A torrent as a place to hear a song from (instant.rs), where YouTube Music doesn't have it: Prowlarr is asked
//! for the song's album, the best-seeded release is added to qBittorrent, and of it only the song's file is
//! fetched, in order from its first piece. What has arrived of that file is played, as a Soulseek download is.
//!
//! Nothing of it is kept. The torrent goes from qBittorrent, with its files, a few minutes after it was last played
//! from (while it's there, the album's next song starts sooner). Only torrents Conductor added are ever touched:
//! they carry the tag `conductor`, and those a run that ended badly left behind go when the next one starts.
//! Releases from private trackers are never used: taking one file and leaving is against their rules.
//!
//! The kill switch (`downloads_require_vpn`) holds here too: nothing is added while the VPN check fails.

use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use reqwest::{StatusCode, header};
use serde_json::{Value, json};
use tracing::{info, warn};

use super::{
    acquire::{self, Req},
    text::{clean_album, clean_title, norm},
};
use crate::{api::AppState, config::Config};

/// The tag Conductor's torrents carry in qBittorrent: only those are ever removed.
pub const TAG: &str = "conductor";
/// The releases tried for a song, best-seeded first.
const TRIES: usize = 3;
/// What Prowlarr found is good for this long (an album's next songs don't ask again).
const FOUND_SECS: u64 = 600;
/// A torrent stays in qBittorrent this long after it was last played from.
const IDLE_SECS: u64 = 300;
/// A torrent that shows up in qBittorrent this long after it was added is still removed (nobody plays from it).
const STRAY_SECS: u64 = 600;
/// A torrent's list of files is waited for this long (a magnet link's comes from the people who have it).
const META_SECS: u64 = 45;
/// ...and the song's first part this long.
const FIRST_SECS: u64 = 75;
/// At most this many songs are fetched from torrents at once.
const AT_ONCE: usize = 3;
/// A release bigger than this isn't taken (its list of files alone takes long).
const MAX_SIZE: u64 = 8 << 30;

/// One release Prowlarr found.
#[derive(Debug)]
pub struct Release {
    pub guid: String,
    pub title: String,
    /// where its .torrent or magnet link is had from (Prowlarr's own link to it)
    link: String,
    pub seeders: i64,
    /// it didn't work (nobody gave it, qBittorrent wouldn't take it): not tried again while it's remembered
    bad: AtomicBool,
    /// the songs that turned out not to be in it
    without: Mutex<HashSet<String>>,
}

/// What Prowlarr found for one search, best first.
type Found = Arc<Vec<Arc<Release>>>;

/// A torrent of Conductor's in qBittorrent.
struct Held {
    hash: String,
    guid: String,
    users: AtomicUsize,
    idle: Mutex<Instant>,
    /// its files, once they're known (and none of them fetched until a song is asked for)
    meta: tokio::sync::Mutex<Option<Arc<Meta>>>,
    /// goes as soon as nobody plays from it
    bad: AtomicBool,
}

/// Someone plays from the torrent: it stays in qBittorrent.
struct Use(Arc<Held>);

impl Use {
    fn of(h: &Arc<Held>) -> Self {
        h.users.fetch_add(1, Ordering::SeqCst);
        Use(h.clone())
    }
}

impl Drop for Use {
    fn drop(&mut self) {
        *self.0.idle.lock().unwrap() = Instant::now();
        self.0.users.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct Torrents {
    http: reqwest::Client,
    /// qBittorrent's sign-in
    cookie: Mutex<Option<String>>,
    found: Mutex<HashMap<String, (Instant, Found)>>,
    held: Mutex<HashMap<String, Arc<Held>>>,
    /// since when there may be a torrent of Conductor's in qBittorrent that isn't in `held`: one was added (and may
    /// show up later than it's waited for, or nobody waits any more), or one wasn't removed
    stray: Mutex<Option<Instant>>,
    /// one torrent is added at a time (which one is new in qBittorrent's list is then plain)
    adding: tokio::sync::Mutex<()>,
    slots: Arc<tokio::sync::Semaphore>,
    /// what's wrong with (Prowlarr, qBittorrent), as last seen
    wrong: Mutex<[Option<String>; 2]>,
}

impl Default for Torrents {
    fn default() -> Self {
        Self {
            // (redirects are followed by hand: Prowlarr answers with one for a magnet link)
            http: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(45)).build().expect("http client"),
            cookie: Mutex::default(),
            found: Mutex::default(),
            held: Mutex::default(),
            stray: Mutex::default(),
            adding: tokio::sync::Mutex::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(AT_ONCE)),
            wrong: Mutex::default(),
        }
    }
}

struct Setup<'a> {
    prowlarr: &'a str,
    key: &'a str,
    qbit: &'a str,
    /// where the torrents' files are, as Conductor sees it
    folder: &'a Path,
    /// ...and as qBittorrent does
    save: String,
}

fn setup(cfg: &Config) -> Option<Setup<'_>> {
    let folder = cfg.qbittorrent_downloads.as_deref()?;
    Some(Setup {
        prowlarr: cfg.prowlarr_url.as_deref()?.trim_end_matches('/'),
        key: cfg.prowlarr_api_key.as_deref()?,
        qbit: cfg.qbittorrent_url.as_deref()?.trim_end_matches('/'),
        folder,
        save: cfg.qbittorrent_save_path.clone().unwrap_or_else(|| folder.to_string_lossy().into_owned()),
    })
}

fn the_setup(st: &AppState) -> Result<Setup<'_>> {
    setup(&st.cfg).ok_or_else(|| anyhow!("torrents aren't set up (prowlarr_url, prowlarr_api_key, qbittorrent_url, qbittorrent_downloads)"))
}

/// Prowlarr, qBittorrent and the folder between them are all named.
pub fn set_up(cfg: &Config) -> bool {
    setup(cfg).is_some()
}

/// A song can be looked for in torrents now.
pub fn ready(st: &AppState) -> bool {
    st.cfg.instant_play && set_up(&st.cfg) && !crate::vpn::paused(st)
}

/// What's wrong with Prowlarr or qBittorrent, as last seen. None: nothing.
pub fn problem(st: &AppState) -> Option<String> {
    st.torrents.wrong.lock().unwrap().iter().flatten().next().cloned()
}

fn said(st: &AppState, which: usize, wrong: Option<String>) {
    st.torrents.wrong.lock().unwrap()[which] = wrong;
}

fn pace(st: &AppState, ms: u64) -> Duration {
    Duration::from_millis(if st.cfg.slskd_fast_test { 20 } else { ms })
}

// ───────────── Prowlarr ─────────────

async fn prowlarr(st: &AppState, path: &str, query: &[(&str, &str)]) -> Result<Value> {
    let s = the_setup(st)?;
    let got = async {
        let resp = st.torrents.http.get(format!("{}/api/v1/{path}", s.prowlarr)).header("X-Api-Key", s.key).query(query).send().await;
        let resp = resp.map_err(|e| anyhow!("Prowlarr doesn't answer ({})", e.without_url()))?;
        match resp.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => bail!("Prowlarr doesn't take the key (prowlarr_api_key)"),
            status if !status.is_success() => bail!("Prowlarr answered {status}"),
            _ => Ok(resp.json::<Value>().await?),
        }
    }
    .await;
    said(st, 0, got.as_ref().err().map(|e| format!("{e:#}")));
    got
}

/// The releases a song may be in, of what Prowlarr found: torrents from public trackers that someone has, named
/// after the artist and the album (or the song), the one most have first.
pub fn rank(r: &Req, found: &[Value], public: &HashSet<i64>) -> Vec<Release> {
    let artists = r.artists();
    let title = norm(&clean_title(&r.title));
    let mut seen = HashSet::new();
    let mut out: Vec<Release> = found
        .iter()
        .filter_map(|v| {
            let name = v["title"].as_str()?;
            let seeders = v["seeders"].as_i64().unwrap_or(0);
            let link = [&v["downloadUrl"], &v["magnetUrl"]].into_iter().find_map(|l| l.as_str().filter(|l| !l.is_empty()))?;
            let guid = v["guid"].as_str().filter(|g| !g.is_empty()).unwrap_or(link);
            let fits = v["protocol"].as_str().is_some_and(|p| p.eq_ignore_ascii_case("torrent"))
                && public.contains(&v["indexerId"].as_i64()?)
                && seeders >= 1
                && v["size"].as_u64().unwrap_or(0) <= MAX_SIZE
                && acquire::artist_in(&artists, name)
                && match acquire::same_album(r, &format!("{name}/")) {
                    Some(false) => !title.is_empty() && norm(name).contains(&title), // (the song's own single)
                    _ => true,
                };
            (fits && seen.insert(guid.to_string())).then(|| Release {
                guid: guid.to_string(),
                title: name.to_string(),
                link: link.to_string(),
                seeders,
                bad: AtomicBool::new(false),
                without: Mutex::default(),
            })
        })
        .collect();
    out.sort_by_key(|x| std::cmp::Reverse(x.seeders));
    out
}

/// What Prowlarr has for the song: its album's releases, else the song's own.
async fn search(st: &AppState, r: &Req) -> Result<Found> {
    let artist = r.artists().into_iter().next().unwrap_or_default();
    let mut asks = vec![];
    if acquire::same_album(r, "").is_some() {
        asks.push(format!("{artist} {}", clean_album(&r.album)));
    }
    asks.push(format!("{artist} {}", clean_title(&r.title)));
    let mut public = None;
    let mut last = Arc::new(vec![]);
    for ask in asks {
        let known = st.torrents.found.lock().unwrap().get(&ask).filter(|(at, _)| at.elapsed() < Duration::from_secs(FOUND_SECS)).map(|(_, f)| f.clone());
        last = match known {
            Some(f) => f,
            None => {
                if public.is_none() {
                    let all = prowlarr(st, "indexer", &[]).await?;
                    let open = |i: &&Value| i["privacy"].as_str().is_some_and(|p| p.eq_ignore_ascii_case("public"));
                    public = Some(all.as_array().into_iter().flatten().filter(open).filter_map(|i| i["id"].as_i64()).collect::<HashSet<i64>>());
                }
                let got = prowlarr(st, "search", &[("query", ask.as_str()), ("type", "search"), ("categories", "3000"), ("limit", "100")]).await?;
                let ranked = rank(r, got.as_array().map(Vec::as_slice).unwrap_or(&[]), public.as_ref().expect("asked above"));
                let f = Arc::new(ranked.into_iter().map(Arc::new).collect::<Vec<_>>());
                let mut all = st.torrents.found.lock().unwrap();
                all.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(FOUND_SECS));
                all.insert(ask, (Instant::now(), f.clone()));
                f
            }
        };
        if !last.is_empty() {
            break;
        }
    }
    Ok(last)
}

// ───────────── qBittorrent ─────────────

enum Sent<'a> {
    Get(&'a [(&'a str, &'a str)]),
    Form(&'a [(&'a str, &'a str)]),
    /// a form with a .torrent file
    Upload(&'a [(&'a str, &'a str)], &'a [u8]),
}

/// qBittorrent is there and doesn't let Conductor in.
#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

async fn sign_in(st: &AppState, s: &Setup<'_>) -> Result<()> {
    let (Some(user), Some(pass)) = (st.cfg.qbittorrent_username.as_deref(), st.cfg.qbittorrent_password.as_deref()) else {
        return Err(Refused("qBittorrent wants a sign-in (qbittorrent_username, qbittorrent_password)".into()).into());
    };
    let resp = st.torrents.http.post(format!("{}/api/v2/auth/login", s.qbit)).form(&[("username", user), ("password", pass)]).send().await;
    let resp = resp.map_err(|e| anyhow!("qBittorrent doesn't answer ({})", e.without_url()))?;
    let cookie = resp.headers().get(header::SET_COOKIE).and_then(|v| v.to_str().ok()).and_then(|v| v.split(';').next()).map(|c| c.trim().to_string());
    let ok = resp.status().is_success() && resp.text().await.unwrap_or_default().trim() != "Fails.";
    match cookie.filter(|c| ok && c.contains('=')) {
        Some(c) => *st.torrents.cookie.lock().unwrap() = Some(c),
        None => return Err(Refused("qBittorrent doesn't take the sign-in (qbittorrent_username, qbittorrent_password)".into()).into()),
    }
    Ok(())
}

/// One call of qBittorrent's API: its answer, whatever it is (signed in first where it asks for that).
async fn qbit(st: &AppState, path: &str, sent: Sent<'_>) -> Result<(StatusCode, String)> {
    let s = the_setup(st)?;
    let got = async {
        for again in [true, false] {
            let url = format!("{}/api/v2/{path}", s.qbit);
            let mut rq = match &sent {
                Sent::Get(q) => st.torrents.http.get(url).query(q),
                Sent::Form(f) => st.torrents.http.post(url).form(f),
                Sent::Upload(f, torrent) => {
                    let file = reqwest::multipart::Part::bytes(torrent.to_vec()).file_name("song.torrent").mime_str("application/x-bittorrent")?;
                    let form = f.iter().fold(reqwest::multipart::Form::new(), |form, (k, v)| form.text(k.to_string(), v.to_string()));
                    st.torrents.http.post(url).multipart(form.part("torrents", file))
                }
            };
            if let Some(c) = st.torrents.cookie.lock().unwrap().clone() {
                rq = rq.header(header::COOKIE, c);
            }
            let resp = rq.send().await.map_err(|e| anyhow!("qBittorrent doesn't answer ({})", e.without_url()))?;
            let status = resp.status();
            if matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED) && again {
                sign_in(st, &s).await?;
                continue;
            }
            if matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED) {
                return Err(Refused(format!("qBittorrent refuses Conductor ({status})")).into());
            }
            return Ok((status, resp.text().await?));
        }
        unreachable!("the second answer is returned, or an error")
    }
    .await;
    said(st, 1, got.as_ref().err().map(|e| format!("{e:#}")));
    got
}

async fn qbit_json(st: &AppState, path: &str, hash: &str) -> Result<Value> {
    let (status, text) = qbit(st, path, Sent::Get(&[("hash", hash)])).await?;
    match status {
        StatusCode::NOT_FOUND => bail!("the torrent is gone from qBittorrent"),
        s if !s.is_success() => bail!("qBittorrent answered {s} ({path})"),
        _ => Ok(serde_json::from_str(&text)?),
    }
}

/// Conductor's torrents in qBittorrent: the ones that carry its tag.
async fn tagged(st: &AppState) -> Result<HashSet<String>> {
    let (status, text) = qbit(st, "torrents/info", Sent::Get(&[("tag", TAG)])).await?;
    if !status.is_success() {
        bail!("qBittorrent answered {status} (torrents/info)");
    }
    let all: Value = serde_json::from_str(&text)?;
    // (each one's own tags are looked at: a qBittorrent that doesn't know `tag` answers with every torrent there is)
    let ours = |t: &&Value| t["tags"].as_str().is_some_and(|tags| tags.split(',').any(|x| x.trim() == TAG));
    Ok(all.as_array().into_iter().flatten().filter(ours).filter_map(|t| t["hash"].as_str().map(String::from)).collect())
}

async fn remove(st: &AppState, hashes: &[String]) -> Result<()> {
    let (status, _) = qbit(st, "torrents/delete", Sent::Form(&[("hashes", hashes.join("|").as_str()), ("deleteFiles", "true")])).await?;
    if !status.is_success() {
        bail!("qBittorrent answered {status} (torrents/delete)");
    }
    Ok(())
}

/// Conductor's torrents that nobody knows of (`Torrents::stray`) go from qBittorrent, as soon as they're there and
/// it lets them go.
async fn sweep(st: &AppState) {
    let t = &st.torrents;
    let Some(since) = *t.stray.lock().unwrap() else { return };
    let Ok(_one) = t.adding.try_lock() else { return }; // (one being added now isn't in `held` yet)
    let all = match tagged(st).await {
        Ok(all) => all,
        Err(e) => {
            // (not asked again and again then: after five wrong passwords it locks this address out, and with it whoever
            // else comes from there, for an hour. A restart, or the next torrent, looks again)
            if e.is::<Refused>() {
                *t.stray.lock().unwrap() = None;
            }
            return;
        }
    };
    let strays: Vec<String> = all.into_iter().filter(|h| !t.held.lock().unwrap().contains_key(h)).collect();
    if !strays.is_empty() {
        if let Err(e) = remove(st, &strays).await {
            tracing::debug!("torrents nobody plays from stay in qBittorrent: {e:#}");
            return;
        }
        info!(torrents = strays.len(), "removed from qBittorrent: nobody plays from them");
    }
    let mut stray = t.stray.lock().unwrap();
    if *stray == Some(since) && since.elapsed() > Duration::from_secs(if st.cfg.slskd_fast_test { 10 } else { STRAY_SECS }) {
        *stray = None;
    }
}

/// What qBittorrent is given for a release: a link it fetches itself, or the .torrent file.
enum Source {
    Url(String),
    File(Vec<u8>),
}

/// Prowlarr's link to a release, followed: it gives the .torrent file, or sends on to a magnet link.
async fn source(st: &AppState, link: &str) -> Result<Source> {
    let mut link = link.to_string();
    for _ in 0..4 {
        if link.starts_with("magnet:") {
            return Ok(Source::Url(link));
        }
        let at = reqwest::Url::parse(&link)?;
        let resp = st.torrents.http.get(at.clone()).send().await.map_err(|e| anyhow!("Prowlarr didn't give the torrent ({})", e.without_url()))?;
        if resp.status().is_redirection() {
            let to = resp.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).ok_or_else(|| anyhow!("Prowlarr sent on to nowhere"))?;
            if to.starts_with("magnet:") {
                return Ok(Source::Url(to.to_string()));
            }
            let to = at.join(to)?;
            if (to.host_str(), to.port_or_known_default()) != (at.host_str(), at.port_or_known_default()) {
                return Ok(Source::Url(to.into())); // the tracker's own site: qBittorrent goes there, over its connection
            }
            link = to.into();
            continue;
        }
        if !resp.status().is_success() {
            bail!("Prowlarr didn't give the torrent ({})", resp.status());
        }
        let file = resp.bytes().await?;
        if file.first() != Some(&b'd') || file.len() > 32 << 20 {
            bail!("what Prowlarr gave isn't a torrent");
        }
        return Ok(Source::File(file.to_vec()));
    }
    bail!("Prowlarr's link to the torrent led in circles")
}

/// The release as a torrent in qBittorrent: the one that's there from an earlier song, or added now. None:
/// qBittorrent wouldn't take it (it has that torrent already, as someone's own: that one is never touched).
async fn hold(st: &AppState, rel: &Release) -> Result<Option<Use>> {
    let t = &st.torrents;
    let _one = t.adding.lock().await;
    let there = t.held.lock().unwrap().values().find(|h| h.guid == rel.guid && !h.bad.load(Ordering::Relaxed)).map(Use::of);
    if there.is_some() {
        return Ok(there);
    }
    let s = the_setup(st)?;
    let before = tagged(st).await?;
    let fields = [
        ("savepath", s.save.as_str()),
        ("tags", TAG),
        ("sequentialDownload", "true"),
        // (whatever qBittorrent's own settings say: this one starts, at once, where it's told to)
        ("autoTMM", "false"),
        ("useDownloadPath", "false"),
        ("stopped", "false"),
        ("paused", "false"),
        ("stopCondition", "None"),
        ("contentLayout", "Original"),
        ("addToTopOfQueue", "true"),
    ];
    let from = source(st, &rel.link).await?;
    *t.stray.lock().unwrap() = Some(Instant::now()); // (before it's asked: whoever wanted it may be gone when it answers)
    let (status, text) = match from {
        Source::Url(url) => {
            let mut f = fields.to_vec();
            f.push(("urls", url.as_str()));
            qbit(st, "torrents/add", Sent::Form(&f)).await?
        }
        Source::File(file) => qbit(st, "torrents/add", Sent::Upload(&fields, &file)).await?,
    };
    if !status.is_success() || text.trim() == "Fails." {
        return Ok(None);
    }
    // which one it is: qBittorrent says (5.2 on), or it's the one that's new among Conductor's
    let mut hash = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["added_torrent_ids"][0].as_str().map(String::from));
    let t0 = Instant::now();
    while hash.is_none() && t0.elapsed() < Duration::from_secs(if st.cfg.slskd_fast_test { 2 } else { 20 }) {
        hash = tagged(st).await?.into_iter().find(|h| !before.contains(h));
        if hash.is_none() {
            tokio::time::sleep(pace(st, 500)).await;
        }
    }
    let Some(hash) = hash else { return Ok(None) };
    let h = Arc::new(Held {
        hash: hash.clone(),
        guid: rel.guid.clone(),
        users: AtomicUsize::new(0),
        idle: Mutex::new(Instant::now()),
        meta: tokio::sync::Mutex::default(),
        bad: AtomicBool::new(false),
    });
    let u = Use::of(&h);
    t.held.lock().unwrap().insert(hash, h);
    Ok(Some(u))
}

/// A file of a torrent, and where it lies in it.
#[derive(Debug, Clone, PartialEq)]
pub struct TFile {
    pub index: i64,
    /// its path in the torrent, as qBittorrent saves it under the torrent's folder
    pub name: String,
    pub size: u64,
    /// its first and last piece
    pub first: u64,
    pub last: u64,
    /// the bytes before it in the torrent, when the files lie end to end (`Meta::exact`)
    pub offset: u64,
}

#[derive(Debug)]
pub struct Meta {
    pub files: Vec<TFile>,
    pub piece: u64,
    /// every file's place is known to the byte: they lie end to end, as qBittorrent lists them. (Not so in a
    /// torrent with padding between its files, which qBittorrent doesn't list: there, only whole pieces count.)
    pub exact: bool,
}

impl Meta {
    /// From qBittorrent's `torrents/files` and `torrents/properties`. None: they don't say where the pieces are.
    pub fn new(files: &Value, props: &Value) -> Option<Meta> {
        let piece = props["piece_size"].as_u64().filter(|p| *p > 0)?;
        let (mut at, mut exact) = (0u64, true);
        let mut out = vec![];
        for (i, f) in files.as_array()?.iter().enumerate() {
            let size = f["size"].as_u64().unwrap_or(0);
            let (first, last) = match (f["piece_range"][0].as_u64(), f["piece_range"][1].as_u64()) {
                (Some(a), Some(b)) if b >= a => (a, b),
                _ if size == 0 => (0, 0),
                _ => return None,
            };
            if size > 0 && (at / piece != first || (at + size - 1) / piece != last) {
                exact = false;
            }
            out.push(TFile { index: f["index"].as_i64().unwrap_or(i as i64), name: f["name"].as_str()?.to_string(), size, first, last, offset: at });
            at += size;
        }
        exact &= props["total_size"].as_u64() == Some(at) && props["pieces_num"].as_u64() == Some(at.div_ceil(piece));
        Some(Meta { files: out, piece, exact })
    }
}

/// How much of a file is here to read from its beginning, by the torrent's pieces (2: downloaded and checked).
/// Never by the file's own length: qBittorrent may make it full-size before anything has arrived.
pub fn there(states: &[u8], f: &TFile, piece: u64, exact: bool) -> u64 {
    let n = (f.first..=f.last).take_while(|i| states.get(*i as usize) == Some(&2)).count() as u64;
    if n == f.last - f.first + 1 {
        f.size
    } else if exact {
        ((f.first + n) * piece).saturating_sub(f.offset).min(f.size)
    } else {
        // (it begins somewhere in its first piece: all but one piece's worth of what's here is surely its own)
        (n.saturating_sub(1) * piece).min(f.size)
    }
}

/// The song's file among a torrent's: named as the song is, of a kind that plays while it arrives.
pub fn choose<'a>(r: &Req, release: &str, files: &'a [TFile]) -> Option<&'a TFile> {
    let secs = r.duration_ms as f64 / 1000.0;
    files
        .iter()
        .filter_map(|f| {
            // (the names are a stranger's: one that leads out of the torrent's folder isn't read)
            if f.size == 0 || !Path::new(&f.name).components().all(|c| matches!(c, Component::Normal(_))) {
                return None;
            }
            let ext = f.name.rsplit('.').next().unwrap_or("").to_lowercase();
            if !super::instant::LIVE_KINDS.contains(&ext.as_str()) {
                return None;
            }
            // its size against the song's length: a cut or a sample isn't it; an MP3 of any fair quality will do to
            // hear it by (the copy to keep comes from elsewhere)
            let kbps = if secs > 0.0 { f.size as f64 * 8.0 / secs / 1000.0 } else { 320.0 };
            if kbps < 150.0 {
                return None;
            }
            let as_found = json!({ "filename": format!("{release}/{}", f.name), "extension": ext, "bitRate": 320 });
            let score = acquire::score_file(r, &json!({ "username": "", "hasFreeUploadSlot": true }), &as_found, &[])?;
            Some((score, f))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.index.cmp(&a.1.index)))
        .map(|(_, f)| f)
}

/// The torrent's files, once the people who have it gave their list; from then on none is fetched but the ones
/// asked for.
async fn meta(st: &AppState, h: &Held) -> Result<Arc<Meta>> {
    let mut known = h.meta.lock().await;
    if let Some(m) = &*known {
        return Ok(m.clone());
    }
    let t0 = Instant::now();
    let files = loop {
        let files = qbit_json(st, "torrents/files", &h.hash).await?;
        if files.as_array().is_some_and(|f| !f.is_empty()) {
            break files;
        }
        if t0.elapsed() > Duration::from_secs(if st.cfg.slskd_fast_test { 2 } else { META_SECS }) {
            bail!("nobody gave the torrent's list of files in {META_SECS} seconds");
        }
        tokio::time::sleep(pace(st, 500)).await;
    };
    let props = qbit_json(st, "torrents/properties", &h.hash).await?;
    let m = Arc::new(Meta::new(&files, &props).ok_or_else(|| anyhow!("qBittorrent doesn't say where the torrent's pieces are (it's too old)"))?);
    let all = m.files.iter().map(|f| f.index.to_string()).collect::<Vec<_>>().join("|");
    let (status, _) = qbit(st, "torrents/filePrio", Sent::Form(&[("hash", h.hash.as_str()), ("id", all.as_str()), ("priority", "0")])).await?;
    if !status.is_success() {
        bail!("qBittorrent answered {status} (torrents/filePrio)");
    }
    *known = Some(m.clone());
    Ok(m)
}

/// A song's file in a torrent, arriving: read from `file` as far as `have` says.
pub struct Started {
    /// the release it's from
    pub release: String,
    pub ext: String,
    pub size: u64,
    /// the file as Conductor sees it
    pub file: PathBuf,
    hash: String,
    f: TFile,
    piece: u64,
    exact: bool,
    asked: Option<Instant>,
    /// how much was here the time before last, and last time
    seen: [u64; 2],
    _use: Use,
    _slot: Option<tokio::sync::OwnedSemaphorePermit>,
}

impl Started {
    /// How much of the file is here to read from its beginning. A piece counts once qBittorrent has said twice
    /// that it has it: what it has checked a moment ago may not be in the file yet.
    pub async fn have(&mut self, st: &AppState) -> Result<u64> {
        if self.asked.is_none_or(|t| t.elapsed() >= pace(st, 700)) {
            let states: Vec<u8> = serde_json::from_value(qbit_json(st, "torrents/pieceStates", &self.hash).await?)?;
            self.seen = [self.seen[1], there(&states, &self.f, self.piece, self.exact)];
            self.asked = Some(Instant::now());
        }
        Ok(self.seen[0].min(self.seen[1]))
    }
}

async fn from(st: &AppState, r: &Req, rel: &Release) -> Result<Started> {
    let Some(u) = hold(st, rel).await? else { bail!("qBittorrent didn't take it (it may have that torrent already)") };
    let held = u.0.clone();
    let started = async {
        let m = meta(st, &held).await?;
        let Some(f) = choose(r, &rel.title, &m.files) else {
            rel.without.lock().unwrap().insert(r.key.clone());
            bail!("the song isn't in it");
        };
        let id = f.index.to_string();
        let fields = [("hash", held.hash.as_str()), ("id", id.as_str()), ("priority", "1")];
        let (status, _) = qbit(st, "torrents/filePrio", Sent::Form(&fields)).await?;
        if !status.is_success() {
            bail!("qBittorrent answered {status} (torrents/filePrio)");
        }
        let mut s = Started {
            release: rel.title.clone(),
            ext: f.name.rsplit('.').next().unwrap_or("").to_lowercase(),
            size: f.size,
            file: PathBuf::new(),
            hash: held.hash.clone(),
            f: f.clone(),
            piece: m.piece,
            exact: m.exact,
            asked: None,
            seen: [0, 0],
            _use: u,
            _slot: None,
        };
        // its first part
        let (first, t0) = (super::instant::LIVE_FIRST.min(f.size), Instant::now());
        while s.have(st).await? < first {
            if t0.elapsed() > Duration::from_secs(if st.cfg.slskd_fast_test { 5 } else { FIRST_SECS }) {
                bail!("nothing of the song came in {FIRST_SECS} seconds");
            }
            tokio::time::sleep(pace(st, 200)).await;
        }
        // the file: as it's named, or with qBittorrent's ending for one that isn't whole yet
        let folder = the_setup(st)?.folder;
        let named = folder.join(&f.name);
        let unfinished = PathBuf::from(format!("{}.!qB", named.display()));
        s.file = [named, unfinished].into_iter().find(|p| p.is_file()).ok_or_else(|| {
            anyhow!("the song's file isn't in {} (qbittorrent_downloads must be the folder qbittorrent_save_path is to qBittorrent)", folder.display())
        })?;
        Ok(s)
    }
    .await;
    if started.is_err() && !rel.without.lock().unwrap().contains(&r.key) {
        held.bad.store(true, Ordering::Relaxed); // (nobody gave it: it goes from qBittorrent now, not in a few minutes)
    }
    started
}

/// The song from a torrent: found, added, and its first part here. `after`: not added to qBittorrent before this
/// long has passed (a Soulseek download that begins meanwhile is heard instead; looking in Prowlarr costs nothing).
pub async fn begin(st: &AppState, r: &Req, after: Duration) -> Result<Started> {
    let t0 = Instant::now();
    let slot = st.torrents.slots.clone().acquire_owned().await?;
    let found = search(st, r).await?;
    let fit = |c: &&Arc<Release>| !c.bad.load(Ordering::Relaxed) && !c.without.lock().unwrap().contains(&r.key);
    let tries: Vec<Arc<Release>> = found.iter().filter(fit).take(TRIES).cloned().collect();
    if tries.is_empty() {
        bail!("no torrent of it was found");
    }
    if let Some(rest) = after.checked_sub(t0.elapsed()) {
        tokio::time::sleep(rest).await;
    }
    let mut why = vec![];
    for c in tries {
        if crate::vpn::paused(st) {
            bail!("the VPN is down");
        }
        match from(st, r, &c).await {
            Ok(mut s) => {
                s._slot = Some(slot);
                return Ok(s);
            }
            // qBittorrent itself is the trouble: the next release would fare no better
            Err(e) if st.torrents.wrong.lock().unwrap()[1].is_some() => return Err(e),
            Err(e) => {
                info!(release = %c.title, "not played from this torrent: {e:#}");
                if !c.without.lock().unwrap().contains(&r.key) {
                    c.bad.store(true, Ordering::Relaxed);
                }
                why.push(format!("{e:#}"));
            }
        }
    }
    bail!("no torrent gave it ({})", why.join("; "))
}

/// Torrents nobody plays from any more go from qBittorrent, with their files; when Conductor starts, the ones an
/// earlier run left there.
pub async fn janitor(st: Arc<AppState>) {
    if set_up(&st.cfg) && st.cfg.instant_play {
        match tagged(&st).await {
            Ok(left) if !left.is_empty() => {
                info!(torrents = left.len(), "removing what an earlier run left in qBittorrent");
                if let Err(e) = remove(&st, &left.into_iter().collect::<Vec<_>>()).await {
                    warn!("they stay in qBittorrent for now: {e:#}");
                    *st.torrents.stray.lock().unwrap() = Some(Instant::now());
                }
            }
            Ok(_) => {}
            Err(e) => {
                warn!("torrents: {e:#}");
                *st.torrents.stray.lock().unwrap() = Some(Instant::now()); // (looked for once it answers)
            }
        }
        if let Err(e) = prowlarr(&st, "system/status", &[]).await {
            warn!("torrents: {e:#}");
        }
    }
    let idle = Duration::from_secs(if st.cfg.slskd_fast_test { 1 } else { IDLE_SECS });
    loop {
        tokio::time::sleep(if st.cfg.slskd_fast_test { Duration::from_millis(100) } else { Duration::from_secs(20) }).await;
        let mut gone = vec![];
        st.torrents.held.lock().unwrap().retain(|hash, h| {
            let unused = h.users.load(Ordering::SeqCst) == 0 && (h.bad.load(Ordering::Relaxed) || h.idle.lock().unwrap().elapsed() >= idle);
            if unused {
                gone.push(hash.clone());
            }
            !unused
        });
        if !gone.is_empty()
            && let Err(e) = remove(&st, &gone).await
        {
            warn!("a torrent played from stays in qBittorrent for now: {e:#}");
            *st.torrents.stray.lock().unwrap() = Some(Instant::now());
        }
        sweep(&st).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(title: &str, artist: &str, album: &str, secs: i64) -> Req {
        Req {
            key: "dz-t-1".into(),
            title: title.into(),
            artists_json: serde_json::to_string(&[artist]).unwrap(),
            album: album.into(),
            duration_ms: secs * 1000,
            isrc: None,
            folder: "Trial".into(),
            status: "retry".into(),
            slsk_user: None,
            slsk_file: None,
            searches: 0,
            last_search: 0,
            tried_json: "[]".into(),
            found: false,
            since: 0,
            youtube_tries: 0,
            youtube_at: 0,
            tidal_tries: 0,
            tidal_at: 0,
        }
    }

    fn file(index: i64, name: &str, size: u64, first: u64, last: u64) -> Value {
        json!({ "index": index, "name": name, "size": size, "piece_range": [first, last] })
    }

    #[test]
    fn how_much_of_a_file_is_here() {
        // pieces of 100 bytes; a 30-byte cover, then a 250-byte song: bytes 30..280, pieces 0..=2
        let files = json!([file(0, "A/cover.jpg", 30, 0, 0), file(1, "A/01 Song.flac", 250, 0, 2), file(2, "A/02 Other.flac", 120, 2, 3)]);
        let m = Meta::new(&files, &json!({ "piece_size": 100, "total_size": 400, "pieces_num": 4 })).unwrap();
        assert!(m.exact);
        let song = &m.files[1];
        assert_eq!((song.offset, song.first, song.last), (30, 0, 2));
        assert_eq!(there(&[0, 0, 0, 0], song, 100, true), 0);
        assert_eq!(there(&[1, 0, 0, 0], song, 100, true), 0, "a piece still arriving isn't here");
        assert_eq!(there(&[2, 0, 0, 0], song, 100, true), 70, "its part of the first piece");
        assert_eq!(there(&[2, 2, 0, 0], song, 100, true), 170);
        assert_eq!(there(&[2, 0, 2, 0], song, 100, true), 70, "only what's here without a gap");
        assert_eq!(there(&[2, 2, 2, 0], song, 100, true), 250, "all of it, though the torrent isn't whole");
        assert_eq!(there(&[0, 2, 2, 2], song, 100, true), 0);
        // the last file: nothing of it until its own first piece
        assert_eq!(there(&[2, 2, 0, 2], &m.files[2], 100, true), 0);
        assert_eq!(there(&[0, 0, 2, 2], &m.files[2], 100, true), 120);
    }

    #[test]
    fn a_torrent_with_padding_counts_whole_pieces_only() {
        // files that each begin a piece of their own, with padding qBittorrent doesn't list: the sizes listed don't
        // add up to the torrent's, so where a file begins in its first piece isn't taken as known
        let files = json!([file(0, "A/cover.jpg", 30, 0, 0), file(1, "A/01 Song.flac", 250, 1, 3)]);
        let m = Meta::new(&files, &json!({ "piece_size": 100, "total_size": 350, "pieces_num": 4 })).unwrap();
        assert!(!m.exact);
        let song = &m.files[1];
        assert_eq!(there(&[2, 2, 0, 0], song, 100, false), 0);
        assert_eq!(there(&[2, 2, 2, 0], song, 100, false), 100);
        assert_eq!(there(&[2, 2, 2, 2], song, 100, false), 250);
        // sizes that add up, in places that don't fit the pieces named: not exact either
        let odd = json!([file(0, "a.flac", 150, 0, 1), file(1, "b.flac", 150, 2, 3)]);
        assert!(!Meta::new(&odd, &json!({ "piece_size": 100, "total_size": 300, "pieces_num": 3 })).unwrap().exact);
        // no pieces named at all (a qBittorrent too old)
        assert!(Meta::new(&json!([{ "index": 0, "name": "a.flac", "size": 10 }]), &json!({ "piece_size": 100 })).is_none());
    }

    #[test]
    fn the_songs_file_among_a_torrents() {
        let r = song("Psycho Killer", "Talking Heads", "Talking Heads: 77", 260);
        let at = |i: i64, name: &str, size: u64| TFile { index: i, name: name.into(), size, first: 0, last: 0, offset: 0 };
        let files = [
            at(0, "Talking Heads - 77 (1977) [FLAC]/cover.jpg", 400_000),
            at(1, "Talking Heads - 77 (1977) [FLAC]/04 - Psycho Killer.flac", 30_000_000),
            at(2, "Talking Heads - 77 (1977) [FLAC]/04 - Psycho Killer (Live).flac", 30_000_000),
            at(3, "Talking Heads - 77 (1977) [FLAC]/05 - Pulled Up.flac", 30_000_000),
            at(4, "Talking Heads - 77 (1977) [FLAC]/samples/04 - Psycho Killer.mp3", 400_000),
            at(5, "Talking Heads - 77 (1977) [FLAC]/../../04 - Psycho Killer.flac", 30_000_000),
            at(6, "Talking Heads - 77 (1977) [FLAC]/04 - Psycho Killer.m4a", 9_000_000),
        ];
        assert_eq!(choose(&r, "Talking Heads - 77", &files).map(|f| f.index), Some(1));
        // an MP3 at a variable rate is good enough to hear it by; the artist can be named by the release alone
        let mp3 = [at(0, "77/04 Psycho Killer.mp3", 7_000_000)];
        assert_eq!(choose(&r, "Talking Heads - 77 [V0]", &mp3).map(|f| f.index), Some(0));
        assert_eq!(choose(&r, "Some Compilation", &mp3).map(|f| f.index), None);
        assert_eq!(choose(&r, "Talking Heads - 77", &files[3..4]).map(|f| f.index), None, "the song isn't in it");
    }

    #[test]
    fn the_releases_worth_trying() {
        let r = song("Heaven", "Talking Heads", "Fear of Music", 240);
        let rel = |guid: &str, title: &str, indexer: i64, seeders: i64, protocol: &str| {
            json!({ "guid": guid, "title": title, "indexerId": indexer, "seeders": seeders, "size": 300_000_000, "protocol": protocol,
                    "downloadUrl": format!("http://prowlarr/{guid}") })
        };
        let found = [
            rel("a", "Talking Heads - Fear of Music (1979) [FLAC]", 1, 12, "torrent"),
            rel("b", "Talking.Heads-Fear.Of.Music-REMASTERED-MP3-320", 1, 40, "torrent"),
            rel("c", "Talking Heads - Fear of Music [24-96]", 2, 900, "torrent"), // a private tracker's
            rel("d", "Talking Heads - Fear of Music", 1, 0, "torrent"),          // nobody has it
            rel("e", "Talking Heads - Remain in Light", 1, 80, "torrent"),        // another album
            rel("f", "Talking Heads - Heaven (Single)", 1, 3, "torrent"),         // the song's own
            rel("g", "Talking Heads - Fear of Music", 1, 70, "usenet"),
            rel("h", "The Cover Band - Fear of Music", 1, 60, "torrent"),         // someone else's
            rel("b", "Talking.Heads-Fear.Of.Music-REMASTERED-MP3-320", 1, 40, "torrent"), // listed twice
        ];
        let got = rank(&r, &found, &HashSet::from([1]));
        assert_eq!(got.iter().map(|x| x.guid.as_str()).collect::<Vec<_>>(), ["b", "a", "f"]);
        // a magnet link where there's no .torrent
        let magnet = json!({ "guid": "m", "title": "Talking Heads - Fear of Music", "indexerId": 1, "seeders": 5, "protocol": "torrent", "magnetUrl": "magnet:?xt=urn:btih:abc" });
        assert_eq!(rank(&r, &[magnet], &HashSet::from([1]))[0].link, "magnet:?xt=urn:btih:abc");
    }
}
