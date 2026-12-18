//! Hearing a song you don't have at once (`instant_play`): while the copy to keep is still being looked for and
//! downloaded (acquire.rs: TIDAL, Soulseek, YouTube Music, in `download_order`), the song plays from YouTube Music.
//! yt-dlp downloads it into the cache and `stream` sends that file as it grows, from its first bytes, so the song
//! starts a few seconds after it's asked for instead of when its download has arrived, been filed and scanned.
//!
//! One download for each song, however many are listening or asking again. The file stays as it came for as long
//! as it's used (an app that seeks, or asks for the rest, gets the same bytes), then for `KEEP_SECS` more; after
//! that the song plays from your own copy, which has arrived by then. When YouTube Music's turn comes in
//! `download_order`, this file is the one that's kept: nothing is downloaded twice.
//!
//! Only the cache is written, never the music folder. The kill switch (`downloads_require_vpn`) holds here as it
//! does for YouTube Music's downloads: through `proxy` only, and not at all while the VPN check fails.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, anyhow, bail};
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use tokio::{io::AsyncReadExt, io::AsyncSeekExt, sync::watch};
use tracing::{info, warn};

use super::{
    acquire::Req,
    dz_id,
    sources::{self, youtube},
};
use crate::{api::AppState, config::Config, db::now};

/// A song's file stays this long after it was last read (a song paused for longer goes on from your own copy).
const KEEP_SECS: i64 = 2 * 3600;
/// YouTube Music is asked again for a song it didn't give only after this long.
const RETRY_SECS: i64 = 60;
/// That it didn't give a song is remembered this long (`lookupSongs` says so, and Encore waits for the download).
const FAILED_KEEP_SECS: i64 = 15 * 60;
/// At most this many songs are kept at once; beyond, the ones unused longest go.
const MAX_KEPT: usize = 200;
/// At most this many songs are being fetched at once.
const AT_ONCE: usize = 4;
const NOT_THERE: &str = "YouTube Music doesn't have it";

/// A song as it's played: the file yt-dlp writes, and what it is.
#[derive(Debug)]
pub struct Media {
    pub file: PathBuf,
    pub ext: String,
    pub mime: &'static str,
    /// the whole file's size, when YouTube said it before the first byte
    pub total: Option<u64>,
    /// the video's id
    pub video: String,
    pub album: Option<String>,
    pub year: Option<u32>,
}

#[derive(Debug, Clone)]
pub enum State {
    /// looked for on YouTube Music
    Finding,
    /// arriving: its file grows
    Playing(Arc<Media>),
    /// all of it is here (its size)
    Done(Arc<Media>, u64),
    Failed(String),
}

/// One song being played at once, for everyone who plays it.
pub struct Session {
    pub key: String,
    /// its own folder in the cache
    work: PathBuf,
    state: watch::Sender<State>,
    began: i64,
    used: AtomicI64,
}

impl Session {
    pub fn state(&self) -> State {
        self.state.borrow().clone()
    }
    fn touch(&self) {
        self.used.store(now(), Ordering::Relaxed);
    }
    /// The file it's played from, once there is one.
    fn media(&self) -> Option<Arc<Media>> {
        match &*self.state.borrow() {
            State::Playing(m) | State::Done(m, _) => Some(m.clone()),
            _ => None,
        }
    }
}

pub struct Instant {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    slots: Arc<tokio::sync::Semaphore>,
}

impl Default for Instant {
    fn default() -> Self {
        Self { sessions: Mutex::default(), slots: Arc::new(tokio::sync::Semaphore::new(AT_ONCE)) }
    }
}

fn root(cfg: &Config) -> PathBuf {
    cfg.cache_dir().join("instant")
}

/// Why songs can't be played at once right now. None: they can.
pub fn problem(st: &AppState) -> Option<&'static str> {
    if !st.cfg.instant_play {
        return Some("instant_play is off");
    }
    if !st.cfg.youtube_music {
        return Some("it plays from YouTube Music, which is off (youtube_music)");
    }
    sources::held(st)
}

pub fn available(st: &AppState) -> bool {
    problem(st).is_none()
}

/// How playing this song at once is going, as `lookupSongs` says it: finding · playing · failed. None: nobody asked.
pub fn word(st: &AppState, key: &str) -> Option<&'static str> {
    let s = st.instant.sessions.lock().unwrap().get(key).cloned()?;
    Some(match s.state() {
        State::Finding => "finding",
        State::Playing(_) | State::Done(..) => "playing",
        State::Failed(_) => "failed",
    })
}

/// The song's session when it has a file to play from: a play that began from it goes on from it.
pub fn playing(st: &AppState, key: &str) -> Option<Arc<Session>> {
    let s = st.instant.sessions.lock().unwrap().get(key).cloned()?;
    s.media().map(|_| s)
}

/// The song's session: the one under way, or a new one (also when YouTube Music didn't give it a while ago).
pub fn open(st: &Arc<AppState>, key: &str) -> Arc<Session> {
    let mut all = st.instant.sessions.lock().unwrap();
    if let Some(s) = all.get(key)
        && !(matches!(*s.state.borrow(), State::Failed(_)) && now() - s.began >= RETRY_SECS)
    {
        s.touch();
        return s.clone();
    }
    let s = Arc::new(Session {
        key: key.to_string(),
        work: root(&st.cfg).join(&crate::db::random_id()[..16]),
        state: watch::Sender::new(State::Finding),
        began: now(),
        used: AtomicI64::new(now()),
    });
    if let Some(old) = all.insert(key.to_string(), s.clone()) {
        forget(vec![old.work.clone()]);
    }
    tokio::spawn(run(st.clone(), s.clone()));
    s
}

fn forget(folders: Vec<PathBuf>) {
    if folders.is_empty() {
        return;
    }
    tokio::spawn(async move {
        for f in folders {
            let _ = tokio::fs::remove_dir_all(f).await;
        }
    });
}

async fn run(st: Arc<AppState>, s: Arc<Session>) {
    let _slot = st.instant.slots.clone().acquire_owned().await;
    let t0 = std::time::Instant::now();
    match fetch(&st, &s, t0).await {
        Ok(()) => {}
        Err(e) => {
            let why = format!("{e:#}");
            if why == NOT_THERE {
                info!(key = %s.key, "not played at once: {why}");
            } else {
                warn!(key = %s.key, "not played at once: {why}");
            }
            s.state.send_replace(State::Failed(why));
            forget(vec![s.work.clone()]);
        }
    }
}

/// The song as the matching needs it: as it was asked for, else as Deezer has it (played before anything asked).
async fn song(st: &AppState, key: &str) -> Result<Option<Req>> {
    if let Some(r) = sqlx::query_as::<_, Req>("SELECT * FROM request WHERE key = ?").bind(key).fetch_optional(&st.db).await? {
        return Ok(Some(r));
    }
    let Some(tid) = dz_id(key, 't') else { return Ok(None) };
    let t = st.catalog.dz.get(&format!("track/{tid}"), &[]).await;
    let text = |v: &serde_json::Value, k: &str| v[k].as_str().unwrap_or("").to_string();
    if text(&t, "title").is_empty() {
        return Ok(None);
    }
    let mut names = vec![text(&t["artist"], "name")];
    for c in t["contributors"].as_array().into_iter().flatten() {
        let n = text(c, "name");
        if !n.is_empty() && !names.contains(&n) && names.len() < 4 {
            names.push(n);
        }
    }
    Ok(Some(Req {
        key: key.to_string(),
        title: text(&t, "title"),
        artists_json: serde_json::to_string(&names)?,
        album: text(&t["album"], "title"),
        duration_ms: t["duration"].as_i64().unwrap_or(0) * 1000,
        isrc: Some(text(&t, "isrc")).filter(|i| !i.is_empty()),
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
    }))
}

fn mime(ext: &str) -> &'static str {
    match ext {
        "webm" | "weba" => "audio/webm",
        "m4a" | "mp4" => "audio/mp4",
        "opus" | "ogg" | "oga" => "audio/ogg",
        "mp3" => "audio/mpeg",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    }
}

async fn size(file: &Path) -> u64 {
    tokio::fs::metadata(file).await.map(|m| m.len()).unwrap_or(0)
}

async fn fetch(st: &AppState, s: &Session, t0: std::time::Instant) -> Result<()> {
    if let Some(why) = problem(st) {
        bail!(why);
    }
    let r = song(st, &s.key).await?.ok_or_else(|| anyhow!("Deezer doesn't know the song"))?;
    tokio::fs::create_dir_all(&s.work).await?;
    let Some(mut got) = youtube::start(st, &r, &s.work).await? else { bail!(NOT_THERE) };
    let (album, year) = youtube::album_and_year(&got.info);
    let ext = got.file.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let media = Arc::new(Media {
        file: got.file.clone(),
        mime: mime(&ext),
        ext,
        total: got.info["filesize"].as_u64().filter(|n| *n > 0),
        video: got.id.clone(),
        album,
        year,
    });
    // its first bytes: from then on it can be heard
    let mut ended = None;
    while size(&media.file).await == 0 {
        if let Ok(status) = tokio::time::timeout(Duration::from_millis(50), got.child.wait()).await {
            ended = Some(status?);
            break;
        }
        if t0.elapsed() > Duration::from_secs(180) {
            let _ = got.child.kill().await;
            bail!("YouTube Music sent nothing of it");
        }
    }
    if size(&media.file).await > 0 {
        s.state.send_replace(State::Playing(media.clone()));
        info!(song = %format!("{} - {}", r.artists().first().cloned().unwrap_or_default(), r.title), video = %got.id,
              after_ms = t0.elapsed().as_millis() as u64, "playing at once from YouTube Music");
    }
    let status = match ended {
        Some(status) => status,
        None => match tokio::time::timeout(Duration::from_secs(900), got.child.wait()).await {
            Ok(status) => status?,
            Err(_) => {
                let _ = got.child.kill().await;
                bail!("YouTube Music's download took longer than 15 minutes");
            }
        },
    };
    let len = size(&media.file).await;
    if !status.success() || len == 0 {
        let said = got.said.await.unwrap_or_default();
        bail!("YouTube Music's download failed: {}", sources::Ran { ok: false, out: String::new(), err: said }.problem());
    }
    s.state.send_replace(State::Done(media, len));
    Ok(())
}

// ───────────── sending it ─────────────

/// The bytes asked for: (first, last), of a file of `total`. None: all of it. Err: beyond its end.
fn range(h: &HeaderMap, total: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(v) = h.get(header::RANGE).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().strip_prefix("bytes=")) else {
        return Ok(None);
    };
    if v.contains(',') {
        return Ok(None); // several parts: all of it will do
    }
    let Some((a, b)) = v.split_once('-') else { return Ok(None) };
    let (a, b) = (a.trim(), b.trim());
    let last = total.saturating_sub(1);
    let (from, to) = match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(a), Ok(b)) => (a, b.min(last)),
        (Ok(a), Err(_)) if b.is_empty() => (a, last),
        (Err(_), Ok(n)) if a.is_empty() && n > 0 => (total.saturating_sub(n), last),
        _ => return Ok(None),
    };
    if from >= total || to < from {
        return Err(());
    }
    Ok(Some((from, to)))
}

/// The song, from the file as it grows: what `stream` answers. It waits (`wait` at most) for the first bytes; None:
/// there are none (YouTube Music doesn't have the song, or took too long), so the caller answers as it did before.
pub async fn reply(s: &Arc<Session>, headers: &HeaderMap, wait: Duration) -> Option<Response> {
    let mut rx = s.state.subscribe();
    let state = match tokio::time::timeout(wait, rx.wait_for(|x| !matches!(x, State::Finding))).await {
        Ok(Ok(x)) => x.clone(),
        _ => return None,
    };
    let (m, total) = match state {
        State::Playing(m) => {
            let t = m.total;
            (m, t)
        }
        State::Done(m, len) => (m, Some(len)),
        _ => return None,
    };
    s.touch();
    let mut r = Response::builder().header(header::CONTENT_TYPE, m.mime).header(header::CACHE_CONTROL, "no-store");
    let (from, to) = match total {
        // (its size isn't known before it's all here: from the start, to wherever it ends)
        None => {
            r = r.status(StatusCode::OK).header(header::ACCEPT_RANGES, "none");
            (0, None)
        }
        Some(total) => match range(headers, total) {
            Err(()) => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                    .body(Body::empty())
                    .ok();
            }
            Ok(None) => {
                r = r.status(StatusCode::OK).header(header::ACCEPT_RANGES, "bytes").header(header::CONTENT_LENGTH, total);
                (0, Some(total))
            }
            Ok(Some((a, b))) => {
                r = r
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(header::CONTENT_RANGE, format!("bytes {a}-{b}/{total}"))
                    .header(header::CONTENT_LENGTH, b - a + 1);
                (a, Some(b + 1))
            }
        },
    };
    r.body(body(s.clone(), m, rx, from, to)).ok()
}

struct Reader {
    s: Arc<Session>,
    m: Arc<Media>,
    rx: watch::Receiver<State>,
    file: Option<tokio::fs::File>,
    at: u64,
    /// one past the last byte to send (None: to the file's end)
    to: Option<u64>,
    /// when the file last grew under this reader
    grew: std::time::Instant,
    over: bool,
}

/// The file's bytes from `from`, following it as it grows until it's complete (or `to` is reached).
fn body(s: Arc<Session>, m: Arc<Media>, rx: watch::Receiver<State>, from: u64, to: Option<u64>) -> Body {
    let reader = Reader { s, m, rx, file: None, at: from, to, grew: std::time::Instant::now(), over: false };
    Body::from_stream(futures_util::stream::unfold(reader, |mut r| async move {
        if r.over {
            return None;
        }
        loop {
            let left = r.to.map(|to| to.saturating_sub(r.at));
            if left == Some(0) {
                return None;
            }
            if r.file.is_none() {
                match tokio::fs::File::open(&r.m.file).await {
                    Ok(mut f) => match f.seek(std::io::SeekFrom::Start(r.at)).await {
                        Ok(_) => r.file = Some(f),
                        Err(e) => {
                            r.over = true;
                            return Some((Err(e), r));
                        }
                    },
                    Err(e) => {
                        r.over = true;
                        return Some((Err(e), r)); // its file is gone (kept too long ago)
                    }
                }
            }
            // whether it was complete before this read: only then does "nothing more" mean its end
            let (complete, failed) = match &*r.rx.borrow() {
                State::Done(..) => (true, false),
                State::Failed(_) => (true, true),
                _ => (false, false),
            };
            let mut buf = vec![0u8; left.unwrap_or(u64::MAX).min(64 << 10) as usize];
            match r.file.as_mut().expect("opened above").read(&mut buf).await {
                Ok(0) if complete => {
                    if failed || left.is_some() {
                        // promised more than came (the download broke off): an error, not a song that ends early
                        r.over = true;
                        return Some((Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "the download broke off")), r));
                    }
                    return None;
                }
                Ok(0) => {
                    if r.grew.elapsed() > Duration::from_secs(120) {
                        r.over = true;
                        return Some((Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "the download stood still")), r));
                    }
                    let _ = tokio::time::timeout(Duration::from_millis(100), r.rx.changed()).await;
                }
                Ok(n) => {
                    buf.truncate(n);
                    r.at += n as u64;
                    r.grew = std::time::Instant::now();
                    r.s.touch();
                    return Some((Ok(axum::body::Bytes::from(buf)), r));
                }
                Err(e) => {
                    r.over = true;
                    return Some((Err(e), r));
                }
            }
        }
    }))
}

// ───────────── keeping it ─────────────

/// YouTube Music's turn to give the copy to keep (sources::fetch): the file the song was just played from, when
/// there is one, made into what a download from there is (the audio out of its container, tagged with what was asked
/// for) in `work`. The (video id, album) as `youtube::fetch` gives them. None: there's none; download it.
pub async fn keep(st: &AppState, r: &Req, work: &Path) -> Option<(String, Option<String>)> {
    let session = || st.instant.sessions.lock().unwrap().get(&r.key).cloned();
    let mut s = session();
    if s.is_none() && r.folder == super::trial::FOLDER && available(st) {
        // a song on trial was asked for by someone who's about to hear it: where YouTube Music is asked first, the
        // download worker can be here a moment before that app's stream is. Wait for it, not to download it twice
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            s = session();
            if s.is_some() {
                break;
            }
        }
    }
    let s = s?;
    // still arriving: a song's few megabytes are here in a moment
    let mut rx = s.state.subscribe();
    let state = match tokio::time::timeout(Duration::from_secs(90), rx.wait_for(|x| matches!(x, State::Done(..) | State::Failed(_)))).await {
        Ok(Ok(x)) => x.clone(),
        _ => return None,
    };
    let State::Done(m, _) = state else { return None };
    match keep_file(st, r, &m, work).await {
        Ok(()) => Some((m.video.clone(), m.album.clone())),
        Err(e) => {
            warn!(song = %r.title, "the copy it was played from isn't kept ({e:#}): downloading it");
            for f in walkdir::WalkDir::new(work).min_depth(1).into_iter().flatten().filter(|e| e.file_type().is_file()) {
                let _ = tokio::fs::remove_file(f.path()).await;
            }
            None
        }
    }
}

async fn keep_file(st: &AppState, r: &Req, m: &Media, work: &Path) -> Result<()> {
    // as `yt-dlp -x` leaves it: Opus in Ogg, AAC in MP4, never converted again
    let (ext, more): (&str, &[&str]) = match m.ext.as_str() {
        "webm" | "weba" | "opus" | "ogg" => ("opus", &[]),
        "m4a" | "mp4" => ("m4a", &["-movflags", "+faststart"]),
        other => bail!("a .{other} file isn't one it keeps"),
    };
    let dst = work.join(format!("song.{ext}"));
    let mut cmd = tokio::process::Command::new(st.cfg.ffmpeg());
    cmd.args(["-v", "error", "-nostdin", "-y", "-i"]).arg(&m.file).args(["-vn", "-map_metadata", "-1", "-c:a", "copy"]).args(more).arg(&dst);
    let ran = sources::run(cmd, "ffmpeg", 300).await?;
    if !ran.ok || size(&dst).await == 0 {
        bail!("ffmpeg: {}", ran.problem());
    }
    let (tags, path) = (youtube::Tags::of(r, m.album.as_deref(), m.year), dst);
    tokio::task::spawn_blocking(move || tags.write(&path)).await??;
    Ok(())
}

// ───────────── tidying ─────────────

/// Does a session stay at time `t`: a song's file for `KEEP_SECS` after it was last read, that YouTube Music didn't
/// give a song for `FAILED_KEEP_SECS`.
fn stays(state: &State, began: i64, used: i64, t: i64) -> bool {
    match state {
        State::Failed(_) => t - began < FAILED_KEEP_SECS,
        State::Finding => t - began < 3600,
        _ => t - used < KEEP_SECS,
    }
}

/// Sessions nobody uses any more go, with their files.
pub fn prune(st: &AppState) {
    let t = now();
    let mut gone = vec![];
    let mut all = st.instant.sessions.lock().unwrap();
    all.retain(|_, s| {
        let keep = stays(&s.state.borrow(), s.began, s.used.load(Ordering::Relaxed), t);
        if !keep {
            gone.push(s.work.clone());
        }
        keep
    });
    if all.len() > MAX_KEPT {
        let mut by_use: Vec<(i64, String)> = all.iter().map(|(k, s)| (s.used.load(Ordering::Relaxed), k.clone())).collect();
        by_use.sort();
        for (_, k) in by_use.into_iter().take(all.len() - MAX_KEPT) {
            gone.extend(all.remove(&k).map(|s| s.work.clone()));
        }
    }
    drop(all);
    forget(gone);
}

/// What a crash or a restart left behind goes when the server starts; then, every minute, what's no longer used.
pub async fn janitor(st: Arc<AppState>) {
    let _ = tokio::fs::remove_dir_all(root(&st.cfg)).await;
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        prune(&st);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::RANGE, v.parse().unwrap());
        h
    }

    #[test]
    fn the_bytes_asked_for() {
        assert_eq!(range(&HeaderMap::new(), 100), Ok(None));
        assert_eq!(range(&asked("bytes=0-"), 100), Ok(Some((0, 99))));
        assert_eq!(range(&asked("bytes=10-19"), 100), Ok(Some((10, 19))));
        assert_eq!(range(&asked("bytes=90-500"), 100), Ok(Some((90, 99))), "no further than its end");
        assert_eq!(range(&asked("bytes=-10"), 100), Ok(Some((90, 99))), "its last bytes");
        assert_eq!(range(&asked("bytes=100-"), 100), Err(()), "beyond its end");
        assert_eq!(range(&asked("bytes=20-10"), 100), Err(()));
        assert_eq!(range(&asked("bytes=0-1,5-6"), 100), Ok(None), "several parts: all of it");
        assert_eq!(range(&asked("lines=1-2"), 100), Ok(None));
    }

    #[test]
    fn how_long_a_song_stays() {
        let m = Arc::new(Media { file: "x".into(), ext: "webm".into(), mime: "audio/webm", total: None, video: "v".into(), album: None, year: None });
        // read a minute ago, however long ago it began: it stays; unread for two hours: it goes
        assert!(stays(&State::Done(m.clone(), 1), 0, 100_000 - 60, 100_000));
        assert!(stays(&State::Playing(m.clone()), 0, 100_000 - 60, 100_000));
        assert!(!stays(&State::Done(m, 1), 0, 100_000 - KEEP_SECS, 100_000));
        // that it failed is remembered for a while, whoever asks meanwhile
        assert!(stays(&State::Failed("x".into()), 1000, 5000, 1000 + FAILED_KEEP_SECS - 1));
        assert!(!stays(&State::Failed("x".into()), 1000, 5000, 1000 + FAILED_KEEP_SECS));
    }

    #[test]
    fn what_each_file_is_sent_as() {
        assert_eq!((mime("webm"), mime("m4a"), mime("opus"), mime("xyz")), ("audio/webm", "audio/mp4", "audio/ogg", "application/octet-stream"));
    }
}
