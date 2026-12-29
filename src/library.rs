//! Library scanning, with a guard for drives that drop out.
//!
//! A library counts as connected only when its folder exists and either holds its sentinel file (if one is set)
//! or holds anything at all. While it isn't connected nothing is scanned and nothing is marked missing. A scan
//! that would suddenly lose more than half of the library's songs also leaves them alone (a half-mounted drive),
//! until an admin says that those songs are really gone.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
    time::UNIX_EPOCH,
};

use anyhow::Result;
use lofty::prelude::*;
use tracing::{info, warn};

use crate::{
    config::LibraryConfig,
    db::{self, Db},
};

mod moved;
mod other;

pub const AUDIO: &[&str] = &[
    "mp3", "flac", "ogg", "oga", "opus", "m4a", "m4b", "mp4", "aac", "alac", "wav", "aif", "aiff", "ape", "wv", "mpc", "wma",
    "dsf",
];

pub fn content_type(suffix: &str) -> &'static str {
    match suffix {
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/ogg; codecs=opus",
        "m4a" | "m4b" | "mp4" | "alac" => "audio/mp4",
        // raw AAC (ADTS), not in an MP4 box
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "aif" | "aiff" => "audio/aiff",
        "ape" => "audio/x-ape",
        "wv" => "audio/x-wavpack",
        "mpc" => "audio/x-musepack",
        "wma" => "audio/x-ms-wma",
        "dsf" => "audio/x-dsf",
        _ => "application/octet-stream",
    }
}

#[derive(Default)]
pub struct ScanStatus {
    pub scanning: AtomicBool,
    pub count: AtomicI64,
    pub last_scan: AtomicI64,
    /// how long the last scan took, and whether it re-read every file
    pub last_elapsed_ms: AtomicI64,
    pub last_full: AtomicBool,
    /// a scan waits for the one that's running (or a tag edit) to be over, and whether it's a full one
    next: AtomicBool,
    next_full: AtomicBool,
    /// songs left alone because most of a library seemed gone at once: library → (its missing songs' places, how many
    /// there were), as the last scan found them
    held: Mutex<HashMap<i64, (HashSet<String>, usize)>>,
    /// those of them an admin said are really gone, for the next scan
    really_gone: Mutex<HashMap<i64, HashSet<String>>>,
    /// woken when a scan starts, gets on (every 50 songs) or ends: the event streams' scan events
    pub changed: tokio::sync::Notify,
}

impl ScanStatus {
    /// How many songs of a library are left alone though they seem gone, and of how many.
    pub fn held(&self, library_id: i64) -> Option<(usize, usize)> {
        let held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        held.get(&library_id).map(|(gone, of)| (gone.len(), *of))
    }

    /// An admin says that the songs of a library that are left alone are really gone (`songs`: how many they were
    /// told). The next scan lets those go, and only if no other is gone by then. False when there's nothing like it.
    pub fn say_gone(&self, library_id: i64, songs: usize) -> bool {
        let held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let Some((gone, _)) = held.get(&library_id).filter(|h| h.0.len() == songs) else { return false };
        self.really_gone.lock().unwrap_or_else(|e| e.into_inner()).insert(library_id, gone.clone());
        true
    }
}

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct ScanReport {
    pub libraries_offline: Vec<String>,
    pub added: usize,
    pub updated: usize,
    /// songs found at another place than before
    pub moved: usize,
    pub missing: usize,
    pub unchanged: usize,
    pub skipped_missing_guard: bool,
    /// files the drive gave an error for: what's known of them stays, and the next scan reads them
    pub unreadable: usize,
    /// folders with deleted songs or their old versions (a trash, Syncthing's `.stversions`), which aren't looked into
    pub trash_folders: Vec<String>,
}

/// Is this library's folder really there (and not an empty mount point)?
pub fn is_online(lib: &LibraryConfig) -> bool {
    let p = &lib.path;
    if !p.is_dir() {
        return false;
    }
    match &lib.sentinel {
        Some(s) => p.join(s).exists(),
        None => std::fs::read_dir(p).map(|mut d| d.next().is_some()).unwrap_or(false),
    }
}

/// A library's folder without separators at the end ("/music/" is "/music"; "/" and "C:\" stay).
fn trimmed_root(p: &str) -> &str {
    let t = p.trim_end_matches(['/', '\\']);
    if t.is_empty() || t.ends_with(':') { p } else { t }
}

/// Two spellings of one folder: the same once trimmed, and on Windows in any case and with either slash.
pub(crate) fn same_root(a: &str, b: &str) -> bool {
    let (a, b) = (trimmed_root(a), trimmed_root(b));
    if cfg!(windows) { a.replace('/', "\\").eq_ignore_ascii_case(&b.replace('/', "\\")) } else { a == b }
}

/// The database's library for each configured one. Song ids are made from the library's id, so it must stay the
/// same when the folder is written differently or has moved:
/// - a folder already known (written with or without a separator at the end, or on Windows in another case) is
///   that library;
/// - else a known library of the same name whose folder is gone (the drive got another letter, the music was
///   moved) is pointed at the new folder, so its songs keep their ids and stars, plays and playlists stay. One
///   whose folder is still there is left alone: then the new folder is another library (when the old one isn't in
///   the settings any more, the songs that are in both are followed there by the next scan);
/// - else it's a new library.
pub async fn ensure_libraries(db: &Db, libs: &[LibraryConfig]) -> Result<Vec<(i64, LibraryConfig)>> {
    let rows: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT id, name, root_path FROM library ORDER BY id").fetch_all(db).await?;
    let roots: Vec<String> = libs.iter().map(|l| trimmed_root(&l.path.to_string_lossy()).to_string()).collect();
    let mut claimed = std::collections::HashSet::new();
    let mut ids: Vec<Option<i64>> = vec![None; libs.len()];
    for (i, root) in roots.iter().enumerate() {
        if let Some(r) = rows.iter().find(|r| !claimed.contains(&r.0) && same_root(&r.2, root)) {
            claimed.insert(r.0);
            ids[i] = Some(r.0);
        }
    }
    for (i, l) in libs.iter().enumerate() {
        if ids[i].is_some() {
            continue;
        }
        let gone: Vec<&(i64, String, String)> =
            rows.iter().filter(|r| !claimed.contains(&r.0) && r.1 == l.name && !Path::new(&r.2).exists()).collect();
        if let [r] = gone[..] {
            info!(library = %l.name, from = %r.2, to = %roots[i], "library folder moved: same library, same song ids");
            sqlx::query("UPDATE library SET root_path = ? WHERE id = ?").bind(&roots[i]).bind(r.0).execute(db).await?;
            claimed.insert(r.0);
            ids[i] = Some(r.0);
        }
    }
    let mut out = vec![];
    for ((l, root), id) in libs.iter().zip(&roots).zip(ids) {
        let id = match id {
            Some(id) => {
                sqlx::query("UPDATE library SET name = ? WHERE id = ?").bind(&l.name).bind(id).execute(db).await?;
                id
            }
            None => {
                sqlx::query(
                    "INSERT INTO library (name, root_path) VALUES (?, ?) ON CONFLICT(root_path) DO UPDATE SET name = excluded.name",
                )
                .bind(&l.name)
                .bind(root)
                .execute(db)
                .await?;
                sqlx::query_scalar("SELECT id FROM library WHERE root_path = ?").bind(root).fetch_one(db).await?
            }
        };
        out.push((id, l.clone()));
    }
    Ok(out)
}

#[derive(Debug, Clone)]
struct FileStat {
    rel: String,
    abs: PathBuf,
    size: i64,
    mtime: i64,
}

#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub title: String,
    pub artist: String,
    /// all of them, when the file names several artists each by itself (`artist` is the first)
    pub artists: Vec<String>,
    pub album: String,
    pub album_artist: String,
    /// What albums are grouped by, as Navidrome groups them (PID albumartistid,album): every album artist tag
    /// joined with " • " as written (else "Various Artists" for a compilation, else the first artist), and the
    /// album tag as written (not trimmed).
    pub album_group: String,
    pub album_raw: String,
    pub compilation: bool,
    pub disc: Option<i64>,
    pub number: Option<i64>,
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub mbid: Option<String>,
    pub album_mbid: Option<String>,
    pub artist_mbid: Option<String>,
    pub album_artist_mbid: Option<String>,
    pub duration_ms: i64,
    pub bitrate: i64,
    pub sample_rate: i64,
    pub bit_depth: Option<i64>,
    pub channels: i64,
    pub has_picture: bool,
    pub has_lyrics: bool,
    pub isrc: Option<String>,
    pub rg_track_gain: Option<f64>,
    pub rg_track_peak: Option<f64>,
    pub rg_album_gain: Option<f64>,
    pub rg_album_peak: Option<f64>,
}

impl Meta {
    /// What a song without an artist, an album or an album artist is filed under.
    fn name_the_unknown(&mut self) {
        if self.artist.is_empty() {
            self.artist = if self.album_artist.is_empty() { "[Unknown Artist]".into() } else { self.album_artist.clone() };
        }
        if self.album_artist.is_empty() {
            self.album_artist = if self.compilation { "Various Artists".into() } else { self.artist.clone() };
        }
        if self.album.is_empty() {
            self.album = "[Unknown Album]".into();
        }
        if self.album_raw.trim().is_empty() {
            self.album_raw = self.album.clone();
        }
        if self.album_group.trim().is_empty() {
            self.album_group = if self.compilation {
                "Various Artists".into()
            } else {
                self.artist.clone()
            };
        }
    }
}

fn year_of(s: &str) -> Option<i64> {
    let d: String = s.chars().take_while(|c| c.is_ascii_digit()).take(4).collect();
    if d.len() == 4 { d.parse().ok() } else { None }
}

/// "-6.52 dB" or "0.98" → the number.
fn db_value(s: &str) -> Option<f64> {
    let t = s.trim().trim_end_matches(|c: char| c.is_alphabetic() || c.is_whitespace());
    t.replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
}

fn first_num(s: &str) -> Option<i64> {
    s.split('/').next()?.trim().parse().ok()
}

/// ID3 text that is really UTF-8 but marked as Latin-1, as some taggers wrote it: «Андрей» shows as "Ð\u{90}Ð½Ð´ÑÐµÐ¹".
/// Taken back to its bytes and read as UTF-8 when every character fits in a byte, some are past ASCII, and the
/// bytes are valid UTF-8 (text that really is Latin-1 almost never is: "é" alone isn't, it needs "Ã©").
pub(crate) fn utf8_mojibake(s: &str) -> Option<String> {
    if s.is_ascii() || s.chars().any(|c| c as u32 > 0xff) {
        return None;
    }
    let bytes: Vec<u8> = s.chars().map(|c| c as u8).collect();
    String::from_utf8(bytes).ok()
}

/// ID3 text that is really Windows-1251 (Cyrillic) but marked as Latin-1, as many older Russian taggers wrote it:
/// read as Latin-1 it shows as "Àêâàðèóì" for «Аквариум». Taken back to its bytes and read as Windows-1251 when
/// nothing in it is past U+00FF, every non-ASCII character is one that Latin-1 shows for a Cyrillic letter
/// (U+00C0–U+00FF, and U+00A8 / U+00B8 for Ё / ё), and there are at least two of them and more than the ASCII
/// letters. So "Beyoncé", "Sigur Rós" or "Mötley Crüe" (an accent among ASCII letters) stay as they are.
pub(crate) fn cp1251_mojibake(s: &str) -> Option<String> {
    let cyrillic = |c: char| matches!(c, '\u{c0}'..='\u{ff}' | '\u{a8}' | '\u{b8}');
    let (mut high, mut ascii_letters) = (0, 0);
    for c in s.chars() {
        if c.is_ascii() {
            ascii_letters += c.is_ascii_alphabetic() as usize;
        } else if cyrillic(c) {
            high += 1;
        } else {
            return None;
        }
    }
    if high < 2 || high <= ascii_letters {
        return None;
    }
    Some(
        s.chars()
            .map(|c| match c {
                '\u{a8}' => 'Ё',
                '\u{b8}' => 'ё',
                // Windows-1251's 0xC0–0xFF are А–я, in order
                c if cyrillic(c) => char::from_u32(0x410 + (c as u32 - 0xc0)).unwrap_or(c),
                c => c,
            })
            .collect(),
    )
}

/// What a file whose tags can't be read is known by: its name.
fn untagged(path: &Path) -> Meta {
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let mut m = Meta { title: stem, ..Default::default() };
    m.name_the_unknown();
    m
}

pub fn read_meta(path: &Path) -> Meta {
    try_read_meta(path).unwrap_or_else(|_| untagged(path))
}

/// A song's file being read, which keeps the error the drive gave, if any: the tag reader passes some of them over
/// (then a song has no length), or calls them damage.
struct Reading<'a> {
    file: std::fs::File,
    failed: &'a std::cell::RefCell<Option<std::io::Error>>,
}

impl std::io::Read for Reading<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(b).inspect_err(|e| {
            if e.kind() != std::io::ErrorKind::Interrupted {
                *self.failed.borrow_mut() = Some(std::io::Error::new(e.kind(), e.to_string()));
            }
        })
    }
}

impl std::io::Seek for Reading<'_> {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.file.seek(to)
    }
}

/// Something read from a song's file. An error when the drive gave one (or the file can't be opened).
fn with_file<T>(path: &Path, read: impl FnOnce(&mut std::io::BufReader<Reading>) -> T) -> std::io::Result<T> {
    let failed = std::cell::RefCell::new(None);
    let got = read(&mut std::io::BufReader::new(Reading { file: std::fs::File::open(path)?, failed: &failed }));
    failed.take().map_or(Ok(got), Err)
}

/// A file read by the tag library: as what its ending says it is, else as what's in it (Opus saved as .ogg, an M4A or
/// a FLAC called .mp3, an ending it doesn't know). The outer error is the drive's, which says nothing about its tags.
pub(crate) fn read_tagged(path: &Path, opts: lofty::config::ParseOptions) -> std::io::Result<lofty::error::Result<lofty::file::TaggedFile>> {
    use lofty::{error::{ErrorKind, LoftyError}, file::FileType, probe::Probe};
    let said = FileType::from_path(path);
    let first = match said {
        Some(kind) => with_file(path, |f| Probe::with_file_type(f, kind).options(opts).read())?,
        None => Err(LoftyError::new(ErrorKind::UnknownFormat)),
    };
    if first.is_ok() {
        return Ok(first);
    }
    let again = with_file(path, |f| {
        if other::is(f) {
            return None;
        }
        let p = Probe::new(f).options(opts).guess_file_type().ok()?;
        (p.file_type().is_some() && p.file_type() != said).then(|| p.read())
    })?;
    Ok(again.filter(Result::is_ok).unwrap_or(first))
}

/// What a file's tags say. An error when the file itself couldn't be read: that says nothing about its tags.
fn try_read_meta(path: &Path) -> std::io::Result<Meta> {
    let mut m = untagged(path);
    // Pictures are skipped here (they're often most of a file's tag bytes); covers are read when asked for.
    let opts = lofty::config::ParseOptions::new().read_cover_art(false);
    let read = read_tagged(path, opts)?;
    let of_other;
    let tag = match &read {
        Ok(tf) => {
            let p = tf.properties();
            m.duration_ms = p.duration().as_millis() as i64;
            m.bitrate = p.audio_bitrate().or(p.overall_bitrate()).unwrap_or(0) as i64;
            m.sample_rate = p.sample_rate().unwrap_or(0) as i64;
            m.bit_depth = p.bit_depth().map(|b| b as i64);
            m.channels = p.channels().unwrap_or(0) as i64;
            tf.primary_tag().or_else(|| tf.first_tag())
        }
        Err(_) => {
            let Some((sound, tag)) = with_file(path, |f| other::read(f))? else { return Ok(m) };
            m.duration_ms = sound.duration_ms;
            m.bitrate = sound.bitrate;
            m.sample_rate = sound.sample_rate;
            m.bit_depth = sound.bit_depth;
            m.channels = sound.channels;
            of_other = tag;
            of_other.as_ref()
        }
    };
    if let Some(tag) = tag {
        // only ID3 has text marked Latin-1 (Vorbis comments, MP4 and APE tags are always Unicode)
        let id3 = matches!(tag.tag_type(), lofty::tag::TagType::Id3v2 | lofty::tag::TagType::Id3v1);
        let fix = |s: &str| -> String {
            id3.then(|| utf8_mojibake(s).or_else(|| cp1251_mojibake(s))).flatten().unwrap_or_else(|| s.to_string())
        };
        let get = |k: ItemKey| tag.get_string(&k).map(|s| fix(s.trim())).filter(|s| !s.is_empty());
        if let Some(t) = get(ItemKey::TrackTitle) {
            m.title = t;
        }
        for a in tag.get_strings(&ItemKey::TrackArtist).map(|s| fix(s.trim())) {
            if !a.is_empty() && !m.artists.contains(&a) {
                m.artists.push(a);
            }
        }
        m.artist = m.artists.first().cloned().unwrap_or_default();
        if m.artists.len() < 2 {
            m.artists.clear();
        }
        m.album = get(ItemKey::AlbumTitle).unwrap_or_default();
        m.album_artist = get(ItemKey::AlbumArtist).unwrap_or_default();
        m.album_raw = fix(tag.get_string(&ItemKey::AlbumTitle).unwrap_or_default());
        // Navidrome reads ALBUMARTIST and its aliases ("ALBUM ARTIST", "ALBUM_ARTIST"), all values, in that order
        let mut aa: Vec<String> = tag.get_strings(&ItemKey::AlbumArtist).map(fix).collect();
        let unknown = |names: &[&str]| -> Vec<String> {
            tag.items()
                .filter(|i| matches!(i.key(), ItemKey::Unknown(k) if names.iter().any(|n| k.eq_ignore_ascii_case(n))))
                .filter_map(|i| i.value().text().map(fix))
                .collect()
        };
        aa.extend(unknown(&["ALBUM ARTIST", "ALBUM_ARTIST"]));
        if aa.iter().all(|v| v.trim().is_empty()) {
            aa = unknown(&["ALBUMARTISTS"]);
        }
        aa.retain(|v| !v.trim().is_empty());
        aa.dedup();
        if m.album_artist.is_empty()
            && let Some(first) = aa.first()
        {
            m.album_artist = first.trim().to_string();
        }
        m.album_group = aa.join(ARTIST_JOINER);
        m.compilation = get(ItemKey::FlagCompilation).is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        m.number = get(ItemKey::TrackNumber).and_then(|s| first_num(&s));
        m.disc = get(ItemKey::DiscNumber).and_then(|s| first_num(&s));
        m.year = get(ItemKey::Year)
            .or_else(|| get(ItemKey::RecordingDate))
            .or_else(|| get(ItemKey::OriginalReleaseDate))
            .and_then(|s| year_of(&s));
        // every genre tag, each split the way Navidrome splits them ("Pop, Rock", "Rap/Hip Hop", "A; B")
        let all: Vec<String> = tag.get_strings(&ItemKey::Genre).map(fix).collect();
        m.genre = join_genres(&all);
        m.isrc = get(ItemKey::Isrc);
        m.rg_track_gain = get(ItemKey::ReplayGainTrackGain).and_then(|s| db_value(&s));
        m.rg_track_peak = get(ItemKey::ReplayGainTrackPeak).and_then(|s| db_value(&s));
        m.rg_album_gain = get(ItemKey::ReplayGainAlbumGain).and_then(|s| db_value(&s));
        m.rg_album_peak = get(ItemKey::ReplayGainAlbumPeak).and_then(|s| db_value(&s));
        m.mbid = get(ItemKey::MusicBrainzRecordingId);
        m.album_mbid = get(ItemKey::MusicBrainzReleaseId);
        m.artist_mbid = get(ItemKey::MusicBrainzArtistId);
        m.album_artist_mbid = get(ItemKey::MusicBrainzReleaseArtistId);
        m.has_lyrics = get(ItemKey::Lyrics).is_some();
    }
    if !m.has_lyrics {
        m.has_lyrics = path.with_extension("lrc").exists();
    }
    m.name_the_unknown();
    Ok(m)
}

/// How Navidrome joins several artists into one name.
pub const ARTIST_JOINER: &str = " • ";

/// SQL for a song's artist as it's shown: all of them joined, when its file names several.
pub fn artists_sql(t: &str) -> String {
    format!(
        "CASE WHEN {t}.artists IS NULL THEN {t}.artist_name
              ELSE (SELECT group_concat(json_extract(value, '$.name'), '{ARTIST_JOINER}') FROM json_each({t}.artists)) END"
    )
}

/// Navidrome's str.Clear: typographic quotes and dashes as plain ones, so "Ritchie Blackmore’s Rainbow" and
/// "Ritchie Blackmore's Rainbow" are one album.
pub fn plain_marks(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '–' | '‐' => '-',
            '“' | '”' => '"',
            '‘' | '’' => '\'',
            c => c,
        })
        .collect()
}

pub fn sort_key(s: &str) -> String {
    let l = s.to_lowercase();
    for a in ["the ", "a ", "an "] {
        if let Some(r) = l.strip_prefix(a)
            && !r.is_empty()
        {
            return r.to_string();
        }
    }
    l
}

pub fn artist_key(name: &str) -> String {
    name.to_lowercase()
}

/// One album per album artist + album name, whichever release each song came from, the way Navidrome groups them
/// with PIDAlbum=albumartistid,album: lower case, typographic quotes made plain, spaces kept. `album_artist` is the
/// joined album artist name (`Meta::album_group`) and `album` the album tag as written (`Meta::album_raw`).
pub fn album_key(album_artist: &str, album: &str) -> String {
    format!("{}\u{1f}{}", plain_marks(&album_artist.to_lowercase()), plain_marks(&album.to_lowercase()))
}

pub fn track_key(library_id: i64, rel: &str) -> String {
    format!("{library_id}:{rel}")
}

/// Ids for songs, albums and artists: a hash of what identifies them, unless an id was carried over
/// (from Navidrome) for that key, so apps that remember ids keep working.
#[derive(Default)]
pub struct Ids {
    over: HashMap<(String, String), String>,
}

impl Ids {
    pub async fn load(db: &Db) -> Result<Self> {
        let rows: Vec<(String, String, String)> = sqlx::query_as("SELECT kind, key, id FROM id_override").fetch_all(db).await?;
        Ok(Self { over: rows.into_iter().map(|(k, key, id)| ((k, key), id)).collect() })
    }
    fn get(&self, kind: &str, key: String) -> String {
        match self.over.get(&(kind.to_string(), key.clone())) {
            Some(id) => id.clone(),
            None => db::stable_id(kind, &key),
        }
    }
    pub fn track(&self, library_id: i64, rel: &str) -> String {
        self.get("track", track_key(library_id, rel))
    }
    pub fn album(&self, album_artist: &str, album: &str) -> String {
        self.get("album", album_key(album_artist, album))
    }
    pub fn artist(&self, name: &str) -> String {
        self.get("artist", artist_key(name))
    }
}

/// A path in a music folder as the library writes it: its parts with "/" between them.
fn rel_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// Folders that systems, NAS boxes and sync programs keep deleted files and old versions in, by their names. (Any
/// other folder is read, one that starts with a dot too: people do keep music in those.)
fn is_trash(name: &str) -> bool {
    const NAMES: &[&str] = &[
        ".trash", ".trashes", "$recycle.bin", "#recycle", "@recycle", ".recycle", ".stversions", ".sync", ".dropbox.cache", ".snapshots",
        ".snapshot", "#snapshot",
    ];
    let name = name.to_lowercase();
    // (".Trash-1000": the user's number)
    NAMES.contains(&name.as_str()) || name.strip_prefix(".trash-").is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
}

/// A music folder as it's found.
#[derive(Default)]
struct Found {
    /// the songs' files
    files: Vec<FileStat>,
    /// folders (and single files) the drive gave an error for
    unread: HashSet<String>,
    /// folders left out (`is_trash`)
    trash: Vec<String>,
    /// each folder's cover pictures, as one number that's another when one of them changes (`folder_picture`)
    pictures: HashMap<String, i64>,
}

/// The name of a cover picture in an album's folder: which of them it is, the first the best.
pub fn cover_rank(name: &Path) -> Option<usize> {
    const NAMES: &[&str] = &["cover", "folder", "front", "album", "albumart", "albumartsmall"];
    let ext = name.extension()?.to_string_lossy().to_lowercase();
    if !["jpg", "jpeg", "png", "webp"].contains(&ext.as_str()) {
        return None;
    }
    let stem = name.file_stem()?.to_string_lossy().to_lowercase();
    NAMES.iter().position(|n| *n == stem)
}

/// A number made of these words (the same on every computer and version).
pub fn stamp_of(of: &str) -> i64 {
    use sha1::{Digest as _, Sha1};
    i64::from_be_bytes(Sha1::digest(of.as_bytes())[..8].try_into().unwrap_or_default())
}

fn walk(root: &Path) -> Found {
    let mut out = Found::default();
    let mut all = walkdir::WalkDir::new(root).follow_links(true).into_iter();
    while let Some(e) = all.next() {
        let e = match e {
            Ok(e) => e,
            Err(e) => {
                // (a link that leads nowhere, or round in a circle, isn't the drive's fault)
                if e.io_error().is_some_and(|io| io.kind() != std::io::ErrorKind::NotFound) {
                    warn!("a folder couldn't be read: {e}");
                    out.unread.insert(e.path().map(|p| rel_path(root, p)).unwrap_or_default());
                }
                continue;
            }
        };
        let name = e.file_name().to_string_lossy();
        if e.depth() > 0 && e.file_type().is_dir() && is_trash(&name) {
            out.trash.push(rel_path(root, e.path()));
            all.skip_current_dir();
            continue;
        }
        if !e.file_type().is_file() {
            continue;
        }
        if name.starts_with('.') {
            continue;
        }
        let Some(ext) = e.path().extension().map(|x| x.to_string_lossy().to_lowercase()) else { continue };
        let picture = cover_rank(e.path()).is_some();
        if !picture && !AUDIO.contains(&ext.as_str()) {
            continue;
        }
        let md = match e.metadata() {
            Ok(md) => md,
            Err(e) => {
                if e.io_error().is_some_and(|io| io.kind() != std::io::ErrorKind::NotFound) {
                    out.unread.insert(rel_path(root, e.path().unwrap_or(root)));
                }
                continue;
            }
        };
        let mtime = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
        if picture {
            let dir = e.path().parent().map(|d| rel_path(root, d)).unwrap_or_default();
            let all = out.pictures.entry(dir).or_default();
            // (added up: the order a folder is listed in doesn't matter)
            *all = all.wrapping_add(stamp_of(&format!("{name}|{}|{mtime}", md.len())));
            continue;
        }
        out.files.push(FileStat { rel: rel_path(root, e.path()), abs: e.path().to_path_buf(), size: md.len() as i64, mtime });
    }
    out
}

/// Whether a file, or a folder it's in, is one of these (all as the library writes them; "" is the music folder itself).
fn is_in(rel: &str, these: &HashSet<String>) -> bool {
    these.contains("") || these.contains(rel) || rel.match_indices('/').any(|(i, _)| these.contains(&rel[..i]))
}

/// Read tags on a few threads. Spinning drives do best with 1-2, SSDs with more (`scan_threads`). Those that couldn't
/// be read are left out.
fn read_all(files: Vec<FileStat>, threads: usize) -> Vec<(FileStat, Meta)> {
    read_all_with(files, threads, try_read_meta)
}

fn read_all_with(files: Vec<FileStat>, threads: usize, read: fn(&Path) -> std::io::Result<Meta>) -> Vec<(FileStat, Meta)> {
    let threads = threads.clamp(1, 16);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failed = std::sync::atomic::AtomicUsize::new(0);
    let mut out: Vec<Option<Meta>> = vec![None; files.len()];
    let slots: Vec<std::sync::Mutex<&mut Option<Meta>>> = out.iter_mut().map(std::sync::Mutex::new).collect();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(f) = files.get(i) else { break };
                    // a tag reader that falls over on one strange file: that file counts as unreadable, and the
                    // scan goes on
                    let m = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read(&f.abs))).unwrap_or_else(|_| {
                        warn!(file = %f.abs.display(), "the tags couldn't be read (the reader failed)");
                        Ok(untagged(&f.abs))
                    });
                    match m {
                        Ok(m) => **slots[i].lock().unwrap() = Some(m),
                        // (a drive that drops: not a line for each of its songs)
                        Err(e) if failed.fetch_add(1, Ordering::Relaxed) < 5 => warn!(file = %f.abs.display(), "couldn't be read: {e}"),
                        Err(_) => {}
                    }
                }
            });
        }
    });
    drop(slots);
    files.into_iter().zip(out).filter_map(|(f, m)| Some((f, m?))).collect()
}

/// Songs whose tags are read again for something new in what's read, at each scan (`track.reread` = 2).
const REREAD_SCAN: usize = 2000;

/// Songs written to the database per transaction while scanning.
const SCAN_BATCH: usize = 500;

/// Scan every library. `full` re-reads tags of unchanged files too.
pub async fn scan(db: &Db, libs: &[(i64, LibraryConfig)], status: &Arc<ScanStatus>, full: bool) -> Result<ScanReport> {
    if status.scanning.swap(true, Ordering::SeqCst) {
        return Ok(ScanReport::default());
    }
    scan_held(db, libs, status, full).await
}

/// A scan that was asked for: when one is running already (it may have looked at the folder before what's new was
/// there), or scans are held off for a tag edit, it runs after that. Asked for again while it waits, it's still one.
pub async fn scan_next(db: &Db, libs: &[(i64, LibraryConfig)], status: &Arc<ScanStatus>, full: bool) -> Result<ScanReport> {
    if full {
        status.next_full.store(true, Ordering::SeqCst);
    }
    if status.next.swap(true, Ordering::SeqCst) {
        return Ok(ScanReport::default());
    }
    while status.scanning.swap(true, Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    // (from here on what's asked for is for the one after this)
    status.next.store(false, Ordering::SeqCst);
    let full = status.next_full.swap(false, Ordering::SeqCst);
    scan_held(db, libs, status, full).await
}

/// A scan, with `scanning` set for it by the caller.
async fn scan_held(db: &Db, libs: &[(i64, LibraryConfig)], status: &Arc<ScanStatus>, full: bool) -> Result<ScanReport> {
    status.changed.notify_waiters();
    if let Err(e) = normalize_genres(db).await {
        warn!("couldn't tidy genres: {e:#}");
    }
    let started = std::time::Instant::now();
    let r = scan_inner(db, libs, status, full).await;
    status.last_elapsed_ms.store(started.elapsed().as_millis() as i64, Ordering::SeqCst);
    status.last_full.store(full, Ordering::SeqCst);
    status.scanning.store(false, Ordering::SeqCst);
    status.last_scan.store(db::now(), Ordering::SeqCst);
    status.changed.notify_waiters();
    if let Ok(rep) = &r {
        info!(?rep, "scan done");
    }
    r
}

/// Keeps scans off while a file is swapped for another (dropped: scans may run again).
pub struct ScanHold<'a>(&'a ScanStatus);
impl Drop for ScanHold<'_> {
    fn drop(&mut self) {
        self.0.scanning.store(false, Ordering::SeqCst);
    }
}

/// Wait (up to a minute) for a running scan to finish, then keep others off until the hold is dropped.
pub async fn hold_scans(status: &ScanStatus) -> Option<ScanHold<'_>> {
    for _ in 0..600 {
        if !status.scanning.swap(true, Ordering::SeqCst) {
            return Some(ScanHold(status));
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    None
}

type Known = (i64, i64, Option<i64>, i64);

/// A connected library, as its folder and the database have it.
struct Walked<'a> {
    lib_id: i64,
    lib: &'a LibraryConfig,
    files: Vec<FileStat>,
    /// its songs by their place: (size, time, missing since, to be read again: `track.reread`)
    known: HashMap<String, Known>,
    /// how many of them were there before this scan
    present_before: usize,
    /// the places of those that aren't any more
    gone: HashSet<String>,
    /// an admin said that all of those are really gone
    really: bool,
}

impl Walked<'_> {
    /// Most of the library seems to have vanished at once (a drive half there).
    fn half_there(&self, gone: usize) -> bool {
        self.present_before >= 20 && gone * 2 > self.present_before && !self.really
    }
}

async fn scan_inner(db: &Db, libs: &[(i64, LibraryConfig)], status: &Arc<ScanStatus>, full: bool) -> Result<ScanReport> {
    let mut rep = ScanReport::default();
    status.count.store(0, Ordering::SeqCst);
    let mut ids = Ids::load(db).await?;
    // every folder is looked through first: a song gone from one may be in another
    let mut walked = vec![];
    let mut said = std::mem::take(&mut *status.really_gone.lock().unwrap_or_else(|e| e.into_inner()));
    for (lib_id, lib) in libs {
        let online = is_online(lib);
        sqlx::query("UPDATE library SET online = ? WHERE id = ?").bind(online).bind(lib_id).execute(db).await?;
        if !online {
            offline(&mut rep, lib);
            continue;
        }
        let root = lib.path.clone();
        let Found { files, unread, trash, pictures } = tokio::task::spawn_blocking(move || walk(&root)).await?;
        rep.trash_folders.extend(trash);
        note_pictures(db, *lib_id, pictures, unread.is_empty()).await?;
        let known: HashMap<String, Known> = sqlx::query_as::<_, (String, i64, i64, Option<i64>, i64)>(
            "SELECT rel_path, size, mtime, missing_since, reread FROM track WHERE library_id = ?",
        )
        .bind(lib_id)
        .fetch_all(db)
        .await?
        .into_iter()
        .map(|(r, s, m, x, again)| (r, (s, m, x, again)))
        .collect();
        let present_before = known.values().filter(|v| v.2.is_none()).count();
        let seen: HashSet<&str> = files.iter().map(|f| f.rel.as_str()).collect();
        // (what's in a folder that couldn't be read isn't known to be gone)
        let gone: HashSet<String> = known
            .iter()
            .filter(|(r, v)| v.2.is_none() && !seen.contains(r.as_str()) && !is_in(r, &unread))
            .map(|(r, _)| r.clone())
            .collect();
        // (only the songs that were gone when it was said: a drive that drops now takes others with it)
        let really = said.remove(lib_id).is_some_and(|s| gone.is_subset(&s));
        walked.push(Walked { lib_id: *lib_id, lib, files, known, present_before, gone, really });
    }
    let left_out = left_out(db, libs).await?;
    let mut some_again = REREAD_SCAN;

    // the places songs were followed from
    let mut followed: HashSet<(i64, String)> = HashSet::new();
    for at in 0..walked.len() {
        let Walked { lib_id, lib, files, known, present_before, gone, .. } = &walked[at];
        if !is_online(lib) {
            // (it went away while the others were read)
            offline(&mut rep, lib);
            continue;
        }
        let threads = lib.scan_threads.unwrap_or(2);
        let overrides = crate::tags::kept_here(db, *lib_id).await?;

        let changed: Vec<FileStat> = files
            .iter()
            .filter(|f| {
                full || known.get(&f.rel).is_none_or(|k| {
                    let again = k.3 == 1 || k.3 == 2 && some_again > 0;
                    some_again -= (again && k.3 == 2) as usize;
                    again || k.0 != f.size || k.1 != f.mtime || k.2.is_some()
                })
            })
            .cloned()
            .collect();
        rep.unchanged += files.len() - changed.len();
        let to_read = changed.len();
        let metas = tokio::task::spawn_blocking(move || read_all(changed, threads)).await?;
        rep.unreadable += to_read - metas.len();
        let mut moved = find_moved(db, &walked, at, &metas, &followed, &left_out).await?;

        let now = db::now();
        let mut tx = db.begin().await?;
        for (n, (f, m)) in metas.iter().enumerate() {
            // written in batches, so a big first scan doesn't keep other writes (plays, stars) waiting past their
            // timeout
            if n > 0 && n % SCAN_BATCH == 0 {
                tx.commit().await?;
                tx = db.begin().await?;
            }
            if status.count.fetch_add(1, Ordering::Relaxed) % 50 == 49 {
                status.changed.notify_waiters();
            }
            let mut fixed_here = overrides.get(&f.rel).cloned();
            if let Some(song) = moved.remove(&f.rel) {
                moved::follow(&mut tx, &mut ids, &song, *lib_id, &f.rel).await?;
                fixed_here = crate::tags::kept_for(&mut tx, &song.id).await?;
                if song.gone_before && walked.iter().any(|w| w.lib_id == song.library_id && w.gone.contains(&song.rel_path)) {
                    rep.missing = rep.missing.saturating_sub(1); // (counted when the folder it left was scanned)
                }
                followed.insert((song.library_id, song.rel_path));
                rep.moved += 1;
            } else if known.contains_key(&f.rel) {
                rep.updated += 1
            } else {
                rep.added += 1
            }
            let mut over = None;
            if let Some(o) = &fixed_here {
                // details fixed by hand that couldn't be written into the file: put over what the file says
                let mut fixed = m.clone();
                crate::tags::put_over(&mut fixed, o);
                over = Some(fixed);
            }
            store(&mut tx, &ids, *lib_id, f, over.as_ref().unwrap_or(m), now).await?;
        }

        if metas.len() < to_read && !is_online(lib) {
            // (it went away while its files were read: those that were are kept, the others wait for the next scan)
            tx.commit().await?;
            offline(&mut rep, lib);
            continue;
        }

        // Files that are gone. Not when most of the library seems to have vanished at once (a drive half there).
        let gone: Vec<&String> = gone.iter().filter(|r| !followed.contains(&(*lib_id, r.to_string()))).collect();
        if walked[at].half_there(gone.len()) {
            warn!(library = %lib.name, gone = gone.len(), of = present_before, "most songs seem gone at once: leaving them alone (a drive half-connected? if they were deleted, say so in Podium, under Music folders)");
            rep.skipped_missing_guard = true;
            let held = (gone.into_iter().cloned().collect(), *present_before);
            status.held.lock().unwrap_or_else(|e| e.into_inner()).insert(*lib_id, held);
        } else {
            status.held.lock().unwrap_or_else(|e| e.into_inner()).remove(lib_id);
            for r in gone {
                sqlx::query("UPDATE track SET missing_since = ? WHERE library_id = ? AND rel_path = ?")
                    .bind(now)
                    .bind(lib_id)
                    .bind(r)
                    .execute(&mut *tx)
                    .await?;
                rep.missing += 1;
            }
        }
        sqlx::query("UPDATE library SET last_scan_at = ? WHERE id = ?").bind(now).bind(lib_id).execute(&mut *tx).await?;
        tx.commit().await?;
    }
    if rep.libraries_offline.is_empty() {
        let_go(db, &walked, &left_out, &mut rep).await?;
    }
    refresh_counts(db).await?;
    Ok(rep)
}

/// Each folder's cover pictures as they are now (those that aren't there any more only when `all` was seen).
async fn note_pictures(db: &Db, lib_id: i64, now: HashMap<String, i64>, all: bool) -> Result<()> {
    let had: HashMap<String, i64> =
        sqlx::query_as("SELECT dir, stamp FROM folder_picture WHERE library_id = ?").bind(lib_id).fetch_all(db).await?.into_iter().collect();
    let changed: Vec<_> = now.iter().filter(|(d, s)| had.get(*d) != Some(s)).collect();
    let gone: Vec<_> = had.keys().filter(|d| all && !now.contains_key(*d)).collect();
    if changed.is_empty() && gone.is_empty() {
        return Ok(());
    }
    let mut tx = db.begin().await?;
    for (dir, stamp) in changed {
        sqlx::query("INSERT INTO folder_picture (library_id, dir, stamp) VALUES (?,?,?) ON CONFLICT DO UPDATE SET stamp = excluded.stamp")
            .bind(lib_id)
            .bind(dir)
            .bind(stamp)
            .execute(&mut *tx)
            .await?;
    }
    for dir in gone {
        sqlx::query("DELETE FROM folder_picture WHERE library_id = ? AND dir = ?").bind(lib_id).bind(dir).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// The libraries that aren't in the settings any more. (None when the settings have no music folder at all.)
async fn left_out(db: &Db, libs: &[(i64, LibraryConfig)]) -> Result<Vec<i64>> {
    if libs.is_empty() {
        return Ok(vec![]);
    }
    let all: Vec<i64> = sqlx::query_scalar("SELECT id FROM library").fetch_all(db).await?;
    Ok(all.into_iter().filter(|id| !libs.iter().any(|l| l.0 == *id)).collect())
}

/// Songs still listed from a folder that isn't in the settings any more can't be played: they go missing, and are
/// back when the folder is. What's kept for one (its hearts, plays, playlists) goes to its copy in the folders there
/// are, when there's exactly one; also later, when that one was still being copied until now. Only when every folder
/// is connected, so none is let go while its copy may be there.
async fn let_go(db: &Db, walked: &[Walked<'_>], left_out: &[i64], rep: &mut ScanReport) -> Result<()> {
    let mut listed = false;
    for id in left_out {
        listed |= sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM track WHERE library_id = ? AND missing_since IS NULL)")
            .bind(id)
            .fetch_one(db)
            .await?;
    }
    let kept = if !left_out.is_empty() && rep.added + rep.updated > 0 { moved::gone_with_something(db).await? } else { HashSet::new() };
    if !listed && kept.is_empty() {
        return Ok(());
    }
    let songs = moved::candidates(db, true).await?;
    let (gone, old): (Vec<&moved::Song>, Vec<&moved::Song>) =
        songs.iter().filter(|s| left_out.contains(&s.library_id) && (!s.gone_before || kept.contains(&s.id))).partition(|s| s.gone_before);
    let there: Vec<&moved::Song> = songs.iter().filter(|s| !s.gone_before && walked.iter().any(|w| w.lib_id == s.library_id)).collect();
    let mut tx = db.begin().await?;
    for from in [&old, &gone] {
        for (o, n) in moved::pairs(from, &there, &[moved::By::File, moved::By::Place, moved::By::Copy]) {
            moved::hand_over(&mut tx, &from[o].id, &there[n].id).await?;
        }
    }
    for id in left_out {
        let gone = sqlx::query("UPDATE track SET missing_since = ? WHERE library_id = ? AND missing_since IS NULL")
            .bind(db::now())
            .bind(id)
            .execute(&mut *tx)
            .await?;
        rep.missing += gone.rows_affected() as usize;
    }
    tx.commit().await?;
    if listed {
        info!(songs = old.len(), "songs of a folder that isn't in the settings any more aren't listed now");
    }
    Ok(())
}

fn offline(rep: &mut ScanReport, lib: &LibraryConfig) {
    warn!(library = %lib.name, path = %lib.path.display(), "library not connected: not scanning, nothing marked missing");
    rep.libraries_offline.push(lib.name.clone());
}

/// The files just read that are new to the library (`walked[at]`) but are songs it had at another place: the new
/// place → the song. First the songs gone from this folder just now, then from another one, then those of folders that
/// aren't in the settings any more (`left_out`), then any that went missing before. None from a folder that seems half connected: its songs may well be there.
async fn find_moved(
    db: &Db,
    walked: &[Walked<'_>],
    at: usize,
    metas: &[(FileStat, Meta)],
    followed: &HashSet<(i64, String)>,
    left_out: &[i64],
) -> Result<HashMap<String, moved::Song>> {
    use moved::By::{Copy, Details, File, Place};
    let here = &walked[at];
    let new: Vec<moved::Song> =
        metas.iter().filter(|(f, _)| !here.known.contains_key(&f.rel)).map(|(f, m)| moved::Song::new(here.lib_id, f, m)).collect();
    let mut out = HashMap::new();
    if new.is_empty() {
        return Ok(out);
    }
    let there: HashSet<(i64, &str)> = walked.iter().flat_map(|w| w.files.iter().map(|f| (w.lib_id, f.rel.as_str()))).collect();
    let songs = moved::candidates(db, !left_out.is_empty() || walked.iter().any(|w| !w.gone.is_empty())).await?;
    let (mut own, mut others, mut dropped, mut before) = (vec![], vec![], vec![], vec![]);
    for s in &songs {
        if left_out.contains(&s.library_id) {
            dropped.push(s);
        }
        let Some(w) = walked.iter().find(|w| w.lib_id == s.library_id) else { continue };
        if there.contains(&(s.library_id, s.rel_path.as_str())) {
            continue;
        }
        if !w.gone.contains(&s.rel_path) || followed.contains(&(s.library_id, s.rel_path.clone())) {
            if s.gone_before && !s.personal {
                before.push(s);
            }
        } else if w.lib_id == here.lib_id {
            own.push(s);
        } else if !w.half_there(w.gone.len()) {
            others.push(s);
        }
    }
    let mut left: Vec<&moved::Song> = new.iter().collect();
    let copies: &[moved::By] = &[File, Place, Copy];
    let pools: [(Vec<&moved::Song>, &[moved::By]); 4] =
        [(own, &[File, Copy, Details]), (others, copies), (dropped, copies), (before, copies)];
    for (i, (pool, how)) in pools.into_iter().enumerate() {
        let found = moved::pairs(&pool, &left, how);
        if i == 0 && here.half_there(pool.len() - found.len()) {
            continue;
        }
        for (l, n) in &found {
            info!(from = %pool[*l].rel_path, to = %left[*n].rel_path, "a song moved: the same song, with its hearts, plays and playlists");
            out.insert(left[*n].rel_path.clone(), pool[*l].clone());
        }
        left.retain(|s| !out.contains_key(&s.rel_path));
    }
    Ok(out)
}

/// One song as its file and tags have it, written to the database (new, or over what was known), with its artists
/// and album.
async fn store(tx: &mut sqlx::SqliteConnection, ids: &Ids, lib_id: i64, f: &FileStat, m: &Meta, now: i64) -> Result<()> {
    let suffix = Path::new(&f.rel).extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
    let id = ids.track(lib_id, &f.rel);
    let all: Vec<_> = m.artists.iter().map(|a| serde_json::json!({ "id": ids.artist(a), "name": a })).collect();
    let all = (!all.is_empty()).then(|| serde_json::Value::from(all).to_string());
    sqlx::query(
        "INSERT INTO track (id, library_id, rel_path, size, mtime, suffix, content_type, bitrate, sample_rate, bit_depth, channels,
            duration_ms, title, sort_title, artist_id, artist_name, album_id, album_name, disc, number, year, genre, mbid,
            has_picture, has_lyrics, created_at, isrc, rg_track_gain, rg_track_peak, rg_album_gain, rg_album_peak, album_artist, artists, missing_since)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,NULL)
         ON CONFLICT(id) DO UPDATE SET size=excluded.size, mtime=excluded.mtime, suffix=excluded.suffix,
            content_type=excluded.content_type, bitrate=excluded.bitrate, sample_rate=excluded.sample_rate,
            bit_depth=excluded.bit_depth, channels=excluded.channels, duration_ms=excluded.duration_ms, title=excluded.title,
            sort_title=excluded.sort_title, artist_id=excluded.artist_id, artist_name=excluded.artist_name,
            album_id=excluded.album_id, album_name=excluded.album_name, disc=excluded.disc, number=excluded.number,
            year=excluded.year, genre=excluded.genre, mbid=excluded.mbid, has_picture=excluded.has_picture,
            has_lyrics=excluded.has_lyrics, isrc=excluded.isrc, rg_track_gain=excluded.rg_track_gain,
            rg_track_peak=excluded.rg_track_peak, rg_album_gain=excluded.rg_album_gain,
            rg_album_peak=excluded.rg_album_peak, album_artist=excluded.album_artist, artists=excluded.artists, missing_since=NULL, reread=0",
    )
    .bind(&id).bind(lib_id).bind(&f.rel).bind(f.size).bind(f.mtime).bind(&suffix).bind(content_type(&suffix))
    .bind(m.bitrate).bind(m.sample_rate).bind(m.bit_depth).bind(m.channels).bind(m.duration_ms)
    .bind(&m.title).bind(sort_key(&m.title)).bind(ids.artist(&m.artist)).bind(&m.artist)
    .bind(ids.album(&m.album_group, &m.album_raw)).bind(&m.album).bind(m.disc).bind(m.number).bind(m.year)
    .bind(&m.genre).bind(&m.mbid).bind(m.has_picture).bind(m.has_lyrics).bind(f.mtime.clamp(0, now))
    .bind(&m.isrc).bind(m.rg_track_gain).bind(m.rg_track_peak).bind(m.rg_album_gain).bind(m.rg_album_peak)
    .bind(m.album_group.trim())
    .bind(all)
    .execute(&mut *tx)
    .await?;
    let others = m.artists.iter().skip(1).map(|a| (a, &None));
    for (name, mbid) in [(&m.artist, &m.artist_mbid), (&m.album_artist, &m.album_artist_mbid)].into_iter().chain(others) {
        sqlx::query(
            "INSERT INTO artist (id, name, sort_name, mbid) VALUES (?,?,?,?)
                     ON CONFLICT(id) DO UPDATE SET mbid = COALESCE(excluded.mbid, artist.mbid)",
        )
        .bind(ids.artist(name))
        .bind(name)
        .bind(sort_key(name))
        .bind(mbid)
        .execute(&mut *tx)
        .await?;
    }
    let aid = ids.album(&m.album_group, &m.album_raw);
    sqlx::query(
        "INSERT INTO album (id, name, sort_name, artist_id, artist_name, year, genre, mbid, compilation, created_at)
         VALUES (?,?,?,?,?,?,?,?,?,?)
         ON CONFLICT(id) DO UPDATE SET created_at = MIN(album.created_at, excluded.created_at), year = COALESCE(excluded.year, album.year), genre = COALESCE(excluded.genre, album.genre),
            mbid = COALESCE(excluded.mbid, album.mbid), compilation = MAX(album.compilation, excluded.compilation)",
    )
    .bind(&aid).bind(&m.album).bind(sort_key(&m.album)).bind(ids.artist(&m.album_artist)).bind(m.album_group.trim())
    .bind(m.year).bind(&m.genre).bind(&m.album_mbid).bind(m.compilation).bind(f.mtime.clamp(0, now))
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// One file read again now (its tags were changed by hand), with `over` put over what it says (details that
/// couldn't be written into it). Its id, or None when the file isn't there. The counts are the caller's to refresh.
pub async fn reread_file(db: &Db, lib_id: i64, root: &Path, rel: &str, over: Option<&serde_json::Map<String, serde_json::Value>>) -> Result<Option<String>> {
    let mut abs = root.to_path_buf();
    for part in rel.split('/') {
        abs.push(part);
    }
    let Ok(md) = tokio::fs::metadata(&abs).await else { return Ok(None) };
    if !md.is_file() {
        return Ok(None);
    }
    let mtime = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
    let f = FileStat { rel: rel.to_string(), abs: abs.clone(), size: md.len() as i64, mtime };
    let mut m = tokio::task::spawn_blocking(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| try_read_meta(&abs))).unwrap_or_else(|_| Ok(untagged(&abs)))
    })
    .await??;
    if let Some(o) = over {
        crate::tags::put_over(&mut m, o);
    }
    let ids = Ids::load(db).await?;
    let mut tx = db.begin().await?;
    store(&mut tx, &ids, lib_id, &f, &m, db::now()).await?;
    tx.commit().await?;
    Ok(Some(ids.track(lib_id, rel)))
}

/// An album or artist (its id), what it's called, what some of its songs call it, and how many do.
type Said = (String, String, String, i64);

/// Those whose songs mostly call them something else than they're called now, with that name.
fn called_otherwise(said: Vec<Said>) -> Vec<(String, String)> {
    let mut by: HashMap<String, (String, HashMap<String, i64>)> = HashMap::new();
    for (id, now, name, n) in said {
        *by.entry(id).or_insert_with(|| (now, HashMap::new())).1.entry(name).or_default() += n;
    }
    by.into_iter()
        .filter_map(|(id, (now, names))| {
            // (as many for one as for the other: it stays what it is)
            let (name, _) = names.into_iter().max_by(|a, b| (a.1, a.0 == now, &b.0).cmp(&(b.1, b.0 == now, &a.0)))?;
            (name != now).then_some((id, name))
        })
        .collect()
}

/// Albums and artists are called what most of their songs that are there call them. (Their ids leave out capitals
/// and the kind of quotes, and an album that's renamed keeps its id, so one can be there under a name its songs no
/// longer have.)
async fn refresh_names(db: &Db) -> Result<()> {
    let ids = Ids::load(db).await?;
    let said: Vec<Said> = sqlx::query_as(
        "SELECT al.id, al.name, t.album_name, COUNT(*) FROM track t JOIN album al ON al.id = t.album_id
          WHERE t.missing_since IS NULL GROUP BY al.id, t.album_name",
    )
    .fetch_all(db)
    .await?;
    for (id, name) in called_otherwise(said) {
        sqlx::query("UPDATE album SET name = ?, sort_name = ? WHERE id = ?").bind(&name).bind(sort_key(&name)).bind(&id).execute(db).await?;
    }
    // (a song whose file wasn't read since its album artist is kept: what its album says, or its own artist's name
    // when that's who the album is by)
    let said: Vec<Said> = sqlx::query_as(
        "SELECT al.id, al.artist_name,
                COALESCE(t.album_artist, CASE WHEN t.artist_id = al.artist_id AND al.artist_name = ar.name THEN t.artist_name ELSE al.artist_name END) AS said,
                COUNT(*)
           FROM track t JOIN album al ON al.id = t.album_id LEFT JOIN artist ar ON ar.id = al.artist_id
          WHERE t.missing_since IS NULL GROUP BY al.id, said",
    )
    .fetch_all(db)
    .await?;
    for (id, name) in called_otherwise(said) {
        sqlx::query("UPDATE album SET artist_name = ? WHERE id = ?").bind(&name).bind(&id).execute(db).await?;
        // who that is: the name, or the first of several joined
        for one in [name.as_str(), name.split(ARTIST_JOINER).next().unwrap_or(&name).trim()] {
            let artist = ids.artist(one);
            let set = sqlx::query("UPDATE album SET artist_id = ?1 WHERE id = ?2 AND EXISTS (SELECT 1 FROM artist WHERE id = ?1)")
                .bind(&artist)
                .bind(&id)
                .execute(db)
                .await?;
            if set.rows_affected() > 0 {
                break;
            }
        }
    }
    let mut said: Vec<Said> = sqlx::query_as(
        "SELECT ar.id, ar.name, t.artist_name, COUNT(*) FROM track t JOIN artist ar ON ar.id = t.artist_id
          WHERE t.missing_since IS NULL GROUP BY ar.id, t.artist_name
         UNION ALL
         SELECT ar.id, ar.name, COALESCE(t.album_artist, al.artist_name) AS said, COUNT(*)
           FROM track t JOIN album al ON al.id = t.album_id JOIN artist ar ON ar.id = al.artist_id
          WHERE t.missing_since IS NULL GROUP BY ar.id, said",
    )
    .fetch_all(db)
    .await?;
    // (not several artists joined into one name)
    said.retain(|(_, now, name, _)| now == name || artist_key(now) == artist_key(name));
    for (id, name) in called_otherwise(said) {
        sqlx::query("UPDATE artist SET name = ?, sort_name = ? WHERE id = ?").bind(&name).bind(sort_key(&name)).bind(&id).execute(db).await?;
    }
    Ok(())
}

/// Album and artist names and totals from the songs that are present.
pub async fn refresh_counts(db: &Db) -> Result<()> {
    // (before the transaction: one that reads first can't write once anyone else has)
    refresh_names(db).await?;
    let mut tx = db.begin().await?;
    sqlx::query(
        "UPDATE album SET
            song_count = (SELECT COUNT(*) FROM track t WHERE t.album_id = album.id AND t.missing_since IS NULL),
            duration_ms = (SELECT COALESCE(SUM(duration_ms), 0) FROM track t WHERE t.album_id = album.id AND t.missing_since IS NULL),
            cover_track_id = (SELECT id FROM track t WHERE t.album_id = album.id AND t.missing_since IS NULL
                              ORDER BY has_picture DESC, disc, number LIMIT 1)",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE artist SET
            album_count = (SELECT COUNT(*) FROM album a WHERE a.artist_id = artist.id AND a.song_count > 0),
            song_count = (SELECT COUNT(*) FROM track t WHERE t.artist_id = artist.id AND t.missing_since IS NULL)",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The file on disk for a track, if its library is configured.
pub fn track_path(libs: &[(i64, LibraryConfig)], library_id: i64, rel: &str) -> Option<PathBuf> {
    let (_, l) = libs.iter().find(|(id, _)| *id == library_id)?;
    let mut p = l.path.clone();
    for part in rel.split('/') {
        if part == ".." {
            return None;
        }
        p.push(part);
    }
    Some(p)
}

/// The genres in a genre tag: split at ";", "/" and "," (as Navidrome does), trimmed, without doubles.
pub fn split_genres(s: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    // ("|" too: some taggers write "Rock | Blues | Hard Rock")
    for g in s.split([';', '/', ',', '|']).map(str::trim).filter(|g| !g.is_empty()) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(g)) {
            out.push(g.to_string());
        }
    }
    out
}

/// Genre tags as stored: each genre once, joined with "; " (None when there are none).
pub fn join_genres(tags: &[String]) -> Option<String> {
    let mut all: Vec<String> = vec![];
    for t in tags {
        for g in split_genres(t) {
            if !all.iter().any(|o| o.eq_ignore_ascii_case(&g)) {
                all.push(g);
            }
        }
    }
    (!all.is_empty()).then(|| all.join("; "))
}

/// SQL true when the genre column `col` (stored "A; B") holds genre `?` (any case).
pub fn has_genre_sql(col: &str) -> String {
    format!("instr(';' || lower(replace(COALESCE({col}, ''), '; ', ';')) || ';', ';' || lower(trim(?)) || ';') > 0")
}

/// Genres scanned before they were split ("Pop, Rock") are stored the new way ("Pop; Rock").
pub async fn normalize_genres(db: &Db) -> anyhow::Result<u64> {
    let mut changed = 0;
    for table in ["track", "album"] {
        let rows: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT id, genre FROM {table} WHERE genre LIKE '%,%' OR genre LIKE '%/%' OR genre LIKE '%;%' OR genre LIKE '%|%'"
        )))
        .fetch_all(db)
        .await?;
        for (id, g) in rows {
            let new = join_genres(std::slice::from_ref(&g));
            if new.as_deref() != Some(g.as_str()) {
                sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE {table} SET genre = ? WHERE id = ?"))).bind(new).bind(id).execute(db).await?;
                changed += 1;
            }
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod genre_tests {
    use super::*;

    #[test]
    fn cyrillic_read_as_latin1_is_read_again_western_accents_stay() {
        // Windows-1251 bytes shown as Latin-1
        assert_eq!(cp1251_mojibake("Àêâàðèóì").as_deref(), Some("Аквариум"));
        assert_eq!(cp1251_mojibake("Ëó÷øåå ÷àñòü 2 äèñê 2").as_deref(), Some("Лучшее часть 2 диск 2"));
        assert_eq!(cp1251_mojibake("¨æèê è ¸æèê").as_deref(), Some("Ёжик и ёжик"));
        assert_eq!(cp1251_mojibake("ÄÄÒ - Ãîðîä").as_deref(), Some("ДДТ - Город"));
        // Western names: an accent or two among ASCII letters
        for s in ["Beyoncé", "Sigur Rós", "Mötley Crüe", "Ça plane pour moi", "Ágætis byrjun", "Björk", "Ação", "Où", "2×4",
            "Café del Mar", "Plain ASCII", "", "Café © 2001", "Ӝ Àêâàðèóì"]
        {
            assert_eq!(cp1251_mojibake(s), None, "{s}");
        }
    }

    #[test]
    fn utf8_read_as_latin1_is_read_again() {
        // UTF-8 bytes shown as Latin-1, as one ID3 tagger in the wild wrote them
        let latin1 = |s: &str| -> String { s.bytes().map(char::from).collect() };
        assert_eq!(utf8_mojibake(&latin1("Андрей Макаревич")).as_deref(), Some("Андрей Макаревич"));
        assert_eq!(utf8_mojibake(&latin1("Sigur Rós")).as_deref(), Some("Sigur Rós"));
        // real Latin-1 text stays: a lone accented letter isn't valid UTF-8
        for s in ["Beyoncé", "Sigur Rós", "Mötley Crüe", "Ça plane pour moi", "Björk", "Plain ASCII", "Àêâàðèóì", "Аквариум"] {
            assert_eq!(utf8_mojibake(s), None, "{s}");
        }
    }

    #[test]
    fn a_reader_that_falls_over_is_one_unreadable_file() {
        fn picky(p: &Path) -> std::io::Result<Meta> {
            if p.ends_with("bad.mp3") {
                panic!("strange file");
            }
            Ok(Meta { title: "fine".into(), ..Default::default() })
        }
        let f = |name: &str| FileStat { rel: name.into(), abs: PathBuf::from("/m").join(name), size: 1, mtime: 1 };
        let out = read_all_with(vec![f("a.mp3"), f("bad.mp3"), f("c.mp3")], 2, picky);
        let titles: Vec<&str> = out.iter().map(|(_, m)| m.title.as_str()).collect();
        assert_eq!(titles, ["fine", "bad", "fine"]);
    }

    #[test]
    fn album_keys_like_navidrome() {
        assert_eq!(album_key("Rainbow", "Ritchie Blackmore’s Rainbow"), album_key("RAINBOW", "Ritchie Blackmore's Rainbow"));
        assert_ne!(album_key("Pink Floyd", "The Dark Side Of The Moon  "), album_key("Pink Floyd", "The Dark Side of the Moon"));
        assert_eq!(plain_marks("a – b “c” ‘d’"), "a - b \"c\" 'd'");
    }

    #[test]
    fn genres_split() {
        assert_eq!(split_genres("Pop, Rock"), ["Pop", "Rock"]);
        assert_eq!(split_genres("Rap/Hip Hop; rap"), ["Rap", "Hip Hop"]);
        assert_eq!(split_genres(" ; "), Vec::<String>::new());
        assert_eq!(join_genres(&["Rock".into(), "Pop; rock".into()]).as_deref(), Some("Rock; Pop"));
        assert_eq!(join_genres(&[]), None);
    }
}
