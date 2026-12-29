//! More places to get the songs asked for than Soulseek, fetched by Conductor itself with a program of each service:
//!
//! - **YouTube Music** (`youtube_music`), through yt-dlp: its song search is read, the first result that is this song
//!   (title, artist, length, no live / remix / cover versions unless asked) is downloaded as it is there (Opus or
//!   AAC, never converted again) and tagged with what was asked for.
//! - **TIDAL** (`tidal_downloads`), through tiddl signed in with your own TIDAL account (`conductor tidal login`): the song is found with
//!   TIDAL's API (by its ISRC, else by name) and tiddl downloads and tags it (`tidal_quality`: FLAC by default).
//!
//! `download_order` says which is asked first; Soulseek (slskd) is one of the three. A song comes back as a finished
//! file in a folder of its own under the cache, and is filed like any download (acquire.rs).
//!
//! The kill switch (`downloads_require_vpn`) holds here too: with it on, these two go out only through `proxy`, and
//! only while the VPN check passes. Without a proxy they wait: never over the open connection.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use super::{
    acquire::{Req, artist_in, is_audio, same_album},
    text::{VERSION_WORDS, clean_title, norm, ratio, translit},
};
use crate::{api::AppState, config::Config};

/// A place songs are downloaded from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Soulseek,
    YouTube,
    Tidal,
}

impl Source {
    pub const ALL: [Source; 3] = [Source::Tidal, Source::Soulseek, Source::YouTube];

    /// As `download_order` and `encore.requests` name it.
    pub fn word(self) -> &'static str {
        match self {
            Source::Soulseek => "soulseek",
            Source::YouTube => "youtube",
            Source::Tidal => "tidal",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Source::Soulseek => "Soulseek",
            Source::YouTube => "YouTube Music",
            Source::Tidal => "TIDAL",
        }
    }

    pub fn parse(s: &str) -> Option<Source> {
        match s.trim().to_lowercase().replace(['-', '_', ' '], "").as_str() {
            "soulseek" | "slskd" => Some(Source::Soulseek),
            "youtube" | "youtubemusic" | "ytmusic" => Some(Source::YouTube),
            "tidal" => Some(Source::Tidal),
            _ => None,
        }
    }

    /// Set up in the settings (not: working right now).
    pub fn enabled(self, cfg: &Config) -> bool {
        match self {
            Source::Soulseek => cfg.slskd_url.is_some() && cfg.slskd_api_key.is_some(),
            Source::YouTube => cfg.youtube_music,
            Source::Tidal => cfg.tidal_downloads,
        }
    }

    /// Fetched by Conductor itself (not through slskd).
    pub fn direct(self) -> bool {
        self != Source::Soulseek
    }
}

/// The sources that are set up, in the order they're asked: `download_order`'s, then any it doesn't name.
pub fn order(cfg: &Config) -> Vec<Source> {
    let mut out: Vec<Source> = vec![];
    for s in cfg.download_order.iter().filter_map(|x| Source::parse(x)).chain(Source::ALL) {
        if s.enabled(cfg) && !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// YouTube Music or TIDAL is set up.
pub fn any_direct(cfg: &Config) -> bool {
    order(cfg).iter().any(|s| s.direct())
}

/// Why YouTube Music and TIDAL wait right now, if they do: the kill switch is on and there's no proxy for them,
/// or the VPN check fails.
pub fn held(st: &AppState) -> Option<&'static str> {
    if !st.cfg.downloads_require_vpn {
        return None;
    }
    if crate::net::downloads_proxy(&st.cfg).is_none() {
        return Some("downloads must use the VPN (downloads_require_vpn) and there's no proxy for them to go through");
    }
    crate::vpn::paused(st).then_some("the VPN is down")
}

/// A song a source gave: the finished file, in a folder of its own (removed once it's filed).
#[derive(Debug)]
pub struct Got {
    pub file: PathBuf,
    /// the folder made for this download
    pub work: PathBuf,
    /// what it is there: a YouTube video id, a TIDAL track id
    pub id: String,
    /// the album it's from there, when the source says
    pub album: Option<String>,
}

impl Got {
    /// Is it from the album the song was asked from? None: can't tell (or the album is named like the song).
    pub fn same_album(&self, r: &Req) -> Option<bool> {
        let album = self.album.as_deref().filter(|a| !a.trim().is_empty())?;
        same_album(r, &format!("{album}/x"))
    }
}

/// Where downloads are made before they're filed: a folder of its own for each, under the cache.
fn work_root(cfg: &Config) -> PathBuf {
    cfg.cache_dir().join("fetch")
}

async fn new_work(cfg: &Config) -> Result<PathBuf> {
    let dir = work_root(cfg).join(&crate::db::random_id()[..16]);
    tokio::fs::create_dir_all(&dir).await.with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// What a crash or a restart left half done (called when the worker starts).
pub async fn clean(cfg: &Config) {
    let _ = tokio::fs::remove_dir_all(work_root(cfg)).await;
}

/// The audio file a program left in `dir` (the largest, should there be more).
fn audio_in(dir: &Path) -> Option<PathBuf> {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter(|e| e.path().extension().is_some_and(|x| is_audio(&x.to_string_lossy().to_lowercase())))
        .max_by_key(|e| e.metadata().map(|m| m.len()).unwrap_or(0))
        .map(|e| e.into_path())
}

/// Look for a song at one source and download it. None: it isn't there (or nothing there is this song).
pub async fn fetch(st: &AppState, src: Source, r: &Req) -> Result<Option<Got>> {
    let work = new_work(&st.cfg).await?;
    let got = match src {
        // the copy someone just heard it from (instant.rs), when there is one: not downloaded twice
        Source::YouTube => match super::instant::keep(st, r, &work).await {
            Some(had) => Ok(Some(had)),
            None => youtube::fetch(st, r, &work).await,
        },
        Source::Tidal => tidal::fetch(st, r, &work).await,
        Source::Soulseek => Err(anyhow!("Soulseek's downloads are slskd's")),
    };
    match got {
        Ok(Some((id, album))) => match audio_in(&work) {
            Some(file) => Ok(Some(Got { file, work, id, album })),
            None => {
                let _ = tokio::fs::remove_dir_all(&work).await;
                bail!("{} left no audio file", src.name())
            }
        },
        other => {
            let _ = tokio::fs::remove_dir_all(&work).await;
            other.map(|_| None)
        }
    }
}

// ───────────── running the programs ─────────────

pub(crate) struct Ran {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

impl Ran {
    /// The line that says what went wrong, short enough for a log.
    pub(crate) fn problem(&self) -> String {
        let ansi = regex::Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").unwrap();
        let text = format!("{}\n{}", self.out, self.err);
        let lines: Vec<String> = text.lines().map(|l| ansi.replace_all(l, "").trim().to_string()).filter(|l| !l.is_empty()).collect();
        let line = lines.iter().rev().find(|l| l.to_lowercase().contains("error")).or(lines.last()).cloned().unwrap_or_else(|| "it said nothing".into());
        line.chars().take(300).collect()
    }
}

/// Run a program to its end (at most `secs`), keeping what it wrote. It's stopped when that takes longer.
pub(crate) async fn run(mut cmd: tokio::process::Command, what: &str, secs: u64) -> Result<Ran> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // no console window
    let child = cmd.spawn().with_context(|| format!("{what} couldn't be started (is it installed?)"))?;
    let out = tokio::time::timeout(Duration::from_secs(secs), child.wait_with_output())
        .await
        .map_err(|_| anyhow!("{what} took longer than {secs} s"))?
        .with_context(|| format!("running {what}"))?;
    Ok(Ran {
        ok: out.status.success(),
        out: String::from_utf8_lossy(&out.stdout).into_owned(),
        err: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// Does the program answer `arg` (its version)? The first line of what it says. Asked at most once a minute,
/// since Podium's status asks every few seconds and each of these is a Python program starting.
async fn version(program: &Path, arg: &str, env: &[(&str, &Path)]) -> Result<String> {
    type Seen = std::collections::HashMap<(PathBuf, String), (std::time::Instant, Result<String, String>)>;
    static SEEN: std::sync::LazyLock<std::sync::Mutex<Seen>> = std::sync::LazyLock::new(Default::default);
    let key = (program.to_path_buf(), arg.to_string());
    if let Some((at, was)) = SEEN.lock().unwrap().get(&key)
        && at.elapsed().as_secs() < 60
    {
        return was.clone().map_err(|e| anyhow::anyhow!(e));
    }
    let now = version_now(program, arg, env).await;
    SEEN.lock().unwrap().insert(key, (std::time::Instant::now(), now.as_ref().map(String::clone).map_err(|e| format!("{e:#}"))));
    now
}

async fn version_now(program: &Path, arg: &str, env: &[(&str, &Path)]) -> Result<String> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.arg(arg).envs(env.iter().copied());
    let name = program.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let ran = run(cmd, &name, 30).await?;
    if !ran.ok {
        bail!("{name} doesn't run: {}", ran.problem());
    }
    Ok(ran.out.lines().chain(ran.err.lines()).map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(60).collect())
}

// ───────────── is this the song? ─────────────

/// The song's title, as a source names it: the same once versions' brackets and punctuation are gone, in any
/// alphabet ("Once in a Lifetime (2005 Remaster)" is "Once in a Lifetime"; "Lifetime" isn't).
pub(crate) fn same_title(want: &str, have: &str) -> bool {
    let w = norm(&clean_title(want));
    if w.is_empty() {
        return false;
    }
    let mut seen = vec![norm(have), norm(&clean_title(have))];
    seen.extend([norm(&translit(have)), norm(&translit(&clean_title(have)))]);
    let wants = [w.clone(), norm(&translit(&clean_title(want)))];
    seen.iter().any(|h| !h.is_empty() && wants.iter().any(|w| h == w || (h.contains(w.as_str()) && ratio(h, w) >= 0.8)))
}

/// Another version than the one asked for (live, a remix, a cover, sped up…).
pub(crate) fn other_version(want: &str, have: &str) -> bool {
    let (want, have) = (want.to_lowercase(), have.to_lowercase());
    VERSION_WORDS.iter().any(|w| have.contains(w) && !want.contains(w))
}

/// Is what a source has this song? Its title, one of its artists, and (when both are known) its length within 8 s.
pub(crate) fn is_song(r: &Req, title: &str, artists: &str, secs: Option<f64>) -> bool {
    if !same_title(&r.title, title) || other_version(&r.title, title) || !artist_in(&r.artists(), artists) {
        return false;
    }
    match secs {
        Some(s) if s > 0.0 && r.duration_ms > 0 => (s - r.duration_ms as f64 / 1000.0).abs() <= 8.0,
        _ => true,
    }
}

/// The words a source is searched with: the main artist and the title without "(Remastered)" and the like.
fn query(r: &Req) -> String {
    super::requests::pick_query(&r.title, &r.artists())
}

// ───────────── how they're doing (Podium) ─────────────

/// Each source that's set up: whether it can be used now, and what's wrong when it can't. The programs are asked
/// for their version, so this takes a moment: for Podium's status, not for every request.
pub async fn status(st: &AppState) -> Value {
    let held = held(st);
    let mut out = vec![];
    for s in order(&st.cfg) {
        let (problem, detail): (Option<String>, String) = match s {
            Source::Soulseek => match super::requests::slskd(st) {
                Some(sl) if sl.logged_in().await => {
                    let vpn = crate::vpn::paused(st).then(|| "the VPN is down".to_string());
                    (vpn.or_else(|| super::acquire::folder_problem(st)), String::new())
                },
                _ => (Some("slskd isn't logged in to Soulseek".into()), String::new()),
            },
            Source::YouTube => match version(&st.cfg.ytdlp(), "--version", &[]).await {
                Ok(v) => (held.map(String::from), format!("yt-dlp {v}")),
                Err(e) => (Some(format!("{e:#}")), String::new()),
            },
            Source::Tidal => match tidal::ready(st).await {
                Ok(v) => (held.map(String::from), v),
                Err(e) => (Some(format!("{e:#}")), String::new()),
            },
        };
        out.push(json!({ "source": s.word(), "name": s.name(), "ready": problem.is_none(), "problem": problem.unwrap_or_default(), "detail": detail }));
    }
    Value::Array(out)
}

// ───────────── YouTube Music ─────────────

pub mod youtube {
    use super::*;

    const SEARCH: &str = "https://music.youtube.com/search";
    const WATCH: &str = "https://music.youtube.com/watch";
    /// how many of the search's songs are looked at closely
    const LOOKS: usize = 3;
    /// how often a search is asked that gives nothing at all: YouTube Music now and then says "No results" for a
    /// song it gives a second later
    const SEARCHES: usize = 3;

    fn ytdlp(cfg: &Config) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(cfg.ytdlp());
        // only what Conductor says (the user's own yt-dlp.conf could name the file otherwise), and what yt-dlp keeps
        // between runs goes beside Conductor's own cache: a service's user may have no home folder for it
        cmd.args(["--ignore-config", "--no-warnings", "--no-progress", "--no-playlist"]);
        cmd.arg("--cache-dir").arg(cfg.cache_dir().join("yt-dlp"));
        if let Some(p) = crate::net::downloads_proxy(cfg) {
            cmd.args(["--proxy", &p]);
        }
        if let Some(f) = &cfg.ffmpeg {
            cmd.arg("--ffmpeg-location").arg(f);
        }
        cmd.args(&cfg.ytdlp_args);
        cmd
    }

    /// A yt-dlp run under way: started as a program of its own, or in the warm yt-dlp (warm.rs).
    pub(crate) enum Proc {
        Cold(tokio::process::Child),
        #[cfg(unix)]
        Warm(crate::catalog::warm::Run),
    }

    impl Proc {
        pub async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
            match self {
                Proc::Cold(c) => c.wait().await,
                #[cfg(unix)]
                Proc::Warm(w) => w.wait().await,
            }
        }

        pub async fn kill(&mut self) -> std::io::Result<()> {
            match self {
                Proc::Cold(c) => c.kill().await,
                #[cfg(unix)]
                Proc::Warm(w) => {
                    w.kill();
                    Ok(())
                }
            }
        }
    }

    type Reader = Box<dyn tokio::io::AsyncRead + Unpin + Send>;

    /// Start this yt-dlp command: in the warm yt-dlp when it's ready, else as a program of its own. Its output and
    /// its errors to read.
    async fn spawn(cfg: &Config, mut cmd: tokio::process::Command) -> Result<(Proc, Reader, Reader)> {
        #[cfg(unix)]
        if cfg.ytdlp_warm {
            let args = cmd.as_std().get_args().map(|a| a.to_os_string()).collect();
            if let Some((run, out, err)) = crate::catalog::warm::spawn(&cfg.ytdlp(), args).await {
                return Ok((Proc::Warm(run), Box::new(out), Box::new(err)));
            }
        }
        #[cfg(not(unix))]
        let _ = cfg;
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // no console window
        let mut child = cmd.spawn().context("yt-dlp couldn't be started (is it installed?)")?;
        let (out, err) = (child.stdout.take().expect("piped"), child.stderr.take().expect("piped"));
        Ok((Proc::Cold(child), Box::new(out), Box::new(err)))
    }

    /// Run this yt-dlp command to its end (at most `secs`), keeping what it wrote, as `run` does.
    async fn run_ytdlp(cfg: &Config, cmd: tokio::process::Command, secs: u64) -> Result<Ran> {
        use tokio::io::AsyncReadExt;
        let (mut proc, mut out, mut err) = spawn(cfg, cmd).await?;
        let all = async {
            let (mut o, mut e) = (vec![], vec![]);
            let (a, b) = tokio::join!(out.read_to_end(&mut o), err.read_to_end(&mut e));
            a?;
            b?;
            let status = proc.wait().await?;
            anyhow::Ok(Ran { ok: status.success(), out: String::from_utf8_lossy(&o).into_owned(), err: String::from_utf8_lossy(&e).into_owned() })
        };
        match tokio::time::timeout(Duration::from_secs(secs), all).await {
            Ok(ran) => ran.context("running yt-dlp"),
            Err(_) => bail!("yt-dlp took longer than {secs} s"),
        }
    }

    /// A video id, as YouTube writes them (it goes into a file name and a URL).
    fn is_id(id: &str) -> bool {
        (6..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    }

    /// The songs of a search, best first: (video id, title). One JSON object a line, as `--flat-playlist -j` writes.
    pub(crate) fn search_results(out: &str) -> Vec<(String, String)> {
        out.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
            .filter_map(|v| Some((v["id"].as_str().filter(|i| is_id(i))?.to_string(), v["title"].as_str().unwrap_or("").to_string())))
            .collect()
    }

    /// Who a video is by, every way yt-dlp says it (a song's artists; else the channel, "Talking Heads - Topic").
    pub(crate) fn by(info: &Value) -> String {
        let mut names: Vec<String> = info["artists"].as_array().into_iter().flatten().filter_map(|a| a.as_str()).map(String::from).collect();
        for k in ["artist", "creator", "channel", "uploader"] {
            names.extend(info[k].as_str().map(String::from));
        }
        names.join(" / ")
    }

    /// Is this video the song? (`info`: what `yt-dlp -j` says about it.)
    pub(crate) fn fits(r: &Req, info: &Value) -> bool {
        if info["is_live"] == true || info["live_status"] == "is_live" {
            return false;
        }
        let title = info["track"].as_str().filter(|t| !t.is_empty()).or(info["title"].as_str()).unwrap_or("");
        // a song's own title may be cleaner than the video's, but a "(Live)" in either counts
        let video = info["title"].as_str().unwrap_or("");
        is_song(r, title, &by(info), info["duration"].as_f64()) && !other_version(&r.title, video)
    }

    /// YouTube Music's song search for this song: the videos worth a close look (by their titles), best first, and
    /// how many songs the search gave in all.
    async fn likely(st: &AppState, r: &Req) -> Result<(Vec<String>, usize)> {
        let q = form_urlencoded::Serializer::new(String::new()).append_pair("q", &query(r)).finish();
        let mut found = vec![];
        for _ in 0..SEARCHES {
            let mut cmd = ytdlp(&st.cfg);
            // (the search page itself isn't needed for its results: without it the answer is there a third sooner)
            cmd.args(["--extractor-args", "youtubetab:skip=webpage", "--flat-playlist", "--dump-json", "--playlist-end", "10", "--"]);
            cmd.arg(format!("{SEARCH}?{q}#songs"));
            let ran = run_ytdlp(&st.cfg, cmd, 120).await?;
            found = search_results(&ran.out);
            if !found.is_empty() {
                break;
            }
            if !ran.ok {
                bail!("YouTube Music's search failed: {}", ran.problem());
            }
        }
        let likely = found.iter().filter(|(_, t)| t.is_empty() || (same_title(&r.title, t) && !other_version(&r.title, t)));
        Ok((likely.take(LOOKS).map(|(id, _)| id.clone()).collect(), found.len()))
    }

    /// The video a look has already found to be this song (`youtube_match`), if any.
    async fn remembered(st: &AppState, key: &str) -> Option<String> {
        sqlx::query_scalar::<_, String>("SELECT video FROM youtube_match WHERE key = ?")
            .bind(key)
            .fetch_optional(&st.db)
            .await
            .ok()
            .flatten()
            .filter(|v| is_id(v))
    }

    /// This video is the song: the next time, it's gone to straight away.
    async fn remember(st: &AppState, key: &str, video: &str) {
        let _ = sqlx::query(
            "INSERT INTO youtube_match (key, video, at) VALUES (?1, ?2, ?3)
             ON CONFLICT (key) DO UPDATE SET video = excluded.video, at = excluded.at",
        )
        .bind(key)
        .bind(video)
        .bind(crate::db::now())
        .execute(&st.db)
        .await;
    }

    /// The video remembered for this song isn't to be had any more (or isn't the song after all).
    async fn unremember(st: &AppState, key: &str, video: &str) {
        let _ = sqlx::query("DELETE FROM youtube_match WHERE key = ? AND video = ?").bind(key).bind(video).execute(&st.db).await;
    }

    /// What yt-dlp said means the video itself isn't to be had (taken down, private, not in this country). Not when
    /// YouTube turned Conductor away for now (its "not a bot" question, too many requests) or couldn't be reached.
    pub(crate) fn gone(said: &str) -> bool {
        let said = said.to_lowercase();
        let any = |words: &[&str]| words.iter().any(|w| said.contains(w));
        any(&["video unavailable", "private video", "video is private", "been removed", "no longer available", "not available", "available in your country", "been terminated"])
            && !any(&["try again later", "rate-limited", "not a bot"])
    }

    /// The videos to look at for this song, one at a time: the one remembered for it first (no search for it), then,
    /// only if that one doesn't do, the search's likely ones.
    struct Candidates {
        next: std::collections::VecDeque<String>,
        remembered: Option<String>,
        /// how many songs the search gave (None: not searched yet)
        found: Option<usize>,
    }

    impl Candidates {
        async fn new(st: &AppState, r: &Req) -> Self {
            let remembered = remembered(st, &r.key).await;
            Self { next: remembered.iter().cloned().collect(), remembered, found: None }
        }

        async fn next(&mut self, st: &AppState, r: &Req) -> Result<Option<String>> {
            if self.next.is_empty() && self.found.is_none() {
                let (likely, found) = likely(st, r).await?;
                self.found = Some(found);
                self.next = likely.into_iter().filter(|id| Some(id) != self.remembered.as_ref()).collect();
            }
            Ok(self.next.pop_front())
        }

        /// A look at this video said it isn't the song, or it's gone for good: it's forgotten if it was remembered.
        async fn didnt_do(&self, st: &AppState, r: &Req, id: &str) {
            if self.remembered.as_deref() == Some(id) {
                unremember(st, &r.key, id).await;
            }
        }

        /// How many songs the search gave in all (as many as were looked at, when it wasn't needed).
        fn found(&self) -> usize {
            self.found.unwrap_or(1)
        }
    }

    /// A song arriving from YouTube Music, to be played while it does (instant.rs): `file` grows from its first
    /// byte to its last, exactly as it is there (nothing is done to it after), until `child` ends.
    pub(crate) struct Started {
        pub id: String,
        /// what yt-dlp says about the video and the format it took
        pub info: Value,
        pub file: PathBuf,
        pub child: Proc,
        /// what yt-dlp wrote to say what went wrong, once it has ended
        pub said: tokio::task::JoinHandle<String>,
    }

    /// Start downloading the song from YouTube Music into `work`, returning as soon as yt-dlp has said which video
    /// and format it is (it says so just before the first byte). One program run for the look and the download, so
    /// the song is heard a few seconds sooner than with `fetch`'s separate look. None: nothing there is this song.
    pub(crate) async fn start(st: &AppState, r: &Req, work: &Path) -> Result<Option<Started>> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt};
        let mut looks = Candidates::new(st, r).await;
        let mut failed = None;
        while let Some(id) = looks.next(st, r).await? {
            let url = format!("{WATCH}?v={id}");
            let mut cmd = ytdlp(&st.cfg);
            let mut home = std::ffi::OsString::from("home:");
            home.push(work);
            // under its last name from the first byte (no .part), and left as it came (no fixing up after): the bytes
            // someone has heard so far are the file's first bytes for good
            cmd.args(["-f", "bestaudio/best", "--no-part", "--fixup", "never", "--print", "before_dl:%()j", "-o", "song.%(ext)s", "-P"]);
            cmd.arg(home).arg("--").arg(&url);
            let (mut child, out, mut err) = spawn(&st.cfg, cmd).await?;
            let said = tokio::spawn(async move {
                let mut text = String::new();
                let _ = (&mut err).take(64 << 10).read_to_string(&mut text).await;
                let _ = tokio::io::copy(&mut err, &mut tokio::io::sink()).await; // never left waiting to be read
                text
            });
            let mut lines = tokio::io::BufReader::new(out).lines();
            let first = tokio::time::timeout(Duration::from_secs(120), async {
                while let Ok(Some(l)) = lines.next_line().await {
                    if let Ok(v) = serde_json::from_str::<Value>(l.trim()) {
                        return Some(v);
                    }
                }
                None
            })
            .await;
            let info = match first {
                Ok(Some(info)) if fits(r, &info) => info,
                other => {
                    // not this song, not to be had (private, another country, a sign-in asked), or it never answered
                    let _ = child.kill().await;
                    let said = said.await.unwrap_or_default();
                    let another = matches!(other, Ok(Some(_)));
                    if another || gone(&said) {
                        looks.didnt_do(st, r, &id).await;
                    }
                    if !another {
                        failed = Some(Ran { ok: false, out: String::new(), err: said }.problem());
                    }
                    for f in walkdir::WalkDir::new(work).min_depth(1).into_iter().flatten().filter(|e| e.file_type().is_file()) {
                        let _ = tokio::fs::remove_file(f.path()).await;
                    }
                    continue;
                }
            };
            remember(st, &r.key, &id).await;
            tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
            let ext: String = info["ext"].as_str().unwrap_or("").chars().filter(char::is_ascii_alphanumeric).take(8).collect();
            if ext.is_empty() {
                let _ = child.kill().await;
                bail!("yt-dlp didn't say what kind of file the song is");
            }
            return Ok(Some(Started { id, info, file: work.join(format!("song.{ext}")), child, said }));
        }
        match failed {
            Some(why) if looks.found() <= 1 => bail!("YouTube Music didn't give the song: {why}"),
            _ => Ok(None),
        }
    }

    /// The album and year a video's song is from, as yt-dlp says them.
    pub(crate) fn album_and_year(info: &Value) -> (Option<String>, Option<u32>) {
        let album = info["album"].as_str().filter(|a| !a.is_empty()).map(String::from);
        let year = info["release_year"].as_u64().or_else(|| info["release_date"].as_str().and_then(|d| d.get(..4)?.parse().ok()));
        (album, year.map(|y| y as u32))
    }

    /// The song from YouTube Music into `work`: (video id, its album there). None: nothing there is this song.
    pub async fn fetch(st: &AppState, r: &Req, work: &Path) -> Result<Option<(String, Option<String>)>> {
        let mut looks = Candidates::new(st, r).await;
        let mut failed = None;
        while let Some(id) = looks.next(st, r).await? {
            let url = format!("{WATCH}?v={id}");
            let mut cmd = ytdlp(&st.cfg);
            cmd.args(["--dump-json", "-f", "bestaudio/best", "--"]).arg(&url);
            let ran = run_ytdlp(&st.cfg, cmd, 120).await?;
            let Some(info) = ran.out.lines().find_map(|l| serde_json::from_str::<Value>(l.trim()).ok()).filter(|_| ran.ok) else {
                failed = Some(ran.problem()); // not to be had (private, another country, a sign-in asked): the next one
                if gone(&ran.err) {
                    looks.didnt_do(st, r, &id).await;
                }
                continue;
            };
            if !fits(r, &info) {
                looks.didnt_do(st, r, &id).await;
                continue;
            }
            remember(st, &r.key, &id).await;
            // as it is there (Opus or AAC), only taken out of its container: never converted again
            let mut cmd = ytdlp(&st.cfg);
            // (the folder by -P and not in -o: there a % in its path would be read as part of the name's pattern)
            let mut home = std::ffi::OsString::from("home:");
            home.push(work);
            cmd.args(["-f", "bestaudio/best", "-x", "-o", "song.%(ext)s", "-P"]).arg(home).arg("--").arg(&url);
            let ran = run_ytdlp(&st.cfg, cmd, 900).await?;
            // (a file there isn't enough: when its last step breaks off, half the song has its last name already)
            let Some(file) = audio_in(work).filter(|_| ran.ok) else {
                bail!("YouTube Music's download failed: {}", ran.problem());
            };
            let (album, year) = album_and_year(&info);
            let (tags, path) = (Tags::of(r, album.as_deref(), year), file.clone());
            if let Err(e) = tokio::task::spawn_blocking(move || tags.write(&path)).await? {
                // (it would be filed under its file's name with no artist: better not at all)
                bail!("the song from YouTube Music couldn't be tagged: {e:#}");
            }
            return Ok(Some((id, album)));
        }
        match failed {
            Some(why) if looks.found() <= 1 => bail!("YouTube Music didn't give the song: {why}"),
            _ => Ok(None),
        }
    }

    /// What a song from YouTube Music is tagged with (its file comes with no tags): what was asked for.
    pub(crate) struct Tags {
        title: String,
        artists: Vec<String>,
        album: String,
        year: Option<u32>,
    }

    impl Tags {
        pub(crate) fn of(r: &Req, album: Option<&str>, year: Option<u32>) -> Self {
            let album = if r.album.trim().is_empty() { album.unwrap_or("").to_string() } else { r.album.clone() };
            Self { title: r.title.clone(), artists: r.artists(), album, year }
        }

        pub(crate) fn write(&self, path: &Path) -> Result<()> {
            use lofty::{
                prelude::*,
                tag::{ItemKey, Tag},
            };
            let mut tf = lofty::read_from_path(path)?;
            if tf.primary_tag().is_none() {
                tf.insert_tag(Tag::new(tf.primary_tag_type()));
            }
            let tag = tf.primary_tag_mut().ok_or_else(|| anyhow!("no tag"))?;
            tag.set_title(self.title.clone());
            tag.set_artist(self.artists.join(", "));
            if let Some(first) = self.artists.first() {
                tag.remove_key(&ItemKey::AlbumArtist);
                tag.insert_text(ItemKey::AlbumArtist, first.clone());
            }
            if !self.album.is_empty() {
                tag.set_album(self.album.clone());
            }
            if let Some(y) = self.year {
                tag.set_year(y);
            }
            crate::tags::write::save(tag, path)
        }
    }
}

// ───────────── TIDAL ─────────────

pub mod tidal {
    use super::*;
    use crate::import::link;

    const NOT_SIGNED_IN: &str = "tiddl isn't signed in to TIDAL: run `conductor tidal login`";

    /// A song in TIDAL's catalog.
    #[derive(Debug, Clone, PartialEq)]
    pub(crate) struct Track {
        pub id: String,
        pub title: String,
        pub artists: Vec<String>,
        pub album: String,
        pub secs: f64,
        pub isrc: String,
    }

    /// The songs in an answer of TIDAL's API (`/tracks?include=artists,albums`), in its order.
    pub(crate) fn tracks(p: &Value) -> Vec<Track> {
        let named = |kind: &str, field: &str| -> std::collections::HashMap<String, String> {
            p["included"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|i| i["type"] == kind)
                .filter_map(|i| Some((i["id"].as_str()?.to_string(), i["attributes"][field].as_str()?.to_string())))
                .collect()
        };
        let (artists, albums) = (named("artists", "name"), named("albums", "title"));
        let mut out = vec![];
        for t in p["data"].as_array().into_iter().flatten().filter(|t| t["type"] == "tracks") {
            let Some(id) = t["id"].as_str().filter(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit())) else { continue };
            let a = &t["attributes"];
            let rel = |name: &str, names: &std::collections::HashMap<String, String>| -> Vec<String> {
                t["relationships"][name]["data"].as_array().into_iter().flatten().filter_map(|r| names.get(r["id"].as_str()?)).cloned().collect()
            };
            let title = match (a["title"].as_str().unwrap_or(""), a["version"].as_str().filter(|v| !v.is_empty())) {
                (t, Some(v)) => format!("{t} ({v})"),
                (t, None) => t.to_string(),
            };
            out.push(Track {
                id: id.to_string(),
                title,
                artists: rel("artists", &artists),
                album: rel("albums", &albums).into_iter().next().unwrap_or_default(),
                secs: link::iso_duration_ms(a["duration"].as_str().unwrap_or("")) as f64 / 1000.0,
                isrc: a["isrc"].as_str().unwrap_or("").to_uppercase(),
            });
        }
        out
    }

    /// The one to take: from the album asked for when there is one, else the first.
    pub(crate) fn pick(r: &Req, found: Vec<Track>) -> Option<Track> {
        let at = found.iter().position(|t| same_album(r, &format!("{}/x", t.album)) == Some(true)).unwrap_or(0);
        found.into_iter().nth(at)
    }

    /// This song in TIDAL's catalog: the same recording (its ISRC) when TIDAL has it, else by name.
    async fn find(st: &AppState, r: &Req) -> Result<Option<Track>> {
        let c = link::client(st, true)?;
        let token = link::tidal_token(st, &c).await?;
        let base = st.cfg.tidal_api_url.trim_end_matches('/');
        let cc = st.cfg.tidal_country.to_uppercase();
        if let Some(isrc) = r.isrc.as_deref().map(str::trim).filter(|i| i.len() == 12) {
            let q = link::query(&[("countryCode", &cc), ("filter[isrc]", &isrc.to_uppercase()), ("include", "artists,albums")]);
            if let Some(p) = link::json(&c, &format!("{base}/tracks?{q}"), Some(&token), "TIDAL").await? {
                let same: Vec<Track> = tracks(&p).into_iter().filter(|t| !other_version(&r.title, &t.title)).collect();
                if let Some(t) = pick(r, same) {
                    return Ok(Some(t));
                }
            }
        }
        // by name: the search gives ids, the songs themselves are read after
        let words = crate::catalog::acquire::urlencode(&query(r));
        let q = link::query(&[("countryCode", &cc), ("include", "tracks")]);
        let Some(p) = link::json(&c, &format!("{base}/searchResults/{words}/relationships/tracks?{q}"), Some(&token), "TIDAL").await? else {
            return Ok(None);
        };
        let ids: Vec<&str> = p["data"].as_array().into_iter().flatten().filter(|i| i["type"] == "tracks").filter_map(|i| i["id"].as_str()).take(20).collect();
        if ids.is_empty() {
            return Ok(None);
        }
        let q = link::query(&[("countryCode", &cc), ("filter[id]", &ids.join(",")), ("include", "artists,albums")]);
        let Some(p) = link::json(&c, &format!("{base}/tracks?{q}"), Some(&token), "TIDAL").await? else { return Ok(None) };
        // in the search's order (the best first), whatever order the songs came back in
        let mut found = tracks(&p);
        found.sort_by_key(|t| ids.iter().position(|i| *i == t.id).unwrap_or(usize::MAX));
        let fit: Vec<Track> = found.into_iter().filter(|t| is_song(r, &t.title, &t.artists.join(" / "), Some(t.secs))).collect();
        Ok(pick(r, fit))
    }

    /// Where tiddl keeps its sign-in (and its own settings): where TIDDL_PATH says; else its own ~/.tiddl when it's
    /// signed in there already; else a folder in Conductor's data, so a service or a container with no home folder
    /// has one that stays. tiddl is always run with it (`conductor tidal login` too).
    pub fn home(cfg: &Config) -> PathBuf {
        if let Some(p) = std::env::var_os("TIDDL_PATH").filter(|p| !p.is_empty()) {
            return p.into();
        }
        let own = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join(".tiddl"));
        match own {
            Some(p) if signed_in_at(&p) => p,
            _ => cfg.data_dir.join("tiddl"),
        }
    }

    fn tiddl(cfg: &Config) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(cfg.tiddl());
        let home = home(cfg);
        // tiddl asks for the home folder as it starts; a service's user may have none
        if cfg!(unix) && std::env::var_os("HOME").is_none_or(|h| h.is_empty()) {
            cmd.env("HOME", &home);
        }
        cmd.env("TIDDL_PATH", home);
        if let Some(p) = crate::net::downloads_proxy(cfg) {
            for k in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY", "https_proxy", "http_proxy", "all_proxy"] {
                cmd.env(k, &p);
            }
        }
        cmd
    }

    /// `conductor tidal login`: tiddl's own sign-in (a link to open and approve with your TIDAL account), kept where
    /// Conductor's tiddl looks for it.
    pub async fn login(cfg: &Config) -> Result<()> {
        let home = home(cfg);
        std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;
        let mut cmd = tiddl(cfg);
        cmd.args(["auth", "login", "--no-browser"]);
        let status = cmd.status().await.with_context(|| format!("{} couldn't be started (is tiddl installed?)", cfg.tiddl().display()))?;
        if !status.success() || !signed_in_at(&home) {
            bail!("tiddl didn't sign in");
        }
        println!("Signed in to TIDAL (kept in {}).", home.display());
        if !cfg.tidal_downloads {
            println!("Turn TIDAL on with tidal_downloads = true (and tidal_client_id / tidal_client_secret, to find the songs).");
        }
        Ok(())
    }

    /// Does tiddl's folder hold a sign-in (auth.json with a token; tiddl renews it by itself)?
    pub(crate) fn signed_in_at(home: &Path) -> bool {
        let Ok(text) = std::fs::read_to_string(home.join("auth.json")) else { return false };
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        v["token"].as_str().is_some_and(|t| !t.is_empty())
    }

    /// Can TIDAL be used: the API key is set, tiddl runs and is signed in. Says what's there, or what's missing.
    pub async fn ready(st: &AppState) -> Result<String> {
        if st.cfg.tidal_client_id.is_none() || st.cfg.tidal_client_secret.is_none() {
            bail!("finding songs on TIDAL needs its free API key: tidal_client_id and tidal_client_secret (developer.tidal.com)");
        }
        // tiddl makes its folder as it starts, and stops when it can't (a container's user has no home to make it in)
        let home = home(&st.cfg);
        let _ = std::fs::create_dir_all(&home);
        version(&st.cfg.tiddl(), "--help", &[("TIDDL_PATH", &home)]).await?;
        if !signed_in_at(&home) {
            bail!("{NOT_SIGNED_IN}");
        }
        Ok(format!("tiddl, {} quality", st.cfg.tidal_quality))
    }

    /// The song from TIDAL into `work`: (track id, its album there). None: TIDAL doesn't have it.
    pub async fn fetch(st: &AppState, r: &Req, work: &Path) -> Result<Option<(String, Option<String>)>> {
        if !signed_in_at(&home(&st.cfg)) {
            bail!("{NOT_SIGNED_IN}");
        }
        let Some(t) = find(st, r).await? else { return Ok(None) };
        let mut cmd = tiddl(&st.cfg);
        // into its own folder, named by its id; tiddl's own "already downloaded" look is kept to that folder
        cmd.args(["download", "-q", &st.cfg.tidal_quality, "--no-skip", "-o", "{item.id}"]);
        cmd.arg("-p").arg(work).arg("--scan-path").arg(work).args(["url", &format!("track/{}", t.id)]);
        cmd.env("NO_COLOR", "1").env("COLUMNS", "200");
        let ran = run(cmd, "tiddl", 900).await?;
        if audio_in(work).is_none() {
            bail!("TIDAL's download failed: {}", ran.problem());
        }
        Ok(Some((t.id, Some(t.album).filter(|a| !a.is_empty()))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(title: &str, artist: &str, album: &str, secs: i64) -> Req {
        Req {
            key: "dz-t-1".into(),
            title: title.into(),
            artists_json: serde_json::to_string(&[artist]).unwrap(),
            album: album.into(),
            duration_ms: secs * 1000,
            isrc: None,
            folder: "Songs".into(),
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

    #[test]
    fn the_order_is_the_settings_then_the_rest() {
        let mut c = Config::default();
        assert!(order(&c).is_empty() && !any_direct(&c));
        c.youtube_music = true;
        c.tidal_downloads = true;
        c.slskd_url = Some("http://x".into());
        c.slskd_api_key = Some("k".into());
        assert_eq!(order(&c), [Source::Tidal, Source::Soulseek, Source::YouTube]);
        c.download_order = vec!["YouTube".into()];
        assert_eq!(order(&c), [Source::YouTube, Source::Tidal, Source::Soulseek], "one that isn't named comes after");
        c.download_order = vec!["soulseek".into(), "youtube music".into(), "tidal".into(), "soulseek".into()];
        assert_eq!(order(&c), [Source::Soulseek, Source::YouTube, Source::Tidal]);
        c.tidal_downloads = false;
        c.slskd_api_key = None;
        assert_eq!(order(&c), [Source::YouTube], "only the ones that are set up");
        assert_eq!(Source::parse("spotify"), None);
        for s in Source::ALL {
            assert_eq!(Source::parse(s.word()), Some(s));
            assert_eq!(Source::parse(s.name()), Some(s));
        }
    }

    #[test]
    fn only_the_song_itself() {
        let r = req("Once in a Lifetime", "Talking Heads", "Remain in Light", 259);
        assert!(is_song(&r, "Once in a Lifetime", "Talking Heads", Some(259.0)));
        assert!(is_song(&r, "Once in a Lifetime (2005 Remaster)", "Talking Heads / Talking Heads - Topic", Some(262.0)));
        assert!(is_song(&r, "Once In A Lifetime", "Talking Heads", None), "no length told: the names decide");
        assert!(!is_song(&r, "Once in a Lifetime (Live)", "Talking Heads", Some(259.0)));
        assert!(!is_song(&r, "Once in a Lifetime", "Talking Heads", Some(330.0)), "another length: another recording");
        assert!(!is_song(&r, "Once in a Lifetime", "Some Tribute Band", Some(259.0)));
        assert!(!is_song(&r, "Lifetime", "Talking Heads", Some(259.0)));
        assert!(!is_song(&r, "Once in a Lifetime Sunshine Supermix", "Talking Heads", Some(259.0)));
        // a live version that was asked for is itself
        let live = req("Once in a Lifetime (Live)", "Talking Heads", "Stop Making Sense", 330);
        assert!(is_song(&live, "Once in a Lifetime (Live)", "Talking Heads", Some(331.0)));
        // any alphabet
        let ru = req("Город золотой", "Аквариум", "", 0);
        assert!(is_song(&ru, "Gorod zolotoy", "Akvarium", None));
    }

    #[test]
    fn youtube_musics_answers() {
        let out = "{\"id\": \"abcDEF12345\", \"title\": \"Once in a Lifetime\", \"url\": \"https://music.youtube.com/watch?v=abcDEF12345\"}\n\
                   WARNING: something\n\
                   {\"id\": \"../../etc\", \"title\": \"not an id\"}\n\
                   {\"id\": \"zyx_-987654\", \"title\": \"Once in a Lifetime (Live)\"}\n";
        assert_eq!(
            youtube::search_results(out),
            [("abcDEF12345".to_string(), "Once in a Lifetime".to_string()), ("zyx_-987654".to_string(), "Once in a Lifetime (Live)".to_string())]
        );
        let r = req("Once in a Lifetime", "Talking Heads", "Remain in Light", 259);
        let song = json!({ "title": "Once in a Lifetime (2005 Remaster)", "track": "Once in a Lifetime", "artists": ["Talking Heads"],
                           "channel": "Talking Heads - Topic", "album": "Remain in Light", "duration": 260 });
        assert!(youtube::fits(&r, &song));
        // a video of it: only the channel says who it's by
        assert!(youtube::fits(&r, &json!({ "title": "Once in a Lifetime", "channel": "Talking Heads", "duration": 261 })));
        assert!(!youtube::fits(&r, &json!({ "title": "Once in a Lifetime (Live at Wembley)", "track": "Once in a Lifetime", "artists": ["Talking Heads"], "duration": 260 })));
        assert!(!youtube::fits(&r, &json!({ "title": "Once in a Lifetime", "channel": "Karaoke Hits", "duration": 259 })));
        assert!(!youtube::fits(&r, &json!({ "title": "Once in a Lifetime", "artists": ["Talking Heads"], "duration": 259, "is_live": true })));
    }

    #[test]
    fn tidals_answers() {
        let p = json!({
            "data": [
                { "id": "111", "type": "tracks", "attributes": { "title": "Once in a Lifetime", "version": "2005 Remaster", "isrc": "usrh10501234", "duration": "PT4M19S" },
                  "relationships": { "artists": { "data": [{ "id": "9", "type": "artists" }] }, "albums": { "data": [{ "id": "70", "type": "albums" }] } } },
                { "id": "222", "type": "tracks", "attributes": { "title": "Once in a Lifetime", "isrc": "USRH10501234", "duration": "PT4M19S" },
                  "relationships": { "artists": { "data": [{ "id": "9", "type": "artists" }] }, "albums": { "data": [{ "id": "71", "type": "albums" }] } } },
                { "id": "not-a-number", "type": "tracks", "attributes": { "title": "x" } },
            ],
            "included": [
                { "id": "9", "type": "artists", "attributes": { "name": "Talking Heads" } },
                { "id": "70", "type": "albums", "attributes": { "title": "The Best of Talking Heads" } },
                { "id": "71", "type": "albums", "attributes": { "title": "Remain in Light (Deluxe Version)" } },
            ],
        });
        let found = tidal::tracks(&p);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].title, "Once in a Lifetime (2005 Remaster)");
        assert_eq!((found[0].artists.as_slice(), found[0].album.as_str()), (&["Talking Heads".to_string()][..], "The Best of Talking Heads"));
        assert_eq!((found[0].secs, found[0].isrc.as_str()), (259.0, "USRH10501234"));
        // the one from the album that was asked for, when there is one
        let r = req("Once in a Lifetime", "Talking Heads", "Remain in Light", 259);
        assert_eq!(tidal::pick(&r, found.clone()).unwrap().id, "222");
        assert_eq!(tidal::pick(&req("Once in a Lifetime", "Talking Heads", "Sand in the Vaseline", 259), found).unwrap().id, "111");
        assert_eq!(tidal::pick(&r, vec![]), None);
    }

    /// What YouTube gives has no tags: Opus mostly, AAC sometimes. Each is tagged with what was asked for.
    #[test]
    fn a_song_from_youtube_is_tagged() {
        let tmp = tempfile::tempdir().unwrap();
        let mut r = req("Город золотой", "Аквариум", "", 2);
        r.artists_json = serde_json::to_string(&["Аквариум", "Guest"]).unwrap();
        for (name, codec) in [("song.opus", "libopus"), ("song.m4a", "aac")] {
            let path = tmp.path().join(name);
            let made = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-map_metadata", "-1", "-c:a", codec])
                .arg(&path)
                .status();
            if !made.is_ok_and(|s| s.success()) {
                eprintln!("skipping {name}: ffmpeg can't make it here");
                continue;
            }
            youtube::Tags::of(&r, Some("Десять стрел"), Some(1986)).write(&path).unwrap();
            let m = crate::library::read_meta(&path);
            assert_eq!((m.title.as_str(), m.artist.as_str(), m.album_artist.as_str()), ("Город золотой", "Аквариум, Guest", "Аквариум"), "{name}");
            assert_eq!((m.album.as_str(), m.year), ("Десять стрел", Some(1986)), "{name}: the album YouTube Music names, when none was asked for");
            assert!(m.duration_ms > 1500, "{name} still plays");
        }
    }

    #[test]
    fn tiddls_sign_in() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!tidal::signed_in_at(tmp.path()), "no auth.json: never signed in");
        std::fs::write(tmp.path().join("auth.json"), r#"{"token":null,"refresh_token":null,"expires_at":0}"#).unwrap();
        assert!(!tidal::signed_in_at(tmp.path()), "signed out");
        std::fs::write(tmp.path().join("auth.json"), r#"{"token":"abc","refresh_token":"def","expires_at":1}"#).unwrap();
        assert!(tidal::signed_in_at(tmp.path()));
    }

    #[test]
    fn a_video_thats_gone_and_one_youtube_wont_give_now() {
        for said in [
            "ERROR: [youtube] abcDEF12345: Video unavailable",
            "ERROR: [youtube] abcDEF12345: Private video. Sign in if you've been granted access to this video",
            "ERROR: [youtube] abcDEF12345: Video unavailable. This video is no longer available because the YouTube account associated with this video has been terminated.",
            "ERROR: [youtube] abcDEF12345: The uploader has not made this video available in your country",
        ] {
            assert!(youtube::gone(said), "{said}");
        }
        for said in [
            "ERROR: [youtube] abcDEF12345: Sign in to confirm you’re not a bot. Use --cookies-from-browser or --cookies for the authentication.",
            "ERROR: [youtube] abcDEF12345: Video unavailable. This content isn't available, try again later. The current session has been rate-limited by YouTube for up to an hour.",
            "ERROR: [youtube] abcDEF12345: Unable to download API page: HTTP Error 503: Service Unavailable",
            "",
        ] {
            assert!(!youtube::gone(said), "{said}");
        }
    }

    #[test]
    fn what_a_program_said_went_wrong() {
        let ran = Ran { ok: false, out: "[youtube] Extracting URL\n".into(), err: "WARNING: x\n\x1b[0;31mERROR:\x1b[0m [youtube] abc: Sign in to confirm you're not a bot\n\n".into() };
        assert_eq!(ran.problem(), "ERROR: [youtube] abc: Sign in to confirm you're not a bot");
        assert_eq!(Ran { ok: false, out: String::new(), err: String::new() }.problem(), "it said nothing");
    }
}
