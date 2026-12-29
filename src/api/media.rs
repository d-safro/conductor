//! Files: stream / download (direct with Range, or transcoded through ffmpeg), cover art, lyrics.

use std::{
    path::{Path, PathBuf},
};

use axum::{
    body::Body,
    http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode, header},
    response::Response,
};
use lofty::prelude::*;
use serde_json::{Value, json};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::{ApiError, AppState, Ctx, Reply, items, ok, raw};
use crate::{config::LibraryConfig, library};

fn library_of(c: &Ctx, id: i64) -> Option<&LibraryConfig> {
    c.st.libs.iter().find(|(l, _)| *l == id).map(|(_, l)| l)
}

/// The file behind a song, or a clear error when it (or its drive) isn't there.
fn file_of(c: &Ctx, t: &items::TrackRow) -> Result<PathBuf, ApiError> {
    let path = library::track_path(&c.st.libs, t.library_id, &t.rel_path).ok_or_else(|| ApiError::not_found("File"))?;
    if path.is_file() {
        return Ok(path);
    }
    match library_of(c, t.library_id) {
        Some(l) if !library::is_online(l) => Err(ApiError::offline()),
        _ => Err(ApiError::not_found("File")),
    }
}

use crate::transcode::{Converted, Target as Transcode};

fn target(format: &str) -> Option<Transcode> {
    Some(match format {
        "mp3" => Transcode { codec: "libmp3lame", container: "mp3", content_type: "audio/mpeg", suffix: "mp3" },
        "opus" => Transcode { codec: "libopus", container: "ogg", content_type: "audio/ogg", suffix: "opus" },
        "ogg" | "vorbis" => Transcode { codec: "libvorbis", container: "ogg", content_type: "audio/ogg", suffix: "ogg" },
        "aac" | "m4a" => Transcode { codec: "aac", container: "adts", content_type: "audio/aac", suffix: "aac" },
        _ => return None,
    })
}

pub async fn stream(c: &Ctx, download: bool) -> Result<Reply, ApiError> {
    if let Some(id) = c.p.get("id").filter(|i| i.starts_with("pe-")) {
        return super::podcasts::stream(c, id, download).await;
    }
    if download {
        let id = c.p.req("id")?;
        if let Some(kind @ ("album" | "artist")) = items::kind_of(c, id).await? {
            return zip_of(c, id, kind == "artist").await;
        }
    }
    let t = items::track(c, c.p.req("id")?).await?;
    let path = file_of(c, &t)?;
    match conversion(c, &t.suffix, t.bitrate, download) {
        None => serve_file(c, &path, &t, download).await,
        Some((x, br)) => transcoded(c, &path, x, br, levelling(c, &t)).await,
    }
}

/// Apps known to level songs themselves with `replayGain`: with `level_conversions_clients` empty, every app but these
/// gets levelled conversions (levelled twice, a loud song would play far too quietly).
const LEVEL_THEMSELVES: &[&str] = &["encore", "symfonium", "feishin", "recital"];

/// The gain a conversion of this song applies for this app (`level_conversions`), if any. The song's `replayGain` is
/// never changed for it: that's sent long before (and apart from) a stream, which may be the file itself.
fn levelling(c: &Ctx, t: &items::TrackRow) -> Option<crate::loudness::Applied> {
    use crate::config::Levelling;
    let album = match c.st.cfg.level_conversions {
        Levelling::Off => return None,
        Levelling::Track => false,
        Levelling::Album => true,
    };
    let client = c.client.to_lowercase();
    let listed: Vec<String> = c.st.cfg.level_conversions_clients.iter().map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()).collect();
    let wanted = if listed.is_empty() { !LEVEL_THEMSELVES.iter().any(|n| client.contains(n)) } else { listed.iter().any(|n| client.contains(n.as_str())) };
    if !wanted {
        return None;
    }
    crate::loudness::conversion_gain(&t.levels(), album)
}

/// What a stream of a file (its suffix and bitrate) is converted to, if anything: the format the app asks for, mp3
/// under its `maxBitRate` when it asks for none, or (`timeOffset`) from the middle of it. A download, or `format=raw`, is the file itself.
pub(super) fn conversion(c: &Ctx, suffix: &str, bitrate: i64, download: bool) -> Option<(Transcode, i64)> {
    let max = c.p.int("maxBitRate").unwrap_or(0).max(0);
    let format = c.p.get("format").unwrap_or("").to_ascii_lowercase();
    let offset = c.p.int("timeOffset").unwrap_or(0).max(0);

    let mut transcode = if download || format == "raw" {
        None
    } else if !format.is_empty() && format != suffix {
        target(&format).map(|x| (x, if max > 0 { max } else { 192 }))
    } else if max > 0 && bitrate > max {
        // the format it asked for, when that's what the file is already; mp3 when it asked for none
        target(&format).or_else(|| target("mp3")).map(|x| (x, max))
    } else if offset > 0 {
        target(if format.is_empty() { "mp3" } else { &format }).map(|x| (x, if max > 0 { max } else { 320 }))
    } else {
        None
    };

    if transcode.is_none() && offset > 0 && !download && format != "raw" {
        // a format it can't make (format=flac, wav…): mp3 rather than the whole file from the start, which the app
        // would play as if it began at the offset
        transcode = target("mp3").map(|x| (x, if max > 0 { max } else { 320 }));
    }
    transcode.map(|(x, br)| (x, br.clamp(32, 512)))
}

async fn serve_file(c: &Ctx, path: &Path, t: &items::TrackRow, download: bool) -> Result<Reply, ApiError> {
    let resp = send_file(path, &c.headers, &[header::IF_MODIFIED_SINCE, header::IF_NONE_MATCH], None).await;
    let (mut parts, body) = resp.into_parts();
    if parts.status.is_success()
        && let Ok(v) = t.content_type.parse()
    {
        parts.headers.insert(header::CONTENT_TYPE, v);
    }
    if download && let Ok(v) = attachment(&format!("{} - {}.{}", t.artist_name, t.title, t.suffix)).parse() {
        parts.headers.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(Reply::Raw(axum::response::Response::from_parts(parts, body)))
}

/// A file, or the part of it asked for (`Range`), given what an app or browser sent (`h`; of it also the headers in
/// `more`). With `etag` that says which version it is, else its time does.
///
/// A download that goes on says which version it has the first part of (`If-Range`): when that's another one than
/// there's now, the answer is the whole file. (`ServeFile` takes no notice of it: the old file's start was joined to
/// the new one's end.)
pub(crate) async fn send_file(path: &Path, h: &HeaderMap, more: &[HeaderName], etag: Option<String>) -> Response {
    let mut req = Request::builder().uri("/");
    let same = match h.get(header::IF_RANGE) {
        None => true,
        Some(had) => {
            let now = match &etag {
                Some(e) => Some(e.clone()),
                None => tokio::fs::metadata(path).await.and_then(|m| m.modified()).ok().map(http_date),
            };
            now.is_some_and(|n| had.as_bytes() == n.as_bytes())
        }
    };
    for k in more.iter().chain(same.then_some(&header::RANGE)) {
        if let Some(v) = h.get(k) {
            req = req.header(k, v);
        }
    }
    // (a path and headers that were sent: always a request)
    let req = req.body(Body::empty()).unwrap_or_default();
    let mut resp = match ServeFile::new(path).oneshot(req).await {
        Ok(r) => r.map(Body::new),
        Err(never) => match never {},
    };
    if let Some(e) = etag.and_then(|e| HeaderValue::from_str(&e).ok()) {
        resp.headers_mut().remove(header::LAST_MODIFIED);
        resp.headers_mut().insert(header::ETAG, e);
    }
    resp
}

/// A time as `Last-Modified` says it.
fn http_date(t: std::time::SystemTime) -> String {
    chrono::DateTime::<chrono::Utc>::from(t).format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

/// A name for a file or folder inside a zip: no slashes or characters Windows can't have, not empty.
fn zip_name(s: &str) -> String {
    let n: String = s.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let n = n.trim().trim_end_matches('.').trim().to_string();
    if n.is_empty() || n == ".." { "_".into() } else { n }
}

/// `download` of an album (or an artist: each album in its own folder): a zip of the original files, made as it's
/// sent (stored, not compressed: music is compressed already), so nothing is built in memory or on disk.
async fn zip_of(c: &Ctx, id: &str, artist: bool) -> Result<Reply, ApiError> {
    let (cond, title) = if artist {
        let a = items::artists_any(c, "ar.id = ?", &[id], "").await?.into_iter().next().ok_or_else(|| ApiError::not_found("Artist"))?;
        ("al.artist_id = ?", a.name)
    } else {
        let a = items::albums_any(c, "al.id = ?", &[id], "").await?.into_iter().next().ok_or_else(|| ApiError::not_found("Album"))?;
        ("t.album_id = ?", format!("{} - {}", a.artist_name, a.name))
    };
    // the songs of it in your library; all of them when it isn't in your library at all
    let order = "ORDER BY al.year, al.sort_name, al.id, COALESCE(t.disc, 1), t.number, t.sort_title";
    let mut songs = items::tracks_where(c, cond, &[id], order).await?;
    if songs.is_empty() {
        songs = items::tracks_any(c, cond, &[id], order).await?;
    }
    let discs: std::collections::HashMap<&str, i64> = songs.iter().fold(Default::default(), |mut m, t| {
        let e = m.entry(t.album_id.as_str()).or_insert(0);
        *e = (*e).max(t.disc.unwrap_or(1));
        m
    });
    let mut files: Vec<(String, PathBuf, u64)> = vec![];
    let mut taken = std::collections::HashSet::new();
    let mut offline = false;
    for t in &songs {
        let path = match file_of(c, t) {
            Ok(p) => p,
            Err(e) => {
                offline |= e.http == StatusCode::SERVICE_UNAVAILABLE;
                continue;
            }
        };
        let num = match (t.number, discs.get(t.album_id.as_str()).copied().unwrap_or(1) > 1) {
            (Some(n), true) => format!("{}-{n:02} ", t.disc.unwrap_or(1)),
            (Some(n), false) => format!("{n:02} "),
            (None, _) => String::new(),
        };
        let folder = if artist { format!("{}/", zip_name(&t.album_name)) } else { String::new() };
        let base = format!("{folder}{}", zip_name(&format!("{num}{}", t.title)));
        let mut name = format!("{base}.{}", t.suffix);
        for n in 2.. {
            if taken.insert(name.to_lowercase()) {
                break;
            }
            name = format!("{base} ({n}).{}", t.suffix);
        }
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        files.push((name, path, size));
    }
    if files.is_empty() {
        return Err(if offline { ApiError::offline() } else { ApiError::not_found("File") });
    }

    // written on a thread of its own into a small channel; the app hanging up ends it
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<axum::body::Bytes>>(8);
    struct Pipe(tokio::sync::mpsc::Sender<std::io::Result<axum::body::Bytes>>);
    impl std::io::Write for Pipe {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.blocking_send(Ok(axum::body::Bytes::copy_from_slice(b))).map_err(|_| std::io::Error::other("the app hung up"))?;
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    tokio::task::spawn_blocking(move || {
        let err = tx.clone();
        let run = || -> zip::result::ZipResult<()> {
            let mut z = zip::ZipWriter::new_stream(std::io::BufWriter::with_capacity(256 * 1024, Pipe(tx)));
            for (name, path, size) in files {
                let opts = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored)
                    .large_file(size >= u32::MAX as u64);
                z.start_file(name.as_str(), opts)?;
                std::io::copy(&mut std::fs::File::open(&path)?, &mut z)?;
            }
            std::io::Write::flush(&mut z.finish()?)?;
            Ok(())
        };
        if let Err(e) = run() {
            // the zip breaks off (not a zip that looks whole without its last songs)
            let _ = err.blocking_send(Err(std::io::Error::other(e.to_string())));
        }
    });
    let body = Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|x| (x, rx)) }));
    Ok(raw(
        StatusCode::OK,
        &[(header::CONTENT_TYPE, "application/zip".into()), (header::CONTENT_DISPOSITION, attachment(&format!("{}.zip", zip_name(&title))))],
        body,
    ))
}

/// Content-Disposition for saving as `name`: a plain ASCII name for old clients and the real one (RFC 6266
/// filename*), so names in any language keep their letters. (A header can only hold ASCII: before, a name with
/// "ö" or "日" made the header fail and the file was saved as "download.view".)
pub fn attachment(name: &str) -> String {
    let name: String = name.chars().map(|c| if c.is_control() || "/\\\"".contains(c) { '_' } else { c }).collect();
    let plain: String = name.chars().map(|c| if c.is_ascii() { c } else { '_' }).collect();
    let utf8: String = name
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{utf8}")
}

/// A file converted (see `conversion`), levelled when `level` says so, from the cache or as it's made. A levelled
/// answer says so: `X-Levelled: track -6.20 dB` (or `album …`; "capped" when its peak kept it from being turned up
/// as far as its gain says).
pub(super) async fn transcoded(c: &Ctx, path: &Path, x: Transcode, kbps: i64, level: Option<crate::loudness::Applied>) -> Result<Reply, ApiError> {
    let offset = c.p.int("timeOffset").unwrap_or(0).max(0);
    converted(&c.st, &c.headers, path, x, kbps, level, offset).await
}

/// A file as MP3, for a browser that can't play it (a share link's page).
pub(super) async fn as_mp3(st: &AppState, h: &HeaderMap, path: &Path) -> Result<Reply, ApiError> {
    let x = target("mp3").ok_or_else(|| ApiError::not_found("Format"))?;
    converted(st, h, path, x, 256, None, 0).await
}

async fn converted(st: &AppState, h: &HeaderMap, path: &Path, x: Transcode, kbps: i64, level: Option<crate::loudness::Applied>, offset: i64) -> Result<Reply, ApiError> {
    let gain = level.map(|l| l.gain);
    let conv = crate::transcode::convert(&st.cfg, &st.transcode_slots, path, x, kbps, gain, offset).await.map_err(|e| {
        let m = e.to_string();
        let http = if m.contains("busy") { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::INTERNAL_SERVER_ERROR };
        ApiError { http, ..ApiError::new(0, m) }
    })?;
    let mark = (header::HeaderName::from_static("x-transcoded"), format!("{}@{kbps}k", x.suffix));
    let levelled = level.map(|l| {
        let which = if l.album { "album" } else { "track" };
        (header::HeaderName::from_static("x-levelled"), format!("{which} {:.2} dB{}", l.gain, if l.capped { " capped" } else { "" }))
    });
    let body = match conv {
        Converted::Cached(file, before) => {
            // from the cache: a plain file, so ranges (seeking) work
            // (its time is when it was last sent; its name says which song, as it is now, at what quality)
            let version = file.file_name().map(|n| format!("\"{}\"", n.to_string_lossy()));
            let resp = send_file(&file, h, &[], version).await;
            let (mut parts, body) = resp.into_parts();
            parts.headers.insert(header::CONTENT_TYPE, header::HeaderValue::from_static(x.content_type));
            for (k, v) in [Some(&mark), levelled.as_ref()].into_iter().flatten() {
                if let Ok(v) = v.parse() {
                    parts.headers.insert(k.clone(), v);
                }
            }
            parts.headers.insert(header::HeaderName::from_static("x-transcode-cache"), header::HeaderValue::from_static(if before { "hit" } else { "miss" }));
            return Ok(Reply::Raw(axum::response::Response::from_parts(parts, body)));
        }
        Converted::Growing(f, state, l) => Body::from_stream(crate::transcode::follow(f, state, l)),
        Converted::Piped(out, first) => {
            let rest = tokio_util::io::ReaderStream::with_capacity(out, 64 * 1024);
            Body::from_stream(futures_util::StreamExt::chain(
                futures_util::stream::once(async move { Ok(axum::body::Bytes::from(first)) }),
                rest,
            ))
        }
    };
    let mut headers = vec![(header::CONTENT_TYPE, x.content_type.to_string()), mark, (header::HeaderName::from_static("x-transcode-cache"), "miss".into())];
    headers.extend(levelled);
    Ok(raw(StatusCode::OK, &headers, body))
}

// ── cover art ──

/// The cover picture in a folder, the best named one.
fn folder_image(dir: &Path) -> Option<PathBuf> {
    let there = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path());
    there.filter_map(|p| Some((library::cover_rank(&p)?, p))).min_by_key(|(rank, _)| *rank).map(|(_, p)| p)
}

fn embedded_image(file: &Path) -> Option<Vec<u8>> {
    let tf = library::read_tagged(file, Default::default()).ok()?.ok()?;
    let mut pics: Vec<&lofty::picture::Picture> = tf.tags().iter().flat_map(|t| t.pictures()).collect();
    pics.sort_by_key(|p| if p.pic_type() == lofty::picture::PictureType::CoverFront { 0 } else { 1 });
    pics.first().map(|p| p.data().to_vec())
}

fn sniff(b: &[u8]) -> &'static str {
    if b.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if b.len() > 12 && &b[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/jpeg"
    }
}

pub async fn cover_art(c: &Ctx) -> Result<Reply, ApiError> {
    let size = c.p.int("size").filter(|s| *s > 0).map(|s| s.min(2000) as u32);
    match cover_for(&c.st, c.p.req("id")?, size).await? {
        Some(b) => Ok(image_reply(b)),
        // Encore and Recital draw their own picture for an album without one; other apps expect a picture (as
        // Navidrome sends), and some show a broken image or keep asking otherwise
        None if knows_no_cover(&c.client) => Err(ApiError { http: StatusCode::NOT_FOUND, ..ApiError::not_found("Cover art") }),
        None if !exists(c).await? => Err(ApiError { http: StatusCode::NOT_FOUND, ..ApiError::not_found("Cover art") }),
        None => {
            let size = size.unwrap_or(600).clamp(16, 1200);
            let png = tokio::task::spawn_blocking(move || placeholder(size)).await.map_err(|e| ApiError::from(anyhow::anyhow!(e)))?;
            Ok(raw(
                StatusCode::OK,
                &[(header::CONTENT_TYPE, "image/png".into()), (header::CACHE_CONTROL, "public, max-age=3600".into())],
                Body::from(png),
            ))
        }
    }
}

/// Whether the id is a song, album, artist or playlist here (an unknown one stays "not found").
async fn exists(c: &Ctx) -> Result<bool, ApiError> {
    let id = c.p.req("id")?;
    if let Some(rest) = id.strip_prefix("pl-") {
        let pid = rest.split('_').next().unwrap_or(rest);
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM playlist WHERE id = ?").bind(pid).fetch_one(&c.st.db).await?;
        return Ok(n > 0);
    }
    let bare = ["mf-", "al-", "ar-"].iter().find_map(|p| id.strip_prefix(p)).map(|r| r.split('_').next().unwrap_or(r)).unwrap_or(id);
    Ok(super::items::kind_of(c, bare).await?.is_some())
}

/// Apps that show their own picture when there's no cover (a "not found" is what they want).
fn knows_no_cover(client: &str) -> bool {
    let c = client.to_ascii_lowercase();
    c.starts_with("encore") || c == "recital"
}

/// The picture for an album without one: a plain record on a dark square, the same for every album.
pub fn placeholder(size: u32) -> Vec<u8> {
    let half = size as f32 / 2.0;
    let img = image::RgbImage::from_fn(size, size, |x, y| {
        let (dx, dy) = (x as f32 + 0.5 - half, y as f32 + 0.5 - half);
        let r = (dx * dx + dy * dy).sqrt() / half; // 0 at the centre, 1 at the edge's middle
        let v = match r {
            r if r < 0.05 => 0x2a, // the hole
            r if r < 0.22 => 0x6b, // the label
            r if r < 0.7 => {
                // the grooves
                if ((r * 60.0) as i32) % 3 == 0 { 0x3a } else { 0x33 }
            }
            r if r < 0.72 => 0x44,
            _ => 0x2a,
        };
        image::Rgb([v, v, v + 4])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Png).expect("png");
    out.into_inner()
}

/// Where a cover comes from.
enum Source {
    /// a song's folder, or the song's file
    Song { library: i64, rel: String },
    Playlist(PathBuf),
    /// (its address)
    Podcast(String),
}

/// A cover picture for any id (song, album, artist, `pl-<playlist>`), at most `size` pixels on a side.
/// Navidrome-style ids (`al-<id>_<hash>`, `mf-…`, `ar-…`) work too, for apps that remember them.
///
/// Resized ones are kept, each with a time of its own that says which picture it was made from (`Source`, as the
/// last scan found it; nothing on the music drive is looked at). Once that's another one it's made again. One whose
/// picture can't be reached now (the drive isn't connected) is still sent.
pub async fn cover_for(st: &AppState, id: &str, size: Option<u32>) -> Result<Option<Vec<u8>>, ApiError> {
    let Some((source, stamp)) = cover_source(st, id).await? else { return Ok(None) };
    let cache = size.map(|s| st.cfg.cache_dir().join("covers").join(cache_name(id, s)));
    let made = made_at(stamp);
    let mut kept = None;
    if let Some(p) = &cache
        && let Ok(b) = tokio::fs::read(p).await
        && !b.is_empty()
    {
        if tokio::fs::metadata(p).await.and_then(|m| m.modified()).is_ok_and(|t| t == made) {
            return Ok(Some(b));
        }
        kept = Some(b);
    }
    let found = match source {
        Source::Song { library, rel } => song_image(st, library, &rel, size).await,
        Source::Playlist(p) => Ok(tokio::fs::read(p).await.ok().and_then(|b| sized(b, size))),
        Source::Podcast(url) => match super::podcasts::cover_bytes(st, &url).await {
            Ok(b) => Ok(sized(b, size)),
            Err(_) => Err(ApiError::not_found("Cover art")),
        },
    };
    let picture = match found {
        Ok(Some(b)) => b,
        Ok(None) => return Ok(None),
        Err(_) if kept.is_some() => return Ok(kept),
        Err(e) if e.code == 70 => return Ok(None),
        Err(e) => return Err(e),
    };
    if let Some(p) = cache {
        let b = picture.clone();
        // (one that can't be kept is made again the next time)
        let _ = tokio::task::spawn_blocking(move || keep_cover(&p, &b, made)).await;
    }
    Ok(Some(picture))
}

/// The time a cover's copy in the cache is given (even seconds from 1980 on, which every file system can keep).
fn made_at(stamp: i64) -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(315_532_800 + stamp.rem_euclid(800_000_000) as u64 * 2)
}

/// A cover put in the cache, whole or not at all. (With the disk full, an empty file was kept and sent from then on.)
fn keep_cover(to: &Path, b: &[u8], made: std::time::SystemTime) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    let part = to.with_extension(format!("{}.part", crate::db::random_id()));
    let write = || {
        let mut f = std::fs::File::create(&part)?;
        f.write_all(b)?;
        f.set_modified(made)?;
        drop(f);
        std::fs::rename(&part, to)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })
}

/// A picture at most `size` pixels on a side, as a JPEG; as it is without a size. None when it isn't a picture (or one
/// of a kind that can't be read).
fn sized(b: Vec<u8>, size: Option<u32>) -> Option<Vec<u8>> {
    let Some(size) = size else {
        let read = image::ImageReader::new(std::io::Cursor::new(&b)).with_guessed_format().ok()?;
        return read.into_dimensions().is_ok().then_some(b);
    };
    let img = image::load_from_memory(&b).ok()?;
    let img = if img.width() > size || img.height() > size { img.thumbnail(size, size) } else { img };
    let mut out = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(&img.to_rgb8()).ok()?;
    Some(out.into_inner())
}

/// The resized cover's file name for an id (any text an app sends): only letters, digits, "-" and "_", so it stays
/// a name inside the cache folder everywhere. (Only "/", "\\" and "." were replaced: on Windows "C:x" made a path
/// on drive C outside it, and "x:y" an alternate data stream.)
fn cache_name(id: &str, size: u32) -> String {
    let safe: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("{safe}_{size}.jpg")
}

/// Where the picture for an id is, and a number that's another once it changes: a playlist's own (uploaded, or brought
/// over from Navidrome), a podcast's, or for a song, album or artist one of its songs'.
async fn cover_source(st: &AppState, id: &str) -> Result<Option<(Source, i64)>, ApiError> {
    if super::podcasts::is_podcast_id(id) {
        let url = super::podcasts::cover_url(st, id).await?;
        return Ok(url.map(|u| (library::stamp_of(&u), u)).map(|(s, u)| (Source::Podcast(u), s)));
    }
    let bare = |rest: &str| rest.split('_').next().unwrap_or(rest).to_string();
    if let Some(rest) = id.strip_prefix("pl-") {
        let path: Option<String> =
            sqlx::query_scalar("SELECT image_path FROM playlist WHERE id = ?").bind(bare(rest)).fetch_optional(&st.db).await?.flatten();
        return Ok(path.map(|p| (Source::Playlist(st.cfg.playlist_image(&p)), library::stamp_of(&p))));
    }
    let id = ["mf-", "al-", "ar-"].iter().find_map(|p| id.strip_prefix(p)).map(bare).unwrap_or(id.to_string());
    const WHICH: [&str; 3] = [
        "SELECT library_id, rel_path, id, size, mtime FROM track WHERE id = ?",
        "SELECT t.library_id, t.rel_path, t.id, t.size, t.mtime FROM album al JOIN track t ON t.id = al.cover_track_id WHERE al.id = ?",
        "SELECT t.library_id, t.rel_path, t.id, t.size, t.mtime FROM album al JOIN track t ON t.id = al.cover_track_id
          WHERE al.artist_id = ? AND al.song_count > 0 ORDER BY al.year DESC LIMIT 1",
    ];
    for q in WHICH {
        if let Some((library, rel, track, len, mtime)) = sqlx::query_as::<_, (i64, String, String, i64, i64)>(q).bind(&id).fetch_optional(&st.db).await? {
            let dir = rel.rsplit_once('/').map_or("", |(d, _)| d);
            let folder: Option<i64> = sqlx::query_scalar("SELECT stamp FROM folder_picture WHERE library_id = ? AND dir = ?")
                .bind(library)
                .bind(dir)
                .fetch_optional(&st.db)
                .await?;
            let stamp = library::stamp_of(&format!("{track}|{len}|{mtime}|{folder:?}"));
            return Ok(Some((Source::Song { library, rel }, stamp)));
        }
    }
    Ok(None)
}

/// A song's picture: an image file in its folder, else (also when that isn't a picture) one inside the file.
async fn song_image(st: &AppState, lib: i64, rel: &str, size: Option<u32>) -> Result<Option<Vec<u8>>, ApiError> {
    let file = library::track_path(&st.libs, lib, rel).ok_or_else(|| ApiError::not_found("File"))?;
    if !file.is_file() {
        return match st.libs.iter().find(|(l, _)| *l == lib) {
            Some((_, l)) if !library::is_online(l) => Err(ApiError::offline()),
            _ => Err(ApiError::not_found("File")),
        };
    }
    tokio::task::spawn_blocking(move || {
        // a GIF or BMP can't be read here, but an app that asks for the picture as it is may show it
        let other = |b: &[u8]| (size.is_none() && image::guess_format(b).is_ok_and(|f| !f.reading_enabled())).then(|| b.to_vec());
        let mut last = None;
        if let Some(p) = file.parent().and_then(folder_image) {
            use std::io::ErrorKind::{NotFound, PermissionDenied};
            let b = match std::fs::read(p) {
                Err(e) if !matches!(e.kind(), NotFound | PermissionDenied) => return Err(anyhow::Error::from(e).into()),
                r => r.unwrap_or_default(),
            };
            last = other(&b);
            if let Some(b) = sized(b, size) {
                return Ok(Some(b));
            }
        }
        let Some(b) = embedded_image(&file) else { return Ok(last) };
        last = last.or_else(|| other(&b));
        Ok(sized(b, size).or(last))
    })
    .await
    .map_err(|e| ApiError::from(anyhow::anyhow!(e)))?
}

fn image_reply(b: Vec<u8>) -> Reply {
    raw(
        StatusCode::OK,
        &[(header::CONTENT_TYPE, sniff(&b).to_string()), (header::CACHE_CONTROL, "public, max-age=86400".into())],
        Body::from(b),
    )
}

// ── lyrics ──

#[derive(Debug, PartialEq)]
pub struct Line {
    pub start_ms: Option<i64>,
    pub text: String,
}

/// LRC ("[01:02.50]text") into lines; plain text into unsynced lines. A time for each word ("<01:02.50>word") is left
/// out, and an `[offset:…]` is taken into the lines' times.
pub fn parse_lyrics(s: &str) -> (bool, Vec<Line>) {
    let mut out = vec![];
    let mut synced = false;
    let mut offset = 0;
    for raw in s.trim_start_matches('\u{feff}').lines() {
        let mut rest = raw.trim();
        let mut stamps = vec![];
        while let Some(r) = rest.strip_prefix('[') {
            let Some(end) = r.find(']') else { break };
            let tag = &r[..end];
            if let Some(ms) = parse_stamp(tag) {
                stamps.push(ms);
            } else if tag.contains(':') && stamps.is_empty() {
                // metadata like [ar:Artist]
                if let Some((k, v)) = tag.split_once(':')
                    && k.trim().eq_ignore_ascii_case("offset")
                {
                    offset = v.trim().parse::<i32>().unwrap_or(0) as i64;
                }
                rest = "";
                break;
            } else {
                break;
            }
            rest = r[end + 1..].trim_start();
        }
        let text = without_word_times(rest);
        if stamps.is_empty() {
            if !text.is_empty() || !out.is_empty() {
                out.push(Line { start_ms: None, text });
            }
        } else {
            synced = true;
            for ms in stamps {
                out.push(Line { start_ms: Some(ms), text: text.clone() });
            }
        }
    }
    if synced {
        out.retain(|l| l.start_ms.is_some());
        for l in &mut out {
            // (a positive one: the lines come that much sooner)
            l.start_ms = l.start_ms.map(|ms| (ms - offset).max(0));
        }
        out.sort_by_key(|l| l.start_ms);
    }
    (synced, out)
}

/// A line without the times some programs put before each word of it.
fn without_word_times(line: &str) -> String {
    let (mut out, mut rest, mut had) = (String::new(), line, false);
    while let Some(at) = rest.find('<') {
        let (before, tag) = rest.split_at(at);
        out.push_str(before);
        match tag.find('>').filter(|end| parse_stamp(&tag[1..*end]).is_some()) {
            Some(end) => {
                had = true;
                rest = &tag[end + 1..];
            }
            None => {
                out.push('<');
                rest = &tag[1..];
            }
        }
    }
    out.push_str(rest);
    if had { out.split_whitespace().collect::<Vec<_>>().join(" ") } else { out }
}

/// mm:ss, mm:ss.xx, mm:ss:xx (as some programs write it) or hh:mm:ss.xx, in milliseconds.
fn parse_stamp(tag: &str) -> Option<i64> {
    let number = |s: &str| (!s.is_empty() && s.len() <= 6 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<i64>().ok())?;
    // (what's after the point: "5" is half a second)
    let part = |s: &str| number(s).and_then(|_| number(&format!("{:0<3}", &s[..s.len().min(3)])));
    let mut p = tag.trim().split(':').map(str::trim);
    let (a, b, c) = (p.next()?, p.next()?, p.next());
    if p.next().is_some() {
        return None;
    }
    let seconds = |s: &str| match s.split_once(['.', ',']) {
        Some((s, f)) => Some(number(s)? * 1000 + if f.is_empty() { 0 } else { part(f)? }),
        None => Some(number(s)? * 1000),
    };
    match c {
        None => Some(number(a)? * 60_000 + seconds(b)?),
        Some(c) if c.contains(['.', ',']) => Some((number(a)? * 60 + number(b)?) * 60_000 + seconds(c)?),
        Some(c) => Some(number(a)? * 60_000 + number(b)? * 1000 + part(c)?),
    }
}

/// A lyrics file as text. Those not in UTF-8 are UTF-16 (Windows' "Unicode") or in an old Windows code page: the western
/// or the cyrillic one, when what's there looks like it. None for anything else (a chinese one, say): better the lyrics
/// from somewhere else than the wrong letters.
fn lyrics_file(b: Vec<u8>) -> Option<String> {
    let utf16 = |b: &[u8], unit: fn([u8; 2]) -> u16| String::from_utf16_lossy(&b.as_chunks::<2>().0.iter().map(|c| unit(*c)).collect::<Vec<_>>());
    match b.as_slice() {
        [0xff, 0xfe, rest @ ..] => return Some(utf16(rest, u16::from_le_bytes)),
        [0xfe, 0xff, rest @ ..] => return Some(utf16(rest, u16::from_be_bytes)),
        _ => {}
    }
    let b = match String::from_utf8(b) {
        Ok(s) => return Some(s),
        Err(e) => e.into_bytes(),
    };
    const WESTERN: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";
    const CYRILLIC: &str = "ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏђ‘’“”•–—\u{98}™љ›њќћџ\u{a0}ЎўЈ¤Ґ¦§Ё©Є«¬\u{ad}®Ї°±Ііґµ¶·ё№є»јЅѕї";
    let high = |b: &&u8| **b >= 0x80;
    let letters = |r: std::ops::RangeInclusive<u8>| b.iter().filter(|b| r.contains(b)).count();
    let (all, upper, lower) = (b.iter().filter(high).count(), letters(0xc0..=0xdf), letters(0xe0..=0xff));
    let longest = b.split(|b| *b < 0x80).map(<[u8]>::len).max().unwrap_or(0);
    let page: Vec<char> = if longest <= 3 && all * 2 < b.iter().filter(|b| b.is_ascii_alphabetic()).count() {
        // single letters among plain ones
        WESTERN.chars().chain('\u{a0}'..='ÿ').collect()
    } else if longest > 3 && lower > upper * 2 && (upper + lower) * 10 >= all * 9 {
        // whole words of them, mostly small letters
        CYRILLIC.chars().chain('А'..='я').collect()
    } else {
        return None;
    };
    Some(b.iter().map(|b| if *b < 0x80 { *b as char } else { page[(*b - 0x80) as usize] }).collect())
}

/// A song file's own lyrics: the .lrc beside it, else what its tags hold.
pub fn own_lyrics(file: &std::path::Path) -> Option<String> {
    if let Some(s) = std::fs::read(file.with_extension("lrc")).ok().and_then(lyrics_file)
        && !s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}').is_empty()
    {
        return Some(s);
    }
    let tf = library::read_tagged(file, Default::default()).ok()?.ok()?;
    tf.tags().iter().find_map(|t| t.get_string(&ItemKey::Lyrics).map(str::to_string)).filter(|s| !s.trim().is_empty())
}

async fn lyrics_text(c: &Ctx, t: &items::TrackRow) -> Result<Option<String>, ApiError> {
    match file_of(c, t) {
        Ok(file) => {
            let own = tokio::task::spawn_blocking(move || own_lyrics(&file)).await.map_err(|e| ApiError::from(anyhow::anyhow!(e)))?;
            if own.is_some() {
                return Ok(own);
            }
        }
        // the drive isn't connected: that's the answer only when the song has lyrics of its own there
        Err(e) if e.http == StatusCode::SERVICE_UNAVAILABLE => {
            let own: bool = sqlx::query_scalar("SELECT has_lyrics FROM track WHERE id = ?").bind(&t.id).fetch_one(&c.st.db).await?;
            if own {
                return Err(e);
            }
        }
        Err(e) => return Err(e),
    }
    // none of its own: LRCLIB (remembered)
    Ok(crate::online::lyrics(&c.st, &t.id, &t.title, &t.artist_name, &t.album_name, t.duration_ms / 1000).await)
}

pub async fn lyrics_by_song(c: &Ctx) -> Result<Reply, ApiError> {
    let t = items::track(c, c.p.req("id")?).await?;
    let list: Vec<Value> = match lyrics_text(c, &t).await? {
        None => vec![],
        Some(s) => {
            let (synced, lines) = parse_lyrics(&s);
            vec![json!({
                "lang": "und",
                "synced": synced,
                "displayArtist": t.artist_name,
                "displayTitle": t.title,
                "offset": 0,
                "line": lines.iter().map(|l| match l.start_ms {
                    Some(ms) => json!({ "start": ms, "value": l.text }),
                    None => json!({ "value": l.text }),
                }).collect::<Vec<_>>(),
            })]
        }
    };
    ok(json!({ "lyricsList": { "structuredLyrics": list } }))
}

pub async fn lyrics(c: &Ctx) -> Result<Reply, ApiError> {
    let artist = c.p.get("artist").unwrap_or("");
    let title = c.p.get("title").unwrap_or("");
    let found = items::tracks_any(
        c,
        &format!("t.title = ? COLLATE NOCASE AND (? = '' OR t.artist_name = ? COLLATE NOCASE OR {} = ? COLLATE NOCASE)", library::artists_sql("t")),
        &[title, artist, artist, artist],
        "ORDER BY t.has_lyrics DESC LIMIT 1",
    )
    .await?;
    let Some(t) = found.into_iter().next() else {
        return ok(json!({ "lyrics": {} }));
    };
    let text = lyrics_text(c, &t).await?.map(|s| {
        let (_, lines) = parse_lyrics(&s);
        lines.into_iter().map(|l| l.text).collect::<Vec<_>>().join("\n")
    });
    ok(json!({ "lyrics": { "artist": t.artist_name, "title": t.title, "value": text.unwrap_or_default() } }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cover_cache_names_stay_in_the_folder() {
        assert_eq!(cache_name("al-1f2e_3a", 300), "al-1f2e_3a_300.jpg");
        for id in ["C:secret", "x:stream", "..\\..\\x", "../../x", "\\\\?\\C:\\x"] {
            let n = cache_name(id, 300);
            assert!(n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) && !n.contains(".."), "{id} → {n}");
            assert_eq!(std::path::Path::new("covers").join(&n).parent(), Some(std::path::Path::new("covers")));
        }
    }

    #[test]
    fn download_names() {
        assert_eq!(attachment("A - B.flac"), "attachment; filename=\"A - B.flac\"; filename*=UTF-8''A%20-%20B.flac");
        assert_eq!(attachment("Björk - Jóga/\"x\".flac"), "attachment; filename=\"Bj_rk - J_ga__x_.flac\"; filename*=UTF-8''Bj%C3%B6rk%20-%20J%C3%B3ga__x_.flac");
        assert!(attachment("日本.mp3").parse::<axum::http::HeaderValue>().is_ok());
    }

    #[test]
    fn lrc() {
        let (s, l) = parse_lyrics("[ar:Someone]\n[00:01.50]one\n[00:03.00][00:05.25]two\n");
        assert!(s);
        assert_eq!(l.len(), 3);
        assert_eq!(l[0], Line { start_ms: Some(1500), text: "one".into() });
        assert_eq!(l[2].start_ms, Some(5250));
        let (s, l) = parse_lyrics("plain\nwords");
        assert!(!s);
        assert_eq!(l.len(), 2);
    }

    /// As other programs write them: each lost its first line, showed times in the words, ran early or wasn't used.
    #[test]
    fn lyrics_files_of_all_kinds() {
        let read = |b: Vec<u8>| parse_lyrics(&lyrics_file(b).unwrap_or_default()).1.into_iter().map(|l| (l.start_ms.unwrap_or(-1), l.text)).collect::<Vec<_>>();
        let text = "[00:01.00]déjà vu\n[00:02.50]c’est ça\n";
        let right = [(1000, "déjà vu".to_string()), (2500, "c’est ça".to_string())];
        let utf16 = |t: &str, le: bool| ("\u{feff}".to_string() + t).encode_utf16().flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() }).collect::<Vec<u8>>();
        let western: Vec<u8> = text.chars().map(|c| if c == '’' { 0x92 } else { c as u8 }).collect();
        for b in [text.into(), format!("\u{feff}{text}").into_bytes(), utf16(text, true), utf16(text, false), western] {
            assert_eq!(read(b), right);
        }
        let cyrillic: Vec<u8> =
            "[00:01.00]Белый снег, серый лёд".chars().map(|c| if c == 'ё' { 0xb8 } else if c >= 'А' { (c as u32 - 'А' as u32) as u8 + 0xc0 } else { c as u8 }).collect();
        assert_eq!(read(cyrillic), [(1000, "Белый снег, серый лёд".to_string())]);
        // (GBK, which can't be told here: not used, as before)
        assert_eq!(lyrics_file(b"[00:01.00]\xc4\xe3\xba\xc3\xca\xc0\xbd\xe7".to_vec()), None);

        let lines = |t: &str| parse_lyrics(t).1.into_iter().map(|l| (l.start_ms.unwrap_or(-1), l.text)).collect::<Vec<_>>();
        let two = |a, b| vec![(a, "first word".to_string()), (b, "I <3 you".to_string())];
        assert_eq!(lines("[00:01.00]<00:01.00>first <00:01.50>word <00:02.00>\n[00:02.00]I <3 you"), two(1000, 2000));
        assert_eq!(lines("[offset:+500]\n[00:01.00]first word\n[00:02.00]I <3 you"), two(500, 1500));
        assert_eq!(lines("[00:01.00]first word\n[00:02.00]I <3 you\n[offset: -500]"), two(1500, 2500));
        assert_eq!(lines("[00:01:50]first word\n[00:02:00]I <3 you"), two(1500, 2000));
        assert_eq!(lines("[00:01:02.5]first word\n[01:00:00.000]I <3 you"), two(62_500, 3_600_000));
        assert_eq!(parse_stamp("9999999999999:00"), None);
    }
}
